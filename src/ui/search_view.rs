//! The search capsule, below it a separate rounded panel holding the pinned tiles
//! (while the query is empty) or the results list, and the answer card: above the
//! capsule, between it and the panel, at the top of the panel, or below the panel.

use super::{
    Action, ActiveShape, AnswerCard, AnswerState, LauncherApp, ViewHeight, motion,
    search::{self, FileSearchStatus, ResultItem, Search},
    theme,
    theme::{Palette, glyph},
    widgets,
};
use super::ask_key::AskKey;
use crate::{
    answers::AnswerEnd,
    config::{AnswerPosition, LaunchTarget, SortOrder},
    ranking::ResultKind,
    windows_text,
};
use egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Galley, Id, Key, Layout, Modifiers, Pos2, Rangef,
    Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, text::LayoutJob, vec2,
};
use std::{sync::Arc, time::Duration};

const CAPSULE_HEIGHT: f32 = 52.0;
/// Radius of the capsule's ends, and of the panel's and settings page's corners.
pub const SHAPE_RADIUS: f32 = CAPSULE_HEIGHT / 2.0;
/// Space between the capsule and the panel.
const GAP: f32 = 8.0;
pub const PANEL_PADDING: f32 = 8.0;
/// Rows and tiles inside the panel: concentric with its corners.
const INNER_RADIUS: u8 = (SHAPE_RADIUS - PANEL_PADDING) as u8;
const ROW_HEIGHT: f32 = 50.0;
const ROW_ICON: f32 = 32.0;
const TILE_SIZE: egui::Vec2 = egui::Vec2::new(86.0, 88.0);
const TILE_ICON: f32 = 38.0;
const TILE_GAP: f32 = 6.0;
/// Tallest the answer card grows; a longer answer scrolls inside it.
const ANSWER_MAX_HEIGHT: f32 = 200.0;
/// Room kept above the capsule for the answer card and the gap beneath it.
pub const ANSWER_SPACE: f32 = ANSWER_MAX_HEIGHT + GAP;
/// The model's name above the answer.
const ANSWER_LABEL_HEIGHT: f32 = 18.0;
/// How long the card says "Copied" after it is clicked.
const COPIED_NOTICE: Duration = Duration::from_millis(1500);
const SORT_MENU_WIDTH: f32 = 150.0;
/// Room below the capsule for the sort menu, however few results there are.
const SORT_MENU_ROOM: f32 = 22.0 + 32.0 * SortOrder::ALL.len() as f32;

/// At least the height of the search view with `rows_shown` results, in points
/// (each row with its spacing, plus the status line under the list, are rounded up).
pub fn tallest_height(rows_shown: usize) -> f32 {
    const ROW_WITH_SPACING_AT_MOST: f32 = ROW_HEIGHT + 8.0;
    const STATUS_LINE_AT_MOST: f32 = 40.0;
    CAPSULE_HEIGHT + GAP + 2.0 * PANEL_PADDING + rows_shown as f32 * ROW_WITH_SPACING_AT_MOST + STATUS_LINE_AT_MOST
}

/// Draws the search view and returns its height.
pub fn draw(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) -> ViewHeight {
    let ctx = ui.ctx().clone();
    let area = ui.max_rect();
    handle_keys(app, &ctx, actions);
    let capsule_rect = Rect::from_min_size(area.min, vec2(area.width(), CAPSULE_HEIGHT));
    capsule(app, ui, capsule_rect, actions);
    let position = app.config.answers.enabled.then_some(app.config.answers.position);
    let mut stack = Stack { area, bottom: capsule_rect.bottom(), next_bottom: capsule_rect.bottom(), settled_bottom: capsule_rect.bottom() };
    if position == Some(AnswerPosition::BetweenSearchAndResults) {
        answer_card(app, ui, &mut stack, actions);
    }

    let query_empty = app.search.is_empty();
    let panel_id = Id::unique("results panel");
    if query_empty && app.config.pinned.is_empty() {
        motion::hidden(&ctx, panel_id);
        return stack.height();
    }
    let room_for_menu = if query_empty { 0.0 } else { CAPSULE_HEIGHT + SORT_MENU_ROOM };

    // The background goes in a slot beneath the contents, at the height they had last
    // frame, easing to a new one; the contents are clipped to it.
    let background = ui.painter().add(egui::Shape::Noop);
    let panel_top = stack.bottom + GAP;
    let shown_height = motion::shown_height(&ctx, panel_id);
    let content_area = Rect::from_min_size(
        pos2(area.left() + PANEL_PADDING, panel_top + PANEL_PADDING),
        vec2(area.width() - 2.0 * PANEL_PADDING, f32::from(u16::MAX)),
    );
    let mut panel = ui.new_child(UiBuilder::new().max_rect(content_area).layout(Layout::top_down(Align::Min)));
    if let Some(height) = shown_height {
        let inside_padding = Rect::from_min_size(pos2(area.left(), panel_top), vec2(area.width(), (height - PANEL_PADDING).max(0.0)));
        panel.set_clip_rect(inside_padding.intersect(ui.clip_rect()));
    }
    if query_empty {
        pinned_tiles(app, &mut panel, actions);
    } else {
        if position == Some(AnswerPosition::InsideResults)
            && let Some(answer) = lay_out_answer(app, &panel, content_area.width(), AnswerFrame::InPanel)
        {
            let (rect, _) = panel.allocate_exact_size(vec2(content_area.width(), answer.height), Sense::hover());
            draw_answer(app, &mut panel, rect, rect, answer, actions);
        }
        results_list(app, &mut panel, actions);
        status_line(app, &mut panel);
    }
    let full_height = panel.min_rect().bottom() + PANEL_PADDING - panel_top;
    motion::measure(&ctx, panel_id, full_height);
    let height = shown_height.unwrap_or(full_height);
    let next_height = motion::next_frame(&ctx, panel_id).unwrap_or(height);
    let (panel_rect, next_frame) = stack.add(height, next_height, full_height);
    let panel_active = app.active_shape == ActiveShape::Results
        || (app.active_shape == ActiveShape::AnswerCard && position == Some(AnswerPosition::InsideResults));
    let outline = shape_outline(&app.palette, motion::switch(&ctx, Id::unique("results panel active"), panel_active, motion::QUICK));
    let shape = app.moving_glass_shape(panel_rect, next_frame, SHAPE_RADIUS, outline);
    ui.painter().set(background, shape);
    if position == Some(AnswerPosition::BelowResults) {
        answer_card(app, ui, &mut stack, actions);
    }
    let height = stack.height();
    ViewHeight { settled: height.settled.max(room_for_menu), ..height }
}

