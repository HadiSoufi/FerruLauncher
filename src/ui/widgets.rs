//! Controls shared by the views, each easing between its states.

use super::{LauncherApp, motion, search_view::SHAPE_RADIUS, theme, theme::{Palette, glyph}};
use egui::{
    self, Align, Align2, CornerRadius, Id, Key, Layout, Margin, Pos2, Rangef, Rect, Response, ScrollArea, Sense, Stroke, StrokeKind, TextEdit,
    Ui, UiBuilder, pos2, vec2,
};
use std::ops::RangeInclusive;

/// The settings and chat pages: their height, so switching between them does not resize the
/// window, the space inside their edge, and the header holding the back button.
pub const PAGE_HEIGHT: f32 = 500.0;
pub const PAGE_PADDING: f32 = 12.0;
pub const PAGE_HEADER_HEIGHT: f32 = 44.0;

const CONTROL_RADIUS: CornerRadius = CornerRadius::same(8);

/// Draws a page's glass at the top of `ui` and returns the area inside its padding.
pub fn page(app: &mut LauncherApp, ui: &Ui) -> Rect {
    let area = ui.max_rect();
    let page = Rect::from_min_size(area.min, vec2(area.width(), PAGE_HEIGHT));
    ui.painter().add(app.glass_shape(page, SHAPE_RADIUS, app.palette.outline(app.palette.hairline)));
    page.shrink(PAGE_PADDING)
}

/// A back button and `title` across the top of `area`; true when the button is clicked.
pub fn page_header(ui: &Ui, p: Palette, area: Rect, title: &str, back_hint: &str) -> bool {
    let centre = pos2(area.left() + 18.0, area.top() + PAGE_HEADER_HEIGHT / 2.0);
    let back = ui.interact(Rect::from_center_size(centre, vec2(32.0, 32.0)), Id::unique("page back"), Sense::click()).on_hover_text(back_hint);
    let hover = motion::hover(ui.ctx(), &back);
    let painter = ui.painter();
    painter.circle_filled(centre, 16.0, p.surface_hover.gamma_multiply(hover));
    painter.text(centre - vec2(2.0 * hover, 0.0), Align2::CENTER_CENTER, glyph::BACK, theme::icon(13.0), p.text);
    painter.text(pos2(centre.x + 24.0, centre.y), Align2::LEFT_CENTER, title, theme::semibold(16.0), p.text);
    back.clicked()
}

/// A scroll area over `contents`, and the `Ui` to show it in. Its bar is in the margin at
/// the right of the contents, `margin` points wide up to the edge of the shape they are in,
/// and runs along `bar_span`, which leaves out the shape's rounded corners.
pub fn scroll_area(ui: &mut Ui, contents: Rect, margin: f32, bar_span: Rangef) -> (Ui, ScrollArea) {
    const BAR_TO_EDGE: f32 = 3.0;
    let bar_room = margin - BAR_TO_EDGE;
    let around = contents.with_max_x(contents.right() + bar_room);
    let mut child = ui.new_child(UiBuilder::new().max_rect(around).layout(Layout::top_down(Align::Min)));
    let bar_span = Rangef::new(bar_span.min, bar_span.max.max(bar_span.min));
    let handle_min_length = &mut child.spacing_mut().scroll.handle_min_length;
    *handle_min_length = handle_min_length.min(bar_span.span() / 2.0);
    let area = ScrollArea::vertical()
        .max_height(contents.height())
        .auto_shrink([false, true])
        .content_margin(Margin { right: bar_room as i8, ..Margin::ZERO })
        .scroll_bar_rect(Rect::from_x_y_ranges(contents.x_range(), bar_span));
    (child, area)
}

/// A highlighted row's fill, with the accent bar at its left. While the highlight is on
/// its way, `lag` points from its target, the bar stretches toward where it is going.
pub fn highlight(p: Palette, row: Rect, radius: u8, lag: f32) -> egui::Shape {
    const BAR_HEIGHT: f32 = 18.0;
    let stretch = (lag * 0.6).clamp(-BAR_HEIGHT, BAR_HEIGHT);
    let centre = row.center().y;
    let top = centre - BAR_HEIGHT / 2.0 + stretch.min(0.0);
    let bottom = centre + BAR_HEIGHT / 2.0 + stretch.max(0.0);
    let bar = Rect::from_x_y_ranges(row.left() + 1.5..=row.left() + 4.5, top..=bottom);
    egui::Shape::Vec(vec![
        egui::Shape::rect_filled(row, CornerRadius::same(radius), p.selection),
        egui::Shape::rect_filled(bar, CornerRadius::same(2), p.accent),
    ])
}

