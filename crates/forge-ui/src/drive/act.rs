use egui::accesskit::{Role, Toggled};
use egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, TouchPhase, vec2,
};
use forge_core::ui_drive::{Hit, UiCondition, UiError, UiMods, UiTarget};

use super::mark::DriveContext;
use super::refs::Refs;
use super::snapshot::clean;
use super::tree::Tree;

#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub events: Vec<Event>,
    pub check_hit: bool,
}

impl Batch {
    fn plain(events: Vec<Event>) -> Self {
        Batch {
            events,
            check_hit: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Aim {
    pub node: u64,
    pub point: Pos2,
    pub name: String,
    pub text_input: bool,
}

pub fn walk(tree: &Tree) -> Vec<u64> {
    let mut out = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(id) = stack.pop() {
        if tree.node(id).is_none_or(|node| node.is_hidden()) {
            continue;
        }
        out.push(id);
        let children: Vec<u64> = tree.children(id).collect();
        stack.extend(children.into_iter().rev());
    }
    out
}

pub fn name(tree: &Tree, refs: &mut Refs, node: u64) -> String {
    let tag = match tree.author_id(node) {
        Some(author) => author.to_owned(),
        None => refs.ref_for(node).unwrap_or_else(|| refs.mint(tree, node)),
    };
    let label = clean(&tree.label(node));
    if label.is_empty() {
        format!("[{tag}]")
    } else {
        format!("[{tag}] \"{label}\"")
    }
}

fn protected_by(tree: &Tree, node: u64) -> Option<u64> {
    let mut at = Some(node);
    while let Some(id) = at {
        if tree.mark(id).protected {
            return Some(id);
        }
        at = tree.parent(id);
    }
    None
}

pub fn aim(
    tree: &Tree,
    refs: &mut Refs,
    dctx: &DriveContext,
    target: &UiTarget,
) -> Result<Aim, UiError> {
    let node = refs.resolve(tree, target)?;
    let what = target.to_string();
    if protected_by(tree, node).is_some() {
        return Err(UiError::Protected { what });
    }
    let Some(info) = tree.node(node) else {
        return Err(UiError::StaleRef { reference: what });
    };
    if info.is_disabled() {
        return Err(UiError::Disabled {
            what,
            reason: info.description().map(str::to_owned),
        });
    }
    let bounds = tree
        .bounds(node)
        .filter(|rect| rect.is_positive() && tree.screen().intersects(*rect))
        .ok_or_else(|| {
            UiError::Unavailable(format!(
                "`{what}` is not on screen; scroll it into view or take a snapshot"
            ))
        })?;
    let point = bounds.intersect(tree.screen()).center();
    if walk(tree)
        .into_iter()
        .filter(|&id| tree.mark(id).protected)
        .filter_map(|id| tree.bounds(id))
        .any(|rect| rect.contains(point))
    {
        return Err(UiError::Protected { what });
    }
    if dctx.web_views.iter().any(|(_, rect)| rect.contains(point)) {
        return Err(UiError::CoveredByWebView { what });
    }
    Ok(Aim {
        node,
        point,
        name: name(tree, refs, node),
        text_input: matches!(
            info.role(),
            Role::TextInput | Role::MultilineTextInput | Role::SearchInput
        ),
    })
}

pub fn guard_focus(tree: &Tree, refs: &mut Refs) -> Result<(), UiError> {
    match tree.focus().and_then(|focus| protected_by(tree, focus)) {
        Some(node) => Err(UiError::Protected {
            what: name(tree, refs, node),
        }),
        None => Ok(()),
    }
}

pub fn parse_key(key: &str) -> Result<Key, UiError> {
    Key::from_name(key.trim()).ok_or_else(|| {
        UiError::Bad(format!(
            "unknown key `{key}`; use names like Enter, Escape, Tab, ArrowDown, A or F5"
        ))
    })
}

pub fn modifiers(mods: &UiMods) -> Modifiers {
    let mac = cfg!(target_os = "macos");
    Modifiers {
        alt: mods.alt,
        ctrl: mods.ctrl,
        shift: mods.shift,
        mac_cmd: mac && mods.command,
        command: mods.command || (!mac && mods.ctrl),
    }
}

fn key_event(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    }
}

pub fn key_batches(key: Key, modifiers: Modifiers) -> Vec<Batch> {
    vec![
        Batch::plain(vec![key_event(key, true, modifiers)]),
        Batch::plain(vec![key_event(key, false, modifiers)]),
    ]
}

pub fn click_batches(point: Pos2, double: bool, secondary: bool) -> Vec<Batch> {
    let button = if secondary {
        PointerButton::Secondary
    } else {
        PointerButton::Primary
    };
    let press = |pressed| Event::PointerButton {
        pos: point,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let mut batches = vec![Batch::plain(vec![Event::PointerMoved(point)])];
    let clicks = if double { 2 } else { 1 };
    for _ in 0..clicks {
        batches.push(Batch::plain(vec![press(true)]));
        batches.push(Batch::plain(vec![press(false)]));
    }
    if let Some(last) = batches.last_mut() {
        last.check_hit = true;
    }
    batches
}

pub fn type_batches(aim: Option<&Aim>, text: &str, submit: bool) -> Vec<Batch> {
    let mut batches = Vec::new();
    if let Some(aim) = aim {
        batches.extend(click_batches(aim.point, false, false));
        if aim.text_input {
            batches.extend(key_batches(Key::End, Modifiers::CTRL));
        }
    }
    batches.push(Batch::plain(vec![Event::Text(text.to_owned())]));
    if submit {
        batches.extend(key_batches(Key::Enter, Modifiers::NONE));
    }
    batches
}

pub fn scroll_batches(point: Pos2, lines: i16) -> Vec<Batch> {
    vec![
        Batch::plain(vec![Event::PointerMoved(point)]),
        Batch::plain(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, -f32::from(lines)),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        }]),
    ]
}