/// The shapes down the view so far: where their bottom is now, where it will be a frame
/// from now, and where it will be once nothing moves.
struct Stack {
    area: Rect,
    bottom: f32,
    next_bottom: f32,
    settled_bottom: f32,
}

impl Stack {
    /// Room for a shape below the others, now and a frame from now.
    fn add(&mut self, height: f32, next_height: f32, settled_height: f32) -> (Rect, Rect) {
        let at = |top: f32, height: f32| Rect::from_min_size(pos2(self.area.left(), top + GAP), vec2(self.area.width(), height));
        let (rect, next) = (at(self.bottom, height), at(self.next_bottom, next_height));
        self.bottom = rect.bottom();
        self.next_bottom = next.bottom();
        self.settled_bottom += GAP + settled_height;
        (rect, next)
    }

    fn height(&self) -> ViewHeight {
        ViewHeight { shown: self.bottom - self.area.top(), settled: self.settled_bottom - self.area.top() }
    }
}

/// The answer card in a glass shape of its own, below the others.
fn answer_card(app: &mut LauncherApp, ui: &mut Ui, stack: &mut Stack, actions: &mut Vec<Action>) {
    let Some(answer) = lay_out_answer(app, ui, stack.area.width(), AnswerFrame::Glass) else { return };
    let (rect, next_frame) = stack.add(answer.height, answer.next_height, answer.settled_height);
    draw_answer(app, ui, rect, next_frame, answer, actions);
}

/// The keys the search view acts on, taken from egui's input.
struct Keys {
    next: bool,
    previous: bool,
    open: bool,
    reveal: bool,
    admin: bool,
    pin: bool,
    settings: bool,
    next_sort: bool,
    escape: bool,
    ask: bool,
}

impl Keys {
    fn take(ctx: &egui::Context, query_empty: bool, ask_with: AskKey) -> Self {
        ctx.input_mut(|i| {
            let mut take = |modifiers, key| i.consume_key(modifiers, key);
            // The Ask AI hotkey asks about a typed query; Tab moves between pinned tiles
            // while there is none.
            let ask = !query_empty && take(ask_with.modifiers, ask_with.key);
            let next = take(Modifiers::NONE, Key::ArrowDown)
                || (query_empty && (take(Modifiers::NONE, Key::Tab) || take(Modifiers::NONE, Key::ArrowRight)));
            let previous = take(Modifiers::NONE, Key::ArrowUp)
                || take(Modifiers::SHIFT, Key::Tab)
                || (query_empty && take(Modifiers::NONE, Key::ArrowLeft));
            Keys {
                next,
                previous,
                admin: take(Modifiers::CTRL | Modifiers::SHIFT, Key::Enter),
                reveal: take(Modifiers::CTRL, Key::Enter),
                open: take(Modifiers::NONE, Key::Enter),
                pin: take(Modifiers::CTRL, Key::P),
                settings: take(Modifiers::CTRL, Key::Comma),
                next_sort: !query_empty && take(Modifiers::CTRL, Key::S),
                escape: take(Modifiers::NONE, Key::Escape),
                ask,
            }
        })
    }
}

fn handle_keys(app: &mut LauncherApp, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let query_empty = app.search.is_empty();
    let item_count = if query_empty { app.config.pinned.len() } else { app.search.results.len() };
    let keys = Keys::take(ctx, query_empty, AskKey::from_name(&app.config.answers.ask_with));
    if keys.ask {
        actions.push(Action::Ask);
    }

    let card_selectable = !query_empty && app.config.answers.enabled && app.answer.as_ref().is_some_and(opens_chat);
    if !card_selectable && app.active_shape == ActiveShape::AnswerCard {
        app.active_shape = ActiveShape::SearchBox;
    }
    if keys.next {
        move_selection(app, item_count, card_selectable, 1);
    }
    if keys.previous {
        move_selection(app, item_count, card_selectable, -1);
    }
    if app.active_shape == ActiveShape::AnswerCard {
        if keys.open {
            actions.push(Action::OpenChat);
        }
    } else if let Some((name, target)) = selected_item(app, query_empty) {
        if keys.admin {
            actions.push(Action::LaunchAsAdmin(target));
        } else if keys.reveal {
            actions.push(Action::Reveal(target));
        } else if keys.open {
            actions.push(Action::Launch(target));
        } else if keys.pin {
            actions.push(Action::TogglePin { name, target });
        }
    }
    if keys.settings {
        actions.push(Action::OpenSettings);
    }
    if keys.next_sort {
        app.search.sort_by(app.search.sort.next());
        ctx.request_repaint();
    }
    if keys.escape {
        if egui::Popup::is_any_open(ctx) {
            egui::Popup::close_all(ctx);
        } else if query_empty {
            actions.push(Action::Hide);
        } else {
            app.search.text.clear();
        }
    }
}

