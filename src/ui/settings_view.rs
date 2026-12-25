//! The settings page: its pages listed down the left, the chosen page's settings on the
//! right, in cards of rows. Every change is saved and applied as soon as it is made.

use super::{
    Action, LauncherApp, ViewHeight, motion, search,
    search_view::{self, SHAPE_RADIUS},
    theme,
    theme::glyph,
    widgets::{self, PAGE_HEADER_HEIGHT, PAGE_HEIGHT, PAGE_PADDING, button, icon_button, segmented, slider, toggle},
};
use super::ask_key::AskKey;
use crate::{
    answers::Provider,
    config::{AnswerPosition, Backdrop, LaunchTarget, SortOrder},
    hotkey,
    shortcut::{Modifier, Shortcut},
};
use egui::{
    self, Align, Align2, Color32, CornerRadius, Id, Layout, Rect, Sense, Stroke, StrokeKind, TextureId, Ui, UiBuilder,
    pos2, vec2,
};

const SIDEBAR_WIDTH: f32 = 168.0;
const SIDEBAR_GAP: f32 = 16.0;
const NAV_ROW_HEIGHT: f32 = 36.0;
/// Cards and sidebar rows: concentric with the page's corners.
const CARD_RADIUS: u8 = (SHAPE_RADIUS - PAGE_PADDING) as u8;
/// Inside a card row, around its text and control.
const ROW_PADDING: egui::Vec2 = egui::Vec2::new(16.0, 11.0);
/// Between a row's text and its control.
const ROW_GAP: f32 = 16.0;
/// How much further in a sub-setting's name starts than the setting it belongs to.
const SUB_SETTING_INDENT: f32 = 18.0;
/// Width of a pin's icon in the Pinned page's rows, in points.
const PIN_ROW_ICON: f32 = 22.0;
/// A row is at least this tall inside its padding, so rows with and without a
/// description line up.
const ROW_MIN_CONTENT_HEIGHT: f32 = 30.0;
/// How far a page's contents slide as it appears, in points: up when moving down the
/// list of pages, down when moving up it.
const PAGE_SLIDE: f32 = 12.0;
/// Rows the Pinned page's search shows at once, at most.
const PIN_SEARCH_ROWS_SHOWN: usize = 5;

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
            Page::Answers => "AI answers",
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
    let inner = widgets::page(app, ui);
    if app.recording_ask_key {
        record_ask_key(app, &ctx);
    }

    let (escape, previous_page, next_page) = ctx.input_mut(|i| {
        // Ctrl+Shift+Tab first: the Ctrl+Tab pattern also matches with Shift held.
        (
            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
            i.consume_key(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, egui::Key::Tab),
            i.consume_key(egui::Modifiers::CTRL, egui::Key::Tab),
        )
    });
    if escape {
        actions.push(if app.recording_shortcut { Action::StopRecordingShortcut } else { Action::BackToSearch });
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

    let sidebar = Rect::from_min_size(inner.min, vec2(SIDEBAR_WIDTH, inner.height()));
    draw_sidebar(app, ui, sidebar, actions);

    let content = Rect::from_min_max(pos2(sidebar.right() + SIDEBAR_GAP, inner.top()), inner.max);
    let p = app.palette;
    let (entrance, slide) = page_entrance(&ctx, app.settings_page);
    let mut title_painter = ui.painter().clone();
    title_painter.multiply_opacity(entrance);
    let title_at = pos2(content.left() + 2.0, content.top() + PAGE_HEADER_HEIGHT / 2.0 + slide);
    title_painter.text(title_at, Align2::LEFT_CENTER, app.settings_page.title(), theme::semibold(20.0), p.text);

    // The scroll bar floats over the right edge of the scrolled area, so the area reaches
    // past the cards into the margin.
    const SCROLL_BAR_ROOM: f32 = 9.0;
    let body = content.with_min_y(content.top() + PAGE_HEADER_HEIGHT).with_max_x(content.right() + SCROLL_BAR_ROOM);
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
            egui::Frame::new().inner_margin(egui::Margin { right: SCROLL_BAR_ROOM as i8, ..Default::default() }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 12.0;
                match page {
                    Page::General => general_page(app, ui, actions),
                    Page::Appearance => appearance_page(app, ui),
                    Page::Search => search_page(app, ui),
                    Page::Answers => answers_page(app, ui, actions),
                    Page::Pinned => pinned_page(app, ui, actions),
                }
            });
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
    if widgets::page_header(ui, p, sidebar, "Settings", "Back") {
        actions.push(Action::BackToSearch);
    }

    let highlight = ui.painter().add(egui::Shape::Noop);
    let mut selected_rect = None;
    let ctx = ui.ctx().clone();
    let mut top = sidebar.top() + PAGE_HEADER_HEIGHT;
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
        ui.painter().set(highlight, widgets::highlight(p, rect, CARD_RADIUS, target.top() - top));
    }
}

