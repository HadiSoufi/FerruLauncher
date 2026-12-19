//! The settings page: its pages listed down the left, the chosen page's settings on the
//! right, in cards of rows. Every change is saved and applied as soon as it is made.

use super::{
    Action, LauncherApp, PIN_SEARCH_ROWS_SHOWN, ViewHeight, motion,
    search_view::{self, SHAPE_RADIUS},
    theme,
    theme::glyph,
};
use crate::{
    answers::MODEL_NAME,
    config::LaunchTarget,
    config::{AnswerPosition, Backdrop, data_dir},
    hotkey,
    shortcut::Shortcut,
};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Id, Layout, Rect, Sense, Stroke, StrokeKind, TextureId, Ui, UiBuilder,
    pos2, vec2,
};

/// The page's whole height, the same on every page, so switching pages does not resize
/// the window; a page taller than this scrolls.
const PAGE_HEIGHT: f32 = 500.0;
/// Between the page's edge and what is inside it.
const PADDING: f32 = 12.0;
const SIDEBAR_WIDTH: f32 = 168.0;
const SIDEBAR_GAP: f32 = 16.0;
/// The back button and "Settings" on the left; the page's title on the right.
const HEADER_HEIGHT: f32 = 44.0;
const NAV_ROW_HEIGHT: f32 = 36.0;
/// Cards and sidebar rows: concentric with the page's corners.
const CARD_RADIUS: u8 = (SHAPE_RADIUS - PADDING) as u8;
/// Inside a card row, around its text and control.
const ROW_PADDING: egui::Vec2 = egui::Vec2::new(16.0, 11.0);
/// Between a row's text and its control.
const ROW_GAP: f32 = 16.0;
/// A row is at least this tall inside its padding, so rows with and without a
/// description line up.
const ROW_MIN_CONTENT_HEIGHT: f32 = 30.0;
const SEGMENT_HEIGHT: f32 = 30.0;
/// How far a page's contents slide as it appears, in points: up when moving down the
/// list of pages, down when moving up it.
const PAGE_SLIDE: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    General,
    Appearance,
    Search,
    Answers,
    Pinned,
}

impl Page {
    const ALL: [Page; 5] = [Page::General, Page::Appearance, Page::Search, Page::Answers, Page::Pinned];

    /// For test mode's state.
    pub fn name(self) -> &'static str {
        match self {
            Page::General => "general",
            Page::Appearance => "appearance",
            Page::Search => "search",
            Page::Answers => "answers",
            Page::Pinned => "pinned",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Page::General => "General",
            Page::Appearance => "Appearance",
            Page::Search => "Search",
            Page::Answers => "Answers",
            Page::Pinned => "Pinned",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Page::General => glyph::SETTINGS,
            Page::Appearance => glyph::COLOUR,
            Page::Search => glyph::SEARCH,
            Page::Answers => glyph::CHAT,
            Page::Pinned => glyph::PIN,
        }
    }
}

/// Draws the settings view and returns its height.
pub fn draw(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) -> ViewHeight {
    let ctx = ui.ctx().clone();
    let area = ui.max_rect();
    let page_rect = Rect::from_min_size(area.min, vec2(area.width(), PAGE_HEIGHT));
    let shape = app.glass_shape(page_rect, SHAPE_RADIUS, app.palette.outline(app.palette.hairline));
    ui.painter().add(shape);

    let (escape, previous_page, next_page) = ctx.input_mut(|i| {
        // Ctrl+Shift+Tab first: the Ctrl+Tab pattern also matches with Shift held.
        (
            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
            i.consume_key(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, egui::Key::Tab),
            i.consume_key(egui::Modifiers::CTRL, egui::Key::Tab),
        )
    });
    if escape {
        // While recording, the keyboard hook keeps Esc from egui; this covers test mode.
        actions.push(if app.recording_shortcut { Action::StopRecordingShortcut } else { Action::CloseSettings });
    }
    let index = Page::ALL.iter().position(|p| *p == app.settings_page).unwrap_or(0);
    if next_page {
        app.settings_page = Page::ALL[(index + 1) % Page::ALL.len()];
    } else if previous_page {
        app.settings_page = Page::ALL[(index + Page::ALL.len() - 1) % Page::ALL.len()];
    }
    if app.recording_shortcut && app.settings_page != Page::General {
        actions.push(Action::StopRecordingShortcut);
    }

    let inner = page_rect.shrink(PADDING);
    let sidebar = Rect::from_min_size(inner.min, vec2(SIDEBAR_WIDTH, inner.height()));
    draw_sidebar(app, ui, sidebar, actions);

    let content = Rect::from_min_max(pos2(sidebar.right() + SIDEBAR_GAP, inner.top()), inner.max);
    let p = app.palette;
    let (entrance, slide) = page_entrance(&ctx, app.settings_page);
    let mut title_painter = ui.painter().clone();
    title_painter.multiply_opacity(entrance);
    let title_at = pos2(content.left() + 2.0, content.top() + HEADER_HEIGHT / 2.0 + slide);
    title_painter.text(title_at, Align2::LEFT_CENTER, app.settings_page.title(), theme::semibold(20.0), p.text);

    let body = content.with_min_y(content.top() + HEADER_HEIGHT);
    let mut body_ui = ui.new_child(UiBuilder::new().max_rect(body.translate(vec2(0.0, slide))).layout(Layout::top_down(Align::Min)));
    body_ui.set_clip_rect(body.intersect(ui.clip_rect()));
    body_ui.multiply_opacity(entrance);
    let previous = app.config.clone();
    let page = app.settings_page;
    let scrolled = egui::ScrollArea::vertical()
        .id_salt(("settings", page.name()))
        .max_height(body.height())
        .auto_shrink([false, false])
        .show(&mut body_ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            match page {
                Page::General => general_page(app, ui, actions),
                Page::Appearance => appearance_page(app, ui),
                Page::Search => search_page(app, ui),
                Page::Answers => answers_page(app, ui, actions),
                Page::Pinned => pinned_page(app, ui, actions),
            }
        });
    app.note_settings_scroll(scrolled.state.unclamped_offset().y);
    if app.config != previous {
        app.settings_changed(&ctx, &previous);
    }
    ViewHeight::fixed(PAGE_HEIGHT)
}