/// Moves the highlight `step` places along the arrow-key order: the results (or pinned
/// tiles), with the answer card before them when it is drawn above them, or after them when
/// it is drawn below. Wraps around at both ends.
fn move_selection(app: &mut LauncherApp, item_count: usize, card_selectable: bool, step: isize) {
    let slots = item_count + usize::from(card_selectable);
    if slots == 0 {
        return;
    }
    let card_first = app.config.answers.position != AnswerPosition::BelowResults;
    let card_slot = if card_first { 0 } else { item_count };
    let first_row_slot = usize::from(card_selectable && card_first);
    let current = if app.active_shape == ActiveShape::AnswerCard { card_slot } else { app.search.selected + first_row_slot };
    let target = (current as isize + step).rem_euclid(slots as isize) as usize;
    if card_selectable && target == card_slot {
        app.active_shape = ActiveShape::AnswerCard;
    } else {
        app.active_shape = ActiveShape::Results;
        app.search.selected = target - first_row_slot;
    }
}

/// The highlighted result, or pinned tile when the query is empty: its name and target.
fn selected_item(app: &LauncherApp, query_empty: bool) -> Option<(String, LaunchTarget)> {
    let selected = app.search.selected;
    if query_empty {
        app.config.pinned.get(selected).map(|p| (p.name.clone(), p.target.clone()))
    } else {
        app.search.results.get(selected).map(|r| (r.title.clone(), r.target.clone()))
    }
}

/// Whether clicking the card (or Enter on it) opens a chat: not when it only says why
/// there is no answer.
fn opens_chat(card: &AnswerCard) -> bool {
    !matches!(card.state, AnswerState::Ended(AnswerEnd::Failed(_) | AnswerEnd::NoKey))
}

/// The outline of a capsule, panel or card, from the plain one at `active` 0 to the
/// accent at 1, when it holds the highlight.
fn shape_outline(p: &Palette, active: f32) -> Stroke {
    p.outline(p.hairline.lerp_to_gamma(p.accent.gamma_multiply(0.6), active))
}

/// One line of text, cut with "…" to fit `max_width`.
pub fn elided(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap.max_width = max_width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

fn capsule(app: &mut LauncherApp, ui: &mut Ui, rect: Rect, actions: &mut Vec<Action>) {
    let p = app.palette;
    let query_id = Id::unique("query");
    let focused = ui.memory(|m| m.has_focus(query_id));
    let active = motion::switch(ui.ctx(), Id::unique("search box active"), focused && app.active_shape == ActiveShape::SearchBox, motion::QUICK);
    let outline = shape_outline(&p, active);
    let shape = app.glass_shape(rect, SHAPE_RADIUS, outline);
    ui.painter().add(shape);
    ui.painter().text(
        pos2(rect.left() + 24.0, rect.center().y),
        Align2::CENTER_CENTER,
        glyph::SEARCH,
        theme::icon(17.0),
        p.text_muted,
    );

    let gear_rect = Rect::from_center_size(pos2(rect.right() - 27.0, rect.center().y), vec2(36.0, 36.0));
    let gear = ui.interact(gear_rect, Id::unique("settings-button"), Sense::click()).on_hover_text("Settings (Ctrl+,)");
    let hover = motion::hover(ui.ctx(), &gear);
    ui.painter().circle_filled(gear_rect.center(), 18.0, p.surface_hover.gamma_multiply(hover));
    let colour = p.text_muted.lerp_to_gamma(p.text, hover);
    widgets::turned_glyph(ui, gear_rect.center(), glyph::SETTINGS, 16.0, colour, hover * std::f32::consts::FRAC_PI_3);
    if gear.clicked() {
        actions.push(Action::OpenSettings);
    }

    let text_right = if app.search.is_empty() { gear_rect.left() } else { sort_button(app, ui, gear_rect.left_center()) };
    let text_rect = Rect::from_min_max(pos2(rect.left() + 46.0, rect.top()), pos2(text_right - 6.0, rect.bottom()));
    // Locked so Tab, which `handle_keys` takes, does not move focus away.
    let edit = widgets::bare_field(&mut app.search.text, query_id, p, 19.0, "Search apps and files", text_rect.width()).lock_focus(true);
    let response = ui.put(text_rect, edit);
    if app.focus_query_next_frame {
        response.request_focus();
        app.focus_query_next_frame = false;
    }
}

/// The sort order, ending at `right_center`; clicking it opens a menu of them all. Returns
/// its left edge.
fn sort_button(app: &mut LauncherApp, ui: &mut Ui, right_center: Pos2) -> f32 {
    const HEIGHT: f32 = 30.0;
    const PADDING: f32 = 11.0;
    const GLYPH_WIDTH: f32 = 20.0;
    let p = app.palette;
    let sort = app.search.sort;
    let ctx = ui.ctx().clone();
    let label = ui.painter().layout_no_wrap(sort.label().to_owned(), theme::text(13.0), p.text);
    let id = Id::unique("sort button");
    let width = motion::ease(&ctx, id.with("width"), 2.0 * PADDING + GLYPH_WIDTH + label.size().x, motion::QUICK);
    let rect = Rect::from_min_max(right_center - vec2(width, HEIGHT / 2.0), right_center + vec2(0.0, HEIGHT / 2.0));
    let button = ui.interact(rect, id, Sense::click());
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Sort by: {}", sort.label())));
    let menu_open = egui::Popup::is_id_open(&ctx, egui::Popup::default_response_id(&button));
    let button = if menu_open { button } else { button.on_hover_text("Sort by (Ctrl+S)") };
    if button.clicked() {
        app.focus_query_next_frame = true;
    }
    let lit = motion::switch(&ctx, id.with("lit"), button.hovered() || menu_open, motion::QUICK);
    let colour = p.text_muted.lerp_to_gamma(p.text, lit);
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, CornerRadius::same((HEIGHT / 2.0) as u8), p.surface_hover.gamma_multiply(lit));
    let glyph_center = pos2(rect.left() + PADDING + 6.0, rect.center().y);
    painter.text(glyph_center, Align2::CENTER_CENTER, glyph::SORT, theme::icon(13.0), colour);
    let label_center = pos2(rect.left() + PADDING + GLYPH_WIDTH + label.size().x / 2.0, rect.center().y);
    widgets::centered_text(&painter, label_center, sort.label(), &theme::text(13.0), colour);

    egui::Popup::menu(&button).align(egui::RectAlign::BOTTOM_END).gap(6.0).show(|ui| {
        for order in SortOrder::ALL {
            if sort_choice(ui, order.label(), order == sort) {
                app.search.sort_by(order);
                app.focus_query_next_frame = true;
            }
        }
    });
    rect.left()
}

