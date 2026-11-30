//! How much of the plan's limits is used: Claude Code reports it with each
//! reply (`rate_limit_event`: each window's share used and when it resets),
//! and bEd keeps the last report (`<cache>/bed/claude-usage.json`) so
//! Settings and the status bar show it before the next one.
use crate::{Claude, ClaudeUsageInStatusBar};
use bedtime_ui::{UiContext, egui};
use bedtime_workbench::persistence::StoreId;
use bedtime_workbench::settings::ui::{columns, row};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One limit: its window, the share used (0 to 1), when it resets (Unix
/// seconds).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub kind: String,
    pub used: f64,
    pub resets_at: Option<i64>,
}

impl Window {
    /// Its name, as Claude Code's /usage says it.
    pub fn name(&self) -> String {
        match self.kind.as_str() {
            "five_hour" => "Current session (5 hours)".into(),
            "seven_day" => "Week (all models)".into(),
            "seven_day_opus" => "Week (Opus)".into(),
            "seven_day_sonnet" => "Week (Sonnet)".into(),
            "overage" => "Extra usage".into(),
            other => other.replace('_', " "),
        }
    }
}

#[derive(Resource, Clone, Debug, Default, Serialize, Deserialize)]
pub struct Usage {
    pub windows: Vec<Window>,
    /// `allowed`, `allowed_warning` or `rejected`.
    pub status: String,
    /// When it was reported (Unix seconds).
    pub at: i64,
}

fn file() -> Option<std::path::PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::home_dir().map(|home| home.join("Library/Caches"))
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".cache")))
    };
    Some(base?.join("bed").join("claude-usage.json"))
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or(0)
}

impl Usage {
    pub fn load() -> Self {
        file()
            .and_then(|file| std::fs::read_to_string(file).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        if cfg!(test) {
            return;
        }
        if let Some(file) = file() {
            if let Some(folder) = file.parent() {
                let _ = std::fs::create_dir_all(folder);
            }
            if let Ok(text) = serde_json::to_string(self) {
                let _ = std::fs::write(file, text);
            }
        }
    }

    /// Take a report (`rate_limit_info`): each window it names replaces the
    /// one kept.
    pub fn take(&mut self, info: &Value) {
        let share = |value: Option<&Value>| {
            value.and_then(Value::as_f64).map(|used| if used > 1.0 { used / 100.0 } else { used })
        };
        let mut windows = Vec::new();
        if let Some(Value::Object(unified)) = info.get("unifiedWindows") {
            for (kind, window) in unified {
                if let Some(used) = share(window.get("utilization")) {
                    windows.push(Window {
                        kind: kind.clone(),
                        used,
                        resets_at: window.get("resetsAt").and_then(Value::as_i64),
                    });
                }
            }
        }
        if let (Some(kind), Some(used)) = (info.get("rateLimitType").and_then(Value::as_str), share(info.get("utilization")))
            && !windows.iter().any(|window| window.kind == kind)
        {
            windows.push(Window {
                kind: kind.to_owned(),
                used,
                resets_at: info.get("resetsAt").and_then(Value::as_i64),
            });
        }
        if let Some(status) = info.get("status").and_then(Value::as_str) {
            self.status = status.to_owned();
        }
        for window in windows {
            match self.windows.iter_mut().find(|kept| kept.kind == window.kind) {
                Some(kept) => *kept = window,
                None => self.windows.push(window),
            }
        }
        let order = |kind: &str| ["five_hour", "seven_day", "seven_day_opus", "seven_day_sonnet"].iter().position(|k| *k == kind).unwrap_or(9);
        self.windows.sort_by_key(|window| order(&window.kind));
        // A window whose reset has passed starts again from nothing.
        self.at = now();
        self.save();
    }

    /// The windows, with any whose reset has passed shown as unused.
    pub fn current(&self) -> Vec<Window> {
        let now = now();
        self.windows
            .iter()
            .map(|window| {
                let mut window = window.clone();
                if window.resets_at.is_some_and(|at| at <= now) {
                    window.used = 0.0;
                    window.resets_at = None;
                }
                window
            })
            .collect()
    }
}

/// When a window resets, as /usage says it ("in 2 h 10 min", "Tue 14:00").
pub fn resets(at: i64) -> String {
    let left = at - now();
    if left <= 0 {
        return "now".into();
    }
    let hours = left / 3600;
    let minutes = (left % 3600) / 60;
    if hours >= 24 {
        format!("in {} d {} h", hours / 24, hours % 24)
    } else if hours > 0 {
        format!("in {hours} h {minutes} min")
    } else {
        format!("in {minutes} min")
    }
}

/// A bar for a window's share used.
pub fn bar(ui: &mut egui::Ui, window: &Window, width: f32) {
    let visuals = ui.visuals().clone();
    let height = ui.text_style_height(&egui::TextStyle::Body) * 0.45;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let radius = height / 2.0;
    ui.painter().rect_filled(rect, radius, visuals.text_color().gamma_multiply(0.12));
    let used = window.used.clamp(0.0, 1.0) as f32;
    let color = if used >= 0.9 {
        visuals.error_fg_color
    } else if used >= 0.75 {
        visuals.warn_fg_color
    } else {
        visuals.selection.stroke.color
    };
    if used > 0.0 {
        let mut filled = rect;
        filled.set_width((rect.width() * used).max(height));
        ui.painter().rect_filled(filled, radius, color);
    }
}

/// Each window: its name, a bar, the share used and when it resets.
pub fn windows(ui: &mut egui::Ui, usage: &Usage) {
    let windows = usage.current();
    if windows.is_empty() {
        ui.weak("Shows after Claude's next reply.");
        return;
    }
    for window in &windows {
        ui.horizontal(|ui| {
            ui.label(window.name());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak(format!("{:.0}% used", window.used * 100.0));
            });
        });
        bar(ui, window, ui.available_width());
        if let Some(at) = window.resets_at {
            ui.weak(format!("Resets {}", resets(at)));
        }
        ui.add_space(6.0);
    }
}

