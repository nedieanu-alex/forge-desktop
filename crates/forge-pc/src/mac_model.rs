//! What the macOS driver decides, apart from the system calls in `mac.rs`, so that it is tested
//! on any computer against a made-up accessibility tree.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::rules::is_secret;
use crate::types::{
    Can, Elevation, PcAppId, PcControl, PcError, PcLook, PcPlace, PcRef, PcStep, PcTree, Role,
};
use crate::{LABEL_CHARS, MAX_ROWS, VALUE_CHARS};

pub(crate) const WALK_LIMIT: Duration = Duration::from_secs(6);
/// Controls looked at in one walk, children of one control, and controls waiting.
pub(crate) const MAX_VISITED: usize = 4_000;
const MAX_DEPTH: u8 = 40;
const MAX_CLIMB: usize = 60;
const MAX_DIALOG_TEXTS: usize = 60;
const MAX_DIALOG_PARTS: usize = 2_000;
const DIALOG_TEXT_CHARS: usize = 2_000;

const SECURE: &str = "AXSecureTextField";
const UNCONFIRMED: &str = "a program whose identity Forge cannot confirm";
pub(crate) const NOT_TRUSTED: &str = "Forge may not work in other apps until you switch it on in \
     System Settings, under Privacy & Security, Accessibility. \
     On a Mac this permission may also reach commands your agents run.";

/// The accessibility calls the driver makes. An attribute an element does not have is `None`.
pub(crate) trait Ax {
    type Node: Clone;
    fn pid(&self, node: &Self::Node) -> Option<u32>;
    fn text(&self, node: &Self::Node, attribute: &str) -> Result<Option<String>, PcError>;
    fn flag(&self, node: &Self::Node, attribute: &str) -> Result<Option<bool>, PcError>;
    fn number(&self, node: &Self::Node, attribute: &str) -> Result<Option<i64>, PcError>;
    fn settable(&self, node: &Self::Node, attribute: &str) -> Result<bool, PcError>;
    fn element(&self, node: &Self::Node, attribute: &str) -> Result<Option<Self::Node>, PcError>;
    /// At most `limit` children, and whether there were more.
    fn children(&self, node: &Self::Node, limit: usize)
    -> Result<(Vec<Self::Node>, bool), PcError>;
    fn windows(&self, pid: u32) -> Result<Vec<Self::Node>, PcError>;
    fn actions(&self, node: &Self::Node) -> Result<Vec<String>, PcError>;
    fn perform(&self, node: &Self::Node, action: &str) -> Result<(), PcError>;
    fn set_text(&self, node: &Self::Node, text: &str) -> Result<(), PcError>;
    fn set_flag(&self, node: &Self::Node, attribute: &str, on: bool) -> Result<(), PcError>;
}

