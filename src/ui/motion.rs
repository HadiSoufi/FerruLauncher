//! Movement: values that ease to a new target over a short time instead of jumping, and
//! whether any is still on its way (test mode answers only once nothing moves).
//!
//! Every value lives in egui's memory under an id. The first time a value is asked for it
//! is taken as it is; after that, a new target is reached by easing out from wherever the
//! value was. With Windows' "Animation effects" off, every value jumps.

use eframe::egui::{self, Id};
use std::sync::atomic::{AtomicBool, Ordering};

/// Highlights, hovers and switches.
pub const QUICK: f32 = 0.14;
/// Heights, pages, and the launcher appearing.
pub const NORMAL: f32 = 0.22;

/// Windows' "Animation effects" setting, as of the last showing.
static ENABLED: AtomicBool = AtomicBool::new(true);

/// A value on its way from `from` to `to`, which it reaches `seconds` after `started`.
#[derive(Clone, Copy)]
struct Easing {
    from: f32,
    to: f32,
    started: f64,
    seconds: f32,
}

impl Easing {
    /// The value at time `now`, and whether it has arrived.
    fn at(&self, now: f64) -> (f32, bool) {
        let progress = if self.seconds <= 0.0 { 1.0 } else { ((now - self.started) / f64::from(self.seconds)).clamp(0.0, 1.0) as f32 };
        let eased = 1.0 - (1.0 - progress).powi(3);
        (self.from + (self.to - self.from) * eased, progress >= 1.0)
    }
}

/// A height measured after its contents were laid out, kept for the next frame.
#[derive(Clone, Copy)]
struct Measured(f32);

/// Whether anything eased during this frame without arriving.
#[derive(Clone, Copy, Default)]
struct Moving(bool);

fn moving_id() -> Id {
    Id::unique("motion: something moving")
}

/// Reads Windows' "Animation effects" setting again.
pub fn read_setting() {
    ENABLED.store(crate::window::animations_enabled(), Ordering::Relaxed);
}

/// Forgets where every value was, so each starts where it is first asked to be.
pub fn forget_all(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.remove_by_type::<Easing>();
        d.remove_by_type::<Measured>();
    });
}

/// Call before anything is drawn in a frame.
pub fn start_frame(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(moving_id(), Moving(false)));
}

/// Whether something drawn this frame is still on its way.
pub fn moving(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<Moving>(moving_id())).is_some_and(|m| m.0)
}

/// Marks this frame as moving, and asks for another one.
pub fn keep_moving(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(moving_id(), Moving(true)));
    ctx.request_repaint();
}

/// `target`, eased to from wherever the value under `id` was.
pub fn ease(ctx: &egui::Context, id: Id, target: f32, seconds: f32) -> f32 {
    ease_from(ctx, id, target, target, seconds)
}

/// Like `ease`, but a value asked for the first time starts at `start`.
pub fn ease_from(ctx: &egui::Context, id: Id, start: f32, target: f32, seconds: f32) -> f32 {
    let now = ctx.input(|i| i.time);
    let seconds = if ENABLED.load(Ordering::Relaxed) { seconds } else { 0.0 };
    let easing = ctx.data_mut(|d| {
        let easing = d.get_temp_mut_or_insert_with(id, || Easing { from: start, to: target, started: now, seconds });
        if (easing.to - target).abs() > 0.01 {
            let (current, _) = easing.at(now);
            *easing = Easing { from: current, to: target, started: now, seconds };
        }
        *easing
    });
    let (value, arrived) = easing.at(now);
    if !arrived {
        keep_moving(ctx);
    }
    value
}

/// The value under `id` one frame from now. The glass window's changes sometimes reach
/// the screen a frame after egui's, so the glass is given what a moving shape covers over
/// this frame and the next.
pub fn next_frame(ctx: &egui::Context, id: Id) -> Option<f32> {
    let easing = ctx.data(|d| d.get_temp::<Easing>(id))?;
    let later = ctx.input(|i| i.time + f64::from(i.predicted_dt.max(i.stable_dt).min(0.1)));
    Some(easing.at(later).0)
}

/// 1 while `on`, 0 while not, eased between.
pub fn switch(ctx: &egui::Context, id: Id, on: bool, seconds: f32) -> f32 {
    ease(ctx, id, if on { 1.0 } else { 0.0 }, seconds)
}

/// 1 while the pointer is over `response`, 0 when not, eased between.
pub fn hover(ctx: &egui::Context, response: &egui::Response) -> f32 {
    switch(ctx, response.id.with("hover"), response.hovered(), QUICK)
}

/// Puts the value under `id` at `value` at once; it eases from there to its next target.
pub fn set(ctx: &egui::Context, id: Id, value: f32) {
    let now = ctx.input(|i| i.time);
    ctx.data_mut(|d| d.insert_temp(id, Easing { from: value, to: value, started: now, seconds: 0.0 }));
}

/// The height to show for contents measured under `id`: their height as of last frame,
/// eased to when it changes. None until they have been measured.
pub fn shown_height(ctx: &egui::Context, id: Id) -> Option<f32> {
    let Measured(height) = ctx.data(|d| d.get_temp::<Measured>(id.with("measured")))?;
    Some(ease(ctx, id, height, NORMAL))
}

/// For contents not drawn: when they next are, their height eases up from nothing.
pub fn hidden(ctx: &egui::Context, id: Id) {
    set(ctx, id, 0.0);
    ctx.data_mut(|d| d.insert_temp(id.with("measured"), Measured(0.0)));
}

/// Records the contents' height under `id`, for `shown_height` from the next frame on.
pub fn measure(ctx: &egui::Context, id: Id, height: f32) {
    let key = id.with("measured");
    let before = ctx.data(|d| d.get_temp::<Measured>(key));
    if before.is_none_or(|Measured(h)| (h - height).abs() > 0.01) {
        ctx.data_mut(|d| d.insert_temp(key, Measured(height)));
        if before.is_some() {
            keep_moving(ctx);
        }
    }
}