/// A sort order in the menu, with a tick on the current one.
fn sort_choice(ui: &mut Ui, label: &str, current: bool) -> bool {
    let tick = if current { ui.visuals().text_color() } else { Color32::TRANSPARENT };
    choice(ui, glyph::CHECK, tick, label, SORT_MENU_WIDTH)
}

/// The item's icon, `points` wide around `center`, drawn `scale` times its size.
fn draw_icon(app: &LauncherApp, painter: &egui::Painter, target: &LaunchTarget, kind: ResultKind, center: Pos2, points: f32, scale: f32) {
    let (square, pixel_width) = crate::icons::icon_square(center, points, painter.ctx().pixels_per_point());
    let rect = if scale == 1.0 { square } else { Rect::from_center_size(square.center(), square.size() * scale) };
    match app.icons.get(target, pixel_width) {
        Some(texture) => {
            painter.image(texture, rect, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            let fallback = match kind {
                ResultKind::App => glyph::APP,
                ResultKind::File => glyph::DOCUMENT,
                ResultKind::Folder => glyph::FOLDER,
            };
            painter.text(rect.center(), Align2::CENTER_CENTER, fallback, theme::icon(rect.height() * 0.7), app.palette.text_muted);
        }
    }
}

fn menu_entry(ui: &mut Ui, icon: &str, label: &str) -> bool {
    choice(ui, icon, ui.visuals().text_color(), label, 200.0)
}

fn choice(ui: &mut Ui, icon: &str, icon_color: Color32, label: &str, min_width: f32) -> bool {
    let mut job = LayoutJob::default();
    job.append(icon, 0.0, egui::TextFormat::simple(theme::icon(13.0), icon_color));
    job.append(label, 10.0, egui::TextFormat::simple(theme::text(14.0), ui.visuals().text_color()));
    let entry = egui::Button::new(job).frame(true).frame_when_inactive(false).min_size(vec2(min_width, 26.0));
    ui.add(entry).clicked()
}

/// Open, Run as administrator, and for a file, Show in folder and Copy path.
fn launch_entries(ui: &mut Ui, target: &LaunchTarget, actions: &mut Vec<Action>) {
    let entries = [
        (glyph::OPEN, "Open", Action::Launch as fn(LaunchTarget) -> Action),
        (glyph::ADMIN, "Run as administrator", Action::LaunchAsAdmin),
    ];
    let file_entries = [(glyph::FOLDER, "Show in folder", Action::Reveal as fn(LaunchTarget) -> Action), (glyph::COPY, "Copy path", Action::CopyPath)];
    let has_file = target.file_path().is_some();
    for (icon, label, action) in entries.into_iter().chain(file_entries.into_iter().filter(|_| has_file)) {
        if menu_entry(ui, icon, label) {
            actions.push(action(target.clone()));
        }
    }
}

fn pin_entry(ui: &mut Ui, name: &str, target: &LaunchTarget, pinned: bool, actions: &mut Vec<Action>) {
    let (icon, label) = if pinned { (glyph::UNPIN, "Unpin") } else { (glyph::PIN, "Pin") };
    if menu_entry(ui, icon, label) {
        actions.push(Action::TogglePin { name: name.to_string(), target: target.clone() });
    }
}

fn results_list(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let list = ResultList {
        id: Id::unique("results"),
        search: &app.search,
        selected: (app.active_shape != ActiveShape::AnswerCard).then_some(app.search.selected),
        rows_shown: app.config.search.rows_shown,
        on_click: RowAction::Launch,
    };
    if let Some(index) = result_list(app, ui, list, actions) {
        app.search.selected = index;
        app.active_shape = ActiveShape::Results;
    }
}

/// What clicking a result row, or Enter on the selected one, does.
#[derive(Clone, Copy, PartialEq)]
pub enum RowAction {
    Launch,
    TogglePin,
}

impl RowAction {
    pub fn action(self, item: &ResultItem) -> Action {
        match self {
            RowAction::Launch => Action::Launch(item.target.clone()),
            RowAction::TogglePin => Action::TogglePin { name: item.title.clone(), target: item.target.clone() },
        }
    }
}

/// A search's results, `rows_shown` rows tall, scrolling to the rest.
pub struct ResultList<'a> {
    /// Its highlight and scroll position are kept under this.
    pub id: Id,
    /// New text, or another sort order, starts the list at the top.
    pub search: &'a Search,
    /// The highlighted row, if any. When it changes, the list scrolls to it.
    pub selected: Option<usize>,
    pub rows_shown: usize,
    pub on_click: RowAction,
}