/// The system's text, which may hold half of a surrogate pair.
pub(crate) fn text_from(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

/// What an `AXError` number means. `Ok` for an attribute that is simply not there.
pub(crate) fn ax_error(code: i32) -> Result<(), PcError> {
    match code {
        0 | -25205 | -25212 => Ok(()),
        -25202 => Err(PcError::Gone),
        -25204 => Err(PcError::Hung),
        -25208..=-25206 => Err(PcError::NotPossible),
        -25211 => Err(PcError::Unavailable {
            why: NOT_TRUSTED.to_owned(),
        }),
        _ => Err(PcError::Failed("it answered with an error".to_owned())),
    }
}

/// Signed by Apple, for the App Store, or with a Developer ID. A development certificate, which
/// anyone can get, also chains to Apple and does not count.
pub(crate) const TRUSTED_SIGNER: &str = "anchor apple or (anchor apple generic and \
     certificate leaf[field.1.2.840.113635.100.6.1.9] exists) or (anchor apple generic and \
     certificate 1[field.1.2.840.113635.100.6.2.6] exists and \
     certificate leaf[field.1.2.840.113635.100.6.1.13] exists)";

/// What the running code's signature says.
#[derive(Debug, Clone, Default)]
pub(crate) struct Signature {
    pub identifier: Option<String>,
    /// `CFBundleIdentifier` of the Info.plist the signature covers.
    pub bundle: Option<String>,
    pub team: Option<String>,
    pub valid: bool,
    /// Valid under [`TRUSTED_SIGNER`].
    pub apple: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Verdict {
    pub refused: Option<&'static str>,
    /// Anyone can sign a program this way, so its name proves little.
    pub weak: bool,
    /// Part of the app's identity, compared before every step.
    pub judged: String,
}

/// Bundle identifiers Forge never works in; one ending in a dot or `*` stands for all that start
/// so.
const NEVER: &[(&str, &[&str])] = &[
    ("Forge itself", &["io.github.nedieanu-alex.forge"]),
    (
        "a terminal or a window to another computer",
        &[
            "com.apple.terminal",
            "com.googlecode.iterm2",
            "net.kovidgoyal.kitty",
            "io.alacritty",
            "org.alacritty",
            "com.github.wez.wezterm",
            "dev.warp.",
            "co.zeit.hyper",
            "com.mitchellh.ghostty",
            "com.apple.screensharing",
            "com.apple.screencontinuity",
            "com.p5sys.jump.",
            "com.apple.remotedesktop",
            "com.microsoft.rdc.",
            "com.teamviewer.",
            "com.philandro.anydesk",
            "com.utmapp.",
            "com.parallels.",
            "com.vmware.",
            "org.virtualbox.",
        ],
    ),
    (
        "a password manager or a keyring",
        &[
            "com.apple.keychainaccess",
            "com.apple.passwords",
            "com.1password.",
            "com.agilebits.",
            "com.bitwarden.",
            "org.keepassxc.",
            "com.lastpass.",
            "com.dashlane.",
            "in.sinew.enpass",
        ],
    ),
    (
        "a part of the system that grants rights or changes settings",
        &[
            "com.apple.systempreferences",
            "com.apple.securityagent",
            "com.apple.loginwindow",
            "com.apple.usernotificationcenter",
            "com.apple.coreservices.uiagent",
            "com.apple.localauthentication.",
            "com.apple.activitymonitor",
            "com.apple.diskutility",
            "com.apple.console",
            "com.apple.systemevents",
            "com.apple.dock",
            "com.apple.controlcenter",
            "com.apple.notificationcenterui",
            "com.apple.windowmanager",
            "com.apple.systemuiserver",
            "com.apple.migrateutility",
            "at.obdev.littlesnitch*",
            "com.objective-see.lulu*",
        ],
    ),
    (
        "a file manager or a program that starts others",
        &[
            "com.apple.finder",
            "com.apple.spotlight",
            "com.apple.launchpad.",
            "com.apple.apps.launcher",
            "com.apple.archiveutility",
            "com.runningwithcrayons.alfred",
            "com.raycast.",
            "at.obdev.launchbar",
            "com.cocoatech.pathfinder",
            "com.binarynights.forklift*",
            "com.panic.transmit",
        ],
    ),
    (
        "a store or an installer",
        &["com.apple.installer", "com.apple.appstore"],
    ),
    (
        "a browser; the browser_* tools have their own",
        &[
            "com.apple.safari",
            "com.apple.safaritechnologypreview",
            "com.apple.safari.",
            "com.google.chrome",
            "com.google.chrome.",
            "org.chromium.",
            "org.mozilla.",
            "com.microsoft.edgemac",
            "com.microsoft.edgemac.",
            "com.brave.",
            "com.operasoftware.",
            "com.vivaldi.",
            "company.thebrowser.",
            "org.torproject.",
            "com.kagi.",
            "app.zen-browser.",
        ],
    ),
    (
        "a tool that can run commands or change code",
        &[
            "com.apple.scripteditor2",
            "com.apple.automator",
            "com.apple.shortcuts",
            "com.apple.dt.",
            "com.microsoft.vscode",
            "com.todesktop.",
            "com.sublimetext.",
            "dev.zed.",
            "com.jetbrains.",
            "com.exafunction.",
            "com.panic.nova",
            "com.barebones.bbedit",
            "com.google.android.studio",
            "com.google.android.studio.",
            "org.hammerspoon.",
            "com.stairways.keyboardmaestro.",
            "com.hegenberg.bettertouchtool*",
            "org.vim.macvim",
            "org.r-project.",
            "com.coteditor.",
            "com.latenightsw.",
            "com.github.githubclient*",
            "com.macromates.",
            "com.anthropic.",
            "com.openai.",
            "ai.perplexity.",
        ],
    ),
    (
        "an app for the camera or the microphone",
        &[
            "com.apple.photobooth",
            "com.apple.voicememos",
            "com.apple.quicktimeplayerx",
        ],
    ),
    (
        "a program run by a general runtime, so Forge cannot tell what it is",
        &[
            "org.python.",
            "com.github.electron",
            "net.java.",
            "com.oracle.java.",
        ],
    ),
];

/// The same programs by their file, for one that gives itself another identifier.
const NEVER_FILES: &[&str] = &[
    "studio",
    "hammerspoon",
    "keyboard maestro",
    "keyboard maestro engine",
    "bettertouchtool",
    "macvim",
    "r",
    "coteditor",
    "script debugger",
    "path finder",
    "forklift",
    "transmit",
    "github desktop",
    "jump desktop",
    "iphone mirroring",
    "screen sharing",
    "little snitch",
    "little snitch agent",
    "lulu",
];

fn listed_file(file: &str) -> bool {
    let file = file.to_lowercase();
    file.starts_with("microsoft edge") || NEVER_FILES.contains(&file.as_str())
}

fn listed_bundle(identifier: &str) -> Option<&'static str> {
    let identifier = identifier.to_lowercase();
    NEVER
        .iter()
        .find(|(_, all)| {
            all.iter().any(|known| {
                if let Some(start) = known.strip_suffix('*') {
                    identifier.starts_with(start)
                } else if known.ends_with('.') {
                    identifier.starts_with(known)
                } else {
                    identifier == *known
                }
            })
        })
        .map(|(what, _)| *what)
}

fn runtime(file: &str) -> bool {
    let file = file.to_lowercase();
    ["python", "electron", "mono", "wine"]
        .iter()
        .any(|start| file.starts_with(start))
        || matches!(
            file.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'),
            "java" | "node" | "ruby" | "perl" | "osascript" | "bash" | "sh" | "zsh" | "tclsh"
        )
}

/// Whether the program is who its name says, and whether it is one never worked in.
pub(crate) fn judge(file: &str, signature: Option<&Signature>) -> Verdict {
    let refuse = |what| Verdict {
        refused: Some(what),
        weak: true,
        judged: String::new(),
    };
    if runtime(file) {
        return refuse("a program run by a general runtime, so Forge cannot tell what it is");
    }
    if listed_file(file) {
        return refuse("a program Forge never works in");
    }
    let Some(signature) = signature.filter(|signature| signature.valid) else {
        return refuse(UNCONFIRMED);
    };
    let Some(identifier) = signature.identifier.as_deref().filter(|id| !id.is_empty()) else {
        return refuse(UNCONFIRMED);
    };
    let bundle = signature.bundle.as_deref();
    if bundle.is_some_and(|bundle| !bundle.eq_ignore_ascii_case(identifier)) {
        return refuse(UNCONFIRMED);
    }
    if let Some(what) = listed_bundle(identifier) {
        return refuse(what);
    }
    // A team is a certificate's word; without Apple's anchor anyone can write any.
    let team = signature.team.as_deref().filter(|_| signature.apple);
    Verdict {
        refused: None,
        weak: !signature.apple,
        judged: format!("{identifier}/{}", team.unwrap_or_default()),
    }
}

/// The users and groups of a process: real and effective.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ids {
    pub user: (u32, u32),
    pub group: (u32, u32),
}