/// How far the page has faded in since it was switched to, from 0 to 1, and how far its
/// contents are still to slide, in points.
fn page_entrance(ctx: &egui::Context, page: Page) -> (f32, f32) {
    let id = Id::unique("settings page entrance");
    let index = Page::ALL.iter().position(|p| *p == page).unwrap_or(0);
    let drawn: Option<usize> = ctx.data(|d| d.get_temp(id.with("page drawn")));
    if drawn != Some(index) {
        ctx.data_mut(|d| d.insert_temp(id.with("page drawn"), index));
        if let Some(before) = drawn {
            let direction: f32 = if index > before { 1.0 } else { -1.0 };
            ctx.data_mut(|d| d.insert_temp(id.with("direction"), direction));
            motion::set(ctx, id, 0.0);
        }
    }
    let entrance = motion::ease(ctx, id, 1.0, motion::NORMAL);
    let direction: f32 = ctx.data(|d| d.get_temp(id.with("direction"))).unwrap_or(1.0);
    (entrance, (1.0 - entrance) * PAGE_SLIDE * direction)
}

/// The back button, "Settings", and a row per page.
fn draw_sidebar(app: &mut LauncherApp, ui: &mut Ui, sidebar: Rect, actions: &mut Vec<Action>) {
    let p = app.palette;
    let back_rect = Rect::from_center_size(pos2(sidebar.left() + 18.0, sidebar.top() + HEADER_HEIGHT / 2.0), vec2(32.0, 32.0));
    let back = ui.interact(back_rect, Id::unique("settings-back"), Sense::click()).on_hover_text("Back");
    ui.painter().circle_filled(back_rect.center(), 16.0, p.surface_hover.gamma_multiply(motion::hover(ui.ctx(), &back)));
    ui.painter().text(back_rect.center(), Align2::CENTER_CENTER, glyph::BACK, theme::icon(13.0), p.text);
    ui.painter().text(pos2(back_rect.right() + 8.0, back_rect.center().y), Align2::LEFT_CENTER, "Settings", theme::semibold(16.0), p.text);
    if back.clicked() {
        actions.push(Action::CloseSettings);
    }

    // The highlight slides to the chosen page, beneath the rows.
    let highlight = ui.painter().add(egui::Shape::Noop);
    let mut selected_rect = None;
    let ctx = ui.ctx().clone();
    let mut top = sidebar.top() + HEADER_HEIGHT;
    for page in Page::ALL {
        let rect = Rect::from_min_size(pos2(sidebar.left(), top), vec2(sidebar.width(), NAV_ROW_HEIGHT));
        top += NAV_ROW_HEIGHT + 2.0;
        let response = ui.interact(rect, Id::unique(("settings-page", page.name())), Sense::click());
        if response.clicked() {
            app.settings_page = page;
        }
        let selected = app.settings_page == page;
        if selected {
            selected_rect = Some(rect);
        } else {
            ui.painter().rect_filled(rect, CornerRadius::same(CARD_RADIUS), p.surface_hover.gamma_multiply(motion::hover(&ctx, &response)));
        }
        let chosen = motion::switch(&ctx, response.id.with("chosen"), selected, motion::QUICK);
        let text_colour = p.text_muted.lerp_to_gamma(p.text, chosen);
        ui.painter().text(pos2(rect.left() + 14.0, rect.center().y), Align2::LEFT_CENTER, page.glyph(), theme::icon(14.0), text_colour);
        ui.painter().text(pos2(rect.left() + 40.0, rect.center().y), Align2::LEFT_CENTER, page.title(), theme::text(14.0), text_colour);
    }
    if let Some(target) = selected_rect {
        let top = motion::ease(&ctx, Id::unique("settings page highlight"), target.top(), motion::QUICK);
        let rect = Rect::from_min_size(pos2(target.left(), top), target.size());
        let bar = Rect::from_center_size(pos2(rect.left() + 1.5, rect.center().y), vec2(3.0, 16.0));
        ui.painter().set(
            highlight,
            egui::Shape::Vec(vec![
                egui::Shape::rect_filled(rect, CornerRadius::same(CARD_RADIUS), p.selection),
                egui::Shape::rect_filled(bar, CornerRadius::same(2), p.accent),
            ]),
        );
    }
}