/// A button with a label, its fill easing in under the pointer and darkening while pressed.
pub fn button(ui: &mut Ui, p: Palette, label: &str) -> Response {
    let width = ui.painter().layout_no_wrap(label.to_owned(), theme::text(14.0), p.text).size().x;
    let size = vec2(width + 24.0, 30.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let fill = pressable_fill(ui, p, &response);
    let painter = ui.painter();
    painter.rect(rect, CONTROL_RADIUS, fill, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
    centered_text(painter, rect.center(), label, &theme::text(14.0), p.text);
    response
}

/// A small square button holding a glyph, brightening under the pointer.
pub fn icon_button(ui: &mut Ui, p: Palette, glyph: &str, hint: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(28.0, 26.0), Sense::click());
    icon_button_at(ui, p, rect, &response, glyph);
    response.on_hover_text(hint)
}

/// Paints an icon button for `response`, whose rect is `rect`.
pub fn icon_button_at(ui: &Ui, p: Palette, rect: Rect, response: &Response, glyph: &str) {
    let hover = motion::hover(ui.ctx(), response);
    let fill = pressable_fill(ui, p, response);
    ui.painter().rect_filled(rect, CONTROL_RADIUS, fill);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, glyph, theme::icon(12.0), p.text_muted.lerp_to_gamma(p.text, hover));
}

fn pressable_fill(ui: &Ui, p: Palette, response: &Response) -> egui::Color32 {
    let ctx = ui.ctx();
    let hover = motion::hover(ctx, response);
    let pressed = motion::switch(ctx, response.id.with("pressed"), response.is_pointer_button_down_on(), motion::QUICK);
    p.surface.lerp_to_gamma(p.surface_hover, hover).lerp_to_gamma(p.surface, pressed * 0.6)
}

/// An on/off switch. Its knob slides between the ends, and stretches while pressed.
pub fn toggle(ui: &mut Ui, p: Palette, on: &mut bool) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(40.0, 20.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let (enabled, now_on) = (ui.is_enabled(), *on);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, enabled, now_on, ""));
    let ctx = ui.ctx();
    let turned_on = motion::switch(ctx, response.id.with("on"), *on, motion::QUICK);
    let hover = motion::hover(ctx, &response);
    let pressed = motion::switch(ctx, response.id.with("pressed"), response.is_pointer_button_down_on(), motion::QUICK);
    let radius = rect.height() / 2.0;
    let corners = CornerRadius::same(radius as u8);
    let painter = ui.painter();
    painter.rect_filled(rect, corners, p.surface_hover.gamma_multiply(hover * (1.0 - turned_on)));
    painter.rect_stroke(rect, corners, Stroke::new(1.0, p.text_muted.gamma_multiply(1.0 - turned_on)), StrokeKind::Inside);
    let track = p.accent.lerp_to_gamma(p.accent.gamma_multiply(0.85), hover);
    painter.rect_filled(rect, corners, track.gamma_multiply(turned_on));
    let knob_radius = egui::lerp(5.0..=6.0, turned_on) + hover * 0.5;
    let centre_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), turned_on);
    let stretch = 5.0 * pressed;
    let (left, right) = (centre_x - knob_radius - stretch * turned_on, centre_x + knob_radius + stretch * (1.0 - turned_on));
    let knob = Rect::from_x_y_ranges(left..=right, rect.center().y - knob_radius..=rect.center().y + knob_radius);
    painter.rect_filled(knob, CornerRadius::same(knob_radius as u8), p.text_muted.lerp_to_gamma(p.on_accent(), turned_on));
    response
}

