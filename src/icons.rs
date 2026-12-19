//! Item icons, extracted from the Shell on a background thread and kept as textures.

use crate::{config::LaunchTarget, shell};
use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::mpsc::{self, Receiver, Sender},
};

/// Pixel size icons are extracted at; drawn smaller, they stay sharp on high-DPI screens.
const ICON_PIXELS: i32 = 64;

enum IconState {
    Loading,
    Ready(TextureHandle),
    /// The Shell had no icon for this item.
    Missing,
}

pub struct IconCache {
    icons: RefCell<HashMap<LaunchTarget, IconState>>,
    requests: Sender<LaunchTarget>,
    loaded: Receiver<(LaunchTarget, Option<shell::IconPixels>)>,
}

impl IconCache {
    /// Starts the icon thread. `on_loaded` runs after each icon is ready, to wake the UI.
    pub fn spawn(on_loaded: impl Fn() + Send + 'static) -> Self {
        let (request_tx, request_rx) = mpsc::channel::<LaunchTarget>();
        let (loaded_tx, loaded_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("icons".into())
            .spawn(move || {
                shell::init_com_for_this_thread();
                while let Ok(target) = request_rx.recv() {
                    let pixels = shell::load_icon(&target, ICON_PIXELS);
                    if loaded_tx.send((target, pixels)).is_err() {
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
        for (target, pixels) in self.loaded.try_iter() {
            let state = match pixels {
                Some(p) => {
                    let image = ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
                    IconState::Ready(ctx.load_texture(target.history_key(), image, TextureOptions::LINEAR))
                }
                None => IconState::Missing,
            };
            self.icons.borrow_mut().insert(target, state);
        }
    }

    /// Some icon has been asked for and has not arrived yet.
    pub fn loading(&self) -> bool {
        self.icons.borrow().values().any(|state| matches!(state, IconState::Loading))
    }

    /// The item's icon if it is loaded; otherwise asks the icon thread for it.
    pub fn get(&self, target: &LaunchTarget) -> Option<TextureId> {
        if let Some(state) = self.icons.borrow().get(target) {
            return match state {
                IconState::Ready(texture) => Some(texture.id()),
                IconState::Loading | IconState::Missing => None,
            };
        }
        self.icons.borrow_mut().insert(target.clone(), IconState::Loading);
        let _ = self.requests.send(target.clone());
        None
    }
}
