//! Drawing settings: the rows of settings declared in a section, and the
//! pieces of a settings panel (layer tabs, sections, rows).
//!
//! A panel is usually [`layer_tabs`] then [`sections`]: every setting, in
//! the section it was declared in, with nothing for the app to lay out. An
//! app that wants something else (search, its own arrangement) reads
//! [`SettingsUi`] (`rows`) and draws the rows itself; [`row`], [`columns`]
//! and the markers are the parts.
use crate::BedtimeWorldExt as _;
use crate::settings::{Setting, Settings, SettingsError};
use bedtime_persistence::StoreId;
use bedtime_ui::{BuiltinIcon, UiContext, egui};
use bevy::prelude::*;
use std::{ops::RangeInclusive, sync::Arc};

/// The width of the label column, so every section's controls line up.
pub const LABEL_WIDTH: f32 = 210.0;
/// The width of combo boxes, sliders and text fields.
pub const CONTROL_WIDTH: f32 = 240.0;

/// Draws a whole row for the layer being edited, for settings that need more
/// than an editor (extra buttons, a note).
pub type RowFn = fn(&mut egui::Ui, &mut World, &UiContext<'_>, StoreId);

type EditFn<V> = dyn Fn(&mut egui::Ui, &UiContext<'_>, &mut V) -> bool + Send + Sync;
type DrawRow = Arc<dyn Fn(&mut egui::Ui, &mut World, &UiContext<'_>, StoreId) + Send + Sync>;

/// How a setting is edited.
pub enum SettingUi<V> {
    /// A control for the value, in the standard row. Returns whether it changed
    /// the value.
    Editor(Box<EditFn<V>>),
    /// A row of its own.
    Row(RowFn),
}

impl<V> SettingUi<V> {
    pub fn editor(
        edit: impl Fn(&mut egui::Ui, &UiContext<'_>, &mut V) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self::Editor(Box::new(edit))
    }
}

/// The editors `ui:` entries name.
pub mod editors {
    use super::*;
    use bevy::reflect::{
        FromReflect, PartialReflect, ReflectRef, TypeInfo, Typed,
        enums::{DynamicEnum, DynamicVariant},
    };

    pub fn toggle() -> SettingUi<bool> {
        SettingUi::editor(|ui, context, value| context.frame(ui).toggle(value, "").changed())
    }

    pub fn text() -> SettingUi<String> {
        SettingUi::editor(|ui, _, value| {
            ui.add(egui::TextEdit::singleline(value).desired_width(CONTROL_WIDTH))
                .changed()
        })
    }

    pub fn drag<N: egui::emath::Numeric + Send + Sync + 'static>() -> SettingUi<N> {
        SettingUi::editor(|ui, _, value| ui.add(egui::DragValue::new(value)).changed())
    }

    /// A slider over `range`, showing its value to two decimals by default.
    pub fn slider<N: egui::emath::Numeric>(range: RangeInclusive<N>) -> Slider<N> {
        Slider {
            range,
            suffix: "",
            decimals: 2,
        }
    }

    /// A combo box of a fieldless enum's variants (it must derive `Reflect`).
    pub fn choice<V: Typed + FromReflect + PartialReflect + Send + Sync + 'static>() -> SettingUi<V>
    {
        SettingUi::editor(|ui, _, value: &mut V| {
            let TypeInfo::Enum(info) = V::type_info() else {
                return false;
            };
            let ReflectRef::Enum(current) = value.reflect_ref() else {
                return false;
            };
            let current = current.variant_name().to_owned();
            let mut chosen = current.clone();
            combo(ui, std::any::type_name::<V>(), words(&current), |ui| {
                for name in info.variant_names() {
                    ui.selectable_value(&mut chosen, (*name).to_owned(), words(name));
                }
            });
            if chosen == current {
                return false;
            }
            match V::from_reflect(&DynamicEnum::new(chosen, DynamicVariant::Unit)) {
                Some(new) => {
                    *value = new;
                    true
                }
                None => false,
            }
        })
    }

    /// A row of its own.
    pub fn custom<V>(row: RowFn) -> SettingUi<V> {
        SettingUi::Row(row)
    }

    /// See [`slider`].
    pub struct Slider<N> {
        range: RangeInclusive<N>,
        suffix: &'static str,
        decimals: usize,
    }

    impl<N> Slider<N> {
        /// Text after the value (" pt").
        pub fn suffix(self, suffix: &'static str) -> Self {
            Self { suffix, ..self }
        }
        /// How many decimals the value is shown with.
        pub fn decimals(self, decimals: usize) -> Self {
            Self { decimals, ..self }
        }
    }

    impl<N: egui::emath::Numeric + Send + Sync + 'static> From<Slider<N>> for SettingUi<N> {
        fn from(slider: Slider<N>) -> Self {
            SettingUi::editor(move |ui, _, value| {
                super::slider(
                    ui,
                    value,
                    slider.range.clone(),
                    slider.suffix,
                    slider.decimals,
                )
            })
        }
    }
}

/// Picks an editor from a setting's value type, for `settings!`: a toggle for
/// `bool`, a text field for `String`, a drag value for numbers, a combo box for
/// a fieldless enum that derives `Reflect`, else nothing.
#[doc(hidden)]
pub mod infer {
    use super::{SettingUi, editors};
    use bevy::reflect::{FromReflect, PartialReflect, TypeInfo, Typed};
    use std::marker::PhantomData;

    pub struct Infer<T>(PhantomData<T>);
    impl<T> Infer<T> {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            Self(PhantomData)
        }
    }

    pub trait InferType<T> {
        fn infer(&self) -> Option<SettingUi<T>>;
    }
    pub trait InferEnum<T> {
        fn infer(&self) -> Option<SettingUi<T>>;
    }
    pub trait InferNone<T> {
        fn infer(&self) -> Option<SettingUi<T>>;
    }

    impl InferType<bool> for &&Infer<bool> {
        fn infer(&self) -> Option<SettingUi<bool>> {
            Some(editors::toggle())
        }
    }
    impl InferType<String> for &&Infer<String> {
        fn infer(&self) -> Option<SettingUi<String>> {
            Some(editors::text())
        }
    }
    macro_rules! numbers {
        ($($n:ty),*) => {$(
            impl InferType<$n> for &&Infer<$n> {
                fn infer(&self) -> Option<SettingUi<$n>> {
                    Some(editors::drag())
                }
            }
        )*};
    }
    numbers!(f32, f64, i8, i16, i32, i64, u8, u16, u32, u64, usize, isize);

    impl<T: Typed + FromReflect + PartialReflect + Send + Sync + 'static> InferEnum<T> for &Infer<T> {
        fn infer(&self) -> Option<SettingUi<T>> {
            let TypeInfo::Enum(info) = T::type_info() else {
                return None;
            };
            info.iter()
                .all(|variant| matches!(variant, bevy::reflect::enums::VariantInfo::Unit(_)))
                .then(editors::choice)
        }
    }

    impl<T> InferNone<T> for Infer<T> {
        fn infer(&self) -> Option<SettingUi<T>> {
            None
        }
    }
}

