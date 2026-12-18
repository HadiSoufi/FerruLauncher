//! The settings page. Every change is saved and applied as soon as it is made.

use super::{Action, LauncherApp, search_view::{SHAPE_RADIUS, elided}, theme, theme::glyph};
use crate::{
    answers::MODEL_NAME,
    config::{Backdrop, data_dir},
};
use eframe::egui::{self, Align, Align2, CornerRadius, Id, Layout, Rect, Sense, Ui, UiBuilder, pos2, vec2};

const PADDING: f32 = 16.0;
const SCROLL_HEIGHT: f32 = 470.0;
/// Settings cards: concentric with the page's corners.
const CARD_RADIUS: u8 = (SHAPE_RADIUS - PADDING) as u8;

/// Draws the settings view and returns the height it needs, in points.
pub fn draw(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) -> f32 {
    let ctx = ui.ctx().clone();
    let area = ui.max_rect();
    // The page's size is known only after its contents are laid out, so its
    // background goes into a slot reserved beneath them.
    let background = ui.painter().add(egui::Shape::Noop);
    let inner = Rect::from_min_size(area.min + vec2(PADDING, PADDING), vec2(area.width() - 2.0 * PADDING, f32::from(u16::MAX)));
    let mut ui = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)));
    let p = app.palette;

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        actions.push(Action::CloseSettings);
    }

    // Header: back button and title.
    let (header, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    let back_rect = Rect::from_center_size(pos2(header.left() + 20.0, header.center().y), vec2(36.0, 36.0));
    let back = ui.interact(back_rect, Id::unique("settings-back"), Sense::click()).on_hover_text("Back (Esc)");
    if back.hovered() {
        ui.painter().circle_filled(back_rect.center(), 18.0, p.surface_hover);
    }
    ui.painter().text(back_rect.center(), Align2::CENTER_CENTER, glyph::BACK, theme::icon(14.0), p.text);
    ui.painter().text(pos2(back_rect.right() + 10.0, header.center().y), Align2::LEFT_CENTER, "Settings", theme::semibold(20.0), p.text);
    if back.clicked() {
        actions.push(Action::CloseSettings);
    }
    ui.add_space(8.0);

    let previous = app.config.clone();
    let scrolled = egui::ScrollArea::vertical().max_height(SCROLL_HEIGHT).auto_shrink([false, true]).show(&mut ui, |ui| {
        ui.spacing_mut().item_spacing.y = 10.0;
        appearance_section(app, ui);
        hotkeys_section(app, ui);
        search_section(app, ui);
        answers_section(app, ui, actions);
        pinned_section(app, ui);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!("Settings are saved to {}", data_dir().join("config.toml").display()))
                    .font(theme::text(11.0))
                    .color(p.text_faint),
            );
        });
    });
    app.note_settings_scroll(scrolled.state.unclamped_offset().y);
    if app.config != previous {
        app.settings_changed(&ctx, &previous);
    }
    let page = Rect::from_min_max(area.min, pos2(area.right(), ui.min_rect().bottom() + PADDING));
    let outline = app.palette.outline(app.palette.hairline);
    let shape = app.glass_shape(page, SHAPE_RADIUS, outline);
    ui.painter().set(background, shape);
    page.height()
}

fn section(p: theme::Palette, ui: &mut Ui, title: &str, contents: impl FnOnce(&mut Ui)) {

    egui::Frame::new()
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0, p.hairline))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new(title).font(theme::semibold(14.0)).color(p.text));
            ui.add_space(4.0);
            contents(ui);
        });
}

/// A setting's name on the left and its control on the right.
fn setting_row(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
}

fn appearance_section(app: &mut LauncherApp, ui: &mut Ui) {
    let mut appearance = app.config.appearance.clone();
    section(app.palette, ui, "Appearance", |ui| {
        ui.checkbox(&mut appearance.match_windows, "Match Windows colours (light or dark mode, accent colour)");
        setting_row(ui, "Background", |ui| {
            // Right-to-left layout: listed last to first.
            for (kind, label) in [(Backdrop::Solid, "Solid"), (Backdrop::Glass, "Glass")] {
                ui.selectable_value(&mut appearance.backdrop, kind, label);
            }
        });
        if !appearance.match_windows {
            setting_row(ui, "Tint colour", |ui| {
                ui.color_edit_button_srgb(&mut appearance.tint);
            });
        }
        if appearance.backdrop != Backdrop::Solid {
            setting_row(ui, "Tint strength", |ui| {
                ui.add(egui::Slider::new(&mut appearance.tint_opacity, 0.0..=1.0).show_value(false));
            });
        }
        if !appearance.match_windows {
            setting_row(ui, "Accent colour", |ui| {
                ui.color_edit_button_srgb(&mut appearance.accent);
            });
        }
        setting_row(ui, "Width", |ui| {
            ui.add(egui::Slider::new(&mut appearance.width, 520.0..=1000.0).suffix(" pt").step_by(10.0));
        });
    });
    app.config.appearance = appearance;
}

