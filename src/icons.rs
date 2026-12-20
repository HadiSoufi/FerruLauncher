//! Item icons, extracted from the Shell on a background thread and kept as textures, each
//! at the pixel width it is drawn at, so one texture pixel lands on one screen pixel.

use crate::{config::LaunchTarget, shell};
use eframe::egui::{self, ColorImage, Pos2, Rect, TextureHandle, TextureId, TextureOptions, pos2, vec2};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::mpsc::{self, Receiver, Sender},
};

/// Where an icon `points` wide centred on `center` is drawn: its square moved onto whole
/// pixels, and its width in pixels, which is the width to fetch it at.
pub fn icon_square(center: Pos2, points: f32, pixels_per_point: f32) -> (Rect, u32) {
    let pixels = pixel_width(points, pixels_per_point) as f32;
    let left = (center.x * pixels_per_point - pixels / 2.0).round();
    let top = (center.y * pixels_per_point - pixels / 2.0).round();
    let side = pixels / pixels_per_point;
    let rect = Rect::from_min_size(pos2(left / pixels_per_point, top / pixels_per_point), vec2(side, side));
    (rect, pixels as u32)
}

/// The width in pixels of an icon `points` wide.
pub fn pixel_width(points: f32, pixels_per_point: f32) -> u32 {
    (points * pixels_per_point).round().max(1.0) as u32
}

/// An item's icon at one pixel width.
type IconKey = (LaunchTarget, u32);

enum IconState {
    Loading,
    Ready(TextureHandle),
    /// The Shell had no icon for this item.
    Missing,
}

pub struct IconCache {
    icons: RefCell<HashMap<IconKey, IconState>>,
    requests: Sender<IconKey>,
    loaded: Receiver<(IconKey, Option<shell::IconPixels>)>,
}

impl IconCache {
    /// Starts the icon thread. `on_loaded` runs after each icon is ready, to wake the UI.
    pub fn spawn(on_loaded: impl Fn() + Send + 'static) -> Self {
        let (request_tx, request_rx) = mpsc::channel::<IconKey>();
        let (loaded_tx, loaded_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("icons".into())
            .spawn(move || {
                shell::init_com_for_this_thread();
                while let Ok((target, width)) = request_rx.recv() {
                    let pixels = shell::load_icon(&target, width as i32);
                    if loaded_tx.send(((target, width), pixels)).is_err() {
                        break;
                    }
                    on_loaded();
                }
            })
            .expect("spawn icon thread");
        Self { icons: RefCell::default(), requests: request_tx, loaded: loaded_rx }
    }

    /// Turns icons finished on the icon thread into textures.
    pub fn receive(&self, ctx: &egui::Context) {
        for (key, pixels) in self.loaded.try_iter() {
            let state = match pixels {
                Some(p) => {
                    let image = ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
                    let name = format!("{} at {} px", key.0.history_key(), key.1);
                    IconState::Ready(ctx.load_texture(name, image, TextureOptions::LINEAR))
                }
                None => IconState::Missing,
            };
            self.icons.borrow_mut().insert(key, state);
        }
    }

    /// Some icon has been asked for and has not arrived yet.
    pub fn loading(&self) -> bool {
        self.icons.borrow().values().any(|state| matches!(state, IconState::Loading))
    }

    /// The item's icon at this pixel width if it is loaded; otherwise asks the icon thread
    /// for it.
    pub fn get(&self, target: &LaunchTarget, pixel_width: u32) -> Option<TextureId> {
        let key = (target.clone(), pixel_width);
        if let Some(state) = self.icons.borrow().get(&key) {
            return match state {
                IconState::Ready(texture) => Some(texture.id()),
                IconState::Loading | IconState::Missing => None,
            };
        }
        self.icons.borrow_mut().insert(key.clone(), IconState::Loading);
        let _ = self.requests.send(key);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_square_covers_whole_pixels_at_its_fetched_width() {
        for pixels_per_point in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let (rect, width) = icon_square(pos2(100.3, 47.5), 30.0, pixels_per_point);
            assert_eq!(width, (30.0 * pixels_per_point as f32).round() as u32);
            for edge in [rect.left(), rect.top(), rect.right(), rect.bottom()] {
                let in_pixels = edge * pixels_per_point;
                assert!((in_pixels - in_pixels.round()).abs() < 1e-3, "edge {edge} at {pixels_per_point}x is between pixels");
            }
            assert!((rect.width() * pixels_per_point - width as f32).abs() < 1e-3);
            assert!((rect.center().x - 100.3).abs() <= 0.5 / pixels_per_point + 1e-3);
        }
    }
}
