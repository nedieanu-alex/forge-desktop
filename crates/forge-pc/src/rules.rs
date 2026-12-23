use std::path::Path;

use crate::LABEL_CHARS;
use crate::types::{Elevation, PcApp, PcControl, PcLook, PcStep, Role};
use crate::words::{
    hard_to_undo, hard_to_undo_id, in_other_letters, knows, names_a_secret, says_nothing,
    takes_commands,
};

pub const TEXT_MAX_CHARS: usize = 2_000;

const FORGE: &[&str] = &["forge", "forge-app", "forge-daemon"];

const TERMINALS: &[&str] = &[
    "windowsterminal",
    "wt",
    "openconsole",
    "conhost",
    "cmd",
    "powershell",
    "powershell_ise",
    "pwsh",
    "bash",
    "sh",
    "zsh",
    "fish",
    "nu",
    "wsl",
    "wslhost",
    "wslg",
    "mintty",
    "git-bash",
    "git-cmd",
    "msys2",
    "ubuntu",
    "debian",
    "wezterm",
    "wezterm-gui",
    "alacritty",
    "kitty",
    "ghostty",
    "warp",
    "tabby",
    "hyper",
    "conemu",
    "conemu64",
    "conemuc",
    "conemuc64",
    "cmder",
    "fluentterminal",
    "fluentterminal.app",
    "putty",
    "kitty_portable",
    "securecrt",
    "mobaxterm",
    "termius",
    "xshell",
    "rio",
    "contour",
    "wave",
    "winscp",
    "mstsc",
    "msrdcw",
    "rdclient",
    "rdclient.windows",
    "windows365",
    "msrdc",
    "vmconnect",
    "vmware",
    "virtualboxvm",
    "teamviewer",
    "quickassist",
    "phoneexperiencehost",
    "anydesk",
    "rustdesk",
];

const CODE_EDITORS: &[&str] = &[
    "code",
    "code - insiders",
    "vscodium",
    "codium",
    "cursor",
    "windsurf",
    "zed",
    "devenv",
    "idea",
    "idea64",
    "pycharm",
    "pycharm64",
    "webstorm",
    "webstorm64",
    "rider",
    "rider64",
    "clion",
    "clion64",
    "goland",
    "goland64",
    "phpstorm",
    "phpstorm64",
    "rubymine64",
    "rustrover",
    "rustrover64",
    "datagrip64",
    "fleet",
    "studio64",
    "kiro",
    "antigravity",
    "trae",
];

const EDITORS_THAT_RUN: &[&str] = &[
    "notepad++",
    "sublime_text",
    "subl",
    "plugin_host-3.8",
    "eclipse",
    "eclipsec",
    "sts",
    "rstudio",
    "rgui",
    "spyder",
    "jupyterlab",
    "jupyterlab desktop",
    "atom",
    "pulsar",
    "brackets",
    "geany",
    "scite",
    "kate",
    "kwrite",
    "gvim",
    "vim",
    "nvim",
    "nvim-qt",
    "neovide",
    "emacs",
    "runemacs",
    "textpad",
    "ultraedit",
    "uedit64",
    "editplus",
    "emeditor",
    "netbeans",
    "netbeans64",
    "qtcreator",
    "codeblocks",
    "dbeaver",
    "ssms",
    "azuredatastudio",
    "matlab",
    "mathematica",
    "wolframnb",
    "octave-gui",
    "arduino ide",
    "arduino",
    "processing",
    "lapce",
    "lite-xl",
    "helix",
    "hx",
    "nova",
    "textadept",
    "positron",
    "void",
    "pearai",
    "theia",
    "datagrip",
    "rubymine",
    "aqua",
    "aqua64",
    "dataspell",
    "dataspell64",
    "writerside",
    "writerside64",
    "gitkraken",
    "sourcetree",
    "githubdesktop",
    "fork",
    "tower",
    "smartgit",
    "smartgit64",
    "gitextensions",
    "git-gui",
    "postman",
    "insomnia",
    "autohotkey",
    "autohotkey64",
    "autohotkeyu64",
    "autoit3",
    "powerautomate",
    "pad.console.host",
    "unity",
    "unity hub",
    "unrealeditor",
    "blender",
    "godot",
];

