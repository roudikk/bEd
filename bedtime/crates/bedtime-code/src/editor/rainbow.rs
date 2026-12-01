//! Rainbow brackets: each pair coloured by how deeply it's nested, as VS
//! Code's bracket pair colourization and IntelliJ's Rainbow Brackets do.
//! Brackets in strings and comments don't count. The analysis finds them
//! (`Facts::brackets`); `facts` maps them to the text shown.
use bedtime_ui::egui::Color32;

/// VS Code's bracket colours: gold, orchid, blue.
pub(super) const INKS: [Color32; 3] = [
    Color32::from_rgb(0xFF, 0xD7, 0x00),
    Color32::from_rgb(0xDA, 0x70, 0xD6),
    Color32::from_rgb(0x17, 0x9F, 0xFF),
];

/// A bracket's colour at `depth`.
pub(super) fn ink(depth: u32) -> Color32 {
    INKS[depth as usize % INKS.len()]
}