fn general_page(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let p = app.palette;
    let (recording, can_record) = (app.recording_shortcut, app.can_record_shortcut());
    let shortcut = app.config.hotkeys.launch_with;
    let description = if !can_record {
        Some("Unavailable when started with --no-hotkeys")
    } else if recording {
        Some("Press keys, or tap a single modifier key")
    } else {
        None
    };
    let warning = match app.recorded_shortcut_problem {
        Some(problem) => Some(problem.to_string()),
        None if !recording && hotkey::registration_failed() => {
            Some(format!("{shortcut} is already in use"))
        }
        None => None,
    };
    let config = &mut app.config;
    card(ui, p, |rows| {
        rows.row_with_warning("Hotkey", description, warning.as_deref(), |ui| {
            ui.add_enabled_ui(can_record, |ui| {
                if shortcut_button(ui, p, shortcut, recording).clicked() {
                    actions.push(if recording { Action::StopRecordingShortcut } else { Action::RecordShortcut });
                }
            });
        });
        rows.row("Close on losing focus", None, |ui| {
            toggle(ui, p, &mut config.behaviour.hide_when_focus_lost);
        });
        rows.row("Launch on startup", None, |ui| {
            toggle(ui, p, &mut config.behaviour.start_with_windows);
        });
    });
    let file = data_dir().join("config.toml").display().to_string();
    card(ui, p, |rows| {
        rows.row("Settings file", Detail::Path(&file), |ui| {
            if ui.button("Show in folder").clicked() {
                actions.push(Action::RevealSettingsFile);
            }
        });
    });
}

fn appearance_page(app: &mut LauncherApp, ui: &mut Ui) {
    let p = app.palette;
    let appearance = &mut app.config.appearance;
    card(ui, p, |rows| {
        rows.row("Windows colours", Some("Match the system theme and accent colour"), |ui| {
            toggle(ui, p, &mut appearance.match_windows);
        });
        rows.shown_when(!appearance.match_windows, |rows| {
            rows.row("Accent colour", None, |ui| {
                ui.color_edit_button_srgb(&mut appearance.accent);
            });
            rows.row("Background colour", None, |ui| {
                ui.color_edit_button_srgb(&mut appearance.tint);
            });
        });
    });
    card(ui, p, |rows| {
        rows.row("Background", None, |ui| {
            segmented(ui, p, &mut appearance.backdrop, &[(Backdrop::Glass, "Acrylic"), (Backdrop::Solid, "Solid")], None);
        });
        rows.shown_when(appearance.backdrop == Backdrop::Glass, |rows| {
            rows.row("Opacity", None, |ui| {
                ui.add(
                    egui::Slider::new(&mut appearance.tint_opacity, 0.0..=1.0)
                        .custom_formatter(|value, _| format!("{:.0}%", value * 100.0)),
                );
            });
        });
    });
    card(ui, p, |rows| {
        rows.row("Window width", None, |ui| {
            // Applied when the slider is let go: resizing the window moves the slider
            // under the pointer, which would change the value again.
            let dragged_width_id = Id::unique("window width being dragged");
            let mut width = ui.data(|d| d.get_temp(dragged_width_id)).unwrap_or(appearance.width);
            let slider = ui.add(egui::Slider::new(&mut width, 520.0..=1000.0).step_by(10.0));
            if slider.dragged() {
                ui.data_mut(|d| d.insert_temp(dragged_width_id, width));
            } else {
                ui.data_mut(|d| d.remove::<f32>(dragged_width_id));
                appearance.width = width;
            }
        });
    });
}

fn search_page(app: &mut LauncherApp, ui: &mut Ui) {
    let p = app.palette;
    let everything_problem = app.everything_problem.as_ref().map(|problem| format!("{problem}; using Windows Search"));
    let search = &mut app.config.search;
    card(ui, p, |rows| {
        rows.row("Rows shown", Some("The list scrolls to the rest"), |ui| {
            ui.add(egui::Slider::new(&mut search.rows_shown, 3..=20));
        });
    });
    section(ui, p, "Integrations", |ui| {
        card(ui, p, |rows| {
            let warning = everything_problem.as_deref().filter(|_| search.everything_enabled);
            rows.row_with_warning("Everything Search", None, warning, |ui| {
                toggle(ui, p, &mut search.everything_enabled);
            });
            rows.shown_when(search.everything_enabled, |rows| {
                rows.row("Everything instance", None, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut search.everything_instance).hint_text("Default").desired_width(150.0));
                });
            });
            rows.row("Steam Library", None, |ui| {
                toggle(ui, p, &mut search.steam_enabled);
            });
        });
    });
    card(ui, p, |rows| {
        rows.shown_when(true, |rows| {
            rows.block("Excluded folders", None, |ui| {
                let new_path_id = Id::unique("new-excluded-path");
                let mut new_path: String = ui.data_mut(|d| d.get_temp(new_path_id).unwrap_or_default());
                ui.horizontal(|ui| {
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut new_path).hint_text("Folder path").desired_width(ui.available_width() - 64.0),
                    );
                    let submitted = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.button("Add").clicked() || submitted) && !new_path.trim().is_empty() {
                        search.excluded_paths.insert(0, new_path.trim().to_string());
                        new_path.clear();
                    }
                });
                ui.data_mut(|d| d.insert_temp(new_path_id, new_path));
                let mut remove = None;
                for (index, path) in search.excluded_paths.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(path).font(theme::text(13.0)));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button(egui::RichText::new(glyph::DELETE).font(theme::icon(12.0))).on_hover_text("Remove").clicked() {
                                remove = Some(index);
                            }
                        });
                    });
                }
                if let Some(index) = remove {
                    search.excluded_paths.remove(index);
                }
            });
        });
    });
}