const FILE_MANAGERS: &[&str] = &[
    "totalcmd",
    "totalcmd64",
    "doublecmd",
    "dopus",
    "dopusrt",
    "freecommander",
    "xyplorer",
    "xyplorerfree",
    "files",
    "files.app",
    "onecommander",
    "fman",
    "multicommander",
    "q-dir",
    "q-dir_x64",
    "far",
    "explorer++",
    "directory opus",
    "xplorer2",
    "xplorer2_64",
    "xplorer2_lite",
    "nexusfile",
    "unrealcommander",
    "speedcommander",
    "altap salamander",
    "salamand",
    "everything",
    "everything64",
    "listary",
    "wox",
    "flow.launcher",
    "powertoys",
    "powertoys.powerlauncher",
    "powertoys.peek.ui",
    "ueli",
    "keypirinha",
    "launchy",
    "7zfm",
    "7-zip",
    "winrar",
    "peazip",
    "bandizip",
    "winzip",
    "winzip64",
    "nanazip",
    "nanazip.modern.filemanager",
    "filezilla",
    "cyberduck",
    "freefilesync",
    "teracopy",
];

const AI_APPS: &[&str] = &[
    "claude",
    "claude code",
    "chatgpt",
    "codex",
    "copilot",
    "m365copilot",
    "gemini",
    "perplexity",
    "poe",
    "grok",
    "lm studio",
    "lmstudio",
    "ollama",
    "ollama app",
    "jan",
    "gpt4all",
    "chat",
    "msty",
    "anythingllm",
    "cherry studio",
    "chatbox",
    "goose",
    "manus",
    "openwork",
    "devin",
    "warp",
    "raycast",
    "open interpreter",
    "openinterpreter",
    "superwhisper",
    "wispr flow",
    "notion ai",
    "librechat",
    "boltai",
    "typingmind",
    "aider",
    "cline",
    "opencode",
    "opencode desktop",
];

const SECURITY_APPS: &[&str] = &[
    "msmpeng",
    "mpcmdrun",
    "avastui",
    "avgui",
    "avguix",
    "avp",
    "avpui",
    "kavtray",
    "mbam",
    "malwarebytes",
    "mbamtray",
    "nortonsecurity",
    "ns",
    "nortonui",
    "mcuicnt",
    "mcafee",
    "bdagent",
    "seccenter",
    "bitdefender",
    "egui",
    "ecmd",
    "eset",
    "sophosui",
    "f-secure",
    "fshoster32",
    "avira.systray",
    "avira.spotlight.ui.application",
    "pccntmon",
    "uiwinmgr",
    "wrsa",
    "zatray",
    "zlclient",
    "simplewall",
    "glasswire",
    "portmaster",
    "tinywall",
    "wfc",
    "comodo",
    "cis",
    "cistray",
    "360safe",
    "360tray",
    "windowsfirewallcontrol",
    "nordvpn",
    "expressvpn",
    "expressvpn.ui",
    "surfshark",
    "protonvpn",
    "protonvpn.client",
    "mullvad vpn",
    "mullvad-vpn",
    "privateinternetaccess",
    "pia-client",
    "cyberghost",
    "tunnelbear",
    "windscribe",
    "hidemyass",
    "hma",
    "ivpn",
    "ivpn client",
    "openvpn-gui",
    "openvpnconnect",
    "wireguard",
    "tailscale-ipn",
    "tailscale",
    "zerotier_desktop_ui",
    "vpnui",
    "csc_ui",
    "cisco anyconnect secure mobility client",
    "forticlient",
    "fortitray",
    "globalprotect",
    "pangpa",
    "cloudflare warp",
    "hotspotshield",
    "hsscp",
    "veracrypt",
    "cryptomator",
    "gpg4win",
    "gpa",
    "yubico authenticator",
    "yubioath-flutter",
    "authenticator",
    "simplewallet",
    "processhacker",
    "systeminformer",
    "procexp",
    "procexp64",
    "autoruns",
    "autoruns64",
    "ccleaner",
    "ccleaner64",
];

const PASSWORD_MANAGERS: &[&str] = &[
    "1password",
    "bitwarden",
    "keepass",
    "keepassxc",
    "lastpass",
    "dashlane",
    "enpass",
    "roboform",
    "nordpass",
    "proton pass",
    "protonpass",
    "keeper",
    "keeperpasswordmanager",
    "passwordsafe",
    "pwsafe",
    "stickypassword",
    "authy",
    "authy desktop",
    "credwiz",
    "kleopatra",
    "ledger live",
    "exodus",
    "electrum",
];