fn general_page(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let p = app.palette;
    let (recording, can_record) = (app.recording_shortcut, app.can_record_shortcut());
    let shortcut = app.config.hotkeys.launch_with;
    let warning = match app.recorded_shortcut_problem {
        Some(problem) => Some(problem.to_string()),
        None if !recording && hotkey::registration_failed() => {
            Some(format!("{shortcut} is already in use"))
        }
        None => None,
    };
    let config = &mut app.config;
    card(ui, p, |rows| {
        rows.row_with_warning("Hotkey", warning.as_deref(), |ui| {
            ui.add_enabled_ui(can_record, |ui| {
                if key_caps_button(ui, p, &shortcut.key_names(), recording).clicked() {
                    actions.push(if recording { Action::StopRecordingShortcut } else { Action::RecordShortcut });
                }
            });
        });
        rows.sub_settings(shortcut == Shortcut::Tap(Modifier::Win), |rows| {
            rows.row("Suppress Start menu", |ui| {
                toggle(ui, p, &mut config.hotkeys.keep_start_closed);
            });
        });
        rows.row("Close on losing focus", |ui| {
            toggle(ui, p, &mut config.behaviour.hide_when_focus_lost);
        });
        rows.row("Launch on startup", |ui| {
            toggle(ui, p, &mut config.behaviour.start_with_windows);
        });
        rows.row_with_warning("Hardware acceleration", app.graphics_card_problem.as_deref(), |ui| {
            toggle(ui, p, &mut config.behaviour.hardware_acceleration);
        });
    });
    card(ui, p, |rows| {
        rows.row("Settings file", |ui| {
            if button(ui, p, "Show in folder").clicked() {
                actions.push(Action::RevealSettingsFile);
            }
        });
    });
}

