use egui::accessibility::is_input;
use egui::accesskit::{Action, Node, Role, Toggled};
use forge_core::ui_drive::{UiError, UiRegion, UiTarget};

use super::mark::{DriveContext, VIEW_ONLY_CLASS};
use super::refs::Refs;
use super::tree::Tree;

pub const DEFAULT_DEPTH: u8 = 12;
pub const DEFAULT_MAX_BYTES: usize = 6_000;
pub const MAX_LABEL_CHARS: usize = 60;
const MORE_LINE_RESERVE: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotArgs {
    pub root: Option<UiTarget>,
    pub depth: u8,
    pub interactive_only: bool,
    pub max_bytes: usize,
}

impl Default for SnapshotArgs {
    fn default() -> Self {
        SnapshotArgs {
            root: None,
            depth: DEFAULT_DEPTH,
            interactive_only: false,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

impl SnapshotArgs {
    pub fn from_request(root: Option<UiTarget>, depth: Option<u8>, interactive_only: bool) -> Self {
        SnapshotArgs {
            root,
            depth: depth.unwrap_or(DEFAULT_DEPTH),
            interactive_only,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

enum Tag {
    None,
    Author(String),
    Ref(u64),
}

struct Item {
    level: usize,
    body: String,
    tag: Tag,
    view_only: bool,
    repeat: usize,
}

impl Item {
    fn shown_body(&self) -> String {
        if self.repeat > 1 {
            format!("{} ×{}", self.body, self.repeat)
        } else {
            self.body.clone()
        }
    }

    fn repeats(&self, other: &Item) -> bool {
        self.view_only && other.view_only && self.level == other.level && self.body == other.body
    }
}

pub fn snapshot(
    tree: &Tree,
    dctx: &DriveContext,
    refs: &mut Refs,
    args: &SnapshotArgs,
) -> Result<(String, u64), UiError> {
    let start = match &args.root {
        Some(target) => Some(refs.resolve(tree, target)?),
        None => None,
    };
    let mut items = Vec::new();
    let walker = Walker {
        tree,
        depth: usize::from(args.depth.max(1)),
        interactive_only: args.interactive_only,
    };
    match start {
        Some(node) => walker.visit(node, 1, &mut items),
        None => {
            for child in tree.children(tree.root()) {
                walker.visit(child, 1, &mut items);
            }
        }
    }
    if matches!(args.root, None | Some(UiTarget::Region(UiRegion::Browser))) {
        items.extend(dctx.web_views.iter().map(|(label, _)| Item {
            level: 1,
            body: format!("web view: {label} → use {}", web_view_tool(label)),
            tag: Tag::None,
            view_only: false,
            repeat: 1,
        }));
    }

    let generation = refs.begin();
    let screen = tree.screen();
    let mut text = format!(
        "window \"{}\" {:.0}×{:.0} · gen {generation}\n",
        clean(&dctx.title),
        screen.width(),
        screen.height()
    );
    for (shown, item) in items.iter().enumerate() {
        let tag = match &item.tag {
            Tag::None => String::new(),
            Tag::Author(id) => format!(" [{id}]"),
            Tag::Ref(_) => " [n00000000]".to_owned(),
        };
        let line_len = item.level * 2 + item.shown_body().len() + tag.len() + 1;
        let reserve = if shown + 1 < items.len() {
            MORE_LINE_RESERVE
        } else {
            0
        };
        if text.len() + line_len + reserve > args.max_bytes {
            let more = items.len() - shown;
            text.push_str(&format!(
                "… {more} more nodes; narrow with root=<region|id> or depth\n"
            ));
            break;
        }
        let tag = match &item.tag {
            Tag::Ref(node) => format!(" [{}]", refs.mint(tree, *node)),
            Tag::None | Tag::Author(_) => tag,
        };
        text.push_str(&"  ".repeat(item.level));
        text.push_str(&item.shown_body());
        text.push_str(&tag);
        text.push('\n');
    }
    Ok((text, generation))
}

struct Walker<'t> {
    tree: &'t Tree,
    depth: usize,
    interactive_only: bool,
}

impl Walker<'_> {
    fn visit(&self, id: u64, level: usize, items: &mut Vec<Item>) {
        if level > self.depth {
            return;
        }
        let Some(node) = self.tree.node(id) else {
            return;
        };
        if node.is_hidden() || node.role() == Role::TextRun {
            return;
        }
        let next = match self.line(id, node) {
            Some(item) => {
                items.push(Item { level, ..item });
                if node.role() == Role::Label {
                    return;
                }
                level + 1
            }
            None => level,
        };
        let own_text_hidden = next > level && is_interactive(node);
        let mut previous: Option<usize> = None;
        for child in self.tree.children(id) {
            if own_text_hidden && self.is_text(child) {
                continue;
            }
            let before = items.len();
            self.visit(child, next, items);
            if items.len() == before + 1
                && let Some(prev) = previous.filter(|&prev| prev + 1 == before)
                && items[before].repeats(&items[prev])
            {
                items.pop();
                items[prev].repeat += 1;
                items[prev].tag = Tag::None;
                continue;
            }
            previous = (items.len() > before).then(|| items.len() - 1);
        }
    }

    fn is_text(&self, id: u64) -> bool {
        self.tree
            .node(id)
            .is_some_and(|node| matches!(node.role(), Role::Label | Role::TextRun))
    }

    fn line(&self, id: u64, node: &Node) -> Option<Item> {
        let author = node.author_id();
        if let Some(region) = author.and_then(UiRegion::parse) {
            let mut body = region.as_str().to_owned();
            push_list(&mut body, node);
            return Some(item(body, Tag::None));
        }
        let view_only = node.class_name() == Some(VIEW_ONLY_CLASS);
        let interactive = view_only || is_interactive(node);
        if is_folded(node.role()) && author.is_none() && !view_only {
            if node.row_count().is_some() {
                let mut body = "list".to_owned();
                push_list(&mut body, node);
                return Some(item(body, Tag::None));
            }
            return None;
        }
        let text_only = matches!(node.role(), Role::Label | Role::TextRun);
        if self.interactive_only && !interactive && author.is_none() {
            return None;
        }
        let role = if view_only {
            "view"
        } else {
            role_name(node.role())
        };
        let mut body = role.to_owned();
        let label = self.tree.label(id);
        if !label.is_empty() {
            body.push_str(&format!(" \"{}\"", clean(&label)));
        }
        if !text_only {
            if let Some(value) = node.value().filter(|v| !v.is_empty()) {
                body.push_str(&format!(" = \"{}\"", clean(value)));
            } else if let Some(value) = node.numeric_value() {
                body.push_str(&format!(" = {value}"));
            }
        }
        self.push_states(&mut body, id, node);
        let tag = match author {
            Some(author) => Tag::Author(author.to_owned()),
            None if interactive => Tag::Ref(id),
            None => Tag::None,
        };
        Some(Item {
            view_only,
            ..item(body, tag)
        })
    }

    fn push_states(&self, body: &mut String, id: u64, node: &Node) {
        if node.is_disabled() {
            match node.description() {
                Some(reason) => body.push_str(&format!(" disabled: \"{}\"", clean(reason))),
                None => body.push_str(" disabled"),
            }
        }
        if node.toggled() == Some(Toggled::True) {
            if matches!(node.role(), Role::CheckBox | Role::RadioButton) {
                body.push_str(" checked");
            } else {
                body.push_str(" selected");
            }
        }
        if node.is_selected() == Some(true) {
            body.push_str(" selected");
        }
        if self.tree.focus() == Some(id) {
            body.push_str(" focused");
        }
        if self.tree.mark(id).protected {
            body.push_str(" protected");
        }
    }
}

fn web_view_tool(label: &str) -> &'static str {
    if label.starts_with("artifacts.") {
        "artifact.tree"
    } else {
        "browser_snapshot"
    }
}

fn item(body: String, tag: Tag) -> Item {
    Item {
        level: 0,
        body,
        tag,
        view_only: false,
        repeat: 1,
    }
}

fn push_list(body: &mut String, node: &Node) {
    if node.row_count().is_some()
        && let Some(text) = node.description()
    {
        body.push_str(&format!(" ({text})"));
    }
}

fn is_interactive(node: &Node) -> bool {
    if matches!(node.role(), Role::Label | Role::TextRun) {
        return false;
    }
    is_input(node.role())
        || matches!(node.role(), Role::Row | Role::ListItem)
        || node.supports_action(Action::Click)
}

fn is_folded(role: Role) -> bool {
    matches!(
        role,
        Role::GenericContainer
            | Role::Pane
            | Role::Group
            | Role::Unknown
            | Role::ScrollView
            | Role::Window
    )
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Button | Role::DefaultButton => "button",
        Role::Tab => "tab",
        Role::Switch => "switch",
        Role::Row | Role::ListItem | Role::TreeItem => "row",
        Role::MenuItem | Role::MenuItemCheckBox | Role::MenuItemRadio => "menu_item",
        Role::TextInput
        | Role::MultilineTextInput
        | Role::SearchInput
        | Role::PasswordInput
        | Role::NumberInput
        | Role::EmailInput
        | Role::UrlInput => "text_input",
        Role::CheckBox => "checkbox",
        Role::RadioButton => "radio",
        Role::Link => "link",
        Role::Label | Role::TextRun => "text",
        Role::Slider => "slider",
        Role::SpinButton => "number",
        Role::ComboBox | Role::EditableComboBox => "combo",
        Role::Image => "image",
        Role::Dialog | Role::AlertDialog => "dialog",
        Role::Menu | Role::MenuBar => "menu",
        Role::Tooltip => "tooltip",
        Role::Alert => "alert",
        Role::Status => "status",
        Role::ProgressIndicator => "progress",
        Role::ColorWell => "color",
        Role::Splitter => "splitter",
        Role::ListBoxOption | Role::MenuListOption => "option",
        Role::DisclosureTriangle => "disclosure",
        _ => "node",
    }
}

pub(crate) fn clean(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| match c {
            '\n' | '\r' | '\t' => ' ',
            '"' => '\'',
            other => other,
        })
        .collect();
    if flat.chars().count() <= MAX_LABEL_CHARS {
        return flat;
    }
    let mut cut: String = flat.chars().take(MAX_LABEL_CHARS - 1).collect();
    cut.push('…');
    cut
}
