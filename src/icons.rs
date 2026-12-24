//! Item icons, extracted from the Shell on background threads from each icon's largest
//! image and kept as textures, each scaled to the pixel width it is drawn at, so one
//! texture pixel lands on one screen pixel.

use crate::{config::LaunchTarget, shell, signal::lock, step_times};
use egui::{ColorImage, Pos2, Rect, TextureHandle, TextureId, TextureOptions, pos2, vec2};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, Receiver},
    },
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

/// `source` scaled to `width` pixels square, with colour weighted by alpha so clear
/// pixels lend none. Shrinking, each output pixel averages the source pixels it covers,
/// weighted by how much of each; growing, it blends the two nearest (bilinear).
fn resample(source: &shell::IconPixels, width: usize) -> shell::IconPixels {
    let premultiplied: Vec<[f32; 4]> = source
        .rgba
        .chunks_exact(4)
        .map(|px| {
            let a = px[3] as f32 / 255.0;
            [px[0] as f32 * a, px[1] as f32 * a, px[2] as f32 * a, px[3] as f32]
        })
        .collect();
    let across = resample_axis(&premultiplied, source.width, source.height, width, true);
    let both = resample_axis(&across, width, source.height, width, false);
    let rgba = both
        .iter()
        .flat_map(|&[r, g, b, a]| {
            let unpremultiply = |c: f32| if a <= 0.0 { 0.0 } else { (c * 255.0 / a).clamp(0.0, 255.0) };
            [unpremultiply(r), unpremultiply(g), unpremultiply(b), a.clamp(0.0, 255.0)].map(|c| c.round() as u8)
        })
        .collect();
    shell::IconPixels { width, height: width, rgba }
}

/// Scales a `width` by `height` grid along x (`horizontal`) or y to `to` pixels.
fn resample_axis(pixels: &[[f32; 4]], width: usize, height: usize, to: usize, horizontal: bool) -> Vec<[f32; 4]> {
    let from = if horizontal { width } else { height };
    let scale = from as f32 / to as f32;
    let weights: Vec<Vec<(usize, f32)>> = (0..to)
        .map(|i| {
            let taps: Vec<(usize, f32)> = if scale >= 1.0 {
                let (start, end) = (i as f32 * scale, (i + 1) as f32 * scale);
                (start.floor() as usize..(end.ceil() as usize).min(from))
                    .map(|j| (j, (end.min(j as f32 + 1.0) - start.max(j as f32)).max(0.0)))
                    .collect()
            } else {
                let center = ((i as f32 + 0.5) * scale - 0.5).clamp(0.0, (from - 1) as f32);
                let below = center.floor() as usize;
                let above = (below + 1).min(from - 1);
                let toward_above = center - below as f32;
                vec![(below, 1.0 - toward_above), (above, toward_above)]
            };
            let total: f32 = taps.iter().map(|&(_, w)| w).sum();
            taps.into_iter().filter(|&(_, w)| w > 0.0).map(|(j, w)| (j, w / total)).collect()
        })
        .collect();
    let (out_width, out_height) = if horizontal { (to, height) } else { (width, to) };
    let mut out = vec![[0.0f32; 4]; out_width * out_height];
    for y in 0..out_height {
        for x in 0..out_width {
            let (i, line) = if horizontal { (x, y) } else { (y, x) };
            let mut sum = [0.0f32; 4];
            for &(j, w) in &weights[i] {
                let px = if horizontal { pixels[line * width + j] } else { pixels[j * width + line] };
                for c in 0..4 {
                    sum[c] += px[c] * w;
                }
            }
            out[y * out_width + x] = sum;
        }
    }
    out
}

/// An item's icon at one pixel width.
type IconKey = (LaunchTarget, u32);

/// Fetching an icon takes the Shell about 40 ms the first time. Three threads fetch them
/// nearly three times as fast as one; a fourth gains nothing.
const FETCHING_THREADS: usize = 3;

enum IconState {
    Ready(TextureHandle),
    /// The Shell had no icon for this item.
    Missing,
}

/// The icons to fetch, shared with the fetching threads.
#[derive(Default)]
struct Queue {
    /// The icons the last frame lacked, in the order it drew them.
    wanted: VecDeque<IconKey>,
    /// Being fetched, or fetched and not yet turned into a texture.
    fetching: HashSet<IconKey>,
}

#[derive(Default)]
struct SharedQueue {
    queue: Mutex<Queue>,
    icon_wanted: Condvar,
}