fn appearance_page(app: &mut LauncherApp, ui: &mut Ui) {
    let p = app.palette;
    let appearance = &mut app.config.appearance;
    card(ui, p, |rows| {
        rows.row("Use Windows' Colors", |ui| {
            toggle(ui, p, &mut appearance.match_windows);
        });
        rows.sub_settings(!appearance.match_windows, |rows| {
            rows.row("Accent colour", |ui| {
                ui.color_edit_button_srgb(&mut appearance.accent);
            });
            rows.row("Background colour", |ui| {
                ui.color_edit_button_srgb(&mut appearance.tint);
            });
        });
    });
    card(ui, p, |rows| {
        rows.row("Background", |ui| {
            segmented(ui, p, &mut appearance.backdrop, &[(Backdrop::Glass, "Acrylic"), (Backdrop::Solid, "Solid")], None);
        });
        rows.sub_settings(appearance.backdrop == Backdrop::Glass, |rows| {
            rows.row("Opacity", |ui| {
                slider(ui, p, &mut appearance.tint_opacity, 0.0..=1.0, 0.01, |value| format!("{:.0}%", value * 100.0));
            });
        });
    });
    card(ui, p, |rows| {
        rows.row("Window width", |ui| {
            // Applied when the slider is let go, since the window resizing moves the slider.
            let dragged_width_id = Id::unique("window width being dragged");
            let mut width = ui.data(|d| d.get_temp(dragged_width_id)).unwrap_or(appearance.width);
            let slider = slider(ui, p, &mut width, 520.0..=1000.0, 10.0, |value| format!("{value:.0}"));
            if slider.is_pointer_button_down_on() {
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
        rows.row("Results per page", |ui| {
            let mut rows_shown = search.rows_shown as f32;
            slider(ui, p, &mut rows_shown, 3.0..=20.0, 1.0, |value| format!("{value:.0}"));
            search.rows_shown = rows_shown as usize;
        });
        rows.block("Default sort order", |ui| {
            let options = SortOrder::ALL.map(|order| (order, order.label()));
            segmented(ui, p, &mut search.sort_by, &options, Some(ui.available_width()));
        });
    });
    section(ui, p, "Integrations", |ui| {
        card(ui, p, |rows| {
            let warning = everything_problem.as_deref().filter(|_| search.everything_enabled);
            rows.row_with_warning("Everything Search", warning, |ui| {
                toggle(ui, p, &mut search.everything_enabled);
            });
            rows.sub_settings(search.everything_enabled, |rows| {
                rows.row("Everything instance", |ui| {
                    ui.add(egui::TextEdit::singleline(&mut search.everything_instance).hint_text("Default").desired_width(150.0));
                });
            });
            rows.row("Steam Library", |ui| {
                toggle(ui, p, &mut search.steam_enabled);
            });
        });
    });
    card(ui, p, |rows| {
        rows.eased(|rows| {
            rows.block("Excluded folders", |ui| {
                if let Some(path) = widgets::field_with_button(ui, p, Id::unique("new excluded folder"), "Folder path", false, "Add") {
                    search.excluded_paths.insert(0, path);
                }
                let mut remove = None;
                for (index, path) in search.excluded_paths.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(path).font(theme::text(13.0)));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if icon_button(ui, p, glyph::DELETE, "Remove").clicked() {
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
    let provider = app.config.answers.source.provider;
    let key_saved = app.saved_keys.contains(&provider);
    let key_found = match provider {
        Provider::Custom => true,
        Provider::Anthropic => key_saved || !app.no_key_found,
        _ => key_saved || provider.key_in_environment(),
    };
    let key_error = app.api_key_error.clone();
    let (recording_ask_key, ask_key_problem) = (app.recording_ask_key, app.ask_key_problem);
    let mut toggle_recording = false;
    let answers = &mut app.config.answers;
    card(ui, p, |rows| {
        rows.row("Show AI answers", |ui| {
            toggle(ui, p, &mut answers.enabled);
            if answers.enabled && !key_found {
                ui.label(egui::RichText::new("Needs an API key").font(theme::text(13.0)).color(p.warning));
            }
        });
    });
    let source = &mut answers.source;
    fold(ui, Id::unique("answer source card"), answers.enabled, |ui| {
        card(ui, p, |rows| {
            rows.bare(|ui| {
                let options = Provider::ALL.map(|provider| (provider, provider.name()));
                segmented(ui, p, &mut source.provider, &options, Some(ui.available_width()));
            });
            if source.provider != provider {
                source.model.clear();
            }
            rows.shown_when(source.provider == Provider::Custom, |rows| {
                rows.row("Server", |ui| {
                    ui.add(field(&mut source.server_url, "http://localhost:11434/v1", FIELD_WIDTH));
                });
            });
            rows.row("Model", |ui| {
                let hint = match source.provider.default_model() {
                    "" => "Model ID",
                    model => model,
                };
                ui.add(field(&mut source.model, hint, FIELD_WIDTH));
            });
            if key_saved {
                rows.row("API key", |ui| {
                    if button(ui, p, "Remove").clicked() {
                        actions.push(Action::RemoveApiKey);
                    }
                    ui.label(egui::RichText::new("Saved").font(theme::text(13.0)).color(p.text_muted));
                });
            } else {
                rows.row_with_warning("API key", key_error.as_deref(), |ui| {
                    let id = Id::unique("typed api key").with(source.provider);
                    let mut typed: String = ui.data_mut(|d| d.get_temp(id).unwrap_or_default());
                    let save = button(ui, p, "Save");
                    let width = FIELD_WIDTH - save.rect.width() - ui.spacing().item_spacing.x;
                    let typed_field = ui.add(field(&mut typed, source.provider.key_hint(), width).password(true));
                    if (save.clicked() || widgets::submitted(ui, &typed_field)) && !typed.trim().is_empty() {
                        actions.push(Action::SaveApiKey(std::mem::take(&mut typed).trim().to_owned()));
                    }
                    ui.data_mut(|d| d.insert_temp(id, typed));
                });
            }
        });
    });
    fold(ui, Id::unique("answer behaviour card"), answers.enabled, |ui| {
        card(ui, p, |rows| {
            rows.row_with_warning("Ask AI hotkey", ask_key_problem, |ui| {
                let ask_key = AskKey::from_name(&answers.ask_with);
                if key_caps_button(ui, p, &ask_key.key_names(), recording_ask_key).clicked() {
                    toggle_recording = true;
                }
            });
            rows.row("Auto-ask AI", |ui| {
                toggle(ui, p, &mut answers.ask_automatically);
            });
            rows.block("Answer position", |ui| {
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
    if toggle_recording {
        app.recording_ask_key = !recording_ask_key;
        app.ask_key_problem = None;
    }
}

const FIELD_WIDTH: f32 = 230.0;
const FIELD_HEIGHT: f32 = 28.0;

/// A one-line text field in a settings row.
fn field<'t>(text: &'t mut String, hint: &str, width: f32) -> egui::TextEdit<'t> {
    egui::TextEdit::singleline(text)
        .hint_text(hint)
        .font(theme::text(13.0))
        .desired_width(width)
        .min_size(vec2(width, FIELD_HEIGHT))
        .align(Align2::LEFT_CENTER)
}

/// A pin being dragged, and how far below its row's top the pointer took hold of it.
pub struct DraggedPin {
    pub target: LaunchTarget,
    grab: f32,
}

fn pinned_page(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let p = app.palette;
    pin_search(app, ui, actions);
    let pins = &app.config.pinned;
    let pointer = ui.input(|i| i.pointer.primary_down().then_some(i.pointer.interact_pos()).flatten());
    let dragged_pin = &mut app.dragged_pin;
    if pointer.is_none() {
        *dragged_pin = None;
    }
    let mut unpin = None;
    let mut moved = None;
    card(ui, p, |rows| {
        rows.eased(|rows| {
            if pins.is_empty() {
                rows.row("No pins", |_| {});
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
                    let dragged = dragged_pin.as_ref().is_some_and(|d| d.target == pin.target);
                    motion::switch(&ctx, Id::unique(("pin lifted", &pin.target)), dragged, motion::QUICK)
                })
                .collect();
            let mut order: Vec<usize> = (0..pins.len()).collect();
            order.sort_by(|a, b| lifts[*a].total_cmp(&lifts[*b]));
            for index in order {
                let (pin, lift) = (&pins[index], lifts[index]);
                let top_id = Id::unique(("pin row top", &pin.target));
                let slot_top = list.top() + index as f32 * pitch;
                let dragged = dragged_pin.as_ref().filter(|d| d.target == pin.target);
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
                let mut cell = Rows { ui: &mut row_ui, p, id: rows.id, count: 0, sub_settings: false };
                let location = search::location(&pin.target, &app.apps);
                let icon_width = crate::icons::pixel_width(PIN_ROW_ICON, ctx.pixels_per_point());
                let laid_out = cell.item(app.icons.get(&pin.target, icon_width), &pin.name, &location, |ui| {
                    if icon_button(ui, p, glyph::UNPIN, "Unpin").clicked() {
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
                    *dragged_pin = Some(DraggedPin { target: pin.target.clone(), grab: pointer.y - top });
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
        app.config.move_pin(from, to);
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
    let searching = !app.pin_search.is_empty();
    let result_count = app.pin_search.results.len();
    if searching && result_count > 0 && ui.memory(|m| m.has_focus(field_id)) {
        let (down, up) = ui.input_mut(|i| {
            (i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown), i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp))
        });
        let step = isize::from(down) - isize::from(up);
        app.pin_search.selected = (app.pin_search.selected as isize + step).rem_euclid(result_count as isize) as usize;
    }
    card(ui, p, |rows| {
        let ui = &mut *rows.ui;
        let (field_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), FIELD_HEIGHT), Sense::hover());
        let glyph_at = pos2(field_rect.left() + ROW_PADDING.x + 7.0, field_rect.center().y);
        ui.painter().text(glyph_at, Align2::CENTER_CENTER, glyph::SEARCH, theme::icon(14.0), p.text_muted);
        let text_rect = field_rect.with_min_x(field_rect.left() + ROW_PADDING.x + 26.0).with_max_x(field_rect.right() - ROW_PADDING.x);
        let hint = "Search apps, games and files to pin";
        let field = ui.put(text_rect, widgets::bare_field(&mut app.pin_search.text, field_id, p, 14.0, hint, text_rect.width()));
        if widgets::submitted(ui, &field) {
            if let Some(item) = app.pin_search.results.get(app.pin_search.selected) {
                actions.push(search_view::RowAction::TogglePin.action(item));
            }
            field.request_focus();
        }
        rows.count = 1;
        rows.shown_when(searching, |rows| {
            if app.pin_search.results.is_empty() {
                rows.row("No results", |_| {});
                return;
            }
            rows.divider();
            let ui = &mut *rows.ui;
            let list = search_view::ResultList {
                id: Id::unique("pin search results"),
                search: &app.pin_search,
                selected: Some(app.pin_search.selected),
                rows_shown: PIN_SEARCH_ROWS_SHOWN.min(app.config.search.rows_shown),
                on_click: search_view::RowAction::TogglePin,
            };
            ui.add_space(4.0);
            let pointed_at = egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(4, 0))
                .show(ui, |ui| search_view::result_list(app, ui, list, actions))
                .inner;
            ui.add_space(4.0);
            if let Some(index) = pointed_at {
                app.pin_search.selected = index;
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
            rows(&mut Rows { ui, p, id, count: 0, sub_settings: false });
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
    /// Whether these rows belong to the setting above them.
    sub_settings: bool,
}

impl Rows<'_> {
    /// Rows whose height eases to a new one when it changes.
    fn eased(&mut self, rows: impl FnOnce(&mut Rows)) {
        self.shown_when(true, rows);
    }

    /// Rows that apply only while `shown`. They fold away when it turns false.
    fn shown_when(&mut self, shown: bool, rows: impl FnOnce(&mut Rows)) {
        self.folding(shown, self.sub_settings, rows);
    }

    /// Settings that belong to the one above them: indented beside a bar under its name,
    /// with no dividers, and folded away while they do not apply.
    fn sub_settings(&mut self, shown: bool, rows: impl FnOnce(&mut Rows)) {
        const BAR_WIDTH: f32 = 2.0;
        self.folding(shown, true, |nested| {
            rows(nested);
            let group = nested.ui.min_rect();
            let left = group.left() + ROW_PADDING.x;
            let bar = Rect::from_x_y_ranges(left..=left + BAR_WIDTH, group.top()..=group.bottom() - ROW_PADDING.y);
            nested.ui.painter().rect_filled(bar, CornerRadius::same(1), nested.p.hairline);
        });
    }

    fn folding(&mut self, shown: bool, sub_settings: bool, rows: impl FnOnce(&mut Rows)) {
        let (p, id, count) = (self.p, self.id, self.count);
        let added = fold(self.ui, id.with(("fold", count)), shown, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut nested = Rows { ui, p, id, count, sub_settings };
            rows(&mut nested);
            nested.count
        });
        if let Some(count) = added {
            self.count = count;
        }
    }

    /// A setting: its name on the left, its control on the right.
    fn row(&mut self, title: &str, control: impl FnOnce(&mut Ui)) {
        let _ = self.row_with_icon(None, title, None, None, control);
    }

    /// A row with a line under its name in the warning colour.
    fn row_with_warning(&mut self, title: &str, warning: Option<&str>, control: impl FnOnce(&mut Ui)) {
        let _ = self.row_with_icon(None, title, None, warning, control);
    }

    /// A row led by an icon, with its location under its name, such as a pinned item.
    fn item(&mut self, icon: Option<TextureId>, title: &str, location: &str, control: impl FnOnce(&mut Ui)) -> LaidOutRow {
        self.row_with_icon(Some(icon), title, Some(location), None, control)
    }

    /// `icon`: None for no icon column; Some(None) for an icon not loaded yet.
    fn row_with_icon(
        &mut self,
        icon: Option<Option<TextureId>>,
        title: &str,
        location: Option<&str>,
        warning: Option<&str>,
        control: impl FnOnce(&mut Ui),
    ) -> LaidOutRow {
        const ICON_SIZE: f32 = PIN_ROW_ICON;
        self.divider();
        let p = self.p;
        let (indent, title_size, padding_above) =
            if self.sub_settings { (SUB_SETTING_INDENT, 13.0, 0.0) } else { (0.0, 14.0, ROW_PADDING.y) };
        let ui = &mut *self.ui;
        let width = ui.available_width();
        // The control is laid out after the text, so the text wraps to the width the
        // control took last frame.
        let control_width_id = self.id.with(("row control width", self.count));
        let control_width: f32 = ui.data(|d| d.get_temp(control_width_id)).unwrap_or(120.0);
        let icon_width = if icon.is_some() { ICON_SIZE + 12.0 } else { 0.0 };
        let text_width = (width - 2.0 * ROW_PADDING.x - indent - icon_width - control_width - ROW_GAP).max(60.0);
        let title_text = ui.painter().layout(title.to_owned(), theme::text(title_size), p.text, text_width);
        let location_text = location.map(|path| {
                let mut job = egui::text::LayoutJob::simple(
                    search_view::fit_path(ui, path, theme::text(12.0), text_width),
                    theme::text(12.0),
                    p.text_muted,
                    text_width,
                );
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                ui.painter().layout_job(job)
        });
        let warning_text = warning.map(|w| ui.painter().layout(w.to_owned(), theme::text(12.0), p.warning, text_width));
        let text_height = title_text.size().y
            + location_text.as_ref().map_or(0.0, |d| 1.0 + d.size().y)
            + warning_text.as_ref().map_or(0.0, |w| 3.0 + w.size().y);
        let content_height = text_height.max(ROW_MIN_CONTENT_HEIGHT);
        let (rect, _) = ui.allocate_exact_size(vec2(width, padding_above + content_height + ROW_PADDING.y), Sense::hover());
        let inner = Rect::from_min_max(rect.min + vec2(ROW_PADDING.x + indent, padding_above), rect.max - ROW_PADDING);

        if let Some(icon) = icon {
            let center = pos2(inner.left() + ICON_SIZE / 2.0, inner.center().y);
            let (icon_rect, _) = crate::icons::icon_square(center, ICON_SIZE, ui.ctx().pixels_per_point());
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
        if let Some(location_text) = location_text {
            line_top += 1.0;
            let height = location_text.size().y;
            ui.painter().galley(pos2(text_left, line_top), location_text, p.text_muted);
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
            ui.data_mut(|d| d.insert_temp(control_width_id, used));
            ui.ctx().request_discard("a settings row's control changed width");
            ui.ctx().request_repaint();
        }
        LaidOutRow { row: rect, control: control_ui.min_rect() }
    }

    /// A setting whose control is too wide to sit beside its name: name and
    /// description, with the control under them.
    fn block(&mut self, title: &str, contents: impl FnOnce(&mut Ui)) {
        self.divider();
        let p = self.p;
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(ROW_PADDING.x as i8, (ROW_PADDING.y + 1.0) as i8))
            .show(self.ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(egui::RichText::new(title).font(theme::text(14.0)).color(p.text));
                ui.add_space(9.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                contents(ui);
            });
    }

    /// A control that names itself, such as a pill of the choices, across the row.
    fn bare(&mut self, contents: impl FnOnce(&mut Ui)) {
        self.divider();
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(ROW_PADDING.x as i8, ROW_PADDING.y as i8))
            .show(self.ui, |ui| {
                ui.set_width(ui.available_width());
                contents(ui);
            });
    }

    fn divider(&mut self) {
        if self.count > 0 && !self.sub_settings {
            let (rect, _) = self.ui.allocate_exact_size(vec2(self.ui.available_width(), 1.0), Sense::hover());
            self.ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, self.p.hairline));
        }
        self.count += 1;
    }
}

/// The launch shortcut as key caps, in a button that records a new one; while
/// recording it asks for the shortcut instead.
/// Takes the first key pressed as the Ask AI hotkey; Escape stops recording, and a key
/// that cannot ask leaves recording on with the reason.
fn record_ask_key(app: &mut LauncherApp, ctx: &egui::Context) {
    let pressed = ctx.input_mut(|i| {
        let pressed = i.events.iter().find_map(|event| match event {
            egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
            _ => None,
        });
        if pressed.is_some() {
            i.events.retain(|event| !matches!(event, egui::Event::Key { .. } | egui::Event::Text(_)));
        }
        pressed
    });
    let Some((key, modifiers)) = pressed else { return };
    if key == egui::Key::Escape && modifiers.is_none() {
        app.recording_ask_key = false;
        app.ask_key_problem = None;
        return;
    }
    match AskKey::from_press(key, modifiers) {
        Ok(ask_key) => {
            app.config.answers.ask_with = ask_key.name();
            app.recording_ask_key = false;
            app.ask_key_problem = None;
        }
        Err(problem) => app.ask_key_problem = Some(problem),
    }
}

/// Keys as key caps, in a button that records new ones; while recording it asks for them
/// instead.
fn key_caps_button(ui: &mut Ui, p: theme::Palette, key_names: &[String], recording: bool) -> egui::Response {
    const CAP_HEIGHT: f32 = 24.0;
    const CAP_PADDING: f32 = 8.0;
    const CAP_GAP: f32 = 4.0;
    const AROUND_CAPS: f32 = 3.0;
    let labels = if recording { vec!["Press a shortcut…".to_string()] } else { key_names.to_vec() };
    let galleys: Vec<_> = labels.iter().map(|label| ui.painter().layout_no_wrap(label.clone(), theme::text(13.0), p.text)).collect();
    let caps_width =
        galleys.iter().map(|g| g.size().x + 2.0 * CAP_PADDING).sum::<f32>() + CAP_GAP * galleys.len().saturating_sub(1) as f32;
    let size = vec2(caps_width + 2.0 * AROUND_CAPS, CAP_HEIGHT + 2.0 * AROUND_CAPS);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    let description = if recording { "Press a shortcut".to_string() } else { format!("Hotkey {}", key_names.join("+")) };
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