pub fn is_real_input(event: &Event) -> bool {
    matches!(
        event,
        Event::PointerButton { .. }
            | Event::Key { pressed: true, .. }
            | Event::Text(_)
            | Event::Paste(_)
            | Event::Copy
            | Event::Cut
            | Event::MouseWheel { .. }
            | Event::Zoom(_)
            | Event::Touch { .. }
    )
}

pub fn is_pointer_motion(event: &Event) -> bool {
    matches!(event, Event::PointerMoved(_) | Event::PointerGone)
}

fn within(tree: &Tree, node: u64, ancestor: u64) -> bool {
    let mut at = Some(node);
    while let Some(id) = at {
        if id == ancestor {
            return true;
        }
        at = tree.parent(id);
    }
    false
}

pub fn hit(
    tree: &Tree,
    refs: &mut Refs,
    aim: &Aim,
    clicked: Option<u64>,
    dragged_by: Option<u64>,
) -> Hit {
    let describe = |refs: &mut Refs, id: u64| {
        if tree.node(id).is_some() {
            name(tree, refs, id)
        } else {
            "an unnamed widget".to_owned()
        }
    };
    if let Some(by) = dragged_by.filter(|&by| !within(tree, by, aim.node)) {
        return Hit::Dragged {
            wanted: aim.name.clone(),
            by: describe(refs, by),
        };
    }
    match clicked {
        Some(id) if within(tree, id, aim.node) => Hit::Target,
        Some(id) => Hit::Other {
            wanted: aim.name.clone(),
            got: describe(refs, id),
        },
        None => Hit::Nothing {
            wanted: aim.name.clone(),
        },
    }
}

