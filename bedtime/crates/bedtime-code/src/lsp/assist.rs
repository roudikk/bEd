//! Hover, completions and parameter info in an editor: when to ask the
//! language server, and showing its answers. Answers are taken in `Update`;
//! asking, the menu and the popups happen as the editor draws (`draw`, after
//! the text). An accepted completion is queued into the editor, which checks
//! it is still current before applying it.
mod completions;
pub use completions::{AnchoredCompletions, LocalCompletion, LocalCompletions, anchored_changed};
mod parameters;

use super::{
    DocumentServer, Hover, Intelligence, LanguageQuery, QueryAnswer, QueryKind, RequestOrigin,
    cancel_query,
    go_to_definition, language_activity, query_is_current, request_query,
};
use crate::editor::{EditorOutput, EditorPanel, SymbolHit};
use bedtime_ui::egui;
use bedtime_workbench::{BedtimeWorldExt, DocumentReference, Notification};
use bevy::prelude::*;
use completions::CompletionSession;
use std::time::Duration;

#[derive(Component, Default)]
pub(crate) struct Assist {
    hover_target: Option<(u64, SymbolHit)>,
    hover_origin: Option<RequestOrigin>,
    hover: Option<Hover>,
    hover_rect: Option<egui::Rect>,
    hover_capable: bool,
    hover_armed_at: Option<f64>,
    hover_epoch: u64,
    documentation: Option<super::documentation::Documentation>,
    completion: Option<CompletionSession>,
    after_accept: Option<completions::AfterAccept>,
    parameters: Option<parameters::Parameters>,
    error: Option<String>,
    completion_rect: Option<egui::Rect>,
    documentation_rect: Option<egui::Rect>,
    /// The lists the server gave after `receiver.`, shown at once next time.
    memory: completions::Memory,
    anchored: completions::AnchoredState,
}

/// Whether `panel`'s queries are the editor's own (its answers come here).
pub(crate) fn assists(world: &World, panel: Entity) -> bool {
    world.get::<Assist>(panel).is_some()
}

/// Take an answer to one of the editor's queries.
pub(crate) fn accept(world: &mut World, reply: QueryAnswer) {
    let Some(panel) = Entity::try_from_bits(reply.origin.panel) else {
        return;
    };
    let Some(mut state) = world.get_mut::<Assist>(panel) else {
        return;
    };
    if reply.result.is_ok() {
        state.error = None;
    }
    match reply.result {
        Ok(Intelligence::Hover(hover)) if state.hover_origin == Some(reply.origin) => {
            state.hover = hover;
        }
        Ok(Intelligence::Completion(mut list)) => {
            // Completions of bEd's own for this file (a Gradle script's
            // catalog accessors), first.
            drop(state);
            let local = completions::local(world, panel, &list);
            list.items.splice(0..0, local);
            let Some(mut state) = world.get_mut::<Assist>(panel) else {
                return;
            };
            completions::listed(&mut state, reply.origin, list)
        }
        Ok(Intelligence::Resolved(entry)) => {
            completions::resolved(&mut state, reply.origin, Some(entry))
        }
        Ok(Intelligence::Signature(help)) => parameters::answered(&mut state, reply.origin, help),
        Err(error) => {
            // Optional hover/completion failures stay local to the interaction;
            // they do not turn a healthy synchronized server into an error.
            state.error = Some(error);
            match reply.kind {
                QueryKind::Signature => parameters::failed(&mut state, reply.origin),
                kind => completions::failed(&mut state, reply.origin, kind),
            }
        }
        _ => {}
    }
}

/// How long the pointer rests on a symbol or diagnostic before its hover is
/// asked for: long enough that moving across text doesn't flash popups.
const HOVER_DELAY: f64 = 0.6;