fn answers_page(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let p = app.palette;
    let key_saved = app.api_key_saved;
    let key_error = app.api_key_error.clone();
    let answers = &mut app.config.answers;
    card(ui, p, |rows| {
        rows.row("Answers", Detail::Text(&format!("Quick answers from {MODEL_NAME}")), |ui| {
            toggle(ui, p, &mut answers.enabled);
        });
        rows.shown_when(answers.enabled, |rows| {
            rows.row("Ask automatically", Some("When a search looks like a question; Tab asks for any search"), |ui| {
                toggle(ui, p, &mut answers.ask_automatically);
            });
            rows.block("Position", None, |ui| {
                let options = [
                    (AnswerPosition::AboveSearch, "Above search"),
                    (AnswerPosition::BetweenSearchAndResults, "Below search"),
                    (AnswerPosition::InsideResults, "In results"),
                    (AnswerPosition::BelowResults, "Below results"),
                ];
                segmented(ui, p, &mut answers.position, &options, Some(ui.available_width()));
            });
        });
    });
    fold(ui, Id::unique("api key card"), answers.enabled, |ui| card(ui, p, |rows| {
        if key_saved {
            rows.row("API key", Some("Stored in Windows Credential Manager"), |ui| {
                if ui.button("Remove").clicked() {
                    actions.push(Action::RemoveApiKey);
                }
            });
        } else {
            rows.block("API key", Some("Create one at platform.claude.com; stored in Windows Credential Manager"), |ui| {
                let typed_id = Id::unique("typed-api-key");
                let mut typed: String = ui.data_mut(|d| d.get_temp(typed_id).unwrap_or_default());
                ui.horizontal(|ui| {
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut typed)
                            .password(true)
                            .hint_text("sk-ant-api…")
                            .desired_width(ui.available_width() - 64.0),
                    );
                    let submitted = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.button("Save").clicked() || submitted) && !typed.trim().is_empty() {
                        actions.push(Action::SaveApiKey(std::mem::take(&mut typed)));
                    }
                });
                ui.data_mut(|d| d.insert_temp(typed_id, typed));
                if let Some(reason) = &key_error {
                    ui.label(egui::RichText::new(reason).font(theme::text(12.0)).color(p.warning));
                }
            });
        }
    }));
}

/// A pin being dragged, and how far below its row's top the pointer took hold of it.
pub struct DraggedPin {
    pub target: LaunchTarget,
    grab: f32,
}

fn pinned_page(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let p = app.palette;
    pin_search(app, ui, actions);
    let pins = app.config.pinned.clone();
    let shown: Vec<(Option<TextureId>, String)> =
        pins.iter().map(|pin| (app.icons.get(&pin.target).map(|t| t.id()), app.pin_as_result(pin, &[]).subtitle)).collect();
    let pointer = ui.input(|i| i.pointer.primary_down().then_some(i.pointer.interact_pos()).flatten());
    if pointer.is_none() {
        app.dragged_pin = None;
    }
    let mut unpin = None;
    let mut moved = None;
    card(ui, p, |rows| {
        rows.shown_when(true, |rows| {
            if pins.is_empty() {
                rows.row("No pins", Some("Search above, or press Ctrl+P on a search result"), |_| {});
                return;
            }
            let ctx = rows.ui.ctx().clone();
            let height_id = rows.id.with("pin row height");
            let row_height: f32 = ctx.data(|d| d.get_temp(height_id)).unwrap_or(56.0);
            let pitch = row_height + 1.0;
            let width = rows.ui.available_width();
            let (list, _) = rows.ui.allocate_exact_size(vec2(width, pitch * pins.len() as f32 - 1.0), Sense::hover());
            let last = pins.len() - 1;
            let lifts: Vec<f32> = pins
                .iter()
                .map(|pin| {
                    let dragged = app.dragged_pin.as_ref().is_some_and(|d| d.target == pin.target);
                    motion::switch(&ctx, Id::unique(("pin lifted", &pin.target)), dragged, motion::QUICK)
                })
                .collect();
            let mut order: Vec<usize> = (0..pins.len()).collect();
            order.sort_by(|a, b| lifts[*a].total_cmp(&lifts[*b]));
            for index in order {
                let (pin, (icon, location), lift) = (&pins[index], &shown[index], lifts[index]);
                let top_id = Id::unique(("pin row top", &pin.target));
                let slot_top = list.top() + index as f32 * pitch;
                let dragged = app.dragged_pin.as_ref().filter(|d| d.target == pin.target);
                let top = match (dragged, pointer) {
                    (Some(dragged), Some(pointer)) => {
                        let top = (pointer.y - dragged.grab).clamp(list.top(), list.bottom() - row_height);
                        motion::set(&ctx, top_id, top);
                        let over = ((top + row_height / 2.0 - list.top()) / pitch).floor().clamp(0.0, last as f32) as usize;
                        if over != index {
                            moved = Some((index, over));
                        }
                        top
                    }
                    _ => motion::ease(&ctx, top_id, slot_top, motion::NORMAL),
                };
                let rect = Rect::from_min_size(pos2(list.left(), top), vec2(width, row_height));
                let painter = rows.ui.painter().clone();
                if index > 0 && lift == 0.0 {
                    painter.hline(list.x_range(), top - 0.5, Stroke::new(1.0, p.hairline));
                }
                let backdrop = painter.add(egui::Shape::Noop);
                let mut row_ui = rows.ui.new_child(UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min)));
                let mut cell = Rows { ui: &mut row_ui, p, id: rows.id, count: 0 };
                let laid_out = cell.item(*icon, &pin.name, Detail::Path(location), |ui| {
                    let unpin_button = egui::Button::new(egui::RichText::new(glyph::UNPIN).font(theme::icon(12.0)));
                    if ui.add(unpin_button).on_hover_text("Unpin").clicked() {
                        unpin = Some(pin.target.clone());
                    }
                });
                if (laid_out.row.height() - row_height).abs() > 0.5 {
                    ctx.data_mut(|d| d.insert_temp(height_id, laid_out.row.height()));
                    ctx.request_discard("a pinned row changed height");
                }
                let grab_area = rect.with_max_x(laid_out.control.left() - ROW_GAP / 2.0);
                let response = row_ui.interact(grab_area, Id::unique(("pinned row", &pin.target)), Sense::drag());
                if response.drag_started()
                    && let Some(pointer) = pointer
                {
                    app.dragged_pin = Some(DraggedPin { target: pin.target.clone(), grab: pointer.y - top });
                }
                let hover = motion::switch(&ctx, response.id.with("hover"), row_ui.rect_contains_pointer(rect), motion::QUICK);
                response.on_hover_cursor(egui::CursorIcon::Grab);
                painter.set(backdrop, pin_row_backdrop(p, rect, index == 0, index == last, hover, lift));
            }
        })
    });
    if app.dragged_pin.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }
    if let Some((from, to)) = moved {
        let pin = app.config.pinned.remove(from);
        app.config.pinned.insert(to, pin);
    }
    if let Some(target) = unpin {
        app.config.pinned.retain(|pin| pin.target != target);
    }
}