/// One setting row the panel can draw.
pub struct SettingRow {
    pub key: String,
    /// The section it was declared in; `None` isn't in the panel (it's
    /// edited somewhere of its own, or in the settings file).
    pub section: Option<&'static str>,
    pub label: String,
    pub description: Option<&'static str>,
    allowed_in: fn(StoreId) -> bool,
    visible: fn(&World, StoreId) -> bool,
    draw: DrawRow,
}

impl SettingRow {
    /// Whether it's shown while editing `layer`.
    pub fn shown(&self, world: &World, layer: StoreId) -> bool {
        (self.allowed_in)(layer) && (self.visible)(world, layer)
    }

    /// Draw its row for `layer`.
    pub fn draw(
        &self,
        ui: &mut egui::Ui,
        world: &mut World,
        context: &UiContext<'_>,
        layer: StoreId,
    ) {
        (self.draw.clone())(ui, world, context, layer)
    }
}

/// The settings panel's rows, and the order of its sections.
#[derive(Resource, Default)]
pub struct SettingsUi {
    rows: Vec<Arc<SettingRow>>,
    /// Section order: the app's, then first registration.
    order: Vec<&'static str>,
}

impl SettingsUi {
    /// Every registered setting's row, in the order they were registered:
    /// for an app drawing a settings panel of its own.
    pub fn rows(&self) -> &[Arc<SettingRow>] {
        &self.rows
    }

