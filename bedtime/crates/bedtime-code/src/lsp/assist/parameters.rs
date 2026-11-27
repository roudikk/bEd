//! Parameter info, as IntelliJ shows it: above a call being typed, each
//! overload's parameters with the one the caret's at picked out. Shown after
//! `(` (the server's trigger characters) or a completed call, and kept
//! current as the typing goes on until the caret leaves the call.
use super::Assist;
use crate::editor::EditorOutput;
use crate::lsp::{
    LanguageQuery, QueryKind, RequestOrigin, ServerActivity, SignatureHelp, cancel_query,
    request_query, signature_context,
};
use bedtime_ui::egui;
use bevy::prelude::*;

/// Overloads listed at once.
const SHOWN: usize = 8;

#[derive(Default)]
pub(super) struct Parameters {
    pending: Option<RequestOrigin>,
    /// Where it was last asked: the revision and caret.
    asked: (u64, usize),
    help: Option<SignatureHelp>,
}

pub(super) fn answered(state: &mut Assist, origin: RequestOrigin, help: Option<SignatureHelp>) {
    let Some(parameters) = &mut state.parameters else {
        return;
    };
    if parameters.pending != Some(origin) {
        return;
    }
    parameters.pending = None;
    match help {
        Some(help) => parameters.help = Some(help),
        // Not in a call (any more).
        None => state.parameters = None,
    }
}

pub(super) fn failed(state: &mut Assist, origin: RequestOrigin) {
    if state
        .parameters
        .as_ref()
        .is_some_and(|p| p.pending == Some(origin))
    {
        state.parameters = None;
    }
}

fn close(world: &mut World, panel: Entity, state: &mut Assist) {
    if state.parameters.take().is_some_and(|p| p.pending.is_some()) {
        cancel_query(world, panel, QueryKind::Signature);
    }
}

/// Open, follow or close `panel`'s parameter info. `dismissed`: Escape, with
/// no completion list for it to close first.
pub(super) fn update(
    world: &mut World,
    panel: Entity,
    output: &EditorOutput,
    state: &mut Assist,
    activity: Option<&ServerActivity>,
    live: bool,
    dismissed: bool,
) {
    let Some(activity) = activity.filter(|a| a.supports_signature_help) else {
        close(world, panel, state);
        return;
    };
    // A snippet's placeholder may be selected: it's still being typed.
    if !live || dismissed {
        close(world, panel, state);
        return;
    }
    let typed = output.typed.as_deref().unwrap_or("");
    let ends = |characters: &[String]| {
        characters
            .iter()
            .find(|c| !typed.is_empty() && typed.ends_with(c.as_str()))
            .cloned()
    };
    let trigger = ends(&activity.signature_triggers);
    let retrigger = ends(&activity.signature_retriggers);
    // A completed call: once its edit's in.
    let completed = state
        .after_accept
        .as_ref()
        .is_some_and(|after| after.parameters && after.edited(output.revision));
    if completed && let Some(after) = &mut state.after_accept {
        after.parameters = false;
    }
    let here = (output.revision, output.selection.head());
    let showing = state.parameters.is_some();
    // Typing a plain character inside an argument keeps the same parameter:
    // only a separator, a bracket, a deletion or moving the caret can change
    // which one is current, so only those ask again (each ask is a round trip
    // a slow server like kotlin-lsp pays for on every keystroke).
    let may_change = typed.is_empty()
        || retrigger.is_some()
        || typed.contains(['(', ')', ',', '<', '>', '[', ']', '{', '}', '"', '\'']);
    let moved = may_change
        && state
            .parameters
            .as_ref()
            .is_some_and(|p| p.pending.is_none() && p.asked != here);
    if !may_change
        && let Some(parameters) = state.parameters.as_mut().filter(|p| p.pending.is_none())
    {
        // Followed, not asked: the next frame mustn't see it as a move.
        parameters.asked = here;
    }
    if !(trigger.is_some() || completed || moved) {
        return;
    }
    let character = trigger.or(retrigger.filter(|_| showing));
    let context = signature_context(character.as_deref(), showing);
    let parameters = state.parameters.get_or_insert_with(Parameters::default);
    match request_query(
        world,
        panel,
        LanguageQuery::Signature {
            byte: here.1,
            context,
        },
    ) {
        Ok(origin) => {
            parameters.pending = Some(origin);
            parameters.asked = here;
        }
        Err(_) => close(world, panel, state),
    }
}

/// Draw it above the caret's line.
pub(super) fn show(ui: &egui::Ui, panel: Entity, state: &Assist, output: &EditorOutput, style: &egui::Style) {
    let Some(help) = state.parameters.as_ref().and_then(|p| p.help.as_ref()) else {
        return;
    };
    let caret = output.caret_rect;
    egui::Area::new(egui::Id::new(("lsp.parameters", panel)))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(caret.left_top() - egui::vec2(0.0, 2.0))
        .constrain_to(ui.ctx().content_rect().shrink(8.0))
        .interactable(false)
        .show(ui.ctx(), |ui| {
            ui.set_style(style.clone());
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let text = ui.visuals().text_color();
                let weak = ui.visuals().weak_text_color();
                let accent = ui.visuals().selection.stroke.color;
                // The active overload first, as it's the one being typed.
                let order = std::iter::once(help.active)
                    .chain((0..help.signatures.len()).filter(|i| *i != help.active));
                for index in order.take(SHOWN) {
                    let signature = &help.signatures[index];
                    let color = if index == help.active { text } else { weak };
                    let format = |color| egui::TextFormat {
                        font_id: font.clone(),
                        color,
                        ..Default::default()
                    };
                    let mut job = egui::text::LayoutJob::default();
                    match &signature.parameter {
                        Some(range) => {
                            let label = &signature.label;
                            job.append(&label[..range.start], 0.0, format(color));
                            job.append(
                                &label[range.clone()],
                                0.0,
                                egui::TextFormat {
                                    underline: egui::Stroke::new(1.0, accent),
                                    ..format(if index == help.active { accent } else { color })
                                },
                            );
                            job.append(&label[range.end..], 0.0, format(color));
                        }
                        None => job.append(&signature.label, 0.0, format(color)),
                    }
                    job.wrap.max_width = (ui.ctx().content_rect().width() - 48.0).max(1.0);
                    ui.label(job);
                }
                if help.signatures.len() > SHOWN {
                    ui.label(
                        egui::RichText::new(format!(
                            "and {} more",
                            help.signatures.len() - SHOWN
                        ))
                        .color(weak),
                    );
                }
            });
        });
}