/// A pinned row's hover fill, or, as it is lifted to be dragged, a raised tile with a
/// shadow and the accent outline. In place, its outer corners are the card's.
fn pin_row_backdrop(p: theme::Palette, rect: Rect, first: bool, last: bool, hover: f32, lift: f32) -> egui::Shape {
    let in_place = |at_card_corner: bool| if at_card_corner { f32::from(CARD_RADIUS) } else { 0.0 };
    let corner = |at_card_corner: bool| egui::lerp(in_place(at_card_corner)..=f32::from(CARD_RADIUS), lift).round() as u8;
    let (top, bottom) = (corner(first), corner(last));
    let radius = CornerRadius { nw: top, ne: top, sw: bottom, se: bottom };
    let raised = rect.expand2(vec2(3.0 * lift, 0.0));
    let shadow = egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha((90.0 * lift) as u8) };
    egui::Shape::Vec(vec![
        shadow.as_shape(raised, radius).into(),
        egui::Shape::rect_filled(raised, radius, opaque(p.tint).gamma_multiply(lift)),
        egui::Shape::rect_filled(raised, radius, p.surface.gamma_multiply(lift)),
        egui::Shape::rect_filled(raised, radius, p.surface_hover.gamma_multiply(hover * (1.0 - lift))),
        egui::Shape::rect_filled(raised, radius, p.selection.gamma_multiply(lift)),
        egui::Shape::rect_stroke(raised, radius, Stroke::new(1.0, p.accent.gamma_multiply(lift)), StrokeKind::Inside),
    ])
}

fn opaque(colour: Color32) -> Color32 {
    let [r, g, b, _] = colour.to_srgba_unmultiplied();
    Color32::from_rgb(r, g, b)
}

/// Settings under a heading.
fn section(ui: &mut Ui, p: theme::Palette, title: &str, contents: impl FnOnce(&mut Ui)) {
    ui.add_space(4.0);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(title).font(theme::semibold(13.0)).color(p.text_muted));
        });
        contents(ui);
    });
}

/// A search box for apps, games, files and folders to pin, with the main search's results
/// for it under it, in the same rows. Clicking a row, or Enter on the highlighted one,
/// pins or unpins it; the arrow keys move the highlight.
fn pin_search(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    const FIELD_HEIGHT: f32 = 40.0;
    let p = app.palette;
    let field_id = Id::unique("pin-search");
    let searching = !app.pin_search.trim().is_empty();
    let result_count = app.pin_search_results.len();
    if searching && result_count > 0 && ui.memory(|m| m.has_focus(field_id)) {
        let (down, up) = ui.input_mut(|i| {
            (i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown), i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp))
        });
        let step = isize::from(down) - isize::from(up);
        app.pin_search_selected = (app.pin_search_selected as isize + step).rem_euclid(result_count as isize) as usize;
    }
    card(ui, p, |rows| {
        let ui = &mut *rows.ui;
        let (field_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), FIELD_HEIGHT), Sense::hover());
        let glyph_at = pos2(field_rect.left() + ROW_PADDING.x + 7.0, field_rect.center().y);
        ui.painter().text(glyph_at, Align2::CENTER_CENTER, glyph::SEARCH, theme::icon(14.0), p.text_muted);
        let text_rect = field_rect.with_min_x(field_rect.left() + ROW_PADDING.x + 26.0).with_max_x(field_rect.right() - ROW_PADDING.x);
        let field = ui.put(
            text_rect,
            egui::TextEdit::singleline(&mut app.pin_search)
                .id(field_id)
                .frame(egui::Frame::NONE)
                .font(theme::text(14.0))
                .text_color(p.text)
                .hint_text(egui::RichText::new("Search apps, games and files to pin").color(p.text_faint))
                .align(Align2::LEFT_CENTER)
                .desired_width(text_rect.width()),
        );
        if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            if let Some(item) = app.pin_search_results.get(app.pin_search_selected) {
                actions.push(search_view::RowAction::TogglePin.action(item));
            }
            field.request_focus();
        }
        rows.count = 1;
        rows.shown_when(searching, |rows| {
            if app.pin_search_results.is_empty() {
                rows.row("No results", None, |_| {});
                return;
            }
            rows.divider();
            let ui = &mut *rows.ui;
            let results = std::mem::take(&mut app.pin_search_results);
            let query = app.pin_search.clone();
            let list = search_view::ResultList {
                id: Id::unique("pin search results"),
                query: &query,
                items: &results,
                selected: Some(app.pin_search_selected),
                rows_shown: PIN_SEARCH_ROWS_SHOWN.min(app.config.search.rows_shown),
                on_click: search_view::RowAction::TogglePin,
            };
            ui.add_space(4.0);
            let pointed_at = egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(4, 0))
                .show(ui, |ui| search_view::result_list(app, ui, list, actions))
                .inner;
            ui.add_space(4.0);
            app.pin_search_results = results;
            if let Some(index) = pointed_at {
                app.pin_search_selected = index;
            }
            rows.count += 1;
        });
    });
}

