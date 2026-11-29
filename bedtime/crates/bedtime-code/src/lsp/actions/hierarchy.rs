//! Call and type hierarchies, as IntelliJ shows them (Ctrl+Alt+H, Ctrl+H):
//! the symbol at the caret at the top, what calls it (or what it calls; its
//! subtypes, or supertypes) under it, each opening to its own the same way.
//! Clicking one goes to it.
use super::*;
use super::super::HierarchyItem;
use bedtime_ui::{BuiltinIcon, theme::color};

/// IntelliJ's Call Hierarchy (Ctrl+Alt+H): who calls the function at the
/// caret, and who calls them.
pub struct CallHierarchy;
impl Action for CallHierarchy {
    const KEY: &'static str = "code.call_hierarchy";
    const LABEL: &'static str = "Call Hierarchy";
}

/// IntelliJ's Type Hierarchy (Ctrl+H): what extends the type at the caret,
/// or what it extends.
pub struct TypeHierarchy;
impl Action for TypeHierarchy {
    const KEY: &'static str = "code.type_hierarchy";
    const LABEL: &'static str = "Type Hierarchy";
}

/// The Hierarchy panel. Not saved with the layout.
#[bedtime_ui::panel]
#[derive(Default)]
pub struct HierarchyPanel {
    /// Calls, rather than types.
    calls: bool,
    /// Callers (else callees); subtypes (else supertypes).
    down: bool,
    /// The editor the requests go through (its server).
    editor: Option<Entity>,
    nodes: Vec<Node>,
    /// The node whose children were asked for.
    waiting: Option<usize>,
    selected: Option<usize>,
}

struct Node {
    item: HierarchyItem,
    depth: usize,
    children: Vec<usize>,
    expanded: bool,
    loaded: bool,
}

pub(super) fn install(app: &mut App) {
    let editing =
        |world: &World, panel: Option<Entity>| panel.is_some_and(|p| server_of(world, p).is_some());
    app.add_action_handler::<CallHierarchy>(
        Handler::new(|world, invocation| {
            let (panel, _) = editor(world, &invocation)?;
            let byte = world.get::<EditorPanel>(panel).unwrap().view.selection().head();
            ask(world, panel, Ask::PrepareCalls { byte })
        })
        .available_when(editing),
    )
    .add_action_handler::<TypeHierarchy>(
        Handler::new(|world, invocation| {
            let (panel, _) = editor(world, &invocation)?;
            let byte = world.get::<EditorPanel>(panel).unwrap().view.selection().head();
            ask(world, panel, Ask::PrepareTypes { byte })
        })
        .available_when(editing),
    );
}

/// The server's answer for `editor`: the symbol to start from, or a node's
/// children.
pub(super) fn answered(world: &mut World, editor: Entity, kind: AskKind, items: Vec<HierarchyItem>) {
    match kind {
        AskKind::PrepareCalls | AskKind::PrepareTypes => {
            let calls = kind == AskKind::PrepareCalls;
            let Some(root) = items.into_iter().next() else {
                tell(
                    world,
                    Notification::info(if calls {
                        "Call Hierarchy: no function here"
                    } else {
                        "Type Hierarchy: no type here"
                    }),
                );
                return;
            };
            let content = HierarchyPanel {
                calls,
                down: true,
                editor: Some(editor),
                nodes: vec![Node {
                    item: root,
                    depth: 0,
                    children: Vec::new(),
                    expanded: true,
                    loaded: false,
                }],
                waiting: None,
                selected: Some(0),
            };
            let Some(layout) = world.bedtime().layouts().active() else {
                return;
            };
            let panel = match world.bedtime().layouts().find::<HierarchyPanel>(layout) {
                Some(panel) => {
                    world.entity_mut(panel).insert(content);
                    let _ = world.bedtime_mut().layouts_mut().focus_panel(panel);
                    panel
                }
                None => {
                    let panel = world.spawn((content, Place::largest())).id();
                    world.flush();
                    panel
                }
            };
            expand(world, panel, 0);
        }
        _ => {
            let Some(layout) = world.bedtime().layouts().active() else {
                return;
            };
            let Some(panel) = world.bedtime().layouts().find::<HierarchyPanel>(layout) else {
                return;
            };
            let Some(mut hierarchy) = world.get_mut::<HierarchyPanel>(panel) else {
                return;
            };
            let Some(at) = hierarchy.waiting.take() else {
                return;
            };
            let depth = hierarchy.nodes[at].depth + 1;
            // A recursive call shows once under itself, not forever.
            let mut children = Vec::new();
            for item in items {
                let index = hierarchy.nodes.len();
                hierarchy.nodes.push(Node {
                    item,
                    depth,
                    children: Vec::new(),
                    expanded: false,
                    loaded: false,
                });
                children.push(index);
            }
            let node = &mut hierarchy.nodes[at];
            node.children = children;
            node.loaded = true;
            node.expanded = true;
        }
    }
}

