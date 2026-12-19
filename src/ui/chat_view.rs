//! The chat with Claude that continues from the answer card: the messages, newest at the
//! bottom, and a reply box under them.

use super::{Action, AnswerState, LauncherApp, ViewHeight, motion, search_view::{SHAPE_RADIUS, reply_text}, theme, theme::glyph};
use crate::answers::{AnswerEnd, MODEL_NAME, Speaker};
use eframe::egui::{self, Align, Align2, CornerRadius, Id, Layout, Rect, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, pos2, vec2};

/// The page's whole height, the same as the settings page's.
const PAGE_HEIGHT: f32 = 500.0;
/// Between the page's edge and what is inside it.
const PADDING: f32 = 12.0;
/// The back button and the model's name.
const HEADER_HEIGHT: f32 = 44.0;
const REPLY_BOX_HEIGHT: f32 = 44.0;
/// Your messages are at most this share of the page's width.
const YOUR_MESSAGE_WIDTH: f32 = 0.78;
const MESSAGE_RADIUS: u8 = 14;

/// Draws the chat view and returns its height.
pub fn draw(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) -> ViewHeight {
    let area = ui.max_rect();
    let page = Rect::from_min_size(area.min, vec2(area.width(), PAGE_HEIGHT));
    let shape = app.glass_shape(page, SHAPE_RADIUS, app.palette.outline(app.palette.hairline));
    ui.painter().add(shape);
    let p = app.palette;
    if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        actions.push(Action::CloseChat);
    }
    let Some(chat) = app.chat.as_mut() else {
        actions.push(Action::CloseChat);
        return ViewHeight::fixed(PAGE_HEIGHT);
    };
    let ctx = ui.ctx().clone();
    let messages_when_opened = app.chat_messages_when_opened;

    let inner = page.shrink(PADDING);
    let back_rect = Rect::from_center_size(pos2(inner.left() + 18.0, inner.top() + HEADER_HEIGHT / 2.0), vec2(32.0, 32.0));
    let back = ui.interact(back_rect, Id::unique("chat-back"), Sense::click()).on_hover_text("Back to search");
    ui.painter().circle_filled(back_rect.center(), 16.0, p.surface_hover.gamma_multiply(motion::hover(&ctx, &back)));
    ui.painter().text(back_rect.center(), Align2::CENTER_CENTER, glyph::BACK, theme::icon(13.0), p.text);
    ui.painter().text(pos2(back_rect.right() + 8.0, back_rect.center().y), Align2::LEFT_CENTER, MODEL_NAME, theme::semibold(16.0), p.text);
    if back.clicked() {
        actions.push(Action::CloseChat);
    }

    let reply_box = Rect::from_min_max(pos2(inner.left(), inner.bottom() - REPLY_BOX_HEIGHT), inner.max);
    let messages_area = Rect::from_min_max(pos2(inner.left(), inner.top() + HEADER_HEIGHT), pos2(inner.right(), reply_box.top() - 8.0));
    let mut messages_ui = ui.new_child(UiBuilder::new().max_rect(messages_area).layout(Layout::top_down(Align::Min)));
    egui::ScrollArea::vertical()
        .id_salt("chat-messages")
        .max_height(messages_area.height())
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(&mut messages_ui, |ui| {
            ui.spacing_mut().item_spacing.y = 14.0;
            let your_width = ui.available_width() * YOUR_MESSAGE_WIDTH;
            let base_opacity = ui.opacity();
            for (index, message) in chat.messages.iter().enumerate() {
                // Messages sent or received while the chat is open fade in.
                let opacity = if index < messages_when_opened {
                    1.0
                } else {
                    motion::ease_from(&ctx, Id::unique("chat message").with(index), 0.0, 1.0, motion::NORMAL)
                };
                ui.set_opacity(base_opacity * opacity);
                match message.speaker {
                    Speaker::You => {
                        // Laid out first, so the bubble can be as wide as its text.
                        let text = ui.painter().layout(message.text.clone(), theme::text(14.0), p.text, your_width - 24.0);
                        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                            egui::Frame::new()
                                .fill(p.accent.gamma_multiply(0.28))
                                .corner_radius(CornerRadius::same(MESSAGE_RADIUS))
                                .inner_margin(egui::Margin::symmetric(12, 8))
                                .show(ui, |ui| {
                                    ui.add(egui::Label::new(text));
                                });
                        });
                    }
                    Speaker::Claude => {
                        let (text, colour) = reply_text(&message.text, &message.state, p);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.add(egui::Label::new(egui::RichText::new(text).color(colour)).wrap());
                            let has_reply = matches!(message.state, AnswerState::Ended(AnswerEnd::Complete | AnswerEnd::CutOff))
                                && !message.text.trim().is_empty();
                            if has_reply {
                                let copy = ui
                                    .add(egui::Button::new(egui::RichText::new(glyph::COPY).font(theme::icon(11.0)).color(p.text_faint)).frame(false))
                                    .on_hover_text("Copy");
                                if copy.clicked() {
                                    actions.push(Action::CopyText(message.text.trim().to_string()));
                                }
                            }
                        });
                    }
                }
            }
        });

    let arriving = chat.reply_arriving();
    let draft_id = Id::unique("chat-draft");
    let focused = ui.ctx().memory(|m| m.has_focus(draft_id));
    let outline = if focused { p.accent.gamma_multiply(0.6) } else { p.hairline };
    let radius = CornerRadius::same((REPLY_BOX_HEIGHT / 2.0) as u8);
    ui.painter().rect_filled(reply_box, radius, p.surface);
    ui.painter().rect_stroke(reply_box, radius, Stroke::new(1.0, outline), StrokeKind::Inside);

    let send_rect = Rect::from_center_size(pos2(reply_box.right() - REPLY_BOX_HEIGHT / 2.0, reply_box.center().y), vec2(32.0, 32.0));
    let can_send = !arriving && !chat.draft.trim().is_empty();
    let send = ui.interact(send_rect, Id::unique("chat-send"), if can_send { Sense::click() } else { Sense::hover() });
    let ready = motion::switch(&ctx, send.id.with("ready"), can_send, motion::QUICK);
    let send_fill = p.accent.lerp_to_gamma(p.accent.gamma_multiply(0.85), motion::hover(&ctx, &send));
    ui.painter().circle_filled(send_rect.center(), 16.0, send_fill.gamma_multiply(ready));
    let send_colour = p.text_faint.lerp_to_gamma(p.on_accent(), ready);
    ui.painter().text(send_rect.center(), Align2::CENTER_CENTER, glyph::SEND, theme::icon(13.0), send_colour);

    let text_rect = Rect::from_min_max(pos2(reply_box.left() + 18.0, reply_box.top()), pos2(send_rect.left() - 8.0, reply_box.bottom()));
    let hint = if arriving { "Claude is replying\u{2026}" } else { "Reply to Claude" };
    let field = ui.put(
        text_rect,
        TextEdit::singleline(&mut chat.draft)
            .id(draft_id)
            .frame(egui::Frame::NONE)
            .font(theme::text(15.0))
            .text_color(p.text)
            .hint_text(egui::RichText::new(hint).color(p.text_faint).font(theme::text(15.0)))
            .align(Align2::LEFT_CENTER)
            .desired_width(text_rect.width()),
    );
    if chat.focus_draft {
        field.request_focus();
        chat.focus_draft = false;
    }
    let submitted = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if submitted {
        // Enter takes focus off a one-line field; it goes back for the next message.
        chat.focus_draft = true;
    }
    if (submitted || send.clicked()) && can_send {
        actions.push(Action::SendChat);
    }
    ViewHeight::fixed(PAGE_HEIGHT)
}