/// A raised card of setting rows, divided by hairlines.
fn card(ui: &mut Ui, p: theme::Palette, rows: impl FnOnce(&mut Rows)) {
    // Cards on one page share a scope id, so each gets the id of its place on the page.
    let id = ui.next_auto_id();
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.hairline))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            rows(&mut Rows { ui, p, id, count: 0 });
        });
}

/// Contents that apply only while `shown`: they fold away when it turns false and open
/// again when it turns true. Their height eases to a new one when it changes.
fn fold<R>(ui: &mut Ui, id: Id, shown: bool, contents: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let ctx = ui.ctx().clone();
    let open = motion::switch(&ctx, id.with("open"), shown, motion::NORMAL);
    if open == 0.0 {
        return None;
    }
    let width = ui.available_width();
    let top_left = ui.cursor().min;
    // Before they are first measured, contents that are opening are hidden for a frame.
    let shown_height = match motion::shown_height(&ctx, id) {
        Some(height) => Some(height * open),
        None if open < 1.0 => Some(0.0),
        None => None,
    };
    let space = Rect::from_min_size(top_left, vec2(width, f32::from(u16::MAX)));
    let mut child = ui.new_child(UiBuilder::new().max_rect(space).layout(Layout::top_down(Align::Min)));
    if let Some(height) = shown_height {
        child.set_clip_rect(Rect::from_min_size(top_left, vec2(width, height)).intersect(ui.clip_rect()));
    }
    child.multiply_opacity(open);
    let result = contents(&mut child);
    let full_height = child.min_rect().height();
    motion::measure(&ctx, id, full_height);
    ui.allocate_exact_size(vec2(width, shown_height.unwrap_or(full_height)), Sense::hover());
    Some(result)
}

/// The line under a row's name.
#[derive(Clone, Copy)]
enum Detail<'a> {
    None,
    /// Wraps to as many lines as it needs.
    Text(&'a str),
    /// Kept to one line: a long path keeps its drive and the folders nearest its end.
    Path(&'a str),
}

impl<'a> From<Option<&'a str>> for Detail<'a> {
    fn from(text: Option<&'a str>) -> Self {
        text.map_or(Detail::None, Detail::Text)
    }
}

/// Where a row went: the whole row, and its control.
struct LaidOutRow {
    row: Rect,
    control: Rect,
}

struct Rows<'a> {
    ui: &'a mut Ui,
    p: theme::Palette,
    /// The card's; rows remember their control's width under it.
    id: Id,
    /// Rows so far, the divider before this one counted.
    count: usize,
}