/// Settings' Usage row: the toggle for the status bar, and the windows.
pub fn usage_row(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, layer: StoreId) {
    row::<ClaudeUsageInStatusBar>(ui, world, context, layer, None, |ui, on| {
        ui.checkbox(on, "In the status bar").changed()
    });
    let usage = world.resource::<Usage>().clone();
    ui.add_space(4.0);
    windows(ui, &usage);
    ui.add_space(6.0);
}

/// Settings' Account row: who Claude Code is logged in as, with Log In.
pub fn account_row(ui: &mut egui::Ui, world: &mut World, _context: &UiContext<'_>, _layer: StoreId) {
    let claude = world.resource::<Claude>();
    let account = claude.account.clone();
    let logged_out = claude.logged_out;
    let running = claude.running();
    let missing = claude.missing;
    let description = match &account {
        _ if missing => "Claude Code isn't installed: claude wasn't found.".to_owned(),
        Some(account) if !logged_out && !account.email.is_empty() => {
            let plan = if account.plan.is_empty() { String::new() } else { format!(" · Claude {}", capitalized(&account.plan)) };
            let organization = if account.organization.is_empty() { String::new() } else { format!(" · {}", account.organization) };
            format!("{}{plan}{organization}", account.email)
        }
        _ if logged_out => "Not logged in".to_owned(),
        _ if !running => "Shows once Claude Code starts".to_owned(),
        _ => "Not known".to_owned(),
    };
    let mut log_in = false;
    let mut check = false;
    columns(
        ui,
        "Account",
        Some(description.as_str()),
        |_| {},
        |ui| {
            if logged_out {
                log_in = ui.button("Log In…").clicked();
            } else if !running && !missing {
                check = ui.button("Check").clicked();
            }
            false
        },
        |_| {},
    );
    if log_in {
        crate::session::log_in(world);
    }
    if check {
        crate::session::start(world);
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_report_replaces_its_windows_and_keeps_the_others() {
        let mut usage = Usage {
            windows: vec![Window { kind: "seven_day".into(), used: 0.1, resets_at: Some(i64::MAX) }],
            ..Default::default()
        };
        let info = json!({ "status": "allowed", "rateLimitType": "five_hour", "utilization": 0.34, "resetsAt": i64::MAX });
        usage.take(&info);
        assert_eq!(usage.windows.len(), 2);
        assert_eq!(usage.windows[0].kind, "five_hour");
        assert!((usage.windows[0].used - 0.34).abs() < 1e-9);
        let unified = json!({ "unifiedWindows": { "seven_day": { "utilization": 52, "resetsAt": 1 } } });
        usage.take(&unified);
        assert!((usage.windows[1].used - 0.52).abs() < 1e-9);
        assert_eq!(usage.current()[1].used, 0.0, "a window past its reset is unused");
    }
}