pub(crate) fn elevation_of(theirs: Option<Ids>, me: Ids, raises: bool) -> Elevation {
    let Some(theirs) = theirs else {
        return Elevation::Unknown;
    };
    let user = me.user.0;
    let same = theirs.user == (user, user) && theirs.group == (me.group.0, me.group.0);
    if same && user != 0 && !raises {
        Elevation::Normal
    } else {
        Elevation::Elevated
    }
}

fn role_of(role: &str, subrole: &str, modal: bool) -> Role {
    match role {
        "AXWindow" if modal || matches!(subrole, "AXDialog" | "AXSystemDialog") => Role::Dialog,
        "AXWindow" => Role::Window,
        "AXSheet" | "AXPopover" | "AXDrawer" => Role::Dialog,
        "AXButton" if matches!(subrole, "AXSwitch" | "AXToggle") => Role::CheckBox,
        "AXButton" | "AXPopUpButton" | "AXDisclosureTriangle" => Role::Button,
        "AXMenuButton" => Role::SplitButton,
        "AXCheckBox" => Role::CheckBox,
        "AXRadioButton" if subrole == "AXTabButton" => Role::Tab,
        "AXRadioButton" => Role::RadioButton,
        "AXMenu" => Role::Menu,
        "AXMenuItem" => Role::MenuItem,
        "AXList" => Role::List,
        "AXOutline" | "AXBrowser" => Role::Tree,
        "AXRow" if subrole == "AXOutlineRow" => Role::TreeItem,
        "AXRow" | "AXCell" => Role::Row,
        "AXTable" => Role::Table,
        "AXColumn" => Role::Header,
        "AXTextField" | "AXTextArea" | SECURE => Role::Edit,
        "AXComboBox" => Role::ComboBox,
        "AXIncrementor" => Role::Number,
        "AXSlider" => Role::Slider,
        "AXProgressIndicator" | "AXLevelIndicator" => Role::Progress,
        "AXLink" => Role::Link,
        "AXStaticText" | "AXHeading" => Role::Text,
        "AXImage" => Role::Image,
        "AXWebArea" => Role::Document,
        "AXGroup" | "AXSplitGroup" | "AXScrollArea" | "AXLayoutArea" | "AXToolbar" => Role::Group,
        _ => Role::Other,
    }
}