const BROWSERS: &[&str] = &[
    "chrome",
    "chrome_proxy",
    "chromium",
    "msedge",
    "msedgewebview2",
    "firefox",
    "brave",
    "opera",
    "opera_gx",
    "launcher_opera",
    "vivaldi",
    "arc",
    "iexplore",
    "waterfox",
    "librewolf",
    "palemoon",
    "floorp",
    "zen",
    "tor",
    "thorium",
    "yandex",
    "browser",
    "maxthon",
    "seamonkey",
    "duckduckgo",
    "comet",
    "dia",
    "chatgpt atlas",
    "orion",
    "whale",
    "360se",
    "360chrome",
    "qqbrowser",
    "ucbrowser",
    "sogouexplorer",
    "coccoc",
    "slimjet",
    "falkon",
    "qutebrowser",
    "midori",
    "otter-browser",
    "k-meleon",
    "basilisk",
    "icecat",
    "mullvadbrowser",
    "mercury",
    "min",
    "ladybird",
    "epic",
    "iridium",
    "cent browser",
    "supermium",
    "catsxp",
    "avastbrowser",
    "avgbrowser",
    "ccleanerbrowser",
    "avira_browser",
    "nortonbrowser",
    "dragon",
    "icedragon",
    "sidekick",
    "wavebox",
    "beam",
    "sigmaos",
    "ghostbrowser",
    "sielo",
    "netsurf",
    "lynx",
    "helium",
    "strawberry",
    "shift",
    "station",
    "ferdium",
    "franz",
    "rambox",
];

const CAMERAS: &[&str] = &["windowscamera", "soundrec", "voicerecorder"];

const STORES: &[&str] = &[
    "winstore.app",
    "winstore.desktop",
    "storeexperiencehost",
    "appinstaller",
    "appinstallerprotocolshim",
    "companyportal",
    "xboxpcapp",
    "xboxapp",
    "tcui-app",
];

const WINDOWS_PARTS: &[&str] = &[
    "explorer",
    "systemsettings",
    "getstarted",
    "whatsnew.store",
    "regedit",
    "regedt32",
    "taskmgr",
    "sechealthui",
    "securityhealthsystray",
    "securityhealthhost",
    "consent",
    "logonui",
    "credentialuibroker",
    "credentialenrollmentmanager",
    "lockapp",
    "winlogon",
    "applicationframehost",
    "shellexperiencehost",
    "startmenuexperiencehost",
    "searchhost",
    "searchapp",
    "textinputhost",
    "mmc",
    "msconfig",
    "control",
    "rundll32",
    "msiexec",
    "mshta",
    "wscript",
    "cscript",
    "dllhost",
    "windowssandbox",
    "windowssandboxclient",
];

const FINE_IN_THE_WINDOWS_FOLDER: &[&str] = &[
    "notepad",
    "mspaint",
    "calc",
    "win32calc",
    "charmap",
    "write",
    "wordpad",
];

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().trim().to_lowercase())
        .unwrap_or_default()
}

fn in_the_windows_folder(exe: &Path) -> bool {
    let text = exe.to_string_lossy().replace('/', "\\").to_lowercase();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    text.split('\\').nth(1) == Some("windows")
}

fn listed(name: &str) -> Option<&'static str> {
    if FORGE.contains(&name) {
        Some("Forge itself")
    } else if TERMINALS.contains(&name) {
        Some("a terminal or a window to another computer")
    } else if CODE_EDITORS.contains(&name) {
        Some("a code editor with a terminal inside")
    } else if PASSWORD_MANAGERS.contains(&name) {
        Some("a password manager")
    } else if EDITORS_THAT_RUN.contains(&name) {
        Some("a tool that can run commands or change code")
    } else if FILE_MANAGERS.contains(&name) {
        Some("a file manager or a program that starts others")
    } else if AI_APPS.contains(&name) {
        Some("another AI app")
    } else if SECURITY_APPS.contains(&name) {
        Some("a security or VPN app")
    } else if BROWSERS.contains(&name) {
        Some("a browser; the browser_* tools have their own")
    } else if STORES.contains(&name) {
        Some("a store or an installer")
    } else if CAMERAS.contains(&name) {
        Some("an app for the camera or the microphone")
    } else if WINDOWS_PARTS.contains(&name) {
        Some("a part of Windows")
    } else {
        None
    }
}

pub fn app_refusal(app: &PcApp, own: Option<&Path>) -> Option<&'static str> {
    let name = stem(&app.id.exe);
    if name.is_empty() {
        return Some("a program whose file is not known");
    }
    if app.id.pid == std::process::id() || own.is_some_and(|own| same_file(own, &app.id.exe)) {
        return Some("Forge itself");
    }
    match app.elevation {
        Elevation::Normal => {}
        Elevation::Elevated => return Some("a program that runs as administrator"),
        Elevation::Unknown => return Some("a program whose rights are not known"),
    }
    if app.console {
        return Some("a terminal or a window to another computer");
    }
    if app.opens_links {
        return Some("registered on this PC to open web links");
    }
    let original = app
        .original
        .as_deref()
        .map(|file| stem(Path::new(file)))
        .unwrap_or_default();
    if original.is_empty() {
        return Some("a program whose file does not say what it is");
    }
    if let Some(what) = listed(&name).or_else(|| listed(&original)) {
        return Some(what);
    }
    if in_the_windows_folder(&app.id.exe) && !FINE_IN_THE_WINDOWS_FOLDER.contains(&name.as_str()) {
        return Some("a part of Windows");
    }
    None
}

