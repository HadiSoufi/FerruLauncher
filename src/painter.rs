//! Paints egui's triangles into memory: what its OpenGL painter does on the graphics card,
//! with the same rules (colours multiplied and blended in sRGB, a pixel belongs to the
//! triangle its centre is in, positions kept to 1/256 of a pixel).

use egui::{
    ClippedPrimitive, Color32, ColorImage, Rect, TextureId, TextureOptions,
    epaint::{ImageData, ImageDelta, Primitive, Vertex, textures::TextureFilter},
};
use std::{collections::HashMap, ops::Range};

/// A pixel as Windows keeps it: blue, green, red, alpha, with the colour multiplied by alpha.
type Pixel = u32;

fn pixel_of(colour: Color32) -> Pixel {
    let [r, g, b, a] = colour.to_array();
    u32::from_le_bytes([b, g, r, a])
}

fn colour_of(pixel: Pixel) -> Color32 {
    let [b, g, r, a] = pixel.to_le_bytes();
    Color32::from_rgba_premultiplied(r, g, b, a)
}

pub struct Picture<'a> {
    pub width: usize,
    pub height: usize,
    /// Rows from the top, `width` pixels each.
    pub pixels: &'a mut [Pixel],
}

struct Texture {
    width: usize,
    height: usize,
    texels: Vec<Pixel>,
    /// Blends the four nearest texels instead of taking the nearest one.
    blends_texels: bool,
}

impl Texture {
    fn texel(&self, x: i32, y: i32) -> [f32; 4] {
        let x = x.clamp(0, self.width as i32 - 1) as usize;
        let y = y.clamp(0, self.height as i32 - 1) as usize;
        self.texels[y * self.width + x].to_le_bytes().map(f32::from)
    }

    /// The colour at (u, v), in texels from the top left corner.
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        if !self.blends_texels {
            return self.texel(u.floor() as i32, v.floor() as i32);
        }
        let (u, v) = (u - 0.5, v - 0.5);
        let (left, top) = (u.floor(), v.floor());
        let (toward_right, toward_bottom) = (u - left, v - top);
        let (left, top) = (left as i32, top as i32);
        let corners = [self.texel(left, top), self.texel(left + 1, top), self.texel(left, top + 1), self.texel(left + 1, top + 1)];
        std::array::from_fn(|c| {
            let above = corners[0][c] + (corners[1][c] - corners[0][c]) * toward_right;
            let below = corners[2][c] + (corners[3][c] - corners[2][c]) * toward_right;
            above + (below - above) * toward_bottom
        })
    }
}

#[derive(Default)]
pub struct Painter {
    textures: HashMap<TextureId, Texture>,
}

impl Painter {
    pub fn set_texture(&mut self, id: TextureId, delta: &ImageDelta) {
        let ImageData::Color(image) = &delta.image;
        let [width, height] = image.resolution();
        let texels = image.pixels().iter().map(|&colour| pixel_of(colour));
        match (delta.pos, self.textures.get_mut(&id)) {
            (Some([left, top]), Some(texture)) => {
                let texels: Vec<Pixel> = texels.collect();
                for (row, new) in texels.chunks_exact(width).enumerate() {
                    let start = (top + row) * texture.width + left;
                    texture.texels[start..start + width].copy_from_slice(new);
                }
            }
            _ => {
                let blends_texels = delta.options.magnification == TextureFilter::Linear;
                self.textures.insert(id, Texture { width, height, texels: texels.collect(), blends_texels });
            }
        }
    }

    pub fn free_texture(&mut self, id: TextureId) {
        self.textures.remove(&id);
    }

    /// Every texture as egui handed it over, for another painter to take on.
    pub fn textures(&self) -> impl Iterator<Item = (TextureId, ImageDelta)> {
        self.textures.iter().map(|(&id, texture)| {
            let options = if texture.blends_texels { TextureOptions::LINEAR } else { TextureOptions::NEAREST };
            let image = ColorImage::new([texture.width, texture.height], texture.texels.iter().map(|&texel| colour_of(texel)).collect());
            (id, ImageDelta::full(image, options))
        })
    }

