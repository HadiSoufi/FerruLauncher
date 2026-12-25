//! Test mode (`--test`): commands from `test_control`, answered once the launcher has
//! settled, with its state by name.

use super::{
    ActiveShape, AnswerState, LauncherApp, View, motion,
    search::{FileSearchStatus, ResultItem, Search},
    search_view,
};
use crate::{
    answers::{AnswerEnd, Speaker},
    dismiss, event_log,
    file_search::FileSource,
    hotkey,
    test_control::Command,
    window,
};
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub struct TestMode {
    /// Screen pixel of the window's top-left corner.
    pub position: (i32, i32),
}

/// A test command waiting for the launcher to settle before it is answered.
pub(super) struct PendingReply {
    /// The frame in which the launcher was last seen settled.
    settled_in_frame: Option<u64>,
}

impl LauncherApp {
    /// Applies waiting control commands; input commands become this frame's input.
    pub(super) fn apply_test_commands(&mut self, ctx: &egui::Context, input: &mut Vec<egui::Event>) {
        let Some(control) = &self.test_control else { return };
        let commands: Vec<Command> = control.commands.try_iter().collect();
        input.append(&mut self.test_input_next_frame);
        for command in commands {
            match command {
                Command::Show => {
                    if !self.visible {
                        self.show(ctx, "test command");
                    }
                }
                Command::Hide => {
                    if self.visible {
                        self.hide("test command");
                    }
                }
                Command::Query(text) => {
                    self.search.text = text;
                    self.view = View::Search;
                }
                Command::Input(mut events) => {
                    // A real click's release arrives a frame after its press.
                    let release = events.iter().position(|e| matches!(e, egui::Event::PointerButton { pressed: false, .. }));
                    if let Some(release) = release {
                        self.test_input_next_frame = events.split_off(release);
                        ctx.request_repaint();
                    }
                    input.extend(events);
                }
                Command::ClickTarget { x, y } => {
                    let (left, top, _, _) = window::screen_rect(self.hwnd);
                    let point = windows::Win32::Foundation::POINT { x: left + x, y: top + y };
                    let lands = match dismiss::window_outside_launcher_at(point) {
                        Some(under) => format!("outside, on {}", event_log::program_of(under)),
                        None => "on the launcher".to_string(),
                    };
                    self.reply(format!("click at {x},{y} lands {lands}"));
                    continue;
                }
                Command::EndShortcutRecording(outcome) => hotkey::deliver_recording_outcome(outcome),
                Command::State => {
                    self.reply(self.describe_state(ctx));
                    continue;
                }
            }
            self.pending_reply = Some(PendingReply { settled_in_frame: None });
            ctx.request_repaint();
        }
    }

    fn reply(&self, text: String) {
        if let Some(control) = &self.test_control {
            let _ = control.replies.send(format!("ok {text}"));
        }
    }

    pub(super) fn note_settings_scroll(&mut self, offset: f32) {
        self.settings_scrolling = offset != self.settings_scroll;
        self.settings_scroll = offset;
    }