/// Draws the list, which has `PANEL_PADDING` beside it for the scroll bar; returns the row the pointer moved onto, if any. Only the rows in
/// view are laid out.
pub fn result_list(app: &LauncherApp, ui: &mut Ui, list: ResultList, actions: &mut Vec<Action>) -> Option<usize> {
    let p = app.palette;
    let ctx = ui.ctx().clone();
    let spacing = ui.spacing().item_spacing.y;
    let pitch = ROW_HEIGHT + spacing;
    let selected_last_frame_id = list.id.with("selected last frame");
    let selection_moved = ctx.data(|d| d.get_temp::<Option<usize>>(selected_last_frame_id)) != Some(list.selected);
    ctx.data_mut(|d| d.insert_temp(selected_last_frame_id, list.selected));
    let mut pointed_at = None;
    let items = &list.search.results;
    let height = (items.len().min(list.rows_shown.max(1)) as f32 * pitch - spacing).max(0.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let bar_span = rect.y_range().shrink(f32::from(INNER_RADIUS));
    let (mut ui, scroll_area) = widgets::scroll_area(ui, rect, PANEL_PADDING, bar_span);
    scroll_area
        .id_salt((list.id, &list.search.text, list.search.sort.label()))
        .show_rows(&mut ui, ROW_HEIGHT, items.len(), |ui, in_view| {
            let highlight = ui.painter().add(egui::Shape::Noop);
            let left = ui.max_rect().left();
            let width = ui.available_width();
            let first_row_top = ui.max_rect().top() - in_view.start as f32 * pitch;
            for index in in_view {
                let item = &items[index];
                let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::click());
                if response.hovered() && app.pointer_moved_since_shown && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                    pointed_at = Some(index);
                }
                let pinned = app.config.is_pinned(&item.target);
                let mut painter = ui.painter().clone();
                painter.multiply_opacity(motion::ease_from(&ctx, list.id.with(("row", &item.target)), 0.0, 1.0, motion::QUICK));
                result_row(app, ui, &painter, rect, item, pinned, list.search.sort);
                let response = match list.on_click {
                    RowAction::TogglePin => response.on_hover_text(if pinned { "Click to unpin" } else { "Click to pin" }),
                    RowAction::Launch => response,
                };
                if response.clicked() {
                    actions.push(list.on_click.action(item));
                }
                response.context_menu(|ui| {
                    launch_entries(ui, &item.target, actions);
                    ui.separator();
                    pin_entry(ui, &item.title, &item.target, pinned, actions);
                });
            }
            if let Some(selected) = list.selected.filter(|&index| index < items.len()) {
                let target = selected as f32 * pitch;
                let offset = motion::ease(&ctx, list.id.with("highlight"), target, motion::QUICK);
                let rect = Rect::from_min_size(pos2(left, first_row_top + offset), vec2(width, ROW_HEIGHT));
                ui.painter().set(highlight, widgets::highlight(p, rect, INNER_RADIUS, target - offset));
                if selection_moved {
                    let row = Rect::from_min_size(pos2(left, first_row_top + selected as f32 * pitch), vec2(width, ROW_HEIGHT));
                    ui.scroll_to_rect(row, None);
                }
            }
        });
    pointed_at
}

/// The date, type or size a list sorted by it shows at the right of the item's row.
pub fn sorted_detail(item: &ResultItem, sort: SortOrder) -> Option<String> {
    match sort {
        SortOrder::Relevance | SortOrder::Name => None,
        SortOrder::DateModified => windows_text::time_or_date(item.modified?),
        SortOrder::Type => Some(item.extension()?.to_uppercase()),
        SortOrder::Size => Some(windows_text::file_size(item.size?)),
    }
}

/// One result: its icon, name, and path under the name. On the right, the date, type or size
/// the list is sorted by, or else what the item is; always the latter for pins, which are on top
/// whatever the order.
fn result_row(app: &LauncherApp, ui: &Ui, painter: &egui::Painter, rect: Rect, item: &ResultItem, pinned: bool, sort: SortOrder) {
    let p = app.palette;
    let icon_center = pos2(rect.left() + 30.0, rect.center().y);
    draw_icon(app, painter, &item.target, item.kind, icon_center, ROW_ICON, 1.0);
    let icon_rect = Rect::from_center_size(icon_center, vec2(ROW_ICON, ROW_ICON));

    let steam_game = matches!(item.target, LaunchTarget::SteamGame { .. });
    let badge = match item.kind {
        ResultKind::App if steam_game && pinned => "Pinned Steam game",
        ResultKind::App if steam_game => "Steam game",
        ResultKind::App if pinned => "Pinned app",
        ResultKind::App => "App",
        ResultKind::File if pinned => "Pinned file",
        ResultKind::File => "File",
        ResultKind::Folder if pinned => "Pinned folder",
        ResultKind::Folder => "Folder",
    };
    let detail = if pinned { None } else { sorted_detail(item, sort) };
    let badge_galley = ui.painter().layout_no_wrap(detail.unwrap_or_else(|| badge.to_owned()), theme::text(12.0), p.text_faint);
    let badge_pos = pos2(rect.right() - 14.0 - badge_galley.size().x, rect.center().y - badge_galley.size().y / 2.0);
    painter.galley(badge_pos, badge_galley, p.text_faint);

    let text_left = icon_rect.right() + 14.0;
    let text_width = (badge_pos.x - 16.0 - text_left).max(40.0);
    let title = elided(ui, &item.title, theme::semibold(15.0), p.text, text_width);
    let has_subtitle = !item.subtitle.is_empty();
    let title_y = if has_subtitle { rect.top() + 7.0 } else { rect.center().y - title.size().y / 2.0 };
    painter.galley(pos2(text_left, title_y), title, p.text);
    if has_subtitle {
        let path = fit_path(ui, &item.subtitle, theme::text(12.0), text_width);
        let subtitle = elided(ui, &path, theme::text(12.0), p.text_muted, text_width);
        painter.galley(pos2(text_left, rect.top() + 28.0), subtitle, p.text_muted);
    }
}