    /// Clears the picture and paints `primitives` in order.
    pub fn paint(&self, picture: &mut Picture, pixels_per_point: f32, primitives: &[ClippedPrimitive]) {
        picture.pixels.fill(0);
        for ClippedPrimitive { clip_rect, primitive } in primitives {
            let Primitive::Mesh(mesh) = primitive else { continue };
            let Some(texture) = self.textures.get(&mesh.texture_id) else { continue };
            let clip = Clip::new(*clip_rect, pixels_per_point, picture);
            if clip.columns.is_empty() || clip.rows.is_empty() {
                continue;
            }
            for corners in mesh.indices.chunks_exact(3) {
                let corners = [corners[0], corners[1], corners[2]].map(|i| &mesh.vertices[i as usize]);
                paint_triangle(picture, &clip, texture, corners, pixels_per_point);
            }
        }
    }
}

struct Clip {
    columns: Range<i64>,
    rows: Range<i64>,
}

impl Clip {
    fn new(rect: Rect, pixels_per_point: f32, picture: &Picture) -> Self {
        let range = |min: f32, max: f32, size: usize| {
            let start = ((min * pixels_per_point).round() as i64).clamp(0, size as i64);
            start..((max * pixels_per_point).round() as i64).clamp(start, size as i64)
        };
        Self { columns: range(rect.min.x, rect.max.x, picture.width), rows: range(rect.min.y, rect.max.y, picture.height) }
    }
}

/// Positions are in 1/256 of a pixel.
const STEPS_PER_PIXEL: i64 = 256;
const HALF_PIXEL: i64 = STEPS_PER_PIXEL / 2;

/// One side of a triangle, giving in each row the column where the triangle starts or ends.
/// It steps from row to row by whole columns and a remainder, so nothing is rounded.
struct Side {
    limits: Limits,
    /// The row's limit is `columns + remainder / divisor`, rounded down.
    columns: i64,
    remainder: i64,
    divisor: i64,
    columns_per_row: i64,
    remainder_per_row: i64,
}

enum Limits {
    /// The triangle lies left of this side.
    End,
    /// The triangle lies right of it; the first column is `-columns`.
    Start,
    /// A level side: the triangle lies above or below it.
    Rows,
}

impl Side {
    /// Pixel centres (x, y) are inside when `across * (y - from.y) - down * (x - from.x) >= 0`.
    fn new(from: [i64; 2], to: [i64; 2], first_row: i64) -> Self {
        let (across, down) = (to[0] - from[0], to[1] - from[1]);
        // A centre exactly on a side belongs to the triangle on its right or below it.
        let owns_its_line = down < 0 || (down == 0 && across > 0);
        let y = first_row * STEPS_PER_PIXEL + HALF_PIXEL;
        let at_row_start = across * (y - from[1]) + down * from[0] - i64::from(!owns_its_line);
        let limits = match down {
            1.. => Limits::End,
            0 => Limits::Rows,
            _ => Limits::Start,
        };
        let divisor = (down.abs() * STEPS_PER_PIXEL).max(1);
        let first = at_row_start - down * HALF_PIXEL;
        let per_row = across * STEPS_PER_PIXEL;
        Self {
            limits,
            columns: first.div_euclid(divisor),
            remainder: first.rem_euclid(divisor),
            divisor,
            columns_per_row: per_row.div_euclid(divisor),
            remainder_per_row: per_row.rem_euclid(divisor),
        }
    }

    /// Narrows `columns` to those inside this side in the current row, and goes to the next.
    fn narrow(&mut self, columns: &mut Range<i64>) {
        match self.limits {
            Limits::End => columns.end = columns.end.min(self.columns + 1),
            Limits::Start => columns.start = columns.start.max(-self.columns),
            Limits::Rows if self.columns < 0 => columns.end = columns.start,
            Limits::Rows => {}
        }
        self.columns += self.columns_per_row;
        self.remainder += self.remainder_per_row;
        if self.remainder >= self.divisor {
            self.remainder -= self.divisor;
            self.columns += 1;
        }
    }
}

/// Values that change evenly over a triangle: the corners' values blended.
#[derive(Clone, Copy)]
struct Gradient<const N: usize> {
    at_origin: [f32; N],
    per_column: [f32; N],
    per_row: [f32; N],
}

