use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egui::{ColorImage, Context, FullOutput, RawInput, Rect, ViewportCommand, ViewportId};
use forge_core::ProjectId;
use forge_core::ui_drive::{ActReport, Hit, UiCall, UiError, UiReply, UiRequest};

use super::act::{self, Aim, Batch};
use super::diff::{diff, render};
use super::mark::DriveContext;
use super::refs::Refs;
use super::snapshot::{SnapshotArgs, snapshot};
use super::tree::Tree;

pub const SETTLE_MIN_S: f64 = 0.15;
pub const SETTLE_MAX_S: f64 = 2.0;
pub const PREPARE_PASSES: u32 = 5;
pub const SHOT_MAX_S: f64 = 5.0;
const ACT_REPAINT: Duration = Duration::from_millis(16);
const WAIT_REPAINT: Duration = Duration::from_millis(100);

pub type Answer = (u64, Result<UiReply, UiError>);

type ShotSlot = Arc<Mutex<Option<Arc<ColorImage>>>>;

enum Phase {
    Prepare {
        passes: u32,
    },
    Input,
    Settle {
        since: f64,
        last: Option<Vec<String>>,
    },
    Wait {
        started: f64,
        deadline: f64,
    },
    Shot {
        region: Option<Rect>,
        slot: ShotSlot,
        deadline: f64,
    },
}

struct Job {
    call: u64,
    project: Option<ProjectId>,
    request: UiRequest,
    phase: Phase,
    accesskit_was_on: bool,
    before: Option<Tree>,
    aim: Option<Aim>,
    batches: VecDeque<Batch>,
    check_hit: bool,
    hit: Option<Hit>,
    dragged_by: Option<u64>,
    taken_over: bool,
}

impl Job {
    fn acts(&self) -> bool {
        matches!(
            self.request,
            UiRequest::Click { .. }
                | UiRequest::Type { .. }
                | UiRequest::Key { .. }
                | UiRequest::Scroll { .. }
        )
    }
}

#[derive(Debug, Clone)]
pub struct Shot {
    pub call: u64,
    pub image: ColorImage,
}

pub struct UiDriver {
    refs: Refs,
    job: Option<Job>,
    accesskit_on: bool,
    screenshots: bool,
    shot: Option<Shot>,
}

impl Default for UiDriver {
    fn default() -> Self {
        UiDriver::new()
    }
}

impl UiDriver {
    pub fn new() -> Self {
        UiDriver {
            refs: Refs::new(),
            job: None,
            accesskit_on: false,
            screenshots: false,
            shot: None,
        }
    }

