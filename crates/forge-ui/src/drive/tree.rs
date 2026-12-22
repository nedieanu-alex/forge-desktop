use std::collections::HashMap;

use egui::accesskit::{Node, Role, TreeUpdate};
use egui::{Context, FullOutput, Rect, pos2};

use super::mark::{Mark, marks};

#[derive(Debug, Clone)]
pub struct Tree {
    nodes: HashMap<u64, Node>,
    parents: HashMap<u64, u64>,
    root: u64,
    focus: u64,
    marks: HashMap<u64, Mark>,
    screen: Rect,
}

impl Tree {
    pub fn capture(ctx: &Context, output: &FullOutput) -> Option<Tree> {
        let update = output.platform_output.accesskit_update.as_ref()?;
        Some(Tree::from_update(update, marks(ctx), ctx.content_rect()))
    }

    pub fn from_update(update: &TreeUpdate, marks: HashMap<u64, Mark>, screen: Rect) -> Tree {
        let nodes: HashMap<u64, Node> = update
            .nodes
            .iter()
            .map(|(id, node)| (id.0, node.clone()))
            .collect();
        let parents = nodes
            .iter()
            .flat_map(|(&parent, node)| node.children().iter().map(move |child| (child.0, parent)))
            .collect();
        let root = update
            .tree
            .as_ref()
            .map_or_else(|| egui::accesskit_root_id().value(), |info| info.root.0);
        Tree {
            nodes,
            parents,
            root,
            focus: update.focus.0,
            marks,
            screen,
        }
    }

    pub fn root(&self) -> u64 {
        self.root
    }

    pub fn focus(&self) -> Option<u64> {
        (self.focus != self.root).then_some(self.focus)
    }

    pub fn screen(&self) -> Rect {
        self.screen
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn node(&self, id: u64) -> Option<&Node> {
        self.nodes.get(&id)
    }

    pub fn parent(&self, id: u64) -> Option<u64> {
        self.parents.get(&id).copied()
    }

    pub fn children(&self, id: u64) -> impl Iterator<Item = u64> + '_ {
        self.nodes
            .get(&id)
            .into_iter()
            .flat_map(|node| node.children().iter().map(|child| child.0))
    }

    pub fn mark(&self, id: u64) -> Mark {
        self.marks.get(&id).copied().unwrap_or_default()
    }

    pub fn author_id(&self, id: u64) -> Option<&str> {
        self.nodes.get(&id).and_then(Node::author_id)
    }

    pub fn find_author(&self, author: &str) -> Option<u64> {
        self.nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some(author))
            .map(|(&id, _)| id)
    }

    pub fn author_ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.nodes.values().filter_map(Node::author_id).collect();
        ids.sort_unstable();
        ids
    }

    pub fn bounds(&self, id: u64) -> Option<Rect> {
        let rect = self.nodes.get(&id)?.bounds()?;
        Some(Rect::from_min_max(
            pos2(rect.x0 as f32, rect.y0 as f32),
            pos2(rect.x1 as f32, rect.y1 as f32),
        ))
    }

    pub fn label(&self, id: u64) -> String {
        let Some(node) = self.nodes.get(&id) else {
            return String::new();
        };
        if let Some(label) = node.label() {
            return label.to_owned();
        }
        if matches!(node.role(), Role::Label | Role::TextRun)
            && let Some(value) = node.value()
        {
            return value.to_owned();
        }
        let joined: Vec<&str> = node
            .labelled_by()
            .iter()
            .filter_map(|by| self.nodes.get(&by.0))
            .filter_map(|by| by.label().or_else(|| by.value()))
            .collect();
        if !joined.is_empty() {
            return joined.join(" ");
        }
        node.placeholder().unwrap_or_default().to_owned()
    }
}