impl<const N: usize> Gradient<N> {
    /// `positions` in pixels from the picture's corner.
    fn new(positions: [[f32; 2]; 3], values: [[f32; N]; 3]) -> Self {
        let [a, b, c] = positions;
        let (ab, ac) = ([b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]]);
        let area = ab[0] * ac[1] - ab[1] * ac[0];
        let slope = |i: usize, along: [f32; 2]| ((values[1][i] - values[0][i]) * along[0] - (values[2][i] - values[0][i]) * along[1]) / area;
        let per_column: [f32; N] = std::array::from_fn(|i| slope(i, [ac[1], ab[1]]));
        let per_row: [f32; N] = std::array::from_fn(|i| -slope(i, [ac[0], ab[0]]));
        let at_origin = std::array::from_fn(|i| values[0][i] - per_column[i] * a[0] - per_row[i] * a[1]);
        Self { at_origin, per_column, per_row }
    }

    /// The values at the centre of a pixel.
    fn at(&self, column: i64, row: i64) -> [f32; N] {
        let (x, y) = (column as f32 + 0.5, row as f32 + 0.5);
        std::array::from_fn(|i| self.at_origin[i] + self.per_column[i] * x + self.per_row[i] * y)
    }
}

fn paint_triangle(picture: &mut Picture, clip: &Clip, texture: &Texture, mut corners: [&Vertex; 3], pixels_per_point: f32) {
    if corners.iter().all(|corner| corner.color == Color32::TRANSPARENT) {
        return;
    }
    let steps = |v: &Vertex| [v.pos.x, v.pos.y].map(|p| (p * pixels_per_point * STEPS_PER_PIXEL as f32).round() as i64);
    let mut at = corners.map(steps);
    let area = (at[1][0] - at[0][0]) * (at[2][1] - at[0][1]) - (at[1][1] - at[0][1]) * (at[2][0] - at[0][0]);
    if area == 0 {
        return;
    }
    if area < 0 {
        corners.swap(1, 2);
        at.swap(1, 2);
    }
    // The rows whose centres lie between the top and bottom corners.
    let row_after = |y: i64| (y + HALF_PIXEL - 1).div_euclid(STEPS_PER_PIXEL);
    let (top, bottom) = (at.iter().map(|p| p[1]).min().unwrap_or(0), at.iter().map(|p| p[1]).max().unwrap_or(0));
    let rows = row_after(top).max(clip.rows.start)..(row_after(bottom) + 1).min(clip.rows.end);
    if rows.is_empty() {
        return;
    }
    let mut sides = [(0, 1), (1, 2), (2, 0)].map(|(from, to)| Side::new(at[from], at[to], rows.start));
    let fill = Fill::new(texture, corners, at.map(|p| p.map(|steps| steps as f32 / STEPS_PER_PIXEL as f32)));
    for row in rows {
        let mut columns = clip.columns.clone();
        for side in &mut sides {
            side.narrow(&mut columns);
        }
        if columns.start < columns.end {
            let start = row as usize * picture.width;
            let pixels = &mut picture.pixels[start + columns.start as usize..start + columns.end as usize];
            fill.paint(pixels, texture, columns.start, row);
        }
    }
}

/// How a triangle's pixels get their colour.
enum Fill {
    /// One colour all over.
    Plain(Pixel),
    /// One colour times the texture, one texel to each pixel (text and icons).
    Texels { colour: [f32; 4], texel_at: Gradient<2> },
    /// Colours blended between the corners, times one texel (the soft edges of shapes).
    Shaded { colour: Gradient<4> },
    /// Everything else.
    Textured { colour: Gradient<4>, texel_at: Gradient<2> },
}

impl Fill {
    fn new(texture: &Texture, corners: [&Vertex; 3], positions: [[f32; 2]; 3]) -> Self {
        let same_colour = corners[0].color == corners[1].color && corners[0].color == corners[2].color;
        let same_texel = corners[0].uv == corners[1].uv && corners[0].uv == corners[2].uv;
        let texel_position = |v: &Vertex| [v.uv.x * texture.width as f32, v.uv.y * texture.height as f32];
        let colours = corners.map(|v| pixel_of(v.color).to_le_bytes().map(f32::from));
        if same_texel {
            let [u, v] = texel_position(corners[0]);
            let texel = texture.sample(u, v);
            let tinted = colours.map(|colour| multiply(colour, texel));
            return if same_colour { Self::Plain(to_pixel(tinted[0])) } else { Self::Shaded { colour: Gradient::new(positions, tinted) } };
        }
        let texel_at = Gradient::new(positions, corners.map(texel_position));
        let [u, v] = texel_at.at(0, 0).map(|t| t - 0.5);
        let near = |value: f32, wanted: f32| (value - wanted).abs() < 1.0 / 512.0;
        let one_to_one = near(texel_at.per_column[0], 1.0)
            && near(texel_at.per_row[1], 1.0)
            && near(texel_at.per_column[1], 0.0)
            && near(texel_at.per_row[0], 0.0)
            && near(u, u.round())
            && near(v, v.round());
        if same_colour && one_to_one {
            Self::Texels { colour: colours[0], texel_at }
        } else {
            Self::Textured { colour: Gradient::new(positions, colours), texel_at }
        }
    }

