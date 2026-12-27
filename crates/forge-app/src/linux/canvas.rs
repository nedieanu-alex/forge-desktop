//! The artifacts canvas on Linux: the same host page and messages as on the other systems, in a
//! view of the helper process.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use forge_ui::artifacts::host::script_for;

use super::client::{self, locked};
use super::wire::{Ask, Call, Kind, Open, Place};
use crate::canvas_view::{
    Frame, Output, Poller, SharedRoot, accept_ipc, canvas_profile, canvas_root, origin,
};
use crate::webviews::{PhysicalBounds, physical_bounds};
use forge_browser::bridge::World;

const VIEW: &str = "canvas";

struct Live {
    project: PathBuf,
    bounds: PhysicalBounds,
    visible: bool,
}

#[derive(Default)]
pub struct CanvasHost {
    live: Option<Live>,
    root: SharedRoot,
    poller: Option<Poller>,
    current: Option<(PathBuf, String)>,
    problem: Option<String>,
}

fn send(ask: &Ask) {
    if let Some(link) = client::link()
        && let Err(error) = link.send(ask)
    {
        tracing::debug!(target: "forge::canvas", %error, "canvas command not delivered");
    }
}

fn place(bounds: PhysicalBounds, pixels_per_point: f32, shown: bool) -> Place {
    Place {
        x: bounds.x,
        y: bounds.y,
        width: bounds.width,
        height: bounds.height,
        zoom: f64::from(pixels_per_point),
        shown,
    }
}

impl CanvasHost {
    pub fn problem(&self) -> Option<String> {
        self.problem.clone()
    }

    fn create(
        &mut self,
        frame: &Frame<'_>,
        project: &Path,
        bounds: PhysicalBounds,
    ) -> Result<(), String> {
        client::set_repaint(frame.ctx);
        let profile = canvas_profile(project)?;
        let parent = client::parent_window(frame.window)?;
        let link = client::start()?;
        link.send(&Ask::Root {
            path: locked(&self.root).clone(),
        })?;
        link.send(&Ask::Open(Open {
            view: VIEW.to_owned(),
            parent,
            kind: Kind::Canvas,
            profile,
            url: format!("{}/", origin()),
            private: false,
            place: place(bounds, frame.ctx.pixels_per_point(), true),
        }))?;
        self.live = Some(Live {
            project: project.to_path_buf(),
            bounds,
            visible: true,
        });
        Ok(())
    }

    fn drop_view(&mut self) {
        if self.live.take().is_some() {
            send(&Ask::Close {
                view: VIEW.to_owned(),
            });
        }
    }

    fn follow_target(&mut self, frame: &Frame<'_>) {
        let key = frame
            .target
            .as_ref()
            .map(|(project, canvas)| (project.clone(), canvas.to_string()));
        if key == self.current {
            return;
        }
        self.current = key;
        let root = frame
            .target
            .as_ref()
            .and_then(|(project, canvas)| canvas_root(project, canvas).ok());
        locked(&self.root).clone_from(&root);
        send(&Ask::Root { path: root });
        if self.poller.is_none() && frame.target.is_some() {
            let root: SharedRoot = Arc::clone(&self.root);
            self.poller = Some(Poller::start(root, frame.ctx.clone()));
        }
        let (Some(live), Some((project, _))) = (&self.live, &frame.target) else {
            return;
        };
        if &live.project != project {
            self.drop_view();
            return;
        }
        send(&Ask::Call {
            id: 0,
            view: VIEW.to_owned(),
            call: Call::Load {
                url: format!("{}/", origin()),
            },
        });
    }

    pub fn sync(&mut self, frame: Frame<'_>) -> Output {
        self.follow_target(&frame);
        if client::link().is_none() {
            self.live = None;
        }
        let ppp = frame.ctx.pixels_per_point();
        let bounds = frame.rect.and_then(|rect| physical_bounds(rect, ppp));
        let show = frame.target.is_some() && frame.rect.is_some() && !frame.covered;
        if self.live.is_none()
            && show
            && self.problem.is_none()
            && let (Some((project, _)), Some(bounds)) = (&frame.target, bounds)
            && let Err(error) = self.create(&frame, project, bounds)
        {
            tracing::warn!(target: "forge::canvas", %error, "canvas web view not created");
            self.problem = Some(error);
        }
        if let Some(live) = &mut self.live {
            let wanted = bounds.filter(|_| show);
            let visible = wanted.is_some();
            let bounds = wanted.unwrap_or(live.bounds);
            if visible != live.visible || bounds != live.bounds {
                if !visible {
                    send(&Ask::FocusParent {
                        view: VIEW.to_owned(),
                    });
                }
                send(&Ask::Place {
                    view: VIEW.to_owned(),
                    place: place(bounds, ppp, visible),
                });
                (live.visible, live.bounds) = (visible, bounds);
            }
            if let (Some(press), Some(rect)) = (frame.press, frame.rect)
                && !rect.contains(press)
            {
                send(&Ask::FocusParent {
                    view: VIEW.to_owned(),
                });
            }
            for cmd in &frame.cmds {
                if let Some(script) = script_for(cmd) {
                    send(&Ask::Call {
                        id: 0,
                        view: VIEW.to_owned(),
                        call: Call::Eval {
                            world: World::Page,
                            script,
                        },
                    });
                }
            }
        }
        Output {
            msgs: client::take_canvas_messages()
                .iter()
                .filter_map(|raw| accept_ipc(raw))
                .collect(),
            changed: self.poller.as_ref().map(Poller::drain).unwrap_or_default(),
        }
    }
}