fn cut(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

struct Shape {
    role: String,
    subrole: String,
    modal: bool,
}

impl Shape {
    fn secure(&self) -> bool {
        self.role == SECURE || self.subrole == SECURE
    }

    fn of(&self) -> Role {
        role_of(&self.role, &self.subrole, self.modal)
    }
}

fn shape<A: Ax>(ax: &A, node: &A::Node) -> Result<Shape, PcError> {
    Ok(Shape {
        role: ax.text(node, "AXRole")?.unwrap_or_default(),
        subrole: ax.text(node, "AXSubrole")?.unwrap_or_default(),
        modal: ax.flag(node, "AXModal")?.unwrap_or(false),
    })
}

/// The words that name a control. The value is read only of text that is shown as it is.
fn name<A: Ax>(ax: &A, node: &A::Node, shape: &Shape) -> Result<String, PcError> {
    let filled = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
    if let Some(text) = filled(ax.text(node, "AXTitle")?) {
        return Ok(text);
    }
    if let Some(text) = filled(ax.text(node, "AXDescription")?) {
        return Ok(text);
    }
    if let Some(label) = ax.element(node, "AXTitleUIElement")? {
        let own = match filled(ax.text(&label, "AXTitle")?) {
            None if ax.text(&label, "AXRole")?.as_deref() == Some("AXStaticText") => {
                filled(ax.text(&label, "AXValue")?)
            }
            title => title,
        };
        if let Some(text) = own {
            return Ok(text);
        }
    }
    if shape.of() == Role::Text && !shape.secure() {
        return Ok(ax.text(node, "AXValue")?.unwrap_or_default());
    }
    Ok(String::new())
}

/// The help and the description, where they say more than the name: the rules read them too.
fn described<A: Ax>(ax: &A, node: &A::Node, name: &str) -> Result<String, PcError> {
    let mut words = Vec::new();
    for attribute in ["AXHelp", "AXDescription"] {
        let text = ax.text(node, attribute)?.unwrap_or_default();
        if !text.trim().is_empty() && text != name && !words.contains(&text) {
            words.push(text);
        }
    }
    Ok(words.join(" "))
}

/// A row is often unnamed, with its words in the texts inside it.
fn words_inside<A: Ax>(ax: &A, node: &A::Node) -> Result<String, PcError> {
    let mut words = Vec::new();
    let mut stack = ax.children(node, 4)?.0;
    let mut visited = 0;
    while let Some(child) = stack.pop() {
        visited += 1;
        if visited > 8 {
            break;
        }
        let shape = shape(ax, &child)?;
        match shape.role.as_str() {
            "AXStaticText" => words.push(name(ax, &child, &shape)?),
            "AXCell" => stack.extend(ax.children(&child, 4)?.0),
            _ => {}
        }
    }
    words.reverse();
    Ok(words.join(" ").trim().to_owned())
}

fn control<A: Ax>(ax: &A, node: &A::Node, at: PcRef, depth: u8) -> Result<PcControl, PcError> {
    let shape = shape(ax, node)?;
    let role = shape.of();
    let password = shape.secure();
    let pressable = ax.actions(node)?.iter().any(|action| action == "AXPress");
    let toggles = matches!(role, Role::CheckBox | Role::RadioButton);
    let selectable = matches!(role, Role::Row | Role::TreeItem | Role::ListItem)
        && ax.settable(node, "AXSelected")?;
    let opens = opening(ax, node)?;
    let value_chars = if role.holds_text() && !password {
        let count = match ax.number(node, "AXNumberOfCharacters")? {
            Some(count) => usize::try_from(count).ok(),
            None => ax.text(node, "AXValue")?.map(|text| text.chars().count()),
        };
        // Neither answered: nobody knows that the field is empty.
        count.map(|count| count.min(VALUE_CHARS))
    } else {
        None
    };
    let on = if toggles || role == Role::Tab {
        Some(ax.number(node, "AXValue")? == Some(1))
    } else if let Some(attribute) = opens {
        ax.flag(node, attribute)?
    } else if selectable {
        ax.flag(node, "AXSelected")?
    } else {
        None
    };
    let mut name = name(ax, node, &shape)?;
    if name.is_empty() && matches!(role, Role::Row | Role::TreeItem | Role::ListItem) {
        name = words_inside(ax, node)?;
    }
    let described = described(ax, node, &name)?;
    Ok(PcControl {
        at,
        depth,
        role,
        name: cut(&name, LABEL_CHARS + 1),
        id: cut(
            &ax.text(node, "AXIdentifier")?.unwrap_or_default(),
            LABEL_CHARS + 1,
        ),
        class: String::new(),
        help: cut(&described, LABEL_CHARS + 1),
        enabled: ax.flag(node, "AXEnabled")?.unwrap_or(true),
        password,
        value_chars,
        many_lines: shape.role == "AXTextArea",
        on,
        can: Can {
            press: pressable && !role.holds_text(),
            set_text: role.holds_text() && !password && ax.settable(node, "AXValue")?,
            toggle: toggles && pressable,
            select: selectable,
            expand: opens.is_some(),
        },
    })
}

/// The attribute that opens and closes a control. Never an action: pressing may do anything,
/// and opening is not checked for what it might do.
fn opening<A: Ax>(ax: &A, node: &A::Node) -> Result<Option<&'static str>, PcError> {
    for attribute in ["AXDisclosing", "AXExpanded"] {
        if ax.settable(node, attribute)? {
            return Ok(Some(attribute));
        }
    }
    Ok(None)
}