pub fn notices(before: &Tree, after: &Tree) -> Vec<String> {
    let is_notice = |tree: &Tree, id: u64| {
        tree.node(id).is_some_and(|node| {
            matches!(node.role(), Role::Alert | Role::Status)
                || node.author_id().is_some_and(|a| a.starts_with("notice."))
        })
    };
    walk(after)
        .into_iter()
        .filter(|&id| is_notice(after, id) && !is_notice(before, id))
        .map(|id| match after.author_id(id) {
            Some(author) => format!("[{author}] \"{}\"", clean(&after.label(id))),
            None => clean(&after.label(id)),
        })
        .collect()
}

enum Lookup {
    Found(u64),
    Missing(String),
}

fn lookup(tree: &Tree, refs: &Refs, target: &UiTarget) -> Result<Lookup, UiError> {
    match refs.resolve(tree, target) {
        Ok(node) => Ok(Lookup::Found(node)),
        Err(UiError::NotFound { target, .. }) => Ok(Lookup::Missing(target)),
        Err(error) => Err(error),
    }
}

pub fn evaluate(
    tree: &Tree,
    refs: &mut Refs,
    condition: &UiCondition,
) -> Result<(bool, String), UiError> {
    let target = match condition {
        UiCondition::TextVisible(text) => {
            let seen = walk(tree)
                .into_iter()
                .any(|id| tree.label(id).contains(text.as_str()));
            let observed = if seen {
                format!("text `{text}` is visible")
            } else {
                format!("no visible text contains `{text}`")
            };
            return Ok((seen, observed));
        }
        UiCondition::Gone(UiTarget::Ref(reference)) => {
            return match refs.resolve(tree, &UiTarget::Ref(reference.clone())) {
                Ok(node) => Ok((false, format!("{} still exists", name(tree, refs, node)))),
                Err(_) => Ok((true, format!("{reference} is gone"))),
            };
        }
        UiCondition::Exists(target)
        | UiCondition::Gone(target)
        | UiCondition::Enabled(target)
        | UiCondition::Disabled(target)
        | UiCondition::Focused(target)
        | UiCondition::Selected(target) => target,
    };
    let node = match lookup(tree, refs, target)? {
        Lookup::Found(node) => node,
        Lookup::Missing(what) => {
            let gone = matches!(condition, UiCondition::Gone(_));
            return Ok((gone, format!("{what} is not on screen")));
        }
    };
    let shown = name(tree, refs, node);
    let Some(info) = tree.node(node) else {
        return Ok((false, format!("{shown} is not on screen")));
    };
    let observed =
        |on: bool, yes: &str, no: &str| (on, format!("{shown} {}", if on { yes } else { no }));
    Ok(match condition {
        UiCondition::Exists(_) => (true, format!("{shown} exists")),
        UiCondition::Gone(_) => (false, format!("{shown} still exists")),
        UiCondition::Enabled(_) | UiCondition::Disabled(_) => {
            let enabled = !info.is_disabled();
            let state = if enabled {
                "is enabled".to_owned()
            } else {
                match info.description() {
                    Some(reason) => format!("is disabled: {reason}"),
                    None => "is disabled".to_owned(),
                }
            };
            let met = enabled == matches!(condition, UiCondition::Enabled(_));
            (met, format!("{shown} {state}"))
        }
        UiCondition::Focused(_) => {
            let focused = tree.focus().is_some_and(|focus| within(tree, focus, node));
            observed(focused, "is focused", "is not focused")
        }
        UiCondition::Selected(_) => {
            let selected =
                info.is_selected() == Some(true) || info.toggled() == Some(Toggled::True);
            observed(selected, "is selected", "is not selected")
        }
        UiCondition::TextVisible(_) => (false, String::new()),
    })
}

pub fn region_point(tree: &Tree, refs: &Refs, target: Option<&UiTarget>) -> Result<Pos2, UiError> {
    let screen = tree.screen();
    let Some(target) = target else {
        return Ok(screen.center());
    };
    let node = refs.resolve(tree, target)?;
    Ok(tree
        .bounds(node)
        .map(|rect| rect.intersect(screen))
        .filter(|rect| rect.is_positive())
        .map_or(screen.center(), |rect| rect.center()))
}