    pub fn for_window() -> Self {
        UiDriver {
            screenshots: true,
            ..UiDriver::new()
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn take_shot(&mut self) -> Option<Shot> {
        self.shot.take()
    }

    pub fn submit(&mut self, call: u64, request: UiCall) -> Result<(), UiError> {
        if self.job.is_some() {
            return Err(UiError::Busy);
        }
        request.request.validate()?;
        if let UiRequest::Key { key, .. } = &request.request {
            act::parse_key(key)?;
        }
        self.job = Some(Job {
            call,
            project: request.project,
            request: request.request,
            phase: Phase::Prepare { passes: 0 },
            accesskit_was_on: self.accesskit_on,
            before: None,
            aim: None,
            batches: VecDeque::new(),
            check_hit: false,
            hit: None,
            dragged_by: None,
            taken_over: false,
        });
        Ok(())
    }

    pub fn before_pass(&mut self, ctx: &Context, raw: &mut RawInput) {
        let Some(job) = &mut self.job else {
            return;
        };
        raw.focused = true;
        if matches!(job.phase, Phase::Prepare { .. }) {
            ctx.enable_accesskit();
        }
        if !job.acts() {
            return;
        }
        if raw.events.iter().any(act::is_real_input) {
            job.taken_over = true;
            job.batches.clear();
            return;
        }
        raw.events.retain(|event| !act::is_pointer_motion(event));
        if matches!(job.phase, Phase::Input)
            && let Some(batch) = job.batches.pop_front()
        {
            job.check_hit = batch.check_hit;
            raw.events.extend(batch.events);
        }
    }

    pub fn after_pass(
        &mut self,
        ctx: &Context,
        out: &mut FullOutput,
        dctx: &DriveContext,
    ) -> Option<Answer> {
        let Some(job) = &mut self.job else {
            self.accesskit_on = out.platform_output.accesskit_update.is_some();
            return None;
        };
        let waiting = matches!(job.phase, Phase::Wait { .. });
        if let Some(viewport) = out.viewport_output.get_mut(&ViewportId::ROOT) {
            viewport
                .commands
                .retain(|command| !is_window_command(command));
            let delay = if waiting { WAIT_REPAINT } else { ACT_REPAINT };
            viewport.repaint_delay = viewport.repaint_delay.min(delay);
        }
        ctx.request_repaint_after(if waiting { WAIT_REPAINT } else { ACT_REPAINT });

        if job.taken_over {
            return self.finish(ctx, Err(UiError::TakenOver));
        }
        let Some(tree) = Tree::capture(ctx, out) else {
            if let Phase::Prepare { passes } = &mut job.phase {
                *passes += 1;
                if *passes < PREPARE_PASSES {
                    return None;
                }
            }
            return self.finish(
                ctx,
                Err(UiError::Unavailable(
                    "the window did not build its accessibility tree".into(),
                )),
            );
        };
        let now = ctx.input(|input| input.time);
        match &job.phase {
            Phase::Prepare { .. } => self.start(ctx, out, tree, dctx, now),
            Phase::Input => {
                self.track_input(ctx, &tree);
                self.after_input(now);
                None
            }
            Phase::Settle { .. } => self.settle(ctx, tree, dctx, now),
            Phase::Wait { .. } => self.wait(ctx, &tree, now),
            Phase::Shot { .. } => self.collect_shot(ctx, now),
        }
    }

    fn end(&mut self, ctx: &Context) -> Option<u64> {
        let job = self.job.take()?;
        if !job.accesskit_was_on {
            ctx.disable_accesskit();
        }
        Some(job.call)
    }

    fn finish(&mut self, ctx: &Context, result: Result<UiReply, UiError>) -> Option<Answer> {
        self.end(ctx).map(|call| (call, result))
    }

    fn start(
        &mut self,
        ctx: &Context,
        out: &mut FullOutput,
        tree: Tree,
        dctx: &DriveContext,
        now: f64,
    ) -> Option<Answer> {
        let job = self.job.as_mut()?;
        if job.project.is_some() && job.project != dctx.project {
            let window = dctx.project;
            return self.finish(ctx, Err(UiError::OtherProject { window }));
        }
        let request = job.request.clone();
        let planned = match request {
            UiRequest::Snapshot {
                root,
                depth,
                interactive_only,
            } => {
                let args = SnapshotArgs::from_request(root, depth, interactive_only);
                let result = snapshot(&tree, dctx, &mut self.refs, &args)
                    .map(|(text, generation)| UiReply::Snapshot { text, generation });
                return self.finish(ctx, result);
            }
            UiRequest::Assert { condition } => {
                let result = act::evaluate(&tree, &mut self.refs, &condition)
                    .map(|(passed, actual)| UiReply::Asserted { passed, actual });
                return self.finish(ctx, result);
            }
            UiRequest::WaitFor {
                condition,
                timeout_s,
            } => match act::evaluate(&tree, &mut self.refs, &condition) {
                Ok((true, observed)) => {
                    return self.finish(
                        ctx,
                        Ok(UiReply::Waited {
                            met: true,
                            observed,
                        }),
                    );
                }
                Ok((false, _)) => {
                    job.phase = Phase::Wait {
                        started: now,
                        deadline: now + f64::from(timeout_s),
                    };
                    return None;
                }
                Err(error) => return self.finish(ctx, Err(error)),
            },
            UiRequest::Screenshot { region } => {
                if !self.screenshots {
                    return self.finish(
                        ctx,
                        Err(UiError::Unavailable(
                            "screenshots need the Forge window; use forge_ui_snapshot".into(),
                        )),
                    );
                }
                let region = match region {
                    Some(target) => match self.refs.resolve(&tree, &target) {
                        Ok(node) => tree.bounds(node),
                        Err(error) => return self.finish(ctx, Err(error)),
                    },
                    None => None,
                };
                let slot: ShotSlot = Arc::new(Mutex::new(None));
                let sink = Arc::clone(&slot);
                let waker = ctx.clone();
                let callback = egui::ScreenshotCallback::new(move |image| {
                    if let Ok(mut held) = sink.lock() {
                        *held = Some(image);
                    }
                    waker.request_repaint();
                });
                if let Some(viewport) = out.viewport_output.get_mut(&ViewportId::ROOT) {
                    viewport
                        .commands
                        .push(ViewportCommand::Screenshot(callback));
                }
                job.phase = Phase::Shot {
                    region,
                    slot,
                    deadline: now + SHOT_MAX_S,
                };
                return None;
            }
            UiRequest::Click {
                target,
                double,
                secondary,
            } => act::aim(&tree, &mut self.refs, dctx, &target).map(|aim| {
                let batches = act::click_batches(aim.point, double, secondary);
                (Some(aim), batches)
            }),
            UiRequest::Type {
                target,
                text,
                submit,
            } => match target {
                Some(target) => act::aim(&tree, &mut self.refs, dctx, &target).map(|aim| {
                    let batches = act::type_batches(Some(&aim), &text, submit);
                    (Some(aim), batches)
                }),
                None => act::guard_focus(&tree, &mut self.refs)
                    .map(|()| (None, act::type_batches(None, &text, submit))),
            },
            UiRequest::Key { key, mods } => act::guard_focus(&tree, &mut self.refs)
                .and_then(|()| act::parse_key(&key))
                .map(|key| (None, act::key_batches(key, act::modifiers(&mods)))),
            UiRequest::Scroll { target, lines } => {
                act::region_point(&tree, &self.refs, target.as_ref()).and_then(|point| {
                    if dctx.web_views.iter().any(|(_, rect)| rect.contains(point)) {
                        let what = target.map_or_else(|| "window".to_owned(), |t| t.to_string());
                        Err(UiError::CoveredByWebView { what })
                    } else {
                        Ok((None, act::scroll_batches(point, lines)))
                    }
                })
            }
        };
        match planned {
            Ok((aim, batches)) => {
                job.aim = aim;
                job.batches = batches.into();
                job.before = Some(tree);
                job.phase = Phase::Input;
                None
            }
            Err(error) => self.finish(ctx, Err(error)),
        }
    }

    fn track_input(&mut self, ctx: &Context, tree: &Tree) {
        let Some(job) = self.job.as_mut() else {
            return;
        };
        let (clicked, drag_started) = ctx.interaction_snapshot(|snapshot| {
            (
                snapshot.clicked.map(|id| id.value()),
                snapshot.drag_started.map(|id| id.value()),
            )
        });
        if let Some(by) = drag_started
            && job.aim.as_ref().is_some_and(|aim| aim.node != by)
        {
            job.dragged_by.get_or_insert(by);
        }
        if job.check_hit {
            job.check_hit = false;
            if let Some(aim) = &job.aim {
                job.hit = Some(act::hit(tree, &mut self.refs, aim, clicked, job.dragged_by));
            }
        }
    }

    fn after_input(&mut self, now: f64) {
        if let Some(job) = self.job.as_mut()
            && job.batches.is_empty()
        {
            job.phase = Phase::Settle {
                since: now,
                last: None,
            };
        }
    }

    fn settle(
        &mut self,
        ctx: &Context,
        tree: Tree,
        dctx: &DriveContext,
        now: f64,
    ) -> Option<Answer> {
        let job = self.job.as_mut()?;
        let Phase::Settle { since, last } = &mut job.phase else {
            return None;
        };
        let lines = render(&tree, dctx);
        let elapsed = now - *since;
        let same = last.as_ref() == Some(&lines);
        let settled = same && elapsed >= SETTLE_MIN_S;
        if !settled && elapsed < SETTLE_MAX_S {
            *last = Some(lines);
            return None;
        }
        let before = job
            .before
            .as_ref()
            .map(|before| render(before, dctx))
            .unwrap_or_default();
        let changes = diff(&before, &lines);
        let notices = job
            .before
            .as_ref()
            .map(|before| act::notices(before, &tree))
            .unwrap_or_default();
        let declared = job
            .aim
            .as_ref()
            .and_then(|aim| {
                tree.mark(aim.node)
                    .action
                    .or(mark_in(&job.before, aim.node))
            })
            .map(str::to_owned);
        let hit = job.hit.clone().unwrap_or(Hit::Target);
        let focus = tree
            .focus()
            .map(|node| act::name(&tree, &mut self.refs, node));
        let report = ActReport {
            hit,
            focus,
            changes: changes.changes,
            more_changes: changes.more,
            notices,
            declared,
            ran: Vec::new(),
            settled,
            settled_ms: millis(elapsed),
        };
        self.finish(ctx, Ok(UiReply::Acted(report)))
    }

    fn wait(&mut self, ctx: &Context, tree: &Tree, now: f64) -> Option<Answer> {
        let job = self.job.as_ref()?;
        let (UiRequest::WaitFor { condition, .. }, Phase::Wait { started, deadline }) =
            (&job.request, &job.phase)
        else {
            return None;
        };
        let (started, deadline) = (*started, *deadline);
        let condition = condition.clone();
        match act::evaluate(tree, &mut self.refs, &condition) {
            Ok((true, observed)) => self.finish(
                ctx,
                Ok(UiReply::Waited {
                    met: true,
                    observed,
                }),
            ),
            Ok((false, observed)) if now >= deadline => {
                let waited = millis(now - started);
                self.finish(
                    ctx,
                    Ok(UiReply::Waited {
                        met: false,
                        observed: format!("{observed} (waited {waited} ms)"),
                    }),
                )
            }
            Ok((false, _)) => None,
            Err(error) => self.finish(ctx, Err(error)),
        }
    }

    fn collect_shot(&mut self, ctx: &Context, now: f64) -> Option<Answer> {
        let job = self.job.as_ref()?;
        let Phase::Shot {
            region,
            slot,
            deadline,
        } = &job.phase
        else {
            return None;
        };
        let Some(image) = slot.lock().ok().and_then(|mut held| held.take()) else {
            if now >= *deadline {
                return self.finish(
                    ctx,
                    Err(UiError::Unavailable(format!(
                        "the window did not deliver a screenshot within {SHOT_MAX_S} s; \
                         use forge_ui_snapshot"
                    ))),
                );
            }
            return None;
        };
        let image = crop(&image, *region, ctx.pixels_per_point());
        let call = job.call;
        self.shot = Some(Shot { call, image });
        self.end(ctx);
        None
    }
}

fn mark_in(tree: &Option<Tree>, node: u64) -> Option<&'static str> {
    tree.as_ref().and_then(|tree| tree.mark(node).action)
}

fn millis(seconds: f64) -> u32 {
    (seconds.max(0.0) * 1000.0).round().min(f64::from(u32::MAX)) as u32
}

fn crop(image: &ColorImage, region: Option<Rect>, pixels_per_point: f32) -> ColorImage {
    let Some(region) = region else {
        return image.clone();
    };
    let [width, height] = image.resolution();
    let clamp = |value: f32, max: usize| ((value * pixels_per_point).max(0.0) as usize).min(max);
    let (x0, x1) = (clamp(region.min.x, width), clamp(region.max.x, width));
    let (y0, y1) = (clamp(region.min.y, height), clamp(region.max.y, height));
    if x1 <= x0 || y1 <= y0 {
        return image.clone();
    }
    image.region_by_pixels([x0, y0], [x1 - x0, y1 - y0])
}

pub fn is_window_command(command: &ViewportCommand) -> bool {
    matches!(
        command,
        ViewportCommand::StartDrag
            | ViewportCommand::BeginResize(_)
            | ViewportCommand::Close
            | ViewportCommand::Minimized(_)
            | ViewportCommand::Maximized(_)
            | ViewportCommand::Fullscreen(_)
    )
}
