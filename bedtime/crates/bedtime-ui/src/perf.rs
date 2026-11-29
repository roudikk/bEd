//! Named timings inside a frame, for measuring where the UI pass goes
//! (`bedtime.frames` with `"scopes": true`, tools/perf.py). Off unless
//! something turns it on; off, a scope is one atomic load.
use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

static ON: AtomicBool = AtomicBool::new(false);
static TOTALS: Mutex<Option<HashMap<Cow<'static, str>, (Duration, u64)>>> = Mutex::new(None);

pub fn enable(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Times until dropped, under `name`.
pub fn scope(name: impl Into<Cow<'static, str>>) -> Scope {
    Scope(enabled().then(|| (name.into(), Instant::now())))
}

pub struct Scope(Option<(Cow<'static, str>, Instant)>);

impl Scope {
    /// Ends this one and starts timing `name`.
    pub fn next(&mut self, name: impl Into<Cow<'static, str>>) {
        *self = scope(name);
    }

    /// Ends it now (by value, for a scope a closure can't move out of).
    pub fn take(&mut self) -> Scope {
        Scope(self.0.take())
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        if let Some((name, start)) = self.0.take() {
            let took = start.elapsed();
            let mut totals = TOTALS.lock().unwrap();
            let entry = totals.get_or_insert_default().entry(name).or_default();
            entry.0 += took;
            entry.1 += 1;
        }
    }
}

/// The totals since the last call (time, times entered), by name.
pub fn take() -> HashMap<Cow<'static, str>, (Duration, u64)> {
    TOTALS.lock().unwrap().take().unwrap_or_default()
}
