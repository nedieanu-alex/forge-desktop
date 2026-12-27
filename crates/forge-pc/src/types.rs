use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PcAppId {
    pub pid: u32,
    pub started: u64,
    pub exe: PathBuf,
    /// The program or script the refusals were judged on, where one process can turn into
    /// another; empty on Windows.
    pub judged: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevation {
    Normal,
    Elevated,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcApp {
    pub id: PcAppId,
    pub name: String,
    pub original: Option<String>,
    pub windows: u32,
    pub elevation: Elevation,
    pub console: bool,
    pub opens_links: bool,
    /// The folder of a program the user can write to, so its name proves little.
    pub loose: Option<PathBuf>,
    /// Why the driver itself will not have this program worked in.
    pub refused: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PcRef(pub u32);

impl fmt::Display for PcRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "e{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Window,
    Dialog,
    Button,
    SplitButton,
    CheckBox,
    RadioButton,
    Tab,
    Menu,
    MenuItem,
    List,
    ListItem,
    Tree,
    TreeItem,
    Table,
    Row,
    Header,
    Edit,
    Document,
    ComboBox,
    Number,
    Slider,
    Progress,
    Link,
    Text,
    Image,
    Group,
    Other,
}

impl Role {
    pub fn word(self) -> &'static str {
        match self {
            Role::Window => "window",
            Role::Dialog => "dialog",
            Role::Button => "button",
            Role::SplitButton => "split button",
            Role::CheckBox => "checkbox",
            Role::RadioButton => "radio button",
            Role::Tab => "tab",
            Role::Menu => "menu",
            Role::MenuItem => "menu item",
            Role::List => "list",
            Role::ListItem => "list item",
            Role::Tree => "tree",
            Role::TreeItem => "tree item",
            Role::Table => "table",
            Role::Row => "row",
            Role::Header => "header",
            Role::Edit => "edit field",
            Role::Document => "document",
            Role::ComboBox => "combo box",
            Role::Number => "number field",
            Role::Slider => "slider",
            Role::Progress => "progress bar",
            Role::Link => "link",
            Role::Text => "text",
            Role::Image => "image",
            Role::Group => "group",
            Role::Other => "control",
        }
    }

    pub fn holds_text(self) -> bool {
        matches!(
            self,
            Role::Edit | Role::Document | Role::ComboBox | Role::Number
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Can {
    pub press: bool,
    pub set_text: bool,
    pub toggle: bool,
    pub select: bool,
    pub expand: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcControl {
    pub at: PcRef,
    pub depth: u8,
    pub role: Role,
    pub name: String,
    pub id: String,
    pub class: String,
    pub help: String,
    pub enabled: bool,
    pub password: bool,
    pub value_chars: Option<usize>,
    pub many_lines: bool,
    pub on: Option<bool>,
    pub can: Can,
}

impl PcControl {
    pub fn is_still(&self, seen: &PcControl) -> bool {
        self.role == seen.role
            && self.name == seen.name
            && self.id == seen.id
            && self.class == seen.class
            && self.help == seen.help
            && self.password == seen.password
            && self.many_lines == seen.many_lines
            && self.can == seen.can
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PcPlace {
    pub asks_password: bool,
    pub picks_file: bool,
    pub dialog_text: Vec<String>,
    pub silent_dialog: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcLook {
    pub control: PcControl,
    pub place: PcPlace,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PcTree {
    pub rows: Vec<PcControl>,
    pub more: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub enum PcStep {
    Press {
        at: PcRef,
    },
    SetText {
        at: PcRef,
        text: String,
        replace: bool,
    },
    Toggle {
        at: PcRef,
    },
    Select {
        at: PcRef,
    },
    Expand {
        at: PcRef,
        open: bool,
    },
}

impl PcStep {
    pub fn at(&self) -> PcRef {
        match self {
            PcStep::Press { at }
            | PcStep::SetText { at, .. }
            | PcStep::Toggle { at }
            | PcStep::Select { at }
            | PcStep::Expand { at, .. } => *at,
        }
    }

    pub fn word(&self) -> &'static str {
        match self {
            PcStep::Press { .. } => "press",
            PcStep::SetText { .. } => "set_text",
            PcStep::Toggle { .. } => "toggle",
            PcStep::Select { .. } => "select",
            PcStep::Expand { open: true, .. } => "open",
            PcStep::Expand { open: false, .. } => "close",
        }
    }

    pub fn still_fits(&self, seen: &PcControl, now: &PcControl) -> bool {
        now.is_still(seen)
            && match self {
                PcStep::SetText { .. } => now.value_chars == seen.value_chars,
                PcStep::Toggle { .. } => now.on == seen.on,
                PcStep::Press { .. } | PcStep::Select { .. } | PcStep::Expand { .. } => true,
            }
    }
}

impl fmt::Debug for PcStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.word(), self.at())?;
        if let PcStep::SetText { text, .. } = self {
            write!(f, " ({} characters)", text.chars().count())?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PcError {
    #[error("PC control is not available: {why}")]
    Unavailable { why: String },
    #[error("the app closed")]
    Gone,
    #[error("the app did not answer in time")]
    Hung,
    #[error("the app did not say whether the step ran; it may have run")]
    MayHaveRun,
    #[error("{0} is not a control from the last read, or it changed since")]
    Stale(PcRef),
    #[error("the control does not take this step")]
    NotPossible,
    #[error("{who} refused it ({0})", who = if cfg!(windows) { "Windows" } else { "the app" })]
    Failed(String),
}

pub trait PcDriver: Send + Sync + fmt::Debug {
    fn apps(&self) -> Result<Vec<PcApp>, PcError>;
    fn app(&self, app: &PcAppId) -> Result<PcApp, PcError>;
    fn read(&self, app: &PcAppId, find: Option<&str>) -> Result<PcTree, PcError>;
    fn look(&self, app: &PcAppId, at: PcRef) -> Result<PcLook, PcError>;
    fn act(&self, app: &PcAppId, step: &PcStep, seen: &PcControl) -> Result<(), PcError>;
    fn person_is_in(&self, app: &PcAppId) -> Result<bool, PcError>;
    fn language(&self) -> Option<String>;
    fn drop_refs(&self);
    fn rest(&self);
}