fn worth_a_row(control: &PcControl) -> bool {
    let can = control.can;
    let acts = can.press || can.set_text || can.toggle || can.select || can.expand;
    match control.role {
        Role::Window | Role::Dialog => true,
        role if role.holds_text() => true,
        _ => acts || !control.name.trim().is_empty(),
    }
}

/// All the children, where leaving any out could hide what forbids a step.
fn all_children<A: Ax>(ax: &A, node: &A::Node) -> Result<Vec<A::Node>, PcError> {
    match ax.children(node, MAX_VISITED)? {
        (all, false) => Ok(all),
        (_, true) => Err(PcError::NotPossible),
    }
}

struct Kept<N> {
    app: PcAppId,
    row: PcControl,
    node: N,
}

/// The refs of the last read. The caller has checked the app's identity before every call.
pub(crate) struct Reader<A: Ax> {
    pub(crate) ax: A,
    refs: Vec<Kept<A::Node>>,
    epoch: u64,
}

impl<A: Ax> Reader<A> {
    pub(crate) fn new(ax: A) -> Self {
        Reader {
            ax,
            refs: Vec::new(),
            epoch: 0,
        }
    }

    pub(crate) fn read(
        &mut self,
        app: &PcAppId,
        find: Option<&str>,
        epoch: u64,
    ) -> Result<PcTree, PcError> {
        self.refs.clear();
        self.epoch = epoch;
        let find = find.map(str::to_lowercase);
        let end = Instant::now() + WALK_LIMIT;
        let mut tree = PcTree::default();
        let mut visited = 0;
        let mut queue: VecDeque<(A::Node, u8)> = self
            .ax
            .windows(app.pid)?
            .into_iter()
            .map(|window| (window, 0))
            .collect();
        while let Some((node, depth)) = queue.pop_front() {
            visited += 1;
            if tree.rows.len() >= MAX_ROWS || visited > MAX_VISITED || Instant::now() > end {
                tree.more = true;
                break;
            }
            // Panels of another process inside the window are not part of the approved app.
            if self.ax.pid(&node) != Some(app.pid) {
                continue;
            }
            let at = PcRef(u32::try_from(self.refs.len() + 1).unwrap_or(u32::MAX));
            let row = match control(&self.ax, &node, at, depth) {
                Ok(row) => row,
                // A control that left while the list was read.
                Err(PcError::Gone | PcError::NotPossible) => continue,
                Err(err) => return Err(err),
            };
            if row.password || is_secret(&row) {
                continue;
            }
            if depth < MAX_DEPTH && row.role != Role::Edit {
                let room = MAX_VISITED.saturating_sub(queue.len());
                let (children, more) = match self.ax.children(&node, room) {
                    Err(PcError::Gone) => (Vec::new(), false),
                    other => other?,
                };
                tree.more |= more;
                // In front, so that the list reads from top to bottom.
                for child in children.into_iter().rev() {
                    queue.push_front((child, depth + 1));
                }
            }
            let asked = find.as_ref().is_none_or(|find| {
                row.name.to_lowercase().contains(find) || row.role.word().contains(find)
            });
            if asked && worth_a_row(&row) {
                self.refs.push(Kept {
                    app: app.clone(),
                    row: row.clone(),
                    node,
                });
                tree.rows.push(row);
            }
        }
        Ok(tree)
    }

