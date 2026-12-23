//! Test mode's step times: when each named step ended, in milliseconds since the last test
//! command arrived (since the program started, before the first one). `tools/bench.py`
//! reads them with the `step-times` command. Outside test mode nothing is recorded.

use crate::signal::lock;
use std::{
    fmt::Write,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

static RECORDING: AtomicBool = AtomicBool::new(false);
static STEPS: Mutex<Option<Steps>> = Mutex::new(None);

struct Steps {
    started: Instant,
    ended: Vec<(&'static str, Instant)>,
}

/// Forgets the steps so far and counts from now.
pub fn start() {
    *lock(&STEPS) = Some(Steps { started: Instant::now(), ended: Vec::new() });
    RECORDING.store(true, Ordering::Relaxed);
}

/// Records that `step` just ended.
pub fn ended(step: &'static str) {
    if !RECORDING.load(Ordering::Relaxed) {
        return;
    }
    if let Some(steps) = &mut *lock(&STEPS) {
        steps.ended.push((step, Instant::now()));
    }
}

/// The steps in the order they ended, as `name=milliseconds` separated by semicolons.
pub fn report() -> String {
    let mut text = String::new();
    if let Some(steps) = &*lock(&STEPS) {
        for (step, at) in &steps.ended {
            let _ = write!(text, "{step}={:.3};", at.duration_since(steps.started).as_secs_f64() * 1000.0);
        }
    }
    text
}