/// A pill of choices, one selected. `fill_width`: share that width equally between the
/// choices; otherwise each is as wide as its label.
/// Draws one line of text with its capital letters centered on `center`. Egui centers
/// the line box, which leaves room below the baseline, so the letters sit low.
pub fn centered_text(painter: &egui::Painter, center: Pos2, text: &str, font: &egui::FontId, color: egui::Color32) {
    let galley = painter.layout_no_wrap(text.to_owned(), font.clone(), color);
    let pixels = painter.ctx().pixels_per_point();
    let top = ((center.y - capital_middle(painter, font)) * pixels).round() / pixels;
    painter.galley(pos2(center.x - galley.size().x / 2.0, top), galley, color);
}

/// How far below the top of a line of `font` the middle of a capital letter is, from the
/// ink of a laid-out "H".
fn capital_middle(painter: &egui::Painter, font: &egui::FontId) -> f32 {
    let galley = painter.layout_no_wrap("H".to_owned(), font.clone(), egui::Color32::WHITE);
    let Some((row, glyph)) = galley.rows.first().and_then(|row| Some((row, row.row.glyphs.first()?))) else {
        return galley.size().y / 2.0;
    };
    row.pos.y + glyph.pos.y + glyph.uv_rect.offset.y + glyph.uv_rect.size.y / 2.0
}

pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, p: Palette, value: &mut T, options: &[(T, &str)], fill_width: Option<f32>) {
    const HEIGHT: f32 = 30.0;
    const INSET: f32 = 3.0;
    const LABEL_PADDING: f32 = 14.0;
    let font = theme::text(13.0);
    let mut widths: Vec<f32> = options
        .iter()
        .map(|(_, label)| ui.painter().layout_no_wrap((*label).to_owned(), font.clone(), p.text).size().x + 2.0 * LABEL_PADDING)
        .collect();
    // Filling a width, each segment gets an equal share of the room its label leaves.
    if let Some(width) = fill_width {
        let extra = (width - 2.0 * INSET - widths.iter().sum::<f32>()) / options.len() as f32;
        widths.iter_mut().for_each(|segment| *segment += extra);
    }
    let (rect, pill) = ui.allocate_exact_size(vec2(widths.iter().sum::<f32>() + 2.0 * INSET, HEIGHT), Sense::hover());
    ui.painter().rect_stroke(rect, CornerRadius::same((HEIGHT / 2.0) as u8), Stroke::new(1.0, p.hairline), StrokeKind::Inside);
    let ctx = ui.ctx().clone();
    let inner_radius = CornerRadius::same(((HEIGHT - 2.0 * INSET) / 2.0) as u8);
    let mut left = rect.left() + INSET;
    let segments: Vec<(Rect, Response)> = widths
        .iter()
        .enumerate()
        .map(|(index, width)| {
            let segment = Rect::from_min_size(pos2(left, rect.top() + INSET), vec2(*width, HEIGHT - 2.0 * INSET));
            left += width;
            let response = ui.interact(segment, pill.id.with(index), Sense::click());
            if response.clicked() {
                *value = options[index].0;
            }
            ui.painter().rect_filled(segment, inner_radius, p.surface_hover.gamma_multiply(motion::hover(&ctx, &response)));
            (segment, response)
        })
        .collect();
    if let Some(chosen) = options.iter().position(|(option, _)| *option == *value) {
        let target = segments[chosen].0;
        let left = motion::ease(&ctx, pill.id.with("pill left"), target.left(), motion::QUICK);
        let width = motion::ease(&ctx, pill.id.with("pill width"), target.width(), motion::QUICK);
        ui.painter().rect_filled(Rect::from_min_size(pos2(left, target.top()), vec2(width, target.height())), inner_radius, p.accent);
    }
    for ((segment, response), (option, label)) in segments.iter().zip(options) {
        let chosen = motion::switch(&ctx, response.id.with("chosen"), *value == *option, motion::QUICK);
        let resting = p.text_muted.lerp_to_gamma(p.text, motion::hover(&ctx, response));
        centered_text(ui.painter(), segment.center(), label, &font, resting.lerp_to_gamma(p.on_accent(), chosen));
    }
}

