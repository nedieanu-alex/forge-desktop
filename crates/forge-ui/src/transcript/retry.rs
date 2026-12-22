use egui::{RichText, Ui};

use crate::settings::kit::Btn;
use crate::theme::Theme;
use crate::transcript::blocks::TranscriptAction;
use crate::transcript::model::RetryOffer;

pub const RETRY_CONTROL: &str = "transcript.retry";
pub const EDIT_RESEND_CONTROL: &str = "transcript.edit_resend";
pub const RETRY_LABEL: &str = "Retry";
pub const EDIT_RESEND_LABEL: &str = "Edit and resend";
pub const RETRY_HINT: &str = "Retry sends the same message with the same attachments.";

pub fn retry_row(
    ui: &mut Ui,
    theme: &Theme,
    offer: &RetryOffer,
    actions: &mut Vec<TranscriptAction>,
) -> f32 {
    let c = theme.colors;
    let top = ui.cursor().top();
    ui.add_space(theme.space.s6);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s6;
        let retry = Btn::new(RETRY_CONTROL, RETRY_LABEL)
            .primary()
            .small()
            .show(ui, theme);
        if retry.clicked() {
            actions.push(TranscriptAction::Retry {
                prompt: offer.prompt.clone(),
                attachments: offer.attachments.clone(),
            });
        }
        let edit = Btn::new(EDIT_RESEND_CONTROL, EDIT_RESEND_LABEL)
            .small()
            .show(ui, theme);
        if edit.clicked() {
            actions.push(TranscriptAction::EditResend {
                prompt: offer.prompt.clone(),
                attachments: offer.attachments.clone(),
            });
        }
    });
    ui.add_space(theme.space.s4);
    ui.label(
        RichText::new(RETRY_HINT)
            .size(theme.text.meta)
            .color(c.text_muted),
    );
    (ui.cursor().top() - top).max(0.0)
}