    /// What the launcher is still waiting for before a test command is answered.
    fn unsettled_reasons(&self, ctx: &egui::Context) -> Vec<&'static str> {
        let visible = window::is_visible(self.hwnd);
        let (_, _, width, height) = window::screen_rect(self.hwnd);
        let points = |pixels: i32| pixels as f32 / ctx.pixels_per_point();
        let size_matches = (points(height) - self.last_height).abs() < 1.5 && (points(width) - self.last_width).abs() < 1.5;
        let window_matches = visible == self.visible && (!visible || size_matches);
        [
            (self.search.needs_search(), "search to run"),
            (self.settings_scrolling, "settings to stop scrolling"),
            (self.apps_incoming.is_some() || self.apps_loaded_at.is_none(), "app list"),
            (self.search.waiting_for_files(), "file search"),
            (self.icons.loading(), "icons"),
            (self.answer.as_ref().is_some_and(|a| !matches!(a.state, AnswerState::Ended(_))), "answer"),
            (self.chat.as_ref().is_some_and(|c| c.reply_arriving()), "chat reply"),
            (self.question_waiting_for_pause(), "pause before asking"),
            (self.pin_search.needs_search(), "pin search to run"),
            (self.pin_search.waiting_for_files(), "pin file search"),
            (!window_matches, "window size"),
            (!self.test_input_next_frame.is_empty(), "click release"),
            (motion::moving(ctx), "animation"),
            (ctx.will_discard(), "frame discarded"),
        ]
        .into_iter()
        .filter_map(|(waiting, reason)| waiting.then_some(reason))
        .collect()
    }

    /// Called at the end of every frame while a command waits for its reply.
    pub(super) fn note_whether_settled(&mut self, ctx: &egui::Context) {
        self.waiting_for = self.unsettled_reasons(ctx);
        let settled = self.waiting_for.is_empty();
        let frame = self.frame_number;
        let Some(pending) = &mut self.pending_reply else { return };
        if settled {
            pending.settled_in_frame.get_or_insert(frame);
            ctx.request_repaint();
        } else {
            pending.settled_in_frame = None;
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    /// Called at the start of every frame: answers a command once two frames in a row
    /// have ended settled, since an action at the end of a settled frame can switch the
    /// view, and the next frame resizes the window for it.
    pub(super) fn send_settled_reply(&mut self, ctx: &egui::Context) {
        let ready = self.pending_reply.as_ref().and_then(|p| p.settled_in_frame).is_some_and(|f| f + 1 < self.frame_number);
        if ready {
            self.pending_reply = None;
            self.reply(self.describe_state(ctx));
        }
    }

    fn describe_state(&self, ctx: &egui::Context) -> String {
        let scale = ctx.pixels_per_point();
        let (x, y, width, height) = window::screen_rect(self.hwnd);
        let shapes: Vec<String> = self
            .glass_shapes
            .iter()
            .map(|(r, radius)| {
                format!("{:.0},{:.0},{:.0}x{:.0}/r{:.0}", r.min.x * scale, r.min.y * scale, r.width() * scale, r.height() * scale, radius * scale)
            })
            .collect();
        let view = match self.view {
            View::Search => "search".to_string(),
            View::Settings => format!("settings/{}", self.settings_page.name()),
            View::Chat => "chat".to_string(),
        };
        let file_search = match &self.search.file_status {
            FileSearchStatus::Off => "off".to_string(),
            FileSearchStatus::Searching => "searching".to_string(),
            FileSearchStatus::Done => "done".to_string(),
            FileSearchStatus::Unavailable(reason) => format!("unavailable({reason})"),
        };
        let files_from = match self.search.files_from {
            Some(FileSource::Everything) => "everything",
            Some(FileSource::WindowsSearch) => "windows-search",
            None => "none",
        };
        let rows_of = |search: &Search| -> Vec<String> {
            let (items, sort) = (&search.results, search.sort);
            let detail = |r: &ResultItem, sort| search_view::sorted_detail(r, sort).map(|text| format!(" | {text}")).unwrap_or_default();
            items.iter().take(12).map(|r| format!("{} | {}{}", r.title, r.subtitle, detail(r, sort))).collect()
        };
        let dragged_pin = self
            .dragged_pin
            .as_ref()
            .and_then(|dragged| self.config.pinned.iter().find(|p| p.target == dragged.target))
            .map_or("none", |p| p.name.as_str());
        let behind = match self.brightness_behind {
            Some(b) => format!("{:.0}..{:.0}", b.darkest, b.brightest),
            None => "unknown".into(),
        };
        let state_name = |state: &AnswerState| match state {
            AnswerState::Waiting => "waiting".to_string(),
            AnswerState::Streaming => "arriving".to_string(),
            AnswerState::Ended(AnswerEnd::Complete) => "complete".to_string(),
            AnswerState::Ended(AnswerEnd::CutOff) => "cut-off".to_string(),
            AnswerState::Ended(AnswerEnd::Declined) => "declined".to_string(),
            AnswerState::Ended(AnswerEnd::NoKey) => "no-key".to_string(),
            AnswerState::Ended(AnswerEnd::Failed(reason)) => format!("failed({reason})"),
        };
        let answer = match &self.answer {
            None => "none".to_string(),
            Some(card) => format!("{} answer_to={:?} answer_text={:?}", state_name(&card.state), card.question, card.text),
        };
        let chat = match self.chat.as_ref().and_then(|c| Some((c.messages.len(), c.messages.last()?))) {
            None => "none".to_string(),
            Some((count, last)) => {
                let from = if last.speaker == Speaker::You { "you" } else { "assistant" };
                format!("messages={count} last_from={from} last_state={} last_text={:?}", state_name(&last.state), last.text)
            }
        };
        format!(
            "visible={} view={view} query={:?} sorted_by={:?} default_sort={:?} results={} pinned={} selected={} active_shape={} file_search={file_search} \
             files_from={files_from} everything_problem={:?} result_rows={:?} answer={answer} chat={chat} \
             waiting_for={:?} launch_with={} ask_with={:?} recording_ask_key={} recording_shortcut={} shortcut_problem={:?} pin_search={:?} pin_search_results={} \
             pin_search_rows={:?} pin_search_selected={} pinned_names={:?} dragged_pin={dragged_pin} \
             theme={} brightness_behind={behind} tint_opacity={:.2} \
             window={x},{y},{width}x{height} shapes_in_window_pixels=[{}] scale={scale}",
            if self.visible { "yes" } else { "no" },
            self.search.text,
            self.search.sort,
            self.config.search.sort_by,
            self.search.results.len(),
            self.config.pinned.len(),
            if self.active_shape == ActiveShape::AnswerCard { "answer-card".to_string() } else { self.search.selected.to_string() },
            self.active_shape.name(),
            self.everything_problem.as_deref().unwrap_or("none"),
            rows_of(&self.search),
            self.waiting_for,
            self.config.hotkeys.launch_with,
            self.config.answers.ask_with,
            if self.recording_ask_key { "yes" } else { "no" },
            if self.recording_shortcut { "yes" } else { "no" },
            self.recorded_shortcut_problem.unwrap_or("none"),
            self.pin_search.text,
            self.pin_search.results.len(),
            rows_of(&self.pin_search),
            self.pin_search.selected,
            self.config.pinned.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            if self.palette.dark { "dark" } else { "light" },
            f32::from(self.palette.tint.a()) / 255.0,
            shapes.join(" "),
        )
    }
}