    /// Paints `pixels`, which lie side by side from (`column`, `row`).
    fn paint(&self, pixels: &mut [Pixel], texture: &Texture, column: i64, row: i64) {
        match self {
            Self::Plain(colour) => paint_plain(pixels, *colour),
            Self::Texels { colour, texel_at } => {
                let [u, v] = texel_at.at(column, row);
                let y = (v.floor() as i32).clamp(0, texture.height as i32 - 1) as usize;
                let first = u.floor() as i32;
                for (i, pixel) in pixels.iter_mut().enumerate() {
                    let x = (first + i as i32).clamp(0, texture.width as i32 - 1) as usize;
                    let texel = texture.texels[y * texture.width + x];
                    if texel != 0 {
                        *pixel = over(multiply(*colour, texel.to_le_bytes().map(f32::from)), *pixel);
                    }
                }
            }
            Self::Shaded { colour } => {
                let mut value = colour.at(column, row);
                for pixel in pixels {
                    *pixel = over(value, *pixel);
                    for c in 0..4 {
                        value[c] += colour.per_column[c];
                    }
                }
            }
            Self::Textured { colour, texel_at } => {
                for (i, pixel) in pixels.iter_mut().enumerate() {
                    let column = column + i as i64;
                    let [u, v] = texel_at.at(column, row);
                    *pixel = over(multiply(colour.at(column, row), texture.sample(u, v)), *pixel);
                }
            }
        }
    }
}

fn paint_plain(pixels: &mut [Pixel], colour: Pixel) {
    let [blue, green, red, alpha] = colour.to_le_bytes();
    if alpha == 255 {
        pixels.fill(colour);
        return;
    }
    // Sums of such colours can pass 255, which the quick way below does not handle.
    let adds_light = blue.max(green).max(red) > alpha;
    let quick = if adds_light { 0 } else { pixels.len() / 4 * 4 };
    let (fours, rest) = pixels.split_at_mut(quick);
    fours.chunks_exact_mut(4).for_each(|four| blend_four(four, colour, 255 - alpha));
    for pixel in rest {
        *pixel = over(colour.to_le_bytes().map(f32::from), *pixel);
    }
}

/// Lays `colour` over four pixels, whose own colours show through by `shows_through` / 255.
fn blend_four(pixels: &mut [Pixel], colour: Pixel, shows_through: u8) {
    use std::arch::x86_64::*;
    assert_eq!(pixels.len(), 4);
    let at = pixels.as_mut_ptr().cast::<__m128i>();
    // SAFETY: SSE2 is part of every x64 processor, and `at` points to four pixels (16 bytes).
    unsafe {
        let below = _mm_loadu_si128(at);
        let (factor, half, zero) = (_mm_set1_epi16(shows_through.into()), _mm_set1_epi16(128), _mm_setzero_si128());
        // Exact rounding of channel * shows_through / 255, in 16 bits.
        let scale = |channels| {
            let scaled = _mm_add_epi16(_mm_mullo_epi16(channels, factor), half);
            _mm_srli_epi16::<8>(_mm_add_epi16(scaled, _mm_srli_epi16::<8>(scaled)))
        };
        let scaled = _mm_packus_epi16(scale(_mm_unpacklo_epi8(below, zero)), scale(_mm_unpackhi_epi8(below, zero)));
        _mm_storeu_si128(at, _mm_add_epi8(scaled, _mm_set1_epi32(colour as i32)));
    }
}

fn multiply(colour: [f32; 4], texel: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|c| colour[c] * texel[c] / 255.0)
}