    fn kept(&self, app: &PcAppId, at: PcRef, epoch: u64) -> Result<&Kept<A::Node>, PcError> {
        (at.0 as usize)
            .checked_sub(1)
            .and_then(|index| self.refs.get(index))
            .filter(|kept| self.epoch == epoch && kept.app == *app)
            .ok_or(PcError::Stale(at))
    }

    fn fresh(&self, app: &PcAppId, at: PcRef, epoch: u64) -> Result<(A::Node, PcControl), PcError> {
        let kept = self.kept(app, at, epoch)?;
        if self.ax.pid(&kept.node) != Some(app.pid) {
            return Err(PcError::Stale(at));
        }
        let now = match control(&self.ax, &kept.node, at, 0) {
            Ok(now) => now,
            Err(PcError::Gone | PcError::NotPossible) => return Err(PcError::Stale(at)),
            Err(err) => return Err(err),
        };
        if !now.is_still(&kept.row) {
            return Err(PcError::Stale(at));
        }
        Ok((kept.node.clone(), now))
    }

    pub(crate) fn look(&self, app: &PcAppId, at: PcRef, epoch: u64) -> Result<PcLook, PcError> {
        let (node, control) = self.fresh(app, at, epoch)?;
        // A part that left while it was looked at is not the app closing.
        let place = self.place(app, &node).map_err(|err| match err {
            PcError::Gone => PcError::Stale(at),
            other => other,
        })?;
        Ok(PcLook { control, place })
    }

    /// Whether any part of the app asks for a password or picks a file. An app too large to
    /// look through is one where neither can be ruled out.
    fn looks_around(&self, app: &PcAppId, place: &mut PcPlace) -> Result<(), PcError> {
        let end = Instant::now() + WALK_LIMIT;
        let mut stack = self.ax.windows(app.pid)?;
        let mut visited = 0;
        while let Some(node) = stack.pop() {
            visited += 1;
            if visited > MAX_VISITED || stack.len() > MAX_VISITED || Instant::now() > end {
                return Err(PcError::NotPossible);
            }
            let shape = match shape(&self.ax, &node) {
                Err(PcError::Gone) => continue,
                other => other?,
            };
            place.asks_password |= shape.secure();
            let id = self.ax.text(&node, "AXIdentifier")?.unwrap_or_default();
            place.picks_file |= matches!(id.as_str(), "open-panel" | "save-panel");
            match all_children(&self.ax, &node) {
                Err(PcError::Gone) => {}
                other => stack.extend(other?),
            }
        }
        Ok(())
    }