fn hotkeys_section(app: &mut LauncherApp, ui: &mut Ui) {
    let mut hotkeys = app.config.hotkeys.clone();
    let mut behaviour = app.config.behaviour.clone();
    section(app.palette, ui, "Opening and closing", |ui| {
        ui.checkbox(&mut hotkeys.tap_windows_key, "Tap the Windows key to open");
        ui.checkbox(&mut hotkeys.alt_space, "Alt+Space opens the launcher");
        ui.checkbox(&mut behaviour.hide_when_focus_lost, "Hide when another window is clicked");
        ui.checkbox(&mut behaviour.start_with_windows, "Start with Windows");
    });
    app.config.hotkeys = hotkeys;
    app.config.behaviour = behaviour;
}

fn search_section(app: &mut LauncherApp, ui: &mut Ui) {
    let p = app.palette;
    let mut search = app.config.search.clone();
    section(app.palette, ui, "Search", |ui| {
        setting_row(ui, "Results shown", |ui| {
            ui.add(egui::Slider::new(&mut search.max_results, 3..=20));
        });
        ui.checkbox(&mut search.everything_enabled, "Search files with Everything");
        if search.everything_enabled {
            setting_row(ui, "Everything instance", |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut search.everything_instance)
                        .hint_text("default")
                        .desired_width(160.0),
                );
            });
            ui.label(egui::RichText::new("Hidden from file results").color(p.text_muted));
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
            let new_path_id = Id::unique("new-excluded-path");
            let mut new_path: String = ui.data_mut(|d| d.get_temp(new_path_id).unwrap_or_default());
            ui.horizontal(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut new_path)
                        .hint_text("Add a folder, e.g. D:\\Archive\\")
                        .desired_width(ui.available_width() - 70.0),
                );
                let submitted = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button("Add").clicked() || submitted) && !new_path.trim().is_empty() {
                    search.excluded_paths.push(new_path.trim().to_string());
                    new_path.clear();
                }
            });
            ui.data_mut(|d| d.insert_temp(new_path_id, new_path));
        }
    });
    app.config.search = search;
}

fn answers_section(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let p = app.palette;
    let mut answers = app.config.answers.clone();
    let key_saved = app.api_key_saved;
    let key_error = app.api_key_error.clone();
    section(p, ui, "Answers from Claude", |ui| {
        ui.checkbox(&mut answers.enabled, "Answer questions above the search box");
        if !answers.enabled {
            return;
        }
        ui.checkbox(&mut answers.ask_automatically, "Ask by itself when the search looks like a question (Tab always asks)");
        if key_saved {
            setting_row(ui, "Anthropic API key", |ui| {
                // Right-to-left layout: listed last to first.
                if ui.button("Remove").clicked() {
                    actions.push(Action::RemoveApiKey);
                }
                ui.label(egui::RichText::new("Saved").color(p.text_muted));
            });
        } else {
            let typed_id = Id::unique("typed-api-key");
            let mut typed: String = ui.data_mut(|d| d.get_temp(typed_id).unwrap_or_default());
            ui.horizontal(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut typed)
                        .password(true)
                        .hint_text("Paste an Anthropic API key")
                        .desired_width(ui.available_width() - 70.0),
                );
                let submitted = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button("Save").clicked() || submitted) && !typed.trim().is_empty() {
                    actions.push(Action::SaveApiKey(std::mem::take(&mut typed)));
                }
            });
            ui.data_mut(|d| d.insert_temp(typed_id, typed));
        }
        if let Some(reason) = key_error {
            ui.label(egui::RichText::new(reason).color(p.warning));
        }
        ui.label(
            egui::RichText::new(format!(
                "{MODEL_NAME} through the Anthropic API. Create a key at platform.claude.com; it is kept in \
                 Windows Credential Manager. Without one, ANTHROPIC_API_KEY or an `ant auth login` sign-in is used."
            ))
            .font(theme::text(12.0))
            .color(p.text_faint),
        );
    });
    app.config.answers = answers;
}

fn pinned_section(app: &mut LauncherApp, ui: &mut Ui) {
    let p = app.palette;
    let pins = app.config.pinned.clone();
    let mut new_order = pins.clone();
    let mut changed = false;
    section(app.palette, ui, "Pinned", |ui| {
        if pins.is_empty() {
            ui.label(egui::RichText::new("Nothing pinned yet.").color(p.text_muted));
        }
        for (index, pin) in pins.iter().enumerate() {
            ui.horizontal(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                if let Some(texture) = app.icons.get(&pin.target) {
                    ui.painter().image(texture.id(), icon_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
                }
                let name = elided(ui, &pin.name, theme::text(14.0), p.text, 300.0);
                ui.label(name);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let icon_button = |ui: &mut Ui, g: &str, tip: &str, enabled: bool| {
                        ui.add_enabled(enabled, egui::Button::new(egui::RichText::new(g).font(theme::icon(12.0))))
                            .on_hover_text(tip)
                            .clicked()
                    };
                    if icon_button(ui, glyph::UNPIN, "Unpin", true) {
                        new_order.retain(|p| p.target != pin.target);
                        changed = true;
                    }
                    if icon_button(ui, glyph::RIGHT, "Move later", index + 1 < pins.len()) {
                        new_order.swap(index, index + 1);
                        changed = true;
                    }
                    if icon_button(ui, glyph::LEFT, "Move earlier", index > 0) {
                        new_order.swap(index, index - 1);
                        changed = true;
                    }
                });
            });
        }
    });
    if changed {
        app.config.pinned = new_order;
    }
}