fn to_pixel(colour: [f32; 4]) -> Pixel {
    u32::from_le_bytes(colour.map(|c| (c + 0.5) as u8))
}

/// `colour` laid over `below`.
fn over(colour: [f32; 4], below: Pixel) -> Pixel {
    let below = below.to_le_bytes();
    let shows_through = 1.0 - colour[3] / 255.0;
    to_pixel(std::array::from_fn(|c| colour[c] + f32::from(below[c]) * shows_through))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{epaint::Mesh, pos2, vec2};

    const WHITE: TextureId = TextureId::Managed(0);

    fn painter() -> Painter {
        let mut painter = Painter::default();
        painter.set_texture(WHITE, &ImageDelta::full(ColorImage::filled([1, 1], Color32::WHITE), TextureOptions::LINEAR));
        painter
    }

    fn paint(painter: &Painter, width: usize, height: usize, mesh: Mesh) -> Vec<[u8; 4]> {
        let mut pixels = vec![0xFFFF_FFFF; width * height];
        let everywhere = Rect::from_min_size(pos2(0.0, 0.0), vec2(width as f32, height as f32));
        let primitives = [ClippedPrimitive { clip_rect: everywhere, primitive: Primitive::Mesh(mesh) }];
        painter.paint(&mut Picture { width, height, pixels: &mut pixels }, 1.0, &primitives);
        pixels.iter().map(|p| p.to_le_bytes()).collect()
    }

    #[test]
    fn a_rectangle_covers_each_of_its_pixels_once() {
        let mut mesh = Mesh::with_texture(WHITE);
        mesh.add_colored_rect(Rect::from_min_max(pos2(1.0, 1.0), pos2(4.0, 3.0)), Color32::from_black_alpha(100));
        let painted = paint(&painter(), 6, 4, mesh);
        for (i, pixel) in painted.iter().enumerate() {
            let inside = (1..4).contains(&(i % 6)) && (1..3).contains(&(i / 6));
            assert_eq!(pixel[3], if inside { 100 } else { 0 }, "pixel {},{}", i % 6, i / 6);
        }
    }

    #[test]
    fn triangles_sharing_slanted_sides_leave_no_gap_and_no_overlap() {
        let mut mesh = Mesh::with_texture(WHITE);
        let rim = [pos2(0.3, 0.2), pos2(29.7, 1.9), pos2(28.1, 29.6), pos2(1.2, 28.3)];
        let middle = pos2(13.37, 16.21);
        for i in 0..4 {
            let first = mesh.vertices.len() as u32;
            for at in [middle, rim[i], rim[(i + 1) % 4]] {
                mesh.colored_vertex(at, Color32::from_black_alpha(100));
            }
            mesh.add_triangle(first, first + 1, first + 2);
        }
        let painted = paint(&painter(), 30, 30, mesh);
        assert!(painted.iter().all(|p| p[3] == 0 || p[3] == 100), "a pixel was painted twice");
        for y in 3..27 {
            for x in 3..27 {
                assert_eq!(painted[y * 30 + x][3], 100, "gap at {x},{y}");
            }
        }
    }

    #[test]
    fn texels_land_on_pixels_one_to_one_in_windows_channel_order() {
        let mut painter = painter();
        let image = ColorImage::new([2, 1], vec![Color32::from_rgb(10, 20, 30), Color32::from_rgb(40, 50, 60)]);
        let id = TextureId::Managed(1);
        painter.set_texture(id, &ImageDelta::full(image, TextureOptions::LINEAR));
        let mut mesh = Mesh::with_texture(id);
        mesh.add_rect_with_uv(Rect::from_min_size(pos2(1.0, 0.0), vec2(2.0, 1.0)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        let painted = paint(&painter, 4, 1, mesh);
        assert_eq!(painted, [[0; 4], [30, 20, 10, 255], [60, 50, 40, 255], [0; 4]]);
    }

    #[test]
    fn a_patch_changes_only_its_part_of_a_texture() {
        let mut painter = painter();
        let id = TextureId::Managed(1);
        painter.set_texture(id, &ImageDelta::full(ColorImage::filled([4, 4], Color32::WHITE), TextureOptions::LINEAR));
        painter.set_texture(id, &ImageDelta::partial([1, 2], ColorImage::filled([2, 1], Color32::BLACK), TextureOptions::LINEAR));
        let black: Vec<usize> = (0..16).filter(|&i| painter.textures[&id].texels[i] == pixel_of(Color32::BLACK)).collect();
        assert_eq!(black, [9, 10]);
    }

    #[test]
    fn another_painter_can_take_on_the_textures() {
        let mut painter = painter();
        let image = ColorImage::new([2, 1], vec![Color32::from_rgb(10, 20, 30), Color32::from_black_alpha(90)]);
        painter.set_texture(TextureId::Managed(1), &ImageDelta::full(image.clone(), TextureOptions::NEAREST));
        let (_, taken) = painter.textures().find(|(id, _)| *id == TextureId::Managed(1)).unwrap();
        assert_eq!(taken.options, TextureOptions::NEAREST);
        let ImageData::Color(taken_image) = taken.image;
        assert_eq!((taken_image.resolution(), taken_image.pixels()), (image.resolution(), image.pixels()));
    }

    #[test]
    fn plain_and_shaded_fills_blend_alike() {
        let colours = [1, 60, 128, 254].map(|alpha| Color32::from_rgba_unmultiplied(200, 90, 30, alpha));
        for colour in colours.into_iter().chain([Color32::from_rgb_additive(9, 200, 0)]) {
            for below in [0u32, 0xFF20_4060, 0x8010_2030, 0xFFFF_FFFF] {
                let mut plain = [below; 7];
                paint_plain(&mut plain, pixel_of(colour));
                let shaded = over(pixel_of(colour).to_le_bytes().map(f32::from), below);
                assert_eq!(plain, [shaded; 7], "{colour:?} over {below:#x}");
            }
        }
    }

    /// How long the parts of a frame like the results list take:
    /// `cargo test --release painting_time -- --ignored --nocapture`.
    #[test]
    #[ignore = "a timing, not a check"]
    fn painting_time() {
        fn panels(shapes: &egui::Painter) {
            let outline = egui::Stroke::new(2.0, Color32::from_white_alpha(40));
            for (top, height) in [(180.0, 52.0), (240.0, 540.0)] {
                let panel = Rect::from_min_size(pos2(2.0, top), vec2(680.0, height));
                shapes.rect(panel, 26, Color32::from_black_alpha(1), outline, egui::StrokeKind::Inside);
            }
            shapes.rect_filled(Rect::from_min_size(pos2(10.0, 248.0), vec2(664.0, 50.0)), 18, Color32::from_white_alpha(20));
        }
        fn text(shapes: &egui::Painter) {
            for row in 0..9 {
                let top = 250.0 + row as f32 * 56.0;
                for (size, down) in [(15.0, 8.0), (12.0, 28.0)] {
                    let line = "A file with a name of ordinary length, in some folder or other";
                    shapes.text(pos2(70.0, top + down), egui::Align2::LEFT_TOP, line, egui::FontId::proportional(size), Color32::from_gray(200));
                }
            }
        }
        time_painting("nothing", |_| {});
        time_painting("panels", panels);
        time_painting("text", text);
        time_painting("panels and text", |shapes| {
            panels(shapes);
            text(shapes);
        });
    }

    fn time_painting(name: &str, draw: impl Fn(&egui::Painter)) {
        let (width, height) = (684, 786);
        let ctx = egui::Context::default();
        let mut painter = Painter::default();
        let mut primitives = Vec::new();
        // The second pass has the fonts' glyphs in its texture.
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width as f32, height as f32))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| draw(ui.painter()));
            for (id, deltas) in output.textures_delta.set.drain() {
                deltas.iter().for_each(|delta| painter.set_texture(id, delta));
            }
            output.textures_delta.clear();
            primitives = ctx.tessellate(std::mem::take(&mut output.shapes), 1.0);
        }
        let mut pixels = vec![0; width * height];
        let mut times: Vec<f64> = (0..300)
            .map(|_| {
                let started = std::time::Instant::now();
                painter.paint(&mut Picture { width, height, pixels: &mut pixels }, 1.0, &primitives);
                started.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        let fingerprint = pixels.iter().fold(0u64, |sum, &p| sum.wrapping_mul(31).wrapping_add(p.into()));
        println!("painting {name}: median {:.2} ms, 90% {:.2} ms (picture {fingerprint:016x})", times[150], times[270]);
    }
}