impl Rows<'_> {
    /// Rows that apply only while `shown`, such as settings that depend on the one above
    /// them being on. They fold away when it turns false.
    fn shown_when(&mut self, shown: bool, rows: impl FnOnce(&mut Rows)) {
        let (p, id, count) = (self.p, self.id, self.count);
        let added = fold(self.ui, id.with(("fold", count)), shown, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut nested = Rows { ui, p, id, count };
            rows(&mut nested);
            nested.count
        });
        if let Some(count) = added {
            self.count = count;
        }
    }

    /// A setting: its name, and a description under it, on the left; its control on
    /// the right, centred against the text.
    fn row<'d>(&mut self, title: &str, detail: impl Into<Detail<'d>>, control: impl FnOnce(&mut Ui)) {
        let _ = self.row_with_icon(None, title, detail.into(), None, control);
    }

    /// A row with a line under its description in the warning colour.
    fn row_with_warning(&mut self, title: &str, description: Option<&str>, warning: Option<&str>, control: impl FnOnce(&mut Ui)) {
        let _ = self.row_with_icon(None, title, description.into(), warning, control);
    }

    /// A row led by an icon, such as a pinned item.
    fn item(&mut self, icon: Option<TextureId>, title: &str, detail: Detail, control: impl FnOnce(&mut Ui)) -> LaidOutRow {
        self.row_with_icon(Some(icon), title, detail, None, control)
    }

    /// `icon`: None for no icon column; Some(None) for an icon not loaded yet.
    fn row_with_icon(
        &mut self,
        icon: Option<Option<TextureId>>,
        title: &str,
        detail: Detail,
        warning: Option<&str>,
        control: impl FnOnce(&mut Ui),
    ) -> LaidOutRow {
        const ICON_SIZE: f32 = 22.0;
        self.divider();
        let p = self.p;
        let ui = &mut *self.ui;
        let width = ui.available_width();
        // The control is laid out after the text, so the text wraps to the width the
        // control took last frame.
        let control_width_id = self.id.with(("row control width", self.count));
        let control_width: f32 = ui.data(|d| d.get_temp(control_width_id)).unwrap_or(120.0);
        let icon_width = if icon.is_some() { ICON_SIZE + 12.0 } else { 0.0 };
        let text_width = (width - 2.0 * ROW_PADDING.x - icon_width - control_width - ROW_GAP).max(60.0);
        let title_text = ui.painter().layout(title.to_owned(), theme::text(14.0), p.text, text_width);
        let description_text = match detail {
            Detail::None => None,
            Detail::Text(text) => Some(ui.painter().layout(text.to_owned(), theme::text(12.0), p.text_muted, text_width)),
            Detail::Path(path) => {
                let mut job = egui::text::LayoutJob::simple(
                    search_view::fit_path(ui, path, theme::text(12.0), text_width),
                    theme::text(12.0),
                    p.text_muted,
                    text_width,
                );
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                Some(ui.painter().layout_job(job))
            }
        };
        let warning_text = warning.map(|w| ui.painter().layout(w.to_owned(), theme::text(12.0), p.warning, text_width));
        let text_height = title_text.size().y
            + description_text.as_ref().map_or(0.0, |d| 1.0 + d.size().y)
            + warning_text.as_ref().map_or(0.0, |w| 3.0 + w.size().y);
        let content_height = text_height.max(ROW_MIN_CONTENT_HEIGHT);
        let (rect, _) = ui.allocate_exact_size(vec2(width, content_height + 2.0 * ROW_PADDING.y), Sense::hover());
        let inner = rect.shrink2(ROW_PADDING);

        if let Some(icon) = icon {
            let icon_rect = Rect::from_center_size(pos2(inner.left() + ICON_SIZE / 2.0, inner.center().y), vec2(ICON_SIZE, ICON_SIZE));
            if let Some(texture) = icon {
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().image(texture, icon_rect, uv, Color32::WHITE);
            }
        }
        let text_left = inner.left() + icon_width;
        let text_top = inner.center().y - text_height / 2.0;
        let title_height = title_text.size().y;
        ui.painter().galley(pos2(text_left, text_top), title_text, p.text);
        let mut line_top = text_top + title_height;
        if let Some(description_text) = description_text {
            line_top += 1.0;
            let height = description_text.size().y;
            ui.painter().galley(pos2(text_left, line_top), description_text, p.text_muted);
            line_top += height;
        }
        if let Some(warning_text) = warning_text {
            ui.painter().galley(pos2(text_left, line_top + 3.0), warning_text, p.warning);
        }

        let control_rect = Rect::from_min_max(pos2(text_left + text_width + ROW_GAP, inner.top()), inner.max);
        let mut control_ui = ui.new_child(UiBuilder::new().max_rect(control_rect).layout(Layout::right_to_left(Align::Center)));
        control(&mut control_ui);
        let used = control_ui.min_rect().width();
        if (used - control_width).abs() > 0.5 {
            // The text was wrapped to the old width; this pass is not shown, and the next
            // one wraps it to the new width.
            ui.data_mut(|d| d.insert_temp(control_width_id, used));
            ui.ctx().request_discard("a settings row's control changed width");
            ui.ctx().request_repaint();
        }
        LaidOutRow { row: rect, control: control_ui.min_rect() }
    }

    /// A setting whose control is too wide to sit beside its name: name and
    /// description, with the control under them.
    fn block(&mut self, title: &str, description: Option<&str>, contents: impl FnOnce(&mut Ui)) {
        self.divider();
        let p = self.p;
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(ROW_PADDING.x as i8, (ROW_PADDING.y + 1.0) as i8))
            .show(self.ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(egui::RichText::new(title).font(theme::text(14.0)).color(p.text));
                if let Some(description) = description {
                    ui.label(egui::RichText::new(description).font(theme::text(12.0)).color(p.text_muted));
                }
                ui.add_space(9.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                contents(ui);
            });
    }

    fn divider(&mut self) {
        if self.count > 0 {
            let (rect, _) = self.ui.allocate_exact_size(vec2(self.ui.available_width(), 1.0), Sense::hover());
            self.ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, self.p.hairline));
        }
        self.count += 1;
    }
}

