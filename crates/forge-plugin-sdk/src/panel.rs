use forge_plugin_api::{ActionButton, Block, ListItem, Metric, PanelView, StatusLevel};

#[derive(Debug, Clone, Default)]
pub struct Panel {
    view: PanelView,
}

impl Panel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn titled(title: impl Into<String>) -> Self {
        Self {
            view: PanelView {
                title: Some(title.into()),
                blocks: Vec::new(),
            },
        }
    }

    pub fn metrics<L, V>(mut self, items: impl IntoIterator<Item = (L, Option<V>)>) -> Self
    where
        L: Into<String>,
        V: Into<String>,
    {
        let items = items
            .into_iter()
            .map(|(label, value)| Metric {
                label: label.into(),
                value: value.map(Into::into),
            })
            .collect();
        self.view.blocks.push(Block::Metrics { items });
        self
    }

    pub fn table<C, R>(
        mut self,
        columns: impl IntoIterator<Item = C>,
        rows: impl IntoIterator<Item = R>,
    ) -> Self
    where
        C: Into<String>,
        R: IntoIterator,
        R::Item: Into<String>,
    {
        self.view.blocks.push(Block::Table {
            columns: columns.into_iter().map(Into::into).collect(),
            rows: rows
                .into_iter()
                .map(|row| row.into_iter().map(Into::into).collect())
                .collect(),
        });
        self
    }

    pub fn list(mut self, items: impl IntoIterator<Item = ListItem>) -> Self {
        self.view.blocks.push(Block::List {
            items: items.into_iter().collect(),
        });
        self
    }

    pub fn actions(mut self, actions: impl IntoIterator<Item = ActionButton>) -> Self {
        self.view.blocks.push(Block::Actions {
            actions: actions.into_iter().collect(),
        });
        self
    }

    pub fn status(mut self, level: StatusLevel, text: impl Into<String>) -> Self {
        self.view.blocks.push(Block::Status {
            level,
            text: text.into(),
        });
        self
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.view.blocks.push(Block::Text { text: text.into() });
        self
    }

    pub fn build(self) -> PanelView {
        self.view
    }
}

pub fn list_item(
    id: impl Into<String>,
    text: impl Into<String>,
    detail: Option<String>,
) -> ListItem {
    ListItem {
        id: Some(id.into()),
        text: text.into(),
        detail,
    }
}

pub fn button(
    action: impl Into<String>,
    label: impl Into<String>,
    item: Option<String>,
) -> ActionButton {
    ActionButton {
        action: action.into(),
        label: label.into(),
        item,
    }
}