/// Ask for `node`'s children (callers, subtypes…).
fn expand(world: &mut World, panel: Entity, node: usize) {
    let Some(hierarchy) = world.get::<HierarchyPanel>(panel) else {
        return;
    };
    let Some(editor) = hierarchy.editor else {
        return;
    };
    let item = hierarchy.nodes[node].item.raw.clone();
    let ask_for = if hierarchy.calls {
        Ask::Calls { item, incoming: hierarchy.down }
    } else {
        Ask::Types { item, supertypes: !hierarchy.down }
    };
    world.get_mut::<HierarchyPanel>(panel).unwrap().waiting = Some(node);
    if let Err(error) = ask(world, editor, ask_for) {
        world.get_mut::<HierarchyPanel>(panel).unwrap().waiting = None;
        tell(world, Notification::warning(format!("Hierarchy: {error}")));
    }
}

/// An LSP `SymbolKind`'s icon.
fn icon(kind: u64) -> BuiltinIcon {
    match kind {
        5 | 10 | 23 => BuiltinIcon::Box,
        11 => BuiltinIcon::SymbolInterface,
        6 | 9 | 12 => BuiltinIcon::SymbolFunction,
        7 | 8 | 13 | 14 => BuiltinIcon::SymbolVariable,
        22 => BuiltinIcon::SymbolVariant,
        2 | 3 | 4 => BuiltinIcon::SymbolModule,
        _ => BuiltinIcon::SymbolRule,
    }
}