    /// The sections in order, each with its rows: each setting in the
    /// section it was declared in, in the order they were registered. The
    /// sections are in the app's order (`settings_sections`), then the order
    /// their first setting was registered.
    pub fn sections(&self) -> Vec<(&'static str, Vec<Arc<SettingRow>>)> {
        let mut sections: Vec<&'static str> = self.order.clone();
        for section in self.rows.iter().filter_map(|row| row.section) {
            if !sections.contains(&section) {
                sections.push(section);
            }
        }
        sections
            .into_iter()
            .map(|section| {
                let rows = self
                    .rows
                    .iter()
                    .filter(|row| row.section == Some(section))
                    .cloned()
                    .collect();
                (section, rows)
            })
            .filter(|(_, rows): &(_, Vec<_>)| !rows.is_empty())
            .collect()
    }
}

pub trait SettingsUiAppExt {
    /// The order of the settings panel's sections. Sections not listed follow,
    /// in the order their first setting was registered.
    fn settings_sections(&mut self, order: impl IntoIterator<Item = &'static str>) -> &mut Self;
}

impl SettingsUiAppExt for App {
    fn settings_sections(&mut self, order: impl IntoIterator<Item = &'static str>) -> &mut Self {
        self.world_mut().get_resource_or_init::<SettingsUi>().order = order.into_iter().collect();
        self
    }
}

pub(crate) fn register<S: Setting>(app: &mut App) {
    let section = S::SECTION;
    let draw: DrawRow = match S::ui().or_else(S::inferred_ui) {
        Some(SettingUi::Row(row)) => Arc::new(row),
        Some(SettingUi::Editor(edit)) => Arc::new(
            move |ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, layer| {
                self::row::<S>(ui, world, context, layer, None, |ui, value| {
                    edit(ui, context, value)
                })
            },
        ),
        None => Arc::new(
            |ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, layer| {
                self::row::<S>(ui, world, context, layer, None, |ui, _| {
                    ui.weak("Edit in the settings file");
                    false
                })
            },
        ),
    };
    app.world_mut()
        .get_resource_or_init::<SettingsUi>()
        .rows
        .push(Arc::new(SettingRow {
            key: S::key().into_owned(),
            section,
            label: S::label().into_owned(),
            description: S::description(),
            allowed_in: S::allowed_in,
            visible: S::visible,
            draw,
        }));
}

/// Tabs for choosing which layer to edit, shown when there's more than one.
/// `text` gives each tab's text from its layer and label. The choice is kept
/// between frames.
pub fn layer_tabs(
    ui: &mut egui::Ui,
    world: &World,
    text: impl Fn(StoreId, &str) -> String,
) -> Option<StoreId> {
    let settings = world.bedtime().settings();
    let layers: Vec<_> = settings.layers().collect();
    let first = *layers.first()?;
    let id = ui.id().with("settings-layer");
    let mut chosen = ui
        .data(|data| data.get_temp::<StoreId>(id))
        .filter(|layer| layers.contains(layer))
        .unwrap_or(first);
    if layers.len() > 1 {
        // Wrap rather than overflow: an overflowing row would widen everything
        // after it, and the panel would stop scrolling sideways.
        ui.horizontal_wrapped(|ui| {
            for &layer in &layers {
                let label = settings.label(layer).unwrap_or_default();
                ui.selectable_value(&mut chosen, layer, text(layer, label));
            }
        });
    }
    ui.data_mut(|data| data.insert_temp(id, chosen));
    Some(chosen)
}

/// Every section with a row shown for `layer`, in order.
pub fn sections(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, layer: StoreId) {
    sections_matching(ui, world, context, layer, "", None);
}

/// Whether a setting called `label` (described by `description`, saved as
/// `key`) is what `query` looks for: each of its words somewhere in them.
pub fn matches(query: &str, label: &str, description: Option<&str>, key: &str) -> bool {
    let haystack = format!("{label} {} {key}", description.unwrap_or_default()).to_lowercase();
    query
        .split_whitespace()
        .all(|word| haystack.contains(&word.to_lowercase()))
}

/// The sections with a row shown for `layer` and matching `query`, in
/// order, or only `only`: each its settings in a card (under a heading
/// when there are several). Returns the sections drawn.
pub fn sections_matching(
    ui: &mut egui::Ui,
    world: &mut World,
    context: &UiContext<'_>,
    layer: StoreId,
    query: &str,
    only: Option<&str>,
) -> Vec<&'static str> {
    let Some(registry) = world.get_resource::<SettingsUi>() else {
        return Vec::new();
    };
    let sections = registry.sections();
    // Leaves room for the value box beside each slider.
    ui.spacing_mut().slider_width = CONTROL_WIDTH - 76.0;
    let mut drawn = Vec::new();
    for (section, rows) in sections {
        if only.is_some_and(|only| only != section) {
            continue;
        }
        let shown: Vec<_> = rows
            .iter()
            .filter(|row| row.shown(world, layer))
            .filter(|row| {
                query.trim().is_empty()
                    || matches(query, &row.label, row.description, &row.key)
                    || matches(query, section, None, "")
            })
            .collect();
        if shown.is_empty() {
            continue;
        }
        if only.is_none() {
            heading(ui, section);
        }
        card(ui, context, |ui| {
            for row in shown {
                row.draw(ui, world, context, layer);
            }
        });
        drawn.push(section);
    }
    drawn
}

