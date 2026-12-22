//! Terminal grid model and input encoding. The daemon owns PTY bytes; this crate owns only
//! parsing and presentation state, so it has no I/O and no egui dependency.

use std::sync::{Arc, Mutex, MutexGuard};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize as AlacrittySize;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{self, Color, NamedColor};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Clone, Default)]
struct PtyWriteListener {
    writes: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl EventListener for PtyWriteListener {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            lock(&self.writes).push(text.into_bytes());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermSize {
    pub cols: usize,
    pub rows: usize,
}

impl TermSize {
    /// A valid nonzero size.
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols: cols.max(1),
            rows: rows.max(1),
        }
    }
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// A colour exactly as the terminal stream asked for it. The UI resolves the ANSI palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TermColor {
    DefaultForeground,
    DefaultBackground,
    Ansi(u8),
    Indexed(u8),
    Rgb([u8; 3]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Style {
    pub fg: Option<TermColor>,
    pub bg: Option<TermColor>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    /// Underline of any kind.
    pub underline: bool,
    pub hidden: bool,
    pub strikeout: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub style: Style,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Styled runs. Trailing unstyled blanks are omitted.
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// Zero-based row.
    pub row: usize,
    /// Zero-based column.
    pub col: usize,
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InputModes {
    /// Application cursor keys (DECCKM).
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    pub application_keypad: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSnapshot {
    pub rows: Vec<Row>,
    pub cursor: Cursor,
    pub alt_screen: bool,
    pub scrollback_lines: usize,
}

/// VT parser and grid. Feed raw PTY bytes; read styled rows.
pub struct TermModel {
    term: Term<PtyWriteListener>,
    parser: ansi::Processor,
    writes: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl TermModel {
    pub fn new(size: TermSize, scrollback: usize) -> Self {
        let config = Config {
            scrolling_history: scrollback,
            ..Config::default()
        };
        let dimensions = AlacrittySize::new(size.cols.max(1), size.rows.max(1));
        let listener = PtyWriteListener::default();
        let writes = Arc::clone(&listener.writes);
        Self {
            term: Term::new(config, &dimensions, listener),
            parser: ansi::Processor::new(),
            writes,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    /// Responses the terminal emulator generated for device queries. The UI must write
    /// these back to the PTY as input; shells that use readline wait for them.
    pub fn take_pty_writes(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut *lock(&self.writes))
    }

    pub fn resize(&mut self, size: TermSize) {
        self.term.resize(size);
    }

    /// Scroll the viewport by whole lines. Positive values move into scrollback.
    pub fn scroll_display_lines(&mut self, delta: i32) {
        self.term.scroll_display(Scroll::Delta(delta));
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    /// Lines of scrollback above the viewport.
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn modes(&self) -> InputModes {
        let mode = self.term.mode();
        InputModes {
            application_cursor: mode.contains(TermMode::APP_CURSOR),
            bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
            application_keypad: mode.contains(TermMode::APP_KEYPAD),
        }
    }

    pub fn visible_rows(&self) -> Vec<Row> {
        let grid = self.term.grid();
        let offset = grid.display_offset() as i32;
        let first = -offset;
        let last = grid.screen_lines() as i32 - offset;
        (first..last)
            .map(|line| row_runs(grid, Line(line)))
            .collect()
    }

    /// Copy scrollback rows, oldest first. These are not part of the visible viewport.
    pub fn scrollback_rows(&self) -> Vec<Row> {
        let grid = self.term.grid();
        let history = grid.history_size() as i32;
        (-history..0)
            .map(|line| row_runs(grid, Line(line)))
            .collect()
    }

    pub fn cursor(&self) -> Cursor {
        let point = self.term.grid().cursor.point;
        Cursor {
            row: point.line.0.max(0) as usize,
            col: point.column.0,
            visible: self.term.mode().contains(TermMode::SHOW_CURSOR),
        }
    }

    pub fn snapshot(&self) -> ModelSnapshot {
        ModelSnapshot {
            rows: self.visible_rows(),
            cursor: self.cursor(),
            alt_screen: self.term.mode().contains(TermMode::ALT_SCREEN),
            scrollback_lines: self.term.grid().history_size(),
        }
    }

    /// Damage is consumed by the caller after a frame.
    pub fn reset_damage(&mut self) {
        self.term.reset_damage();
    }
}

fn row_runs(
    grid: &alacritty_terminal::Grid<alacritty_terminal::term::cell::Cell>,
    line: Line,
) -> Row {
    let row = &grid[line];
    let mut runs: Vec<Run> = Vec::new();
    for col in 0..grid.columns() {
        let cell = &row[Column(col)];
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        let style = style_of(cell.fg, cell.bg, cell.flags);
        let text = cell.c.to_string();
        if let Some(last) = runs.last_mut()
            && last.style == style
        {
            last.text.push_str(&text);
        } else {
            runs.push(Run { text, style });
        }
    }
    while runs
        .last()
        .is_some_and(|run| run.text.trim().is_empty() && run.style == Style::default())
    {
        runs.pop();
    }
    Row { runs }
}

fn style_of(fg: Color, bg: Color, flags: Flags) -> Style {
    let inverse = flags.contains(Flags::INVERSE);
    let (fg, bg) = if inverse { (bg, fg) } else { (fg, bg) };
    Style {
        fg: Some(color_of(fg, true)),
        bg: Some(color_of(bg, false)),
        bold: flags.intersects(Flags::BOLD | Flags::BOLD_ITALIC),
        dim: flags.intersects(Flags::DIM | Flags::DIM_BOLD),
        italic: flags.intersects(Flags::ITALIC | Flags::BOLD_ITALIC),
        underline: flags.intersects(Flags::ALL_UNDERLINES),
        hidden: flags.contains(Flags::HIDDEN),
        strikeout: flags.contains(Flags::STRIKEOUT),
    }
}

fn color_of(color: Color, foreground: bool) -> TermColor {
    match color {
        Color::Spec(rgb) => TermColor::Rgb([rgb.r, rgb.g, rgb.b]),
        Color::Indexed(index) => {
            if index < 16 {
                TermColor::Ansi(index)
            } else {
                TermColor::Indexed(index)
            }
        }
        Color::Named(named) => named_color(named, foreground),
    }
}

fn named_color(named: NamedColor, foreground: bool) -> TermColor {
    use NamedColor::*;
    let ansi = match named {
        Black => 0,
        Red => 1,
        Green => 2,
        Yellow => 3,
        Blue => 4,
        Magenta => 5,
        Cyan => 6,
        White => 7,
        BrightBlack => 8,
        BrightRed => 9,
        BrightGreen => 10,
        BrightYellow => 11,
        BrightBlue => 12,
        BrightMagenta => 13,
        BrightCyan => 14,
        BrightWhite | BrightForeground => 15,
        DimBlack => 0,
        DimRed => 1,
        DimGreen => 2,
        DimYellow => 3,
        DimBlue => 4,
        DimMagenta => 5,
        DimCyan => 6,
        DimWhite | DimForeground => 7,
        Foreground | Cursor => {
            return if foreground {
                TermColor::DefaultForeground
            } else {
                TermColor::DefaultBackground
            };
        }
        Background => {
            return if foreground {
                TermColor::DefaultForeground
            } else {
                TermColor::DefaultBackground
            };
        }
    };
    TermColor::Ansi(ansi)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Right,
    Left,
    Home,
    End,
    PageUp,
    PageDown,
    Delete,
    Insert,
    /// Function key, 1-based.
    F(u8),
}

/// Modifier state. AltGr must be passed as control+alt by the UI and never as a shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

pub fn key_to_bytes(key: Key, modifiers: Modifiers, modes: InputModes) -> Vec<u8> {
    let mut out = match key {
        Key::Char(c) => {
            let mut bytes = if modifiers.ctrl && c.is_ascii_alphabetic() {
                vec![(c.to_ascii_lowercase() as u8) - b'a' + 1]
            } else if modifiers.ctrl && c == '[' {
                vec![0x1b]
            } else {
                c.to_string().into_bytes()
            };
            if modifiers.alt {
                bytes.insert(0, 0x1b);
            }
            bytes
        }
        Key::Enter => vec![b'\r'],
        Key::Backspace => vec![0x7f],
        Key::Tab => {
            if modifiers.shift {
                b"\x1b[Z".to_vec()
            } else {
                vec![b'\t']
            }
        }
        Key::Escape => vec![0x1b],
        Key::Up => arrow(b'A', modes.application_cursor, modifiers),
        Key::Down => arrow(b'B', modes.application_cursor, modifiers),
        Key::Right => arrow(b'C', modes.application_cursor, modifiers),
        Key::Left => arrow(b'D', modes.application_cursor, modifiers),
        Key::Home => modified_csi(b'H', modifiers, b"\x1b[H"),
        Key::End => modified_csi(b'F', modifiers, b"\x1b[F"),
        Key::PageUp => modified_tilde(5, modifiers),
        Key::PageDown => modified_tilde(6, modifiers),
        Key::Delete => modified_tilde(3, modifiers),
        Key::Insert => modified_tilde(2, modifiers),
        Key::F(n) => function_key(n, modifiers),
    };
    if modifiers.alt && !matches!(key, Key::Char(_)) && out.first() != Some(&0x1b) {
        out.insert(0, 0x1b);
    }
    out
}

fn arrow(final_byte: u8, application: bool, modifiers: Modifiers) -> Vec<u8> {
    if modifiers.ctrl || modifiers.alt || modifiers.shift {
        modified_csi(final_byte, modifiers, &[0x1b, b'[', final_byte])
    } else if application {
        vec![0x1b, b'O', final_byte]
    } else {
        vec![0x1b, b'[', final_byte]
    }
}

fn xterm_modifier(modifiers: Modifiers) -> u8 {
    1 + u8::from(modifiers.shift) + u8::from(modifiers.alt) * 2 + u8::from(modifiers.ctrl) * 4
}

fn modified_csi(final_byte: u8, modifiers: Modifiers, plain: &[u8]) -> Vec<u8> {
    if modifiers.ctrl || modifiers.alt || modifiers.shift {
        format!("\x1b[1;{}{}", xterm_modifier(modifiers), final_byte as char).into_bytes()
    } else {
        plain.to_vec()
    }
}

fn modified_tilde(number: u8, modifiers: Modifiers) -> Vec<u8> {
    if modifiers.ctrl || modifiers.alt || modifiers.shift {
        format!("\x1b[{number};{}~", xterm_modifier(modifiers)).into_bytes()
    } else {
        format!("\x1b[{number}~").into_bytes()
    }
}

fn function_key(n: u8, modifiers: Modifiers) -> Vec<u8> {
    let plain: &[u8] = match n {
        1 => b"\x1bOP",
        2 => b"\x1bOQ",
        3 => b"\x1bOR",
        4 => b"\x1bOS",
        5 => b"\x1b[15~",
        6 => b"\x1b[17~",
        7 => b"\x1b[18~",
        8 => b"\x1b[19~",
        9 => b"\x1b[20~",
        10 => b"\x1b[21~",
        11 => b"\x1b[23~",
        12 => b"\x1b[24~",
        _ => return Vec::new(),
    };
    if modifiers.ctrl || modifiers.alt || modifiers.shift {
        match n {
            1..=4 => {
                let final_byte = plain[2];
                modified_csi(final_byte, modifiers, plain)
            }
            _ => {
                let text = String::from_utf8_lossy(plain);
                let number = text.trim_start_matches("\x1b[").trim_end_matches('~');
                format!("\x1b[{number};{}~", xterm_modifier(modifiers)).into_bytes()
            }
        }
    } else {
        plain.to_vec()
    }
}

/// Wrap a paste in bracketed-paste markers when the application enabled the mode.
pub fn paste_to_bytes(text: &str, modes: InputModes) -> Vec<u8> {
    let mut out = Vec::new();
    if modes.bracketed_paste {
        out.extend_from_slice(b"\x1b[200~");
    }
    let sanitised: String = text
        .chars()
        .filter(|c| *c != '\u{1b}' && *c != '\u{9b}')
        .collect();
    out.extend_from_slice(sanitised.as_bytes());
    if modes.bracketed_paste {
        out.extend_from_slice(b"\x1b[201~");
    }
    out
}