    fn place(&self, app: &PcAppId, node: &A::Node) -> Result<PcPlace, PcError> {
        let mut place = PcPlace::default();
        self.looks_around(app, &mut place)?;
        let mut at = node.clone();
        for _ in 0..MAX_CLIMB {
            let shape = shape(&self.ax, &at)?;
            if shape.of() == Role::Dialog {
                let (texts, words) = self.texts(&at, &shape)?;
                place.dialog_text = texts;
                place.silent_dialog = !words;
                return Ok(place);
            }
            if matches!(shape.role.as_str(), "AXWindow" | "AXApplication") {
                return Ok(place);
            }
            match self.ax.element(&at, "AXParent")? {
                Some(parent) if self.ax.pid(&parent) == Some(app.pid) => at = parent,
                _ => return Ok(place),
            }
        }
        Err(PcError::NotPossible)
    }

    fn texts(&self, dialog: &A::Node, of: &Shape) -> Result<(Vec<String>, bool), PcError> {
        let mut texts = vec![cut(&name(&self.ax, dialog, of)?, DIALOG_TEXT_CHARS)];
        let mut words = false;
        let mut stack = all_children(&self.ax, dialog)?;
        let mut visited = 0;
        while let Some(node) = stack.pop() {
            visited += 1;
            if visited > MAX_DIALOG_PARTS || stack.len() > MAX_DIALOG_PARTS {
                return Err(PcError::NotPossible);
            }
            let shape = shape(&self.ax, &node)?;
            if matches!(shape.role.as_str(), "AXScrollBar" | "AXMenuBar")
                || matches!(
                    shape.of(),
                    Role::Button | Role::SplitButton | Role::Menu | Role::MenuItem
                )
            {
                continue;
            }
            stack.extend(all_children(&self.ax, &node)?);
            let shown = if shape.of().holds_text() && !shape.secure() {
                self.ax.text(&node, "AXValue")?
            } else {
                None
            };
            let named = name(&self.ax, &node, &shape)?;
            let more = described(&self.ax, &node, &named)?;
            for text in [Some(named), Some(more), shown].into_iter().flatten() {
                if text.chars().count() > DIALOG_TEXT_CHARS {
                    return Err(PcError::NotPossible);
                }
                if text.chars().any(char::is_alphanumeric) {
                    words |= shape.of() != Role::CheckBox;
                    texts.push(text);
                }
            }
            if texts.len() > MAX_DIALOG_TEXTS {
                return Err(PcError::NotPossible);
            }
        }
        Ok((texts, words))
    }

    /// `commit` is the last word before anything is done: the app's identity, the person's
    /// Stop and the time limit.
    pub(crate) fn act(
        &self,
        app: &PcAppId,
        step: &PcStep,
        seen: &PcControl,
        epoch: u64,
        commit: &dyn Fn() -> Result<(), PcError>,
    ) -> Result<(), PcError> {
        let at = step.at();
        let (node, now) = self.fresh(app, at, epoch)?;
        let read = &self.kept(app, at, epoch)?.row;
        if !step.still_fits(read, &now) || !step.still_fits(seen, &now) || is_secret(&now) {
            return Err(PcError::Stale(at));
        }
        // Once the app was asked, no answer means nobody knows whether it ran.
        let sent = |result: Result<(), PcError>| match result {
            Ok(()) => Ok(()),
            Err(PcError::NotPossible) => Err(PcError::NotPossible),
            Err(PcError::Failed(why)) => Err(PcError::Failed(why)),
            Err(_) => Err(PcError::MayHaveRun),
        };
        match step {
            PcStep::Press { .. } | PcStep::Toggle { .. } => {
                commit()?;
                sent(self.ax.perform(&node, "AXPress"))
            }
            PcStep::Select { .. } => {
                commit()?;
                sent(self.ax.set_flag(&node, "AXSelected", true))
            }
            PcStep::Expand { open, .. } => {
                if now.on == Some(*open) {
                    return Ok(());
                }
                let attribute = opening(&self.ax, &node)?.ok_or(PcError::NotPossible)?;
                commit()?;
                sent(self.ax.set_flag(&node, attribute, *open))
            }
            PcStep::SetText { text, .. } => {
                commit()?;
                sent(self.ax.set_text(&node, text))
            }
        }
    }
}