/// The launch shortcut as key caps, in a button that records a new one; while
/// recording it asks for the shortcut instead.
fn shortcut_button(ui: &mut Ui, p: theme::Palette, shortcut: Shortcut, recording: bool) -> egui::Response {
    const CAP_HEIGHT: f32 = 24.0;
    const CAP_PADDING: f32 = 8.0;
    const CAP_GAP: f32 = 4.0;
    const AROUND_CAPS: f32 = 3.0;
    let labels = if recording { vec!["Press a shortcut…".to_string()] } else { shortcut.key_names() };
    let galleys: Vec<_> = labels.iter().map(|label| ui.painter().layout_no_wrap(label.clone(), theme::text(13.0), p.text)).collect();
    let caps_width =
        galleys.iter().map(|g| g.size().x + 2.0 * CAP_PADDING).sum::<f32>() + CAP_GAP * galleys.len().saturating_sub(1) as f32;
    let size = vec2(caps_width + 2.0 * AROUND_CAPS, CAP_HEIGHT + 2.0 * AROUND_CAPS);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    let description = if recording { "Press a shortcut".to_string() } else { format!("Hotkey {shortcut}") };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &description));
    let painter = ui.painter();
    let radius = CornerRadius::same(8);
    let hover = motion::hover(ui.ctx(), &response);
    if recording {
        painter.rect(rect, radius, p.selection, Stroke::new(1.5, p.accent), StrokeKind::Inside);
    } else {
        painter.rect_filled(rect, radius, p.surface_hover.gamma_multiply(hover));
    }
    let mut left = rect.left() + AROUND_CAPS;
    for galley in galleys {
        let cap = Rect::from_min_size(pos2(left, rect.top() + AROUND_CAPS), vec2(galley.size().x + 2.0 * CAP_PADDING, CAP_HEIGHT));
        if !recording {
            painter.rect(cap, CornerRadius::same(5), p.surface, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
        }
        let colour = if recording { p.accent } else { p.text };
        painter.galley(pos2(cap.left() + CAP_PADDING, cap.center().y - galley.size().y / 2.0), galley, colour);
        left = cap.right() + CAP_GAP;
    }
    response
}

/// An on/off switch.
fn toggle(ui: &mut Ui, p: theme::Palette, on: &mut bool) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(40.0, 20.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let (enabled, now_on) = (ui.is_enabled(), *on);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, enabled, now_on, ""));
    // Off: an outline with a small grey knob at the left. On: an accent track with a
    // white knob at the right. The knob slides and the track fills between them.
    let ctx = ui.ctx();
    let turned_on = motion::switch(ctx, response.id.with("on"), *on, motion::QUICK);
    let hover = motion::hover(ctx, &response);
    let radius = rect.height() / 2.0;
    let corners = CornerRadius::same(radius as u8);
    let painter = ui.painter();
    painter.rect_filled(rect, corners, p.surface_hover.gamma_multiply(hover * (1.0 - turned_on)));
    painter.rect_stroke(rect, corners, Stroke::new(1.0, p.text_muted.gamma_multiply(1.0 - turned_on)), StrokeKind::Inside);
    let track = p.accent.lerp_to_gamma(p.accent.gamma_multiply(0.85), hover);
    painter.rect_filled(rect, corners, track.gamma_multiply(turned_on));
    let knob = pos2(egui::lerp((rect.left() + radius)..=(rect.right() - radius), turned_on), rect.center().y);
    painter.circle_filled(knob, egui::lerp(5.0..=6.0, turned_on), p.text_muted.lerp_to_gamma(p.on_accent(), turned_on));
    response
}

/// A pill of choices, one selected. `fill_width`: share that width equally between the
/// choices; otherwise each is as wide as its label.
fn segmented<T: PartialEq + Copy>(ui: &mut Ui, p: theme::Palette, value: &mut T, options: &[(T, &str)], fill_width: Option<f32>) {
    const INSET: f32 = 3.0;
    const LABEL_PADDING: f32 = 14.0;
    let font = theme::text(13.0);
    let widths: Vec<f32> = match fill_width {
        Some(width) => vec![(width - 2.0 * INSET) / options.len() as f32; options.len()],
        None => options
            .iter()
            .map(|(_, label)| ui.painter().layout_no_wrap((*label).to_owned(), font.clone(), p.text).size().x + 2.0 * LABEL_PADDING)
            .collect(),
    };
    let (rect, pill) = ui.allocate_exact_size(vec2(widths.iter().sum::<f32>() + 2.0 * INSET, SEGMENT_HEIGHT), Sense::hover());
    let radius = CornerRadius::same((SEGMENT_HEIGHT / 2.0) as u8);
    ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
    let ctx = ui.ctx().clone();

    let mut segments = Vec::with_capacity(options.len());
    let mut left = rect.left() + INSET;
    for (index, width) in widths.iter().enumerate() {
        let segment = Rect::from_min_size(pos2(left, rect.top() + INSET), vec2(*width, SEGMENT_HEIGHT - 2.0 * INSET));
        left += width;
        let response = ui.interact(segment, ui.scope_id().with(("segment", index)), Sense::click());
        if response.clicked() {
            *value = options[index].0;
        }
        segments.push((segment, response));
    }
    // Hover fills, then the accent pill sliding to the chosen choice, then the labels.
    let inner_radius = CornerRadius::same(((SEGMENT_HEIGHT - 2.0 * INSET) / 2.0) as u8);
    for (segment, response) in &segments {
        ui.painter().rect_filled(*segment, inner_radius, p.surface_hover.gamma_multiply(motion::hover(&ctx, response)));
    }
    if let Some(chosen) = options.iter().position(|(option, _)| *option == *value) {
        let target = segments[chosen].0;
        let left = motion::ease(&ctx, pill.id.with("pill left"), target.left(), motion::QUICK);
        let width = motion::ease(&ctx, pill.id.with("pill width"), target.width(), motion::QUICK);
        ui.painter().rect_filled(Rect::from_min_size(pos2(left, target.top()), vec2(width, target.height())), inner_radius, p.accent);
    }
    for ((segment, response), (option, label)) in segments.iter().zip(options) {
        let chosen = motion::switch(&ctx, response.id.with("chosen"), *value == *option, motion::QUICK);
        let resting = if response.hovered() { p.text } else { p.text_muted };
        ui.painter().text(segment.center(), Align2::CENTER_CENTER, *label, font.clone(), resting.lerp_to_gamma(p.on_accent(), chosen));
    }
}
