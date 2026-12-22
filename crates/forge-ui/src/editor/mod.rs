//! Custom code editor for IDE mode.
//!
//! Boundary shape: files enter as bytes in [`Document::open`], where encoding, binary
//! detection, line endings and a disk [`Stamp`] are established. Inside the editor all
//! positions are rope char indices. [`Editor`] owns cursor/selection state and two
//! worker inputs (highlight and gutter diff). [`EditorView`] is the egui boundary and
//! lays out visible lines only. [`Tabs`] owns the open editor set for the IDE shell.
//!
//! Small public surface for the shell:
//!
//! ```no_run
//! # fn example(ui: &mut egui::Ui, theme: &forge_ui::Theme) -> Result<(), Box<dyn std::error::Error>> {
//! let mut editor = forge_ui::editor::Editor::open("src/main.rs")?;
//! editor.set_agent_base("text before the agent turn");
//! let output = forge_ui::editor::EditorView::show(ui, &mut editor, theme);
//! let _ = output.laid_out_lines;
//! # Ok(())
//! # }
//! ```

mod actions;
pub mod breadcrumbs;
pub mod document;
pub mod find;
pub mod gutter;
pub mod jobs;
pub mod state;
pub mod tabs;
pub mod undo_wire;
pub mod view;

pub use document::{
    DocState, Document, EditError, LineEnding, OpenError, ReadOnlyReason, SaveError, SaveMode,
    SaveOutcome, Stamp, UndoHistory,
};
pub use find::{FindError, FindOptions, FindState, find_matches, replace_all};
pub use gutter::{GutterMark, GutterMarks, compute_gutter_marks};
pub use state::Editor;
pub use tabs::{TabSel, Tabs, TabsOutput, VirtualId, VirtualTab};
pub(crate) use view::token_color;
pub use view::{EditorOutput, EditorView};