pub(crate) fn draw(
    ui: &mut egui::Ui,
    world: &mut World,
    context: &bedtime_ui::UiContext<'_>,
    panel: Entity,
    output: &EditorOutput,
) {
    let mut state = world.entity_mut(panel).take::<Assist>().unwrap_or_default();
    // Hovers and documentation take the editor's style (its panel's zoom).
    let style = ui.style().clone();
    let body = |style: &egui::Style| egui::TextStyle::Body.resolve(style).size;
    let zoom = body(&style) / body(&ui.ctx().global_style());
    state.completion_rect = output.completion_rect;
    state.documentation_rect = None;
    problem_tip(ui, world, panel, output, &style);
    let activity = language_activity(world, panel);
    // Hovers of diagnostics need no server; asking one needs one (`capable`).
    // None while Cmd/Ctrl is held (a click goes to the definition, the hover
    // would be in its way) or the usages popup is open.
    let eligible = !output.composing
        && !ui.input(|i| i.modifiers.command)
        && !super::actions::usages_open(world, panel);
    // Unless something else answers this click (a Gradle script's `libs.`).
    let claimed = |world: &World, byte: usize| {
        let file = world
            .get::<DocumentReference>(panel)
            .and_then(|reference| world.bedtime().document_file(reference.document()));
        let text = completions::current_text(world, panel);
        file.zip(text).is_some_and(|(file, text)| {
            crate::editor::ClickClaims::claims(world, &file, Some((&text, byte)))
        })
    };
    if let Some(byte) = output.definition_clicked
        && super::server_of(world, panel).is_some()
        && !claimed(world, byte)
    {
        completions::clear(world, panel, &mut state);
        // Usages it brings open below the name clicked.
        if let Some(hit) = &output.hovered_symbol {
            super::actions::remember_click(world, panel, hit.rect.left_bottom() + egui::vec2(0.0, 2.0));
        }
        // On a constructor (Kotlin's `constructor`, a class header's
        // parentheses): where it's called, as IntelliJ shows.
        let text = completions::current_text(world, panel);
        let class = text
            .as_ref()
            .and_then(|text| super::actions::constructor_class_at(&text.to_string(), byte).map(|at| (text.clone(), at)));
        if let Some((text, at)) = class {
            if let Err(error) = super::actions::show_constructions_at(world, panel, &text, at) {
                world
                    .bedtime_mut()
                    .notify(Notification::warning(format!("Constructions: {error}")));
            }
        } else if let Err(error) = go_to_definition(world, panel, byte) {
            world
                .bedtime_mut()
                .notify(Notification::warning(format!("Go to Definition: {error}")));
        }
    }
    // A press on the completion list takes egui's focus from the text for a
    // moment: the list is still the editor's.
    let on_list = output.completion_rect.is_some_and(|list| {
        ui.input(|input| {
            let pointer = &input.pointer;
            // egui forgets where a press began as it's released: there,
            // where it's let go.
            let at = if pointer.any_released() {
                pointer.interact_pos()
            } else {
                pointer.press_origin().filter(|_| pointer.any_down())
            };
            at.is_some_and(|at| list.contains(at))
        })
    });
    let focused = output.response.has_focus() || on_list;
    let now = ui.input(|i| i.time);
    // Escape closes the list first, then the parameter info.
    let listing = state.completion.is_some();
    completions::update(
        ui,
        world,
        panel,
        output,
        &mut state,
        activity.as_deref(),
        // bEd's own completions need no server.
        !output.composing && focused,
        now,
    );
    parameters::update(
        world,
        panel,
        output,
        &mut state,
        activity.as_deref(),
        eligible && focused,
        output.completion_dismissed && !listing,
    );
    // A popup remains readable while the pointer crosses its small attachment gap.
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let inside_hover =
        pointer.is_some_and(|p| state.hover_rect.is_some_and(|r| r.expand(5.0).contains(p)));
    // The server's diagnostics and a linter's (detekt's, a version
    // catalog's), together.
    let shown_diagnostics = |world: &World| {
        let document = world.get::<DocumentReference>(panel)?.document().entity();
        crate::lint::shown(
            world
                .get::<DocumentServer>(document)
                .and_then(|server| server.diagnostics.clone()),
            world.get::<crate::lint::LintDiagnostics>(document),
        )
    };
    let all_diagnostics = shown_diagnostics(world);
    let diagnostic_hit = output.hovered_text.as_ref().filter(|hit| {
        all_diagnostics
            .as_ref()
            .is_some_and(|d| {
                d.revision == output.revision && d.intersecting(hit.range.clone()).next().is_some()
            })
    });
    let target = if inside_hover {
        state.hover_target.clone()
    } else {
        output
            .hovered_symbol
            .clone()
            .or_else(|| diagnostic_hit.cloned())
            .map(|hit| (output.revision, hit))
    };
    let capable = activity.as_ref().is_some_and(|a| a.supports_hover);
    let epoch = activity.as_ref().map_or(0, |a| a.analysis_epoch);
    let refreshed_empty =
        state.hover_origin.is_some() && state.hover.is_none() && epoch != state.hover_epoch;
    let changed = refreshed_empty
        || capable != state.hover_capable
        || match (&target, &state.hover_target) {
            (Some((rev, a)), Some((old, b))) => rev != old || a.range != b.range,
            (None, None) => false,
            _ => true,
        };
    state.hover_capable = capable;
    state.hover_epoch = epoch;
    let now = ui.input(|i| i.time);
    if changed || !eligible || output.completion_dismissed || state.completion.is_some() {
        if state.hover_origin.is_some() {
            cancel_query(world, panel, QueryKind::Hover);
        }
        state.hover = None;
        state.hover_origin = None;
        state.hover_rect = None;
        state.hover_target = target.clone();
        state.hover_armed_at = (eligible
            && state.completion.is_none()
            && !output.completion_dismissed
            && target.is_some())
        .then_some(now);
    } else if let Some(target) = target {
        state.hover_target = Some(target);
    }
    let hover_ready = state
        .hover_armed_at
        .is_some_and(|armed| now - armed >= HOVER_DELAY);
    if let Some(armed) = state.hover_armed_at
        && !hover_ready
    {
        ui.ctx().request_repaint_after(Duration::from_secs_f64(
            (HOVER_DELAY - (now - armed)).max(0.0),
        ));
    }
    if hover_ready
        && state.hover_origin.is_none()
        && capable
        && let Some((_, hit)) = &state.hover_target
        && let Ok(origin) = request_query(world, panel, LanguageQuery::Hover { byte: hit.byte })
    {
        state.hover_origin = Some(origin);
    }
    if let Some(origin) = state.hover_origin
        && !query_is_current(world, &origin, QueryKind::Hover)
    {
        state.hover = None;
        state.hover_target = None;
        state.hover_rect = None;
        state.hover_origin = None;
    }
    let language = world
        .get::<DocumentReference>(panel)
        .and_then(|v| world.get::<DocumentServer>(v.document().entity()))
        .map(|s| s.language.to_owned())
        .unwrap_or_default();
    if state.completion.is_none()
        && let Some((revision, hit)) = &state.hover_target
        && *revision == output.revision
        && eligible
    {
        let diagnostics = all_diagnostics
            .as_ref()
            .filter(|d| d.revision == output.revision)
            .map(|d| {
                d.intersecting(hit.range.clone())
                    .take(16)
                    .map(|d| d.message.to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if hover_ready && (state.hover.is_some() || !diagnostics.is_empty()) {
            if let Some(hover) = &state.hover {
                super::documentation::prepare(&mut state.documentation, &hover.contents, &language);
            } else {
                state.documentation = None;
            }
            let mut go_to = None;
            let result = egui::Area::new(egui::Id::new(("lsp.hover", panel)))
                .order(egui::Order::Foreground)
                .fixed_pos(hit.rect.left_bottom())
                .constrain_to(ui.ctx().content_rect().shrink(8.0))
                .show(ui.ctx(), |ui| {
                    ui.set_style(style.clone());
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        super::documentation::style(ui);
                        ui.set_width((ui.ctx().content_rect().width() - 40.0).min(460.0 * zoom));
                        super::documentation::scroll_area(ui, 480.0 * zoom).show(ui, |ui| {
                            if let Some(documentation) = &mut state.documentation {
                                go_to = documentation.show(ui, context);
                            }
                            for message in &diagnostics {
                                ui.separator();
                                ui.label(message);
                            }
                        });
                    });
                });
            state.hover_rect = Some(result.response.rect);
            if let Some(name) = go_to {
                state.hover = None;
                state.documentation = None;
                if let Err(error) = super::actions::go_to_type(world, panel, name) {
                    world
                        .bedtime_mut()
                        .notify(bedtime_workbench::Notification::warning(format!("Go to Type: {error}")));
                }
            }
        }
    }
    if let Some(session) = &state.completion
        && let Some(index) = world
            .get::<EditorPanel>(panel)
            .and_then(|e| e.view.selected_completion())
        && let Some(&index) = session.shown.get(index)
        && let Some(item) = session.list.as_ref().and_then(|list| list.items.get(index))
        && (!item.detail.is_empty() || !item.documentation.text.is_empty())
    {
        super::documentation::prepare(&mut state.documentation, &item.documentation, &language);
        if let Some(menu) = output.completion_rect {
            let screen = ui.ctx().content_rect().shrink(8.0);
            if let Some(region) = documentation_region(screen, menu) {
                let width = region.width().min(400.0 * zoom) - 16.0;
                let position = if region.right() <= menu.left() {
                    egui::pos2(region.right() - width - 16.0, menu.top())
                } else if region.bottom() <= menu.top() {
                    egui::pos2(
                        menu.left(),
                        region.bottom() - region.height().min(480.0 * zoom),
                    )
                } else {
                    egui::pos2(region.left(), menu.top().max(region.top()))
                };
                let result = egui::Area::new(egui::Id::new(("lsp.completion.docs", panel)))
                    .order(egui::Order::Foreground)
                    .fixed_pos(position)
                    .constrain_to(region)
                    .show(ui.ctx(), |ui| {
                        ui.set_style(style.clone());
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            super::documentation::style(ui);
                            ui.set_width(width.max(100.0));
                            super::documentation::scroll_area(
                                ui,
                                (region.height() - 24.0).min(480.0 * zoom),
                            )
                            .show(ui, |ui| {
                                if !item.detail.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&item.detail).monospace(),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                }
                                if let Some(documentation) = &mut state.documentation {
                                    let _ = documentation.show(ui, context);
                                }
                            });
                        });
                    });
                state.documentation_rect = Some(result.response.rect);
            }
        }
    }
    if state.hover_rect.is_none() && state.documentation_rect.is_none() {
        state.documentation = None;
    }
    parameters::show(ui, panel, &state, output, &style);
    world.entity_mut(panel).insert(state);
}
// Constrain documentation to a region that excludes the suggestion list,
// including narrow windows where it must go above or below the list.
/// The problem F2 went to, its message under the caret while the caret
/// stays there (IntelliJ's error tooltip).
fn problem_tip(ui: &egui::Ui, world: &mut World, panel: Entity, output: &EditorOutput, style: &egui::Style) {
    let Some(mut editor) = world.get_mut::<EditorPanel>(panel) else {
        return;
    };
    let Some((byte, message)) = editor.view.problem_tip.clone() else {
        return;
    };
    if output.selection.head() != byte || output.typed.is_some() {
        editor.view.problem_tip = None;
        return;
    }
    let caret = output.caret_rect;
    egui::Area::new(egui::Id::new(("lsp.problem", panel)))
        .order(egui::Order::Foreground)
        .fixed_pos(caret.left_bottom() + egui::vec2(0.0, 2.0))
        .constrain_to(ui.ctx().content_rect().shrink(8.0))
        .interactable(false)
        .show(ui.ctx(), |ui| {
            ui.set_style(style.clone());
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(460.0);
                ui.label(&message);
            });
        });
}