/// Settings grouped on a card: a rounded panel a shade off the background,
/// its rows divided by lines.
pub fn card<R>(ui: &mut egui::Ui, context: &UiContext<'_>, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let palette = &context.theme.palette;
    let fill = bedtime_ui::theme::color(bedtime_ui::theme::mix(palette.panel_background, palette.text, 0.035));
    let stroke = bedtime_ui::theme::color(bedtime_ui::theme::mix(palette.panel_background, palette.text, 0.1));
    ui.data_mut(|d| d.insert_temp(first_row_id(), true));
    let inner = egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, stroke))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(18, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner;
    ui.add_space(8.0);
    inner
}

fn first_row_id() -> egui::Id {
    egui::Id::new("settings-card-first-row")
}

/// A heading over a card, when several sections show (a search).
pub fn heading(ui: &mut egui::Ui, title: &str) -> egui::Rect {
    ui.add_space(18.0);
    let size = ui.style().text_styles[&egui::TextStyle::Body].size * 1.05;
    let response = ui.label(egui::RichText::new(title).size(size).strong());
    ui.add_space(6.0);
    response.rect
}

/// One row, as Zed's settings lay them: the name (then `marker`, such as an
/// override warning) with its description under it at the left, and at the
/// right edge the control, `state` (a reset button) just before it; a line
/// under the row.
pub fn columns<R>(
    ui: &mut egui::Ui,
    label: &str,
    description: Option<&str>,
    marker: impl FnOnce(&mut egui::Ui),
    control: impl FnOnce(&mut egui::Ui) -> R,
    state: impl FnOnce(&mut egui::Ui),
) -> R {
    let width = ui.available_width();
    let row_height = ui.spacing().interact_size.y;
    // How wide the control was last time, to put it against the right edge:
    // by its setting's name, wherever it shows (its section, a search), so a
    // section shown the first time knows it (the panel measures them all
    // as it opens) and isn't drawn once with a guess, then moved.
    let id = egui::Id::new(("setting-control", label));
    let control_width = ui
        .data(|data| data.get_temp::<f32>(id))
        .unwrap_or(CONTROL_WIDTH);
    let reserve = control_width.max(48.0) + 40.0;
    let text_width = width - reserve - 24.0;
    // Too narrow for the name beside the control: the control goes under it
    // (beside, the row would be wider than the card, its start cut off).
    let stacked = text_width < LABEL_WIDTH * 0.8;
    // A line between rows on a card (not above its first).
    let first = ui.data_mut(|d| d.remove_temp::<bool>(first_row_id())).unwrap_or(false);
    if !first {
        let rect = ui.available_rect_before_wrap();
        ui.painter().hline(
            rect.x_range(),
            rect.top(),
            egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color.gamma_multiply(0.7)),
        );
    }
    ui.add_space(12.0);
    if stacked {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add(egui::Label::new(egui::RichText::new(label).color(ui.visuals().strong_text_color())).truncate());
            marker(ui);
        });
        if let Some(description) = description {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(description)
                        .weak()
                        .size(ui.style().text_styles[&egui::TextStyle::Body].size * 0.88),
                )
                .wrap(),
            );
        }
        ui.add_space(6.0);
        // Its parts wrap if even the whole width is too little (a theme's
        // menu and its buttons); its width isn't kept (wrapped, it isn't
        // what it takes beside a name).
        let inner = ui
            .allocate_ui_with_layout(
                egui::vec2(ui.available_width(), row_height),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    let inner = control(ui);
                    state(ui);
                    inner
                },
            )
            .inner;
        ui.add_space(12.0);
        return inner;
    }
    let text_width = text_width.max(LABEL_WIDTH * 0.8);
    let inner = ui
        .horizontal(|ui| {
            ui.set_min_height(row_height);
            ui.allocate_ui_with_layout(
                egui::vec2(text_width, row_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(text_width);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add(egui::Label::new(egui::RichText::new(label).color(ui.visuals().strong_text_color())).truncate());
                        marker(ui);
                    });
                    if let Some(description) = description {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(description)
                                    .weak()
                                    .size(ui.style().text_styles[&egui::TextStyle::Body].size * 0.88),
                            )
                                .wrap(),
                        );
                    }
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let placed = ui.allocate_ui_with_layout(
                    egui::vec2(control_width, row_height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    control,
                );
                let used = placed.response.rect.width().max(1.0);
                if (used - control_width).abs() > 0.5 {
                    ui.data_mut(|data| data.insert_temp(id, used));
                    ui.ctx().request_repaint();
                }
                state(ui);
                placed.inner
            })
            .inner
        })
        .inner;
    ui.add_space(12.0);
    inner
}

