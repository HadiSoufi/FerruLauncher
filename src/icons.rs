//! Item icons, extracted from the Shell on a background thread and kept as textures.

use crate::{config::LaunchTarget, shell};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::{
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
    icons: HashMap<String, IconState>,
    requests: Sender<LaunchTarget>,
    loaded: Receiver<(String, Option<shell::IconPixels>)>,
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
                    if loaded_tx.send((target.history_key(), pixels)).is_err() {
                        break;
                    }
                    on_loaded();
                }
            })
            .expect("spawn icon thread");
        Self { icons: HashMap::new(), requests: request_tx, loaded: loaded_rx }
    }

    /// Turns icons finished on the icon thread into textures.
    pub fn receive(&mut self, ctx: &egui::Context) {
        for (key, pixels) in self.loaded.try_iter() {
            let state = match pixels {
                Some(p) => {
                    let image = ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
                    IconState::Ready(ctx.load_texture(&key, image, TextureOptions::LINEAR))
                }
                None => IconState::Missing,
            };
            self.icons.insert(key, state);
        }
    }

    /// Some icon has been asked for and has not arrived yet.
    pub fn loading(&self) -> bool {
        self.icons.values().any(|state| matches!(state, IconState::Loading))
    }

    /// The item's icon if it is loaded; otherwise asks the icon thread for it.
    pub fn get(&mut self, target: &LaunchTarget) -> Option<&TextureHandle> {
        let key = target.history_key();
        if !self.icons.contains_key(&key) {
            self.icons.insert(key.clone(), IconState::Loading);
            let _ = self.requests.send(target.clone());
        }
        match self.icons.get(&key) {
            Some(IconState::Ready(texture)) => Some(texture),
            _ => None,
        }
    }
}