/// `path` shortened to fit `width`: its drive, "…", and as many of the folders nearest
/// its end as fit. Text that is not a path, or fits, comes back as it is.
pub fn fit_path(ui: &Ui, path: &str, font: FontId, width: f32) -> String {
    let fits = |text: &str| ui.painter().layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE).size().x <= width;
    let parts: Vec<&str> = path.split('\\').collect();
    if parts.len() < 3 || fits(path) {
        return path.to_owned();
    }
    let shortened = |kept_at_end: usize| format!("{}\\…\\{}", parts[0], parts[parts.len() - kept_at_end..].join("\\"));
    (1..parts.len() - 1).rev().map(shortened).find(|candidate| fits(candidate)).unwrap_or_else(|| shortened(1))
}

/// A line under the results when there is something to say: files unavailable, still
/// searching, or no matches.
fn status_line(app: &LauncherApp, ui: &mut Ui) {
    let p = app.palette;
    let alone = app.search.results.is_empty();
    let (icon, text, color) = match &app.search.file_status {
        FileSearchStatus::Unavailable(reason) => (Some(glyph::WARNING), format!("Files unavailable: {reason}"), p.warning),
        FileSearchStatus::Searching if alone => (None, "Searching files…".to_string(), p.text_muted),
        _ if alone => (None, "No matches".to_string(), p.text_muted),
        _ => return,
    };
    let appear = motion::ease_from(ui.ctx(), Id::unique("status line").with(&text), 0.0, 1.0, motion::NORMAL);
    let mut job = LayoutJob::default();
    if let Some(icon) = icon {
        job.append(icon, 0.0, egui::TextFormat::simple(theme::icon(12.0), color));
    }
    job.append(&text, if icon.is_some() { 6.0 } else { 0.0 }, egui::TextFormat::simple(theme::text(13.0), color));
    let galley = ui.painter().layout_job(job);
    let height = if alone { 36.0 } else { galley.size().y + 10.0 };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let at = if alone { rect.center() - galley.size() / 2.0 } else { pos2(rect.left() + 8.0, rect.bottom() - galley.size().y) };
    let mut painter = ui.painter().clone();
    painter.multiply_opacity(appear);
    painter.galley(at, galley, color);
}

fn pinned_tiles(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let p = app.palette;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(egui::RichText::new("Pinned").font(theme::semibold(12.0)).color(p.text_muted));
    });
    ui.add_space(4.0);

    let pins = &app.config.pinned;
    let highlight = ui.painter().add(egui::Shape::Noop);
    let mut selected_rect = None;

    let columns = ((ui.available_width() + TILE_GAP) / (TILE_SIZE.x + TILE_GAP)).floor().max(1.0) as usize;
    for (row_index, row) in pins.chunks(columns).enumerate() {
        if row_index > 0 {
            ui.add_space(TILE_GAP);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = TILE_GAP;
            for (column_index, pin) in row.iter().enumerate() {
                let index = row_index * columns + column_index;
                let (rect, response) = ui.allocate_exact_size(TILE_SIZE, Sense::click_and_drag());
                if index == app.search.selected {
                    selected_rect = Some(rect);
                }
                let dragged_over = response.dnd_hover_payload::<usize>().is_some_and(|from| *from != index);
                let fill = if dragged_over { p.selection } else { p.surface.gamma_multiply(motion::hover(ui.ctx(), &response)) };
                ui.painter().rect_filled(rect, CornerRadius::same(INNER_RADIUS), fill);
                if dragged_over {
                    ui.painter().rect_stroke(rect, CornerRadius::same(INNER_RADIUS), Stroke::new(1.0, p.accent), StrokeKind::Inside);
                }
                let ctx = ui.ctx();
                let hover = motion::hover(ctx, &response);
                let pressed = motion::switch(ctx, response.id.with("pressed"), response.is_pointer_button_down_on(), motion::QUICK);
                let icon_center = pos2(rect.center().x, rect.top() + 32.0 - 2.0 * hover);
                draw_icon(app, ui.painter(), &pin.target, ResultKind::App, icon_center, TILE_ICON, 1.0 - 0.08 * pressed);
                let name = elided(ui, &pin.name, theme::text(12.0), p.text, TILE_SIZE.x - 10.0);
                ui.painter().galley(pos2(rect.center().x - name.size().x / 2.0, rect.bottom() - 26.0), name, p.text);

                response.dnd_set_drag_payload(index);
                if let Some(from) = response.dnd_release_payload::<usize>() {
                    actions.push(Action::MovePin { from: *from, to: index });
                }
                if response.clicked() {
                    actions.push(Action::Launch(pin.target.clone()));
                }
                let response = response.on_hover_ui(|ui| {
                    ui.label(&pin.name);
                    let location = search::location(&pin.target, &app.apps);
                    if !location.is_empty() {
                        ui.label(location);
                    }
                });
                response.context_menu(|ui| {
                    launch_entries(ui, &pin.target, actions);
                    ui.separator();
                    if index > 0 && menu_entry(ui, glyph::LEFT, "Move left") {
                        actions.push(Action::MovePin { from: index, to: index - 1 });
                    }
                    if index + 1 < pins.len() && menu_entry(ui, glyph::RIGHT, "Move right") {
                        actions.push(Action::MovePin { from: index, to: index + 1 });
                    }
                    pin_entry(ui, &pin.name, &pin.target, true, actions);
                });
            }
        });
    }
    if let Some(target) = selected_rect {
        let ctx = ui.ctx();
        let left = motion::ease(ctx, Id::unique("tile highlight x"), target.left(), motion::QUICK);
        let top = motion::ease(ctx, Id::unique("tile highlight y"), target.top(), motion::QUICK);
        let rect = Rect::from_min_size(pos2(left, top), target.size());
        ui.painter().set(highlight, egui::Shape::rect_filled(rect, CornerRadius::same(INNER_RADIUS), p.selection));
    }
}

