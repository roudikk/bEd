//! Keys for the code actions, as keymaps an app can choose with
//! `add_keymap` (the actions themselves have none).
use bedtime_workbench::{KeyChord, Keymap, Modifiers};
use bevy::input::keyboard::KeyCode;

const fn keys(modifiers: Modifiers, key: KeyCode) -> KeyChord {
    KeyChord::new(modifiers, key)
}
const NONE: Modifiers = Modifiers::NONE;
const PRIMARY: Modifiers = Modifiers::PRIMARY;
const ALT: Modifiers = Modifiers::ALT;
const SHIFT: Modifiers = Modifiers::SHIFT;
const PRIMARY_ALT: Modifiers = PRIMARY.union(ALT);
const PRIMARY_SHIFT: Modifiers = PRIMARY.union(SHIFT);
const SHIFT_ALT: Modifiers = SHIFT.union(ALT);
/// Expand/Shrink Selection: Ctrl+Shift+Cmd on macOS, where Shift+Alt+arrows
/// select by word.
const EXPAND: Modifiers = if cfg!(target_os = "macos") {
    Modifiers::CONTROL.union(SHIFT).union(Modifiers::META)
} else {
    SHIFT_ALT
};
/// Fold/Unfold: Cmd+Alt on macOS, Ctrl+Shift elsewhere.
const FOLD: Modifiers = if cfg!(target_os = "macos") {
    PRIMARY_ALT
} else {
    PRIMARY_SHIFT
};

const BACK: &[KeyChord] = if cfg!(target_os = "macos") {
    &[
        keys(PRIMARY, KeyCode::BracketLeft),
        keys(Modifiers::CONTROL, KeyCode::Minus),
    ]
} else {
    &[
        keys(PRIMARY_ALT, KeyCode::ArrowLeft),
        keys(ALT, KeyCode::ArrowLeft),
    ]
};
const FORWARD: &[KeyChord] = if cfg!(target_os = "macos") {
    &[
        keys(PRIMARY, KeyCode::BracketRight),
        keys(Modifiers::CONTROL.union(SHIFT), KeyCode::Minus),
    ]
} else {
    &[
        keys(PRIMARY_ALT, KeyCode::ArrowRight),
        keys(ALT, KeyCode::ArrowRight),
    ]
};

/// Resume Program: F9, and on macOS IntelliJ's Cmd+Alt+R too.
const RESUME: &[KeyChord] = if cfg!(target_os = "macos") {
    &[keys(NONE, KeyCode::F9), keys(PRIMARY_ALT, KeyCode::KeyR)]
} else {
    &[keys(NONE, KeyCode::F9)]
};