/// A slider over `range` in steps of `step`, with `label` of its value beside it. The rail
/// fills with the accent up to the knob, which grows under the pointer.
pub fn slider(ui: &mut Ui, p: Palette, value: &mut f32, range: RangeInclusive<f32>, step: f32, label: impl Fn(f32) -> String) -> Response {
    const RAIL_WIDTH: f32 = 100.0;
    let (rect, mut response) = ui.allocate_exact_size(vec2(RAIL_WIDTH, 22.0), Sense::click_and_drag());
    let rail = rect.shrink2(vec2(7.0, 0.0));
    let (low, high) = (*range.start(), *range.end());
    if let Some(pointer) = response.interact_pointer_pos().filter(|_| response.is_pointer_button_down_on()) {
        let t = ((pointer.x - rail.left()) / rail.width()).clamp(0.0, 1.0);
        let stepped = ((low + t * (high - low)) / step).round() * step;
        if stepped != *value {
            *value = stepped.clamp(low, high);
            response.mark_changed();
        }
    }
    let ctx = ui.ctx();
    let target_x = egui::lerp(rail.x_range(), (*value - low) / (high - low));
    let knob_id = response.id.with("knob");
    let knob_x = if response.dragged() {
        motion::set(ctx, knob_id, target_x);
        target_x
    } else {
        motion::ease(ctx, knob_id, target_x, motion::QUICK)
    };
    let hover = motion::hover(ctx, &response);
    let y = rect.center().y;
    let painter = ui.painter();
    let track = Rect::from_x_y_ranges(rail.x_range(), y - 2.0..=y + 2.0);
    painter.rect_filled(track, CornerRadius::same(2), p.surface_hover);
    painter.rect_filled(track.with_max_x(knob_x), CornerRadius::same(2), p.accent);
    painter.circle(pos2(knob_x, y), 7.0 + hover, p.on_accent(), Stroke::new(1.0, p.hairline));
    painter.circle_filled(pos2(knob_x, y), 3.0 - hover, p.accent);

    let text = ui.painter().layout_no_wrap(label(*value), theme::text(13.0), p.text);
    let (value_rect, _) = ui.allocate_exact_size(vec2(text.size().x.max(24.0) + 16.0, 28.0), Sense::hover());
    ui.painter().rect_filled(value_rect, CONTROL_RADIUS, p.surface);
    ui.painter().galley(value_rect.center() - text.size() / 2.0, text, p.text);
    response
}

/// A one-line field with a button at its right. Returns the text, trimmed, when the button
/// is clicked or Enter is pressed in the field, and empties the field.
pub fn field_with_button(ui: &mut Ui, p: Palette, id: Id, hint: &str, password: bool, label: &str) -> Option<String> {
    let mut text: String = ui.data_mut(|d| d.get_temp(id).unwrap_or_default());
    let mut entered = None;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let clicked = button(ui, p, label).clicked();
            let field = ui.add(TextEdit::singleline(&mut text).password(password).hint_text(hint).desired_width(ui.available_width()));
            if (clicked || submitted(ui, &field)) && !text.trim().is_empty() {
                entered = Some(std::mem::take(&mut text).trim().to_owned());
            }
        });
    });
    ui.data_mut(|d| d.insert_temp(id, text));
    entered
}

/// A one-line text field without a frame, for a shape drawn around it.
pub fn bare_field<'t>(text: &'t mut String, id: Id, p: Palette, size: f32, hint: &str, width: f32) -> TextEdit<'t> {
    TextEdit::singleline(text)
        .id(id)
        .frame(egui::Frame::NONE)
        .font(theme::text(size))
        .text_color(p.text)
        .hint_text(egui::RichText::new(hint).color(p.text_faint))
        .align(Align2::LEFT_CENTER)
        .desired_width(width)
}

/// Whether Enter was pressed in the one-line field, which takes its focus away.
pub fn submitted(ui: &Ui, field: &Response) -> bool {
    field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

/// `glyph` drawn turned `angle` radians about `centre`.
pub fn turned_glyph(ui: &Ui, centre: Pos2, glyph: &str, size: f32, colour: egui::Color32, angle: f32) {
    let galley = ui.painter().layout_no_wrap(glyph.to_owned(), theme::icon(size), colour);
    let shape = egui::epaint::TextShape::new(centre - galley.size() / 2.0, galley, colour).with_angle_and_anchor(angle, Align2::CENTER_CENTER);
    ui.painter().add(shape);
}