/// Draws the answer card at the bottom of the room kept above the capsule.
pub fn answer_above_search(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let area = ui.max_rect();
    let Some(answer) = lay_out_answer(app, ui, area.width(), AnswerFrame::Glass) else { return };
    let rect = Rect::from_min_max(pos2(area.left(), area.bottom() - GAP - answer.height), pos2(area.right(), area.bottom() - GAP));
    let next_frame = Rect::from_min_max(pos2(area.left(), area.bottom() - GAP - answer.next_height), rect.max);
    draw_answer(app, ui, rect, next_frame, answer, actions);
}

/// How the answer is set off from what is around it.
#[derive(Clone, Copy, PartialEq)]
enum AnswerFrame {
    /// A glass shape of its own, like the capsule and the panel.
    Glass,
    /// A raised block inside the results panel.
    InPanel,
}

impl AnswerFrame {
    /// Between the frame's edge and its text; clears the rounded corners at the sides.
    fn padding(self) -> egui::Vec2 {
        match self {
            AnswerFrame::Glass => vec2(22.0, 12.0),
            AnswerFrame::InPanel => vec2(16.0, 10.0),
        }
    }

    fn corner_radius(self) -> f32 {
        match self {
            AnswerFrame::Glass => SHAPE_RADIUS,
            AnswerFrame::InPanel => f32::from(INNER_RADIUS),
        }
    }

    fn min_height(self) -> f32 {
        match self {
            AnswerFrame::Glass => CAPSULE_HEIGHT,
            AnswerFrame::InPanel => ROW_HEIGHT,
        }
    }
}

/// The answer laid out for a frame of a given width.
struct AnswerLayout {
    frame: AnswerFrame,
    text: Arc<Galley>,
    colour: Color32,
    /// The frame's height as drawn this frame. A card of its own grows from the
    /// capsule's height to `settled_height`, and on as more text arrives; inside the
    /// results panel, the panel's height eases instead.
    height: f32,
    /// The frame's height a frame from now.
    next_height: f32,
    /// As tall as its text, up to `ANSWER_MAX_HEIGHT`.
    settled_height: f32,
    /// From 0 as the card appears to 1.
    opacity: f32,
}

fn lay_out_answer(app: &LauncherApp, ui: &Ui, width: f32, frame: AnswerFrame) -> Option<AnswerLayout> {
    let card = app.answer.as_ref()?;
    let (body, colour) = reply_text(&card.text, &card.state, app.palette);
    let padding = frame.padding();
    let text = ui.painter().layout(body, theme::text(14.0), colour, width - 2.0 * padding.x);
    let settled_height = (ANSWER_LABEL_HEIGHT + text.size().y + 2.0 * padding.y).clamp(frame.min_height(), ANSWER_MAX_HEIGHT);
    let ctx = ui.ctx();
    let id = Id::unique("answer card").with(card.request_id);
    let (height, next_height) = match frame {
        AnswerFrame::Glass => {
            let height = motion::ease_from(ctx, id.with("height"), frame.min_height(), settled_height, motion::NORMAL);
            (height, motion::next_frame(ctx, id.with("height")).unwrap_or(height))
        }
        AnswerFrame::InPanel => (settled_height, settled_height),
    };
    let opacity = motion::ease_from(ctx, id.with("opacity"), 0.0, 1.0, motion::NORMAL);
    Some(AnswerLayout { frame, text, colour, height, next_height, settled_height, opacity })
}