/// Setting `S`'s row for `layer`, showing the layer's own value (what it is
/// without the layers above). `edit` draws the control and returns whether it
/// changed the value; `note` follows the row (why a value isn't used, say).
pub fn row<S: Setting>(
    ui: &mut egui::Ui,
    world: &mut World,
    context: &UiContext<'_>,
    layer: StoreId,
    note: Option<String>,
    edit: impl FnOnce(&mut egui::Ui, &mut S::Value) -> bool,
) {
    let settings = world.bedtime().settings();
    let mut value = settings.get_at::<S>(layer);
    let set_here = settings.get_in::<S>(layer).is_some();
    let marks = Marks::new(settings, layer, settings.overridden_above::<S>(layer));
    let label = S::label();
    let mut reset = false;
    let changed = columns(
        ui,
        &label,
        S::description(),
        |ui| marks.overridden(ui, context),
        |ui| edit(ui, &mut value),
        |ui| {
            reset = set_here && marks.reset(ui, context);
            if let Some(note) = note {
                ui.weak(note);
            }
        },
    );
    if changed && let Err(error) = world.bedtime_mut().settings_mut().set::<S>(layer, value) {
        world.write_message(SettingsError(format!("Couldn't change {label}: {error}")));
    }
    if reset && let Err(error) = world.bedtime_mut().settings_mut().clear::<S>(layer) {
        world.write_message(SettingsError(format!("Couldn't reset {label}: {error}")));
    }
}

