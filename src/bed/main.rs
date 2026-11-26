// Release builds on Windows are GUI apps: no console window behind them.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use bevy::prelude::*;

fn main() -> AppExit {
    if let Some(exit) = bed::handle_shell_command() {
        return exit;
    }
    App::new()
        .add_plugins((
            bed::default_plugins(),
            bed::BedPlugins,
            bed::runtime::LowLatencyPlugin,
        ))
        .run()
}