/// Draws the answer in `rect`: its frame, the model's name, a copy button, and the text
/// (scrolling when it is taller than the frame allows). Clicking it opens a chat.
/// `next_frame` is where the frame will be a frame from now.
fn draw_answer(app: &mut LauncherApp, ui: &mut Ui, rect: Rect, next_frame: Rect, answer: AnswerLayout, actions: &mut Vec<Action>) {
    let Some(card) = &app.answer else { return };
    let (opens_chat, has_text, copied_at) = (opens_chat(card), !card.text.trim().is_empty(), card.copied_at);
    let waiting = card.state == AnswerState::Waiting;
    let p = app.palette;
    let ui = &mut ui.new_child(UiBuilder::new().max_rect(rect));
    ui.multiply_opacity(answer.opacity);
    // While the card grows, its text is cut off at its edge.
    ui.set_clip_rect(rect.expand(1.0).intersect(ui.clip_rect()));
    let response = ui.interact(rect, Id::unique("answer-card"), if opens_chat { Sense::click() } else { Sense::hover() });
    if opens_chat && response.hovered() && app.pointer_moved_since_shown && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
        app.active_shape = ActiveShape::AnswerCard;
    }
    let selected = app.active_shape == ActiveShape::AnswerCard;
    match answer.frame {
        AnswerFrame::Glass => {
            let active = motion::switch(ui.ctx(), Id::unique("answer card active"), selected, motion::QUICK);
            let outline = shape_outline(&p, active);
            // Inset by half the outline, so the outline covers the fill's edge.
            ui.painter().rect_filled(rect.shrink(1.0), CornerRadius::same((SHAPE_RADIUS - 1.0) as u8), p.selection.gamma_multiply(active));
            let shape = app.moving_glass_shape(rect, next_frame, SHAPE_RADIUS, outline);
            ui.painter().add(shape);
        }
        AnswerFrame::InPanel if selected => {
            ui.painter().add(widgets::highlight(p, rect, INNER_RADIUS, 0.0));
        }
        AnswerFrame::InPanel => {
            ui.painter().rect_filled(rect, CornerRadius::same(INNER_RADIUS), p.surface);
        }
    }

    let inner = rect.shrink2(answer.frame.padding());
    let model = app.config.answers.source.model_label();
    ui.painter().text(inner.left_top(), Align2::LEFT_TOP, model, theme::semibold(11.0), p.text_faint);

    // Added after the card, so it takes the clicks over it.
    let mut hint_right = inner.right();
    if has_text {
        let copy_rect = Rect::from_center_size(pos2(inner.right() - 7.0, inner.top() + 7.0), vec2(24.0, 24.0));
        let copy = ui.interact(copy_rect, Id::unique("answer-copy"), Sense::click()).on_hover_text("Copy");
        widgets::icon_button_at(ui, p, copy_rect, &copy, glyph::COPY);
        if copy.clicked() {
            actions.push(Action::CopyAnswer);
        }
        hint_right = copy_rect.left() - 4.0;
    }
    let copied_for = copied_at.map(|t| t.elapsed()).filter(|e| *e < COPIED_NOTICE);
    let hint = match copied_for {
        Some(_) => "Copied",
        None if opens_chat && selected => "Enter to chat",
        None if opens_chat && response.hovered() => "Click to chat",
        None => "",
    };
    ui.painter().text(pos2(hint_right, inner.top()), Align2::RIGHT_TOP, hint, theme::text(11.0), p.text_faint);
    if let Some(elapsed) = copied_for {
        ui.ctx().request_repaint_after(COPIED_NOTICE - elapsed);
    }

    let body_rect = inner.with_min_y(inner.top() + ANSWER_LABEL_HEIGHT);
    let settled_body_height = answer.settled_height - 2.0 * answer.frame.padding().y - ANSWER_LABEL_HEIGHT;
    let (text, colour) = (answer.text, answer.colour);
    if text.size().y <= settled_body_height + 0.5 {
        let mut painter = ui.painter().clone();
        if waiting {
            let time = ui.input(|i| i.time) as f32;
            painter.multiply_opacity(0.55 + 0.45 * (time * 3.0).cos().abs());
            ui.ctx().request_repaint();
        }
        painter.galley(body_rect.min, text, colour);
    } else {
        let padding = answer.frame.padding();
        let bar_span = Rangef::new(body_rect.top(), rect.bottom() - answer.frame.corner_radius());
        let (mut body_ui, scroll_area) = widgets::scroll_area(ui, body_rect, padding.x, bar_span);
        scroll_area.id_salt("answer-scroll").show(&mut body_ui, |ui| {
            let (at, _) = ui.allocate_exact_size(text.size(), Sense::hover());
            ui.painter().galley(at.min, text, colour);
        });
    }
    if opens_chat && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        actions.push(Action::OpenChat);
    }
}

/// What a reply shows as it arrives and once it has ended, and in which
/// colour: the text, or why there is none.
pub fn reply_text(text: &str, state: &AnswerState, p: theme::Palette) -> (String, Color32) {
    let text = text.trim();
    match state {
        AnswerState::Waiting => ("Asking\u{2026}".into(), p.text_faint),
        AnswerState::Streaming => (text.into(), p.text),
        AnswerState::Ended(AnswerEnd::Complete) if text.is_empty() => ("No answer came back.".into(), p.text_muted),
        AnswerState::Ended(AnswerEnd::Complete) => (text.into(), p.text),
        AnswerState::Ended(AnswerEnd::CutOff) => (format!("{text}\u{2026}"), p.text),
        AnswerState::Ended(AnswerEnd::Declined) if text.is_empty() => ("The model declined to answer this.".into(), p.text_muted),
        AnswerState::Ended(AnswerEnd::Declined) => (format!("{text}\n(The model stopped answering this.)"), p.text),
        AnswerState::Ended(AnswerEnd::NoKey) => {
            ("Add an API key in Settings (Ctrl+,) to get answers here.".into(), p.text_muted)
        }
        AnswerState::Ended(AnswerEnd::Failed(reason)) => (reason.clone(), p.warning),
    }
}