/// A row's markers for one layer: the warning after its label when a layer
/// above overrides it, and the button that clears the layer's value. Made
/// before drawing, so drawing the row can change the world.
pub struct Marks {
    above: Option<String>,
    below: Option<String>,
}

impl Marks {
    /// `above` is the layer whose value is used instead of `layer`'s, if any
    /// (`Settings::overridden_above`).
    pub fn new(settings: &Settings, layer: StoreId, above: Option<StoreId>) -> Self {
        let label = |store| settings.label(store).map(str::to_owned);
        Self {
            above: above.map(|above| label(above).unwrap_or_else(|| "higher".into())),
            below: settings.below(layer).and_then(label),
        }
    }

    /// After a label: a warning icon when a layer above sets this differently,
    /// so changes here won't show until it's cleared there.
    pub fn overridden(&self, ui: &mut egui::Ui, context: &UiContext<'_>) {
        let Some(above) = &self.above else {
            return;
        };
        let hint = format!(
            "Set differently in the {} settings, which are used instead. \
             Clear it on the {above} tab to use this one.",
            above.to_lowercase()
        );
        let tint = bedtime_ui::theme::color(context.theme.palette.warning);
        let mut frame = context.frame(ui);
        let side = context.metrics.font_size;
        let icon = frame.icon(BuiltinIcon::CircleAlert, side, tint);
        icon.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "Overridden"));
        frame.tooltip(&icon, hint);
    }

    /// A button that clears the layer's value (back to the default, or to the
    /// layer below's). Show it only when the layer holds a value. Returns
    /// whether it was clicked.
    pub fn reset(&self, ui: &mut egui::Ui, context: &UiContext<'_>) -> bool {
        let hint = match &self.below {
            Some(below) => format!("Use the {} value", below.to_lowercase()),
            None => "Reset to default".to_owned(),
        };
        let mut frame = context.frame(ui);
        let response = frame.icon_button_sized(BuiltinIcon::RotateCcw, 14.0);
        frame.tooltip(&response, hint);
        response.clicked()
    }
}

/// A slider with its value shown to `decimals` places. Only the text is
/// rounded: egui writes a slider's value back every frame, and rounding it
/// there would change a setting just by showing it.
pub fn slider<N: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    value: &mut N,
    range: RangeInclusive<N>,
    suffix: &str,
    decimals: usize,
) -> bool {
    let slider = egui::Slider::new(value, range)
        .suffix(suffix)
        .custom_formatter(move |value, _| format!("{value:.decimals$}"));
    ui.add(slider).changed()
}

/// A combo box filling the control column.
pub fn combo(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    selected: impl Into<egui::WidgetText>,
    options: impl FnOnce(&mut egui::Ui),
) {
    egui::ComboBox::from_id_salt(id)
        .width(CONTROL_WIDTH)
        .selected_text(selected)
        .show_ui(ui, options);
}

/// A type name in words: `FontSize` is "Font size".
pub fn words(name: &str) -> String {
    let mut words = String::new();
    for (index, c) in name.char_indices() {
        if c.is_uppercase() && index > 0 {
            words.push(' ');
            words.extend(c.to_lowercase());
        } else {
            words.push(c);
        }
    }
    words
}
