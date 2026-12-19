//! The chat with Claude that continues from the answer card: the messages, newest at the
//! bottom, and a reply box under them.

use super::{
    Action, AnswerCard, AnswerState, LauncherApp, ViewHeight, motion,
    search_view::reply_text,
    theme,
    theme::glyph,
    widgets::{self, PAGE_HEADER_HEIGHT, PAGE_HEIGHT, icon_button},
};
use crate::answers::{AnswerEnd, Speaker, Turn};
use eframe::egui::{self, Align, Align2, CornerRadius, Id, Layout, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};

const REPLY_BOX_HEIGHT: f32 = 44.0;
/// Your messages are at most this share of the page's width.
const YOUR_MESSAGE_WIDTH: f32 = 0.78;
const MESSAGE_RADIUS: u8 = 14;

/// A chat with Claude that began with the answer card's question and answer.
pub struct Chat {
    pub messages: Vec<ChatMessage>,
    /// What is typed in the reply box.
    pub draft: String,
    /// Moves keyboard focus to the reply box on the next frame.
    pub focus_draft: bool,
}

pub struct ChatMessage {
    pub speaker: Speaker,
    pub text: String,
    /// Always ended for your messages.
    pub state: AnswerState,
    /// The request Claude's message comes from.
    request_id: u64,
}

impl ChatMessage {
    fn yours(text: String) -> Self {
        Self { speaker: Speaker::You, text, state: AnswerState::Ended(AnswerEnd::Complete), request_id: 0 }
    }

    /// A reply from Claude that arrived, in full or cut off.
    fn is_reply(&self) -> bool {
        self.speaker == Speaker::Assistant
            && matches!(self.state, AnswerState::Ended(AnswerEnd::Complete | AnswerEnd::CutOff))
            && !self.text.trim().is_empty()
    }
}

impl Chat {
    pub fn from_card(card: &AnswerCard) -> Self {
        let answer = ChatMessage { speaker: Speaker::Assistant, text: card.text.clone(), state: card.state.clone(), request_id: card.request_id };
        Self { messages: vec![ChatMessage::yours(card.question.clone()), answer], draft: String::new(), focus_draft: true }
    }

    pub fn began_with(&self, question: &str) -> bool {
        self.messages.first().is_some_and(|m| m.text == question)
    }

    pub fn reply_arriving(&self) -> bool {
        self.messages.last().is_some_and(|m| m.speaker == Speaker::Assistant && !matches!(m.state, AnswerState::Ended(_)))
    }

    pub fn message_from_request(&mut self, id: u64) -> Option<&mut ChatMessage> {
        self.messages.iter_mut().find(|m| m.speaker == Speaker::Assistant && m.request_id == id)
    }

    /// Ends a reply still arriving: cut off where it got to, or failed if nothing came.
    pub fn stop_reply(&mut self) {
        let Some(message) = self.messages.last_mut().filter(|m| !matches!(m.state, AnswerState::Ended(_))) else { return };
        message.state = AnswerState::Ended(if message.text.trim().is_empty() {
            AnswerEnd::Failed("Stopped when the launcher closed.".into())
        } else {
            AnswerEnd::CutOff
        });
    }

    /// Sends the reply box: adds it to the chat, and Claude's reply to come, from the
    /// request `ask` makes of the conversation.
    pub fn send_draft(&mut self, ask: impl FnOnce(Vec<Turn>) -> u64) {
        let text = self.draft.trim().to_string();
        if text.is_empty() || self.reply_arriving() {
            return;
        }
        self.draft.clear();
        self.focus_draft = true;
        self.messages.push(ChatMessage::yours(text));
        let request_id = ask(self.conversation());
        self.messages.push(ChatMessage { speaker: Speaker::Assistant, text: String::new(), state: AnswerState::Waiting, request_id });
    }

    /// Every exchange Claude answered, and your last message. An exchange whose reply
    /// failed or was declined is left out, so yours and Claude's messages alternate.
    fn conversation(&self) -> Vec<Turn> {
        let mut turns = Vec::new();
        let mut unanswered: Option<&ChatMessage> = None;
        for message in &self.messages {
            match message.speaker {
                Speaker::You => unanswered = Some(message),
                Speaker::Assistant => {
                    if let (Some(yours), true) = (unanswered.take(), message.is_reply()) {
                        turns.push(Turn { speaker: Speaker::You, text: yours.text.clone() });
                        turns.push(Turn { speaker: Speaker::Assistant, text: message.text.trim().to_string() });
                    }
                }
            }
        }
        if let Some(yours) = unanswered {
            turns.push(Turn { speaker: Speaker::You, text: yours.text.clone() });
        }
        turns
    }
}

/// Draws the chat view and returns its height.
pub fn draw(app: &mut LauncherApp, ui: &mut Ui, actions: &mut Vec<Action>) -> ViewHeight {
    let inner = widgets::page(app, ui);
    let p = app.palette;
    if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        actions.push(Action::BackToSearch);
    }
    let Some(chat) = app.chat.as_mut() else {
        actions.push(Action::BackToSearch);
        return ViewHeight::fixed(PAGE_HEIGHT);
    };
    let ctx = ui.ctx().clone();
    let messages_when_opened = app.chat_messages_when_opened;

    let model = app.config.answers.source.model_label().to_string();
    if widgets::page_header(ui, p, inner, &model, "Back to search") {
        actions.push(Action::BackToSearch);
    }

    let reply_box = Rect::from_min_max(pos2(inner.left(), inner.bottom() - REPLY_BOX_HEIGHT), inner.max);
    let messages_area = Rect::from_min_max(pos2(inner.left(), inner.top() + PAGE_HEADER_HEIGHT), pos2(inner.right(), reply_box.top() - 8.0));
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
                    Speaker::Assistant => {
                        let (text, colour) = reply_text(&message.text, &message.state, p);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.add(egui::Label::new(egui::RichText::new(text).color(colour)).wrap());
                            if message.is_reply() && icon_button(ui, p, glyph::COPY, "Copy").clicked() {
                                actions.push(Action::CopyText(message.text.trim().to_string()));
                            }
                        });
                    }
                }
            }
        });

    let arriving = chat.reply_arriving();
    let draft_id = Id::unique("chat-draft");
    let focused = ui.ctx().memory(|m| m.has_focus(draft_id));
    let outline = p.hairline.lerp_to_gamma(p.accent.gamma_multiply(0.6), motion::switch(&ctx, draft_id.with("focused"), focused, motion::QUICK));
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
    let field = ui.put(text_rect, widgets::bare_field(&mut chat.draft, draft_id, p, 15.0, hint, text_rect.width()));
    if chat.focus_draft {
        field.request_focus();
        chat.focus_draft = false;
    }
    let submitted = widgets::submitted(ui, &field);
    if submitted {
        chat.focus_draft = true;
    }
    if (submitted || send.clicked()) && can_send {
        actions.push(Action::SendChat);
    }
    ViewHeight::fixed(PAGE_HEIGHT)
}