impl Panel for HierarchyPanel {
    const LABEL: &'static str = "Hierarchy";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        let Some(mut hierarchy) = world.entity_mut(panel).take::<HierarchyPanel>() else {
            return;
        };
        let mut expand_node = None;
        let mut reroot = false;
        let mut open = None;
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                let root_name = hierarchy.nodes.first().map(|node| node.item.name.clone()).unwrap_or_default();
                ui.horizontal(|ui| {
                    let (down, up) = if hierarchy.calls {
                        ("Callers", "Callees")
                    } else {
                        ("Subtypes", "Supertypes")
                    };
                    ui.label(egui::RichText::new(format!(
                        "{} of {root_name}",
                        if hierarchy.down { down } else { up }
                    )).strong());
                    ui.add_space(8.0);
                    if ui.selectable_label(hierarchy.down, down).clicked() && !hierarchy.down {
                        hierarchy.down = true;
                        reroot = true;
                    }
                    if ui.selectable_label(!hierarchy.down, up).clicked() && hierarchy.down {
                        hierarchy.down = false;
                        reroot = true;
                    }
                });
                ui.add_space(6.0);
                let palette = &context.theme.palette;
                let height = bedtime_ui::tree::row_height(context);
                egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    // Depth first, from the top.
                    let mut stack = vec![0usize];
                    while let Some(index) = stack.pop() {
                        let Some(node) = hierarchy.nodes.get(index) else {
                            continue;
                        };
                        let (rect, response) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), height),
                            egui::Sense::click(),
                        );
                        let selected = hierarchy.selected == Some(index);
                        if selected || response.hovered() {
                            let mut fill = palette.text;
                            fill[3] = if selected { 0.12 } else { 0.06 };
                            ui.painter().rect_filled(rect, 4.0, color(fill));
                        }
                        let x = rect.left() + 4.0 + node.depth as f32 * 16.0;
                        let arrow = egui::Rect::from_min_size(
                            egui::pos2(x, rect.top()),
                            egui::vec2(14.0, rect.height()),
                        );
                        let waiting = hierarchy.waiting == Some(index);
                        if !(node.loaded && node.children.is_empty()) {
                            bedtime_ui::paint_chevron(
                                ui.painter(),
                                arrow.center(),
                                if node.expanded || waiting { 1.0 } else { 0.0 },
                                color(palette.muted),
                            );
                        }
                        let side = context.metrics.font_size;
                        context.frame(ui).icon_tinted(
                            icon(node.item.kind),
                            [x + 16.0, rect.center().y - side / 2.0],
                            side,
                            color(palette.accent),
                        );
                        let font = egui::FontId::proportional(context.metrics.font_size);
                        let mut job = egui::text::LayoutJob::default();
                        job.append(&node.item.name, 0.0, egui::TextFormat::simple(font.clone(), color(palette.text)));
                        let place = format!(
                            "  {}:{}",
                            node.item.path.file_name().unwrap_or_default().to_string_lossy(),
                            node.item.line + 1
                        );
                        job.append(&place, 0.0, egui::TextFormat::simple(font.clone(), color(palette.muted)));
                        if !node.item.detail.is_empty() {
                            job.append(
                                &format!("  {}", node.item.detail),
                                0.0,
                                egui::TextFormat::simple(font, color(palette.muted)),
                            );
                        }
                        if waiting {
                            job.append("  …", 0.0, egui::TextFormat::default());
                        }
                        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
                        ui.painter().with_clip_rect(rect).galley(
                            egui::pos2(x + 16.0 + side + 6.0, rect.center().y - galley.size().y / 2.0),
                            galley,
                            color(palette.text),
                        );
                        let on_arrow = response
                            .interact_pointer_pos()
                            .is_some_and(|at| at.x < arrow.right() + 2.0);
                        if response.clicked() && on_arrow {
                            expand_node = Some(index);
                        } else if response.clicked() {
                            hierarchy.selected = Some(index);
                            open = Some(node.item.clone());
                        }
                        if response.double_clicked() {
                            expand_node = Some(index);
                        }
                        if node.expanded {
                            for &child in node.children.iter().rev() {
                                stack.push(child);
                            }
                        }
                    }
                    if hierarchy.nodes.first().is_some_and(|root| root.loaded && root.children.is_empty()) {
                        ui.add_space(6.0);
                        ui.weak(match (hierarchy.calls, hierarchy.down) {
                            (true, true) => "Nothing calls it.",
                            (true, false) => "It calls nothing.",
                            (false, true) => "Nothing extends it.",
                            (false, false) => "It extends nothing.",
                        });
                    }
                });
            });
        if reroot {
            // The other way, from the top again.
            hierarchy.nodes.truncate(1);
            if let Some(root) = hierarchy.nodes.first_mut() {
                root.children.clear();
                root.loaded = false;
                root.expanded = true;
            }
            expand_node = Some(0);
        }
        let expand_now = expand_node.filter(|&index| {
            let node = &mut hierarchy.nodes[index];
            if node.loaded || index == 0 && reroot {
                if !(index == 0 && reroot) {
                    node.expanded = !node.expanded;
                    return false;
                }
            }
            hierarchy.waiting.is_none()
        });
        world.entity_mut(panel).insert(hierarchy);
        if let Some(index) = expand_now {
            expand(world, panel, index);
        }
        if let Some(item) = open {
            world
                .resource_mut::<Asks>()
                .open
                .push((None, item.path.clone(), item.line, item.column));
        }
    }
}