fn documentation_region(screen: egui::Rect, menu: egui::Rect) -> Option<egui::Rect> {
    let right = egui::Rect::from_min_max(egui::pos2(menu.right() + 8.0, screen.top()), screen.max);
    let left = egui::Rect::from_min_max(screen.min, egui::pos2(menu.left() - 8.0, screen.bottom()));
    if right.width() >= 220.0 {
        return Some(right);
    }
    if left.width() >= 220.0 {
        return Some(left);
    }
    let below =
        egui::Rect::from_min_max(egui::pos2(screen.left(), menu.bottom() + 8.0), screen.max);
    let above = egui::Rect::from_min_max(screen.min, egui::pos2(screen.right(), menu.top() - 8.0));
    let region = if below.height() >= above.height() {
        below
    } else {
        above
    };
    (region.height() >= 80.0).then_some(region)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn documentation_placement_stays_outside_completion_list_at_window_edges() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 640.0));
        for (position, size) in [
            (egui::pos2(590.0, 150.0), egui::vec2(360.0, 240.0)),
            (egui::pos2(10.0, 150.0), egui::vec2(360.0, 240.0)),
            (egui::pos2(100.0, 400.0), egui::vec2(760.0, 230.0)),
        ] {
            let menu = egui::Rect::from_min_size(position, size);
            let region = documentation_region(screen, menu).unwrap();
            assert!(screen.contains_rect(region));
            assert!(!region.intersects(menu));
        }
    }
}