/// VS Code's keys, where they can be had. Alt with a letter types a
/// character on macOS, so Add Cursors to Line Ends is Cmd/Ctrl+Alt+I (not
/// Shift+Alt+I) and Toggle Block Comment Cmd/Ctrl+Shift+/ (not Shift+Alt+A).
/// Toggle Fold, Fold All and Unfold All have none: VS Code's are two-key
/// sequences.
pub const VSCODE: &Keymap = &[
    // Selection.
    ("editor.select_line", &[keys(PRIMARY, KeyCode::KeyL)]),
    (
        "editor.add_caret_above",
        &[keys(PRIMARY_ALT, KeyCode::ArrowUp)],
    ),
    (
        "editor.add_caret_below",
        &[keys(PRIMARY_ALT, KeyCode::ArrowDown)],
    ),
    (
        "editor.add_next_occurrence",
        &[keys(PRIMARY, KeyCode::KeyD)],
    ),
    (
        "editor.select_all_occurrences",
        &[keys(PRIMARY_SHIFT, KeyCode::KeyL)],
    ),
    (
        "editor.add_carets_to_line_ends",
        &[keys(PRIMARY_ALT, KeyCode::KeyI)],
    ),
    (
        "editor.expand_selection",
        &[keys(EXPAND, KeyCode::ArrowRight)],
    ),
    (
        "editor.shrink_selection",
        &[keys(EXPAND, KeyCode::ArrowLeft)],
    ),
    (
        "editor.jump_to_bracket",
        &[keys(PRIMARY_SHIFT, KeyCode::Backslash)],
    ),
    // Lines.
    ("editor.delete_line", &[keys(PRIMARY_SHIFT, KeyCode::KeyK)]),
    ("editor.copy_line_up", &[keys(SHIFT_ALT, KeyCode::ArrowUp)]),
    (
        "editor.copy_line_down",
        &[keys(SHIFT_ALT, KeyCode::ArrowDown)],
    ),
    ("editor.move_line_up", &[keys(ALT, KeyCode::ArrowUp)]),
    // Changes since the last commit: VS Code's Alt+F5 and IntelliJ's
    // Ctrl+Alt+Shift+arrows; IntelliJ's Rollback Lines.
    (
        "editor.next_change",
        &[
            keys(ALT, KeyCode::F5),
            keys(PRIMARY_ALT.union(SHIFT), KeyCode::ArrowDown),
        ],
    ),
    (
        "editor.previous_change",
        &[
            keys(SHIFT_ALT, KeyCode::F5),
            keys(PRIMARY_ALT.union(SHIFT), KeyCode::ArrowUp),
        ],
    ),
    ("editor.revert_change", &[keys(PRIMARY_ALT, KeyCode::KeyZ)]),
    // VS Code's Rewrap.
    ("editor.fill_paragraph", &[keys(ALT, KeyCode::KeyQ)]),
    // VS Code's Column (box) Select: Ctrl+Shift+Alt and the arrows; up and
    // down on its page keys, as IntelliJ's Next/Previous Change have the
    // arrows.
    ("editor.column_select_up", &[keys(PRIMARY_SHIFT.union(ALT), KeyCode::PageUp)]),
    ("editor.column_select_down", &[keys(PRIMARY_SHIFT.union(ALT), KeyCode::PageDown)]),
    ("editor.column_select_left", &[keys(PRIMARY_SHIFT.union(ALT), KeyCode::ArrowLeft)]),
    ("editor.column_select_right", &[keys(PRIMARY_SHIFT.union(ALT), KeyCode::ArrowRight)]),
    // IntelliJ's Toggle Case.
    ("editor.toggle_case", &[keys(PRIMARY_SHIFT, KeyCode::KeyU)]),
    ("editor.move_line_down", &[keys(ALT, KeyCode::ArrowDown)]),
    (
        "editor.insert_line_above",
        &[keys(PRIMARY_SHIFT, KeyCode::Enter)],
    ),
    ("editor.insert_line_below", &[keys(PRIMARY, KeyCode::Enter)]),
    (
        "editor.join_lines",
        &[keys(Modifiers::CONTROL, KeyCode::KeyJ)],
    ),
    (
        "editor.indent_lines",
        &[keys(PRIMARY, KeyCode::BracketRight)],
    ),
    (
        "editor.outdent_lines",
        &[keys(PRIMARY, KeyCode::BracketLeft)],
    ),
    (
        "editor.toggle_line_comment",
        &[keys(PRIMARY, KeyCode::Slash)],
    ),
    (
        "editor.toggle_block_comment",
        &[keys(PRIMARY_SHIFT, KeyCode::Slash)],
    ),
    // Folding.
    ("editor.fold", &[keys(FOLD, KeyCode::BracketLeft)]),
    ("editor.unfold", &[keys(FOLD, KeyCode::BracketRight)]),
    (
        "editor.format_and_save",
        &[keys(PRIMARY_ALT, KeyCode::KeyS)],
    ),
    // Language servers.
    // F12 and Shift+F12 as VS Code has them; Ctrl/Cmd+B and Alt+F7 as
    // IntelliJ does.
    (
        "code.go_to_definition",
        &[keys(NONE, KeyCode::F12), keys(PRIMARY, KeyCode::KeyB)],
    ),
    (
        "code.find_references",
        &[keys(SHIFT, KeyCode::F12), keys(ALT, KeyCode::F7)],
    ),
    // IntelliJ's Quick Definition.
    ("code.quick_definition", &[keys(PRIMARY_SHIFT, KeyCode::KeyI)]),
    // IntelliJ's Go to Implementation.
    ("code.go_to_implementation", &[keys(PRIMARY_ALT, KeyCode::KeyB)]),
    // IntelliJ's Type Hierarchy (Ctrl+H) and Call Hierarchy (Ctrl+Alt+H;
    // VS Code's Shift+Alt+H).
    ("code.type_hierarchy", &[keys(PRIMARY, KeyCode::KeyH)]),
    ("code.call_hierarchy", &[keys(PRIMARY_ALT, KeyCode::KeyH), keys(SHIFT_ALT, KeyCode::KeyH)]),
    // IntelliJ's Go to Type Declaration and Go to Super Method.
    ("code.go_to_type_definition", &[keys(PRIMARY_SHIFT, KeyCode::KeyB)]),
    ("code.go_to_super", &[keys(PRIMARY, KeyCode::KeyU)]),
    // IntelliJ's Rename (Shift+F6).
    ("code.rename", &[keys(SHIFT, KeyCode::F6)]),
    // IntelliJ's Next / Previous Highlighted Error.
    ("code.next_problem", &[keys(NONE, KeyCode::F2)]),
    ("code.previous_problem", &[keys(SHIFT, KeyCode::F2)]),
    // IntelliJ's Show Context Actions (Alt+Enter) and VS Code's Quick Fix.
    (
        "code.actions",
        &[keys(ALT, KeyCode::Enter), keys(PRIMARY, KeyCode::Period)],
    ),
    // IntelliJ's Reformat Code (Cmd/Ctrl+Alt+L: with Cmd or Ctrl, Alt types
    // nothing). (VS Code's Ctrl+Shift+I is IntelliJ's Quick Definition here.)
    (
        "code.format",
        &[keys(PRIMARY_ALT, KeyCode::KeyL)],
    ),
    // IntelliJ's Optimize Imports.
    ("code.optimize_imports", &[keys(PRIMARY_ALT, KeyCode::KeyO)]),
    // Structure.
    // Go to Symbol in the file: VS Code's Ctrl+Shift+O and IntelliJ's File
    // Structure (Ctrl+F12).
    (
        "code.go_to_symbol",
        &[keys(PRIMARY_SHIFT, KeyCode::KeyO), keys(PRIMARY, KeyCode::F12)],
    ),
    // Go to Line (IntelliJ's and VS Code's Ctrl+G) and IntelliJ's Recent
    // Files (Ctrl+E).
    ("code.go_to_line", &[keys(PRIMARY, KeyCode::KeyG)]),
    ("code.recent_files", &[keys(PRIMARY, KeyCode::KeyE)]),
    ("code.recent_locations", &[keys(PRIMARY_SHIFT, KeyCode::KeyE)]),
    // IntelliJ's New Scratch File.
    ("code.new_scratch_file", &[keys(PRIMARY_SHIFT.union(ALT), KeyCode::Insert)]),
    // The switcher: Ctrl+Tab (Control on macOS too, as there).
    ("code.switcher", &[keys(Modifiers::CONTROL, KeyCode::Tab)]),
    // Back and Forward: IntelliJ's keys and VS Code's. The keyboard's own
    // Back and Forward keys and the mouse's side buttons go there too.
    ("code.navigate_back", BACK),
    ("code.navigate_forward", FORWARD),
    // Run Again: the last run, whatever it was (a test too).
    ("gradle.run_again", &[keys(PRIMARY, KeyCode::KeyT)]),
    // The debugger, with IntelliJ's keys: Debug, breakpoints, then the
    // stepping keys of a suspended program.
    ("debug.debug", &[keys(SHIFT, KeyCode::F9)]),
    ("debug.toggle_breakpoint", &[keys(PRIMARY, KeyCode::F8)]),
    ("debug.view_breakpoints", &[keys(PRIMARY_SHIFT, KeyCode::F8)]),
    ("debug.resume", RESUME),
    ("debug.stop", &[keys(PRIMARY, KeyCode::F2)]),
    ("debug.step_over", &[keys(NONE, KeyCode::F8)]),
    ("debug.step_into", &[keys(NONE, KeyCode::F7)]),
    ("debug.step_out", &[keys(SHIFT, KeyCode::F8)]),
    ("debug.run_to_cursor", &[keys(ALT, KeyCode::F9)]),
];