fn same_file(a: &Path, b: &Path) -> bool {
    let text = |path: &Path| path.to_string_lossy().replace('/', "\\").to_lowercase();
    text(a) == text(b)
}

pub fn language_refusal(language: Option<&str>) -> Option<&'static str> {
    if language.is_some_and(knows) {
        None
    } else {
        Some(
            "Forge has no list of dangerous button words for this PC's display language, so it can only read apps here",
        )
    }
}

pub fn is_secret(control: &PcControl) -> bool {
    control.password
        || (control.role.holds_text()
            && (names_a_secret(&control.name, &control.id) || names_a_secret(&control.help, "")))
}

fn pressable(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::SplitButton
            | Role::CheckBox
            | Role::RadioButton
            | Role::Tab
            | Role::MenuItem
    )
}

pub fn step_refusal(step: &PcStep, look: &PcLook) -> Option<&'static str> {
    let control = &look.control;
    if is_secret(control) {
        return Some("it is a password field");
    }
    if look.place.asks_password {
        return Some("this window asks for a password");
    }
    if look.place.picks_file {
        return Some("this window picks a file to open or save");
    }
    if !control.enabled {
        return Some("it is turned off in the app");
    }
    if matches!(step, PcStep::Expand { .. }) {
        return (!control.can.expand).then_some("it does not open or close");
    }
    if [&control.name, &control.help, &control.id]
        .iter()
        .any(|label| label.chars().count() > LABEL_CHARS)
    {
        return Some("its name is too long to check");
    }
    if look.place.silent_dialog {
        return Some("this dialog has no words Forge can read, so what it asks is not known");
    }
    if look
        .place
        .dialog_text
        .iter()
        .any(|text| hard_to_undo(text) || in_other_letters(text))
    {
        return Some(
            "this dialog asks to send, buy, delete, allow, open or start something, or Forge cannot read it",
        );
    }
    if let PcStep::SetText { text, replace, .. } = step {
        return text_refusal(text, *replace, control);
    }
    let fits = match step {
        PcStep::Press { .. } => control.can.press,
        PcStep::Toggle { .. } => control.can.toggle,
        PcStep::Select { .. } => control.can.select,
        PcStep::SetText { .. } | PcStep::Expand { .. } => true,
    };
    if !fits {
        return Some("the control does not take this step");
    }
    if matches!(step, PcStep::Press { .. }) && !pressable(control.role) {
        return Some(match control.role {
            Role::Link => "a link leaves the app",
            Role::ListItem | Role::TreeItem | Role::Row => {
                "pressing an item can open or start it; select it instead"
            }
            _ => "it is not a button, tab or menu item, so what it does is not known",
        });
    }
    let picks_an_item = matches!(step, PcStep::Select { .. })
        && matches!(control.role, Role::ListItem | Role::TreeItem | Role::Row);
    if control.name.trim().is_empty()
        || (!picks_an_item
            && (says_nothing(&control.name)
                || in_other_letters(&control.name)
                || in_other_letters(&control.help)))
    {
        return Some("it has no name Forge can read, so what it does is not known");
    }
    if hard_to_undo(&control.name) || hard_to_undo(&control.help) || hard_to_undo_id(&control.id) {
        return Some(
            "its name says it sends, buys, deletes, allows, opens or starts something, or something else that is hard to undo",
        );
    }
    None
}

fn text_refusal(text: &str, replace: bool, control: &PcControl) -> Option<&'static str> {
    if !control.role.holds_text() || !control.can.set_text {
        return Some("it does not take text");
    }
    if text.chars().count() > TEXT_MAX_CHARS {
        return Some("the text is longer than 2,000 characters");
    }
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Some("the text holds control characters");
    }
    if [&control.name, &control.help, &control.id]
        .iter()
        .any(|label| takes_commands(label))
    {
        return Some("this field takes a command or a formula");
    }
    if !control.many_lines && text.contains(['\n', '\r', '\t']) {
        return Some("the field has one line, so the text cannot hold line breaks or tabs");
    }
    if control.role != Role::Document && text.trim_start().starts_with('=') {
        return Some("the text starts like a formula");
    }
    if control.value_chars != Some(0) && !replace {
        return Some(
            "the field already holds text, and typing replaces all of it; `replace: true` says you mean that",
        );
    }
    None
}
