//! Drive a bedtime app from scripts over the Bevy Remote Protocol (JSON-RPC
//! over HTTP on 127.0.0.1). Bevy's own methods read and write reflected
//! components and resources; this crate adds a few generic ones:
//!
//! | Method | Params | Result |
//! | --- | --- | --- |
//! | `bedtime.status` | | frame count, queued input steps, window size and scale, finished screenshots |
//! | `bedtime.input` | `{"steps": [...]}` | queued; one step per frame (see [`Step`]) |
//! | `bedtime.ui` | | every widget: role, label, value, rect (logical pixels), state |
//! | `bedtime.screenshot` | `{"path": "..."}` | queued; listed in `status` once written |
//! | `bedtime.invoke` | `{"command": "settings.show"}` | runs the command as if from its key |
//! | `bedtime.exit` | | exits the app normally |
//! | `bedtime.pace` | | from now on, updates as it would for a person (see [`ScriptPacing`]) |
//!
//! Scripts start the app with `BEDTIME_AUTOMATION_PORT` set. The app then
//! opens its window unfocused (`AppPlugins` does; an app with its own window
//! asks `bedtime_workbench::driven_by_script`), and it takes no input but
//! the script's, so scripts run without taking over the computer. See
//! `tools/bed.py`.
//!
//! Nothing here is specific to one app or plugin. When a script can't see
//! something, reflect it or label its widget rather than adding a method.
use bevy::prelude::*;

#[cfg(feature = "enabled")]
mod remote;
#[cfg(feature = "enabled")]
pub use remote::Step;

/// The environment variable a script sets to the port to listen on.
pub const PORT_VARIABLE: &str = "BEDTIME_AUTOMATION_PORT";

/// How an app driven by a script updates. A script counts frames and asks
/// between inputs, so the app updates every frame (`continuous`) until the
/// script asks for `bedtime.pace`: then it's paced as for a person, to
/// measure what it costs left alone. It hears no more from the script
/// unless something else wakes it, so that's a script's last request but
/// for ending it.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptPacing {
    pub continuous: bool,
}

/// Listens for scripts when the `enabled` feature is on and the app was started
/// with [`PORT_VARIABLE`] set; otherwise does nothing.
pub struct AutomationPlugin {
    port: Option<u16>,
}

impl AutomationPlugin {
    pub fn from_env() -> Self {
        let port = std::env::var(PORT_VARIABLE).ok().and_then(|port| {
            let parsed = port.parse().ok();
            if parsed.is_none() {
                eprintln!("{PORT_VARIABLE} isn't a port: {port}");
            }
            parsed
        });
        Self {
            port: port.filter(|_| cfg!(feature = "enabled")),
        }
    }

    /// A script is driving the app.
    pub fn active(&self) -> bool {
        self.port.is_some()
    }
}

impl Plugin for AutomationPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(feature = "enabled")]
        if let Some(port) = self.port {
            remote::install(app, port);
        }
        #[cfg(not(feature = "enabled"))]
        let _ = app;
    }
}
