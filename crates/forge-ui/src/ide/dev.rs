use std::path::Path;

use egui::{CornerRadius, Key, Pos2, Rect, Stroke, vec2};

use crate::drive::AgentControl;
use crate::theme::{Theme, font_medium, font_regular};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DevButtonState {
    #[default]
    Idle,
    Starting,
    Running,
    Exited,
    Failed,
}

impl DevButtonState {
    pub fn label(self) -> &'static str {
        match self {
            DevButtonState::Idle => "▶ Run dev",
            DevButtonState::Starting => "Starting…",
            DevButtonState::Running => "■ Stop dev",
            DevButtonState::Exited => "▶ Run dev",
            DevButtonState::Failed => "▶ Run dev",
        }
    }
}

/// Detect the project's development command. npm `dev` wins over npm `start`; a Rust
/// project without either uses `cargo run`.
pub fn detect_dev_command(root: &Path) -> Option<String> {
    let package_json = root.join("package.json");
    if let Ok(text) = std::fs::read_to_string(package_json)
        && let Ok(json) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(scripts) = json.get("scripts").and_then(serde_json::Value::as_object)
    {
        if scripts
            .get("dev")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|script| !script.trim().is_empty())
        {
            return Some("npm run dev".to_owned());
        }
        if scripts
            .get("start")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|script| !script.trim().is_empty())
        {
            return Some("npm start".to_owned());
        }
    }
    root.join("Cargo.toml")
        .is_file()
        .then(|| "cargo run".to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevPromptAction {
    Editing,
    Run(String),
    Cancel,
}

pub fn show_command_prompt(
    ctx: &egui::Context,
    theme: &Theme,
    anchor: Rect,
    input: &mut String,
) -> DevPromptAction {
    let mut action = DevPromptAction::Editing;
    crate::kit::popup_area(egui::Id::unique("forge-dev-command-prompt"))
        .fixed_pos(Pos2::new(
            anchor.right() - 320.0,
            anchor.bottom() + theme.space.s4,
        ))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme.colors.surface_2)
                .stroke(Stroke::new(1.0, theme.colors.border_strong))
                .corner_radius(CornerRadius::same(theme.radii.r10))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(300.0);
                    ui.label(
                        egui::RichText::new("Dev command")
                            .font(font_medium(theme.text.small))
                            .color(theme.colors.text),
                    );
                    ui.add_space(theme.space.s6);
                    let edit = egui::TextEdit::singleline(input)
                        .font(font_regular(theme.text.small))
                        .hint_text("npm run dev");
                    let response =
                        ui.add_sized(vec2(ui.available_width(), theme.sizes.button), edit);
                    AgentControl::text_input("dev.command", "Dev command").attach(ui, &response);
                    if response.gained_focus() || (!response.has_focus() && input.is_empty()) {
                        response.request_focus();
                    }
                    ui.add_space(theme.space.s8);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("No dev script found")
                                .font(font_regular(theme.text.meta))
                                .color(theme.colors.text_muted),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let run = ui.button("Run");
                            AgentControl::button("dev.start", "Run")
                                .action("terminal.run")
                                .attach(ui, &run);
                            if run.clicked()
                                || (response.has_focus()
                                    && ui.input(|input| input.key_pressed(Key::Enter)))
                            {
                                let command = input.trim().to_owned();
                                if !command.is_empty() {
                                    action = DevPromptAction::Run(command);
                                }
                            }
                            let cancel = ui.button("Cancel");
                            AgentControl::button("dev.cancel", "Cancel").attach(ui, &cancel);
                            if cancel.clicked() || ui.input(|input| input.key_pressed(Key::Escape))
                            {
                                action = DevPromptAction::Cancel;
                            }
                        });
                    });
                });
        });
    action
}