impl SharedQueue {
    /// Waits for an icon to fetch.
    fn take(&self) -> IconKey {
        let mut queue = self.icon_wanted.wait_while(lock(&self.queue), |queue| queue.wanted.is_empty()).unwrap_or_else(|e| e.into_inner());
        let key = queue.wanted.pop_front().expect("an icon is wanted");
        queue.fetching.insert(key.clone());
        key
    }
}

pub struct IconCache {
    icons: RefCell<HashMap<IconKey, IconState>>,
    shared: Arc<SharedQueue>,
    fetched: Receiver<(IconKey, Option<shell::IconPixels>)>,
}

impl IconCache {
    /// Starts the fetching threads. `on_fetched` runs after each icon is ready, to wake
    /// the UI.
    pub fn spawn(on_fetched: impl Fn() + Clone + Send + 'static) -> Self {
        let shared = Arc::new(SharedQueue::default());
        let (fetched_tx, fetched) = mpsc::channel();
        for _ in 0..FETCHING_THREADS {
            let (shared, fetched_tx, on_fetched) = (shared.clone(), fetched_tx.clone(), on_fetched.clone());
            std::thread::Builder::new()
                .name("icons".into())
                .spawn(move || {
                    shell::init_com_for_this_thread();
                    shell::set_up_icon_list();
                    loop {
                        let (target, width) = shared.take();
                        let pixels = shell::load_largest_icon(&target).map(|image| resample(&image, width as usize));
                        step_times::ended("icon loaded");
                        if fetched_tx.send(((target, width), pixels)).is_err() {
                            break;
                        }
                        on_fetched();
                    }
                })
                .expect("spawn icon thread");
        }
        Self { icons: RefCell::default(), shared, fetched }
    }

    /// Call before each frame: turns the fetched icons into textures, and forgets which
    /// icons the last frame wanted, so those no longer drawn are not fetched.
    pub fn start_frame(&self, ctx: &egui::Context) {
        let mut queue = lock(&self.shared.queue);
        queue.wanted.clear();
        for (key, pixels) in self.fetched.try_iter() {
            let state = match pixels {
                Some(p) => {
                    let image = ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
                    let name = format!("{} at {} px", key.0.history_key(), key.1);
                    IconState::Ready(ctx.load_texture(name, image, TextureOptions::LINEAR))
                }
                None => IconState::Missing,
            };
            queue.fetching.remove(&key);
            self.icons.borrow_mut().insert(key, state);
        }
    }

    /// Some icon the last frame drew has not arrived yet.
    pub fn loading(&self) -> bool {
        let queue = lock(&self.shared.queue);
        !queue.wanted.is_empty() || !queue.fetching.is_empty()
    }

    /// The item's icon at this pixel width if it is loaded; otherwise asks for it.
    pub fn get(&self, target: &LaunchTarget, pixel_width: u32) -> Option<TextureId> {
        let key = (target.clone(), pixel_width);
        match self.icons.borrow().get(&key) {
            Some(IconState::Ready(texture)) => return Some(texture.id()),
            Some(IconState::Missing) => return None,
            None => {}
        }
        let mut queue = lock(&self.shared.queue);
        if !queue.fetching.contains(&key) && !queue.wanted.contains(&key) {
            queue.wanted.push_back(key);
            self.shared.icon_wanted.notify_one();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: usize, height: usize, pixel: impl Fn(usize, usize) -> [u8; 4]) -> shell::IconPixels {
        let rgba = (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).flat_map(|(x, y)| pixel(x, y)).collect();
        shell::IconPixels { width, height, rgba }
    }

    #[test]
    fn shrinking_keeps_a_solid_colour() {
        let out = resample(&image(256, 256, |_, _| [200, 100, 50, 255]), 32);
        assert_eq!((out.width, out.height), (32, 32));
        assert!(out.rgba.chunks_exact(4).all(|px| px == [200, 100, 50, 255]));
    }

    #[test]
    fn clear_pixels_lend_no_colour_to_the_edge() {
        // Red on the left half, clear black on the right: the pixels where they meet are
        // part clear, and still pure red.
        let out = resample(&image(64, 64, |x, _| if x < 32 { [255, 0, 0, 255] } else { [0, 0, 0, 0] }), 5);
        let middle = &out.rgba[(2 * 5 + 2) * 4..(2 * 5 + 3) * 4];
        assert!(middle[3] > 50 && middle[3] < 205, "edge alpha {}", middle[3]);
        assert_eq!(&middle[..3], &[255, 0, 0]);
    }

    #[test]
    fn growing_fills_the_requested_width() {
        let out = resample(&image(32, 32, |_, _| [10, 20, 30, 255]), 38);
        assert_eq!(out.rgba.len(), 38 * 38 * 4);
        assert!(out.rgba.chunks_exact(4).all(|px| px == [10, 20, 30, 255]));
    }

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
