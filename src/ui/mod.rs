//! The launcher window: its state, showing and hiding, and carrying out what the views
//! ask for. Drawing lives in the `*_view` modules.

pub mod ask_key;
mod chat_view;
pub mod motion;
mod search;
mod search_view;
mod settings_view;
mod test_mode;
pub mod theme;
mod widgets;

pub use test_mode::TestMode;

use crate::{
    answers::{self, AnswerEnd, Answers, Provider, Update as AnswerUpdate},
    api_key,
    config::{self, AnswerPosition, Backdrop, Config, LaunchHistory, LaunchTarget},
    file_search::{FileSearch, SearchOutcome},
    glass::{Glass, Tint},
    hotkey,
    icons::IconCache,
    shell::{self, InstalledApp},
    shortcut::RecordingOutcome,
    dismiss, event_log,
    signal::{self, HideReason},
    step_times,
    test_control::TestControl,
    window,
};
use chat_view::Chat;
use search::{Search, Sources};
use eframe::egui;
use std::{
    collections::HashMap,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
use windows::Win32::Foundation::HWND;

/// Pause in typing after which a query that looks like a question is asked by itself.
const ASK_AFTER_PAUSE: Duration = Duration::from_millis(450);
/// The installed-apps list is re-read when the launcher is shown after this long.
const APP_LIST_MAX_AGE: Duration = Duration::from_secs(10 * 60);
/// After showing, keep trying to take focus for this long.
pub const FOCUS_ATTEMPT_WINDOW: Duration = Duration::from_millis(600);
/// Time between attempts to take focus.
const FOCUS_RETRY_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Search,
    Settings,
    /// A chat with Claude, continuing from the answer card.
    Chat,
}

/// Transparent space around everything drawn, in points. egui's anti-aliased edges
/// reach about half a pixel past a shape, and the window cuts off whatever lies outside it.
pub const EDGE_MARGIN: f32 = 2.0;

/// Which shape of the search view holds the highlight. It gets the accent outline.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ActiveShape {
    /// Typing: the highlight is on a result (the first, until moved), which Enter opens.
    SearchBox,
    /// The arrow keys or the pointer moved the highlight into the results or pinned tiles.
    Results,
    AnswerCard,
}

impl ActiveShape {
    fn name(self) -> &'static str {
        match self {
            ActiveShape::SearchBox => "search-box",
            ActiveShape::Results => "results",
            ActiveShape::AnswerCard => "answer-card",
        }
    }
}

/// How far a view rises into place as it appears, in points.
const ENTRANCE_RISE: f32 = 8.0;
/// How faded in a view starts when switched to from another (from nothing on showing).
const VIEW_SWITCH_START: f32 = 0.35;

/// The answer providers with a saved key.
fn saved_keys() -> Vec<Provider> {
    Provider::ALL.into_iter().filter(|provider| api_key::read(*provider).is_some()).collect()
}

fn entrance_id() -> egui::Id {
    egui::Id::unique("view entrance")
}

/// A view's height in points: as drawn this frame, and once everything moving has arrived.
#[derive(Clone, Copy)]
pub struct ViewHeight {
    pub shown: f32,
    pub settled: f32,
}

impl ViewHeight {
    pub fn fixed(height: f32) -> Self {
        Self { shown: height, settled: height }
    }
}

/// The window's width for content `content_width` points wide.
pub fn window_width(content_width: f32) -> f32 {
    content_width + 2.0 * EDGE_MARGIN
}

/// Something the user asked for while a view was being drawn, carried out after.
pub enum Action {
    Launch(LaunchTarget),
    LaunchAsAdmin(LaunchTarget),
    Reveal(LaunchTarget),
    CopyPath(LaunchTarget),
    TogglePin { name: String, target: LaunchTarget },
    MovePin { from: usize, to: usize },
    OpenSettings,
    BackToSearch,
    Hide,
    /// Asks about the query (the Ask AI hotkey).
    Ask,
    CopyAnswer,
    CopyText(String),
    /// Opens the chat that continues from the answer card.
    OpenChat,
    /// Sends the chat's reply box.
    SendChat,
    SaveApiKey(String),
    RemoveApiKey,
    RevealSettingsFile,
    /// Records the next shortcut pressed as the launch shortcut.
    RecordShortcut,
    StopRecordingShortcut,
}

/// Where the answer above the search box has got to.
#[derive(Clone, Debug, PartialEq)]
pub enum AnswerState {
    /// Asked; nothing has arrived yet.
    Waiting,
    Streaming,
    Ended(AnswerEnd),
}

#[derive(Clone)]
pub struct AnswerCard {
    pub question: String,
    /// The request its text comes from.
    request_id: u64,
    pub text: String,
    pub state: AnswerState,
    /// When the card was last clicked to copy the answer.
    pub copied_at: Option<Instant>,
}

pub struct LauncherApp {
    hwnd: Option<HWND>,
    pub config: Config,
    history: LaunchHistory,
    pub palette: theme::Palette,
    /// Light or dark mode and accent colour from Windows, read when the launcher is shown.
    windows_colours: Option<theme::WindowsColours>,
    /// None when the compositor is unavailable; the tint is then opaque.
    glass: Option<Glass>,
    /// Rounded shapes drawn this frame (rect, corner radius in points), which get glass behind them.
    glass_shapes: Vec<(egui::Rect, f32)>,
    /// How far the view will have moved a frame from now as it rises into place: up,
    /// so 0 or less.
    entrance_rise_next_frame: f32,
    /// The shapes the window is clipped to, in pixels.
    window_clip: Vec<window::RoundedRect>,

    apps: Vec<InstalledApp>,
    apps_loaded_at: Option<Instant>,
    apps_incoming: Option<Receiver<Vec<InstalledApp>>>,

    file_search: FileSearch,
    /// Why the last file search did not use Everything though it is turned on.
    pub everything_problem: Option<String>,
    pub icons: IconCache,
    /// The search box; its highlighted result is the highlighted pinned tile while it is
    /// empty.
    pub search: Search,
    /// The Pinned settings page's search box.
    pub pin_search: Search,
    /// Which shape holds the highlight, and gets the accent outline.
    pub active_shape: ActiveShape,
    pub view: View,
    pub settings_page: settings_view::Page,

    visible: bool,
    /// Taking focus after this showing; None once done.
    focus: Option<FocusAttempts>,
    pub focus_query_next_frame: bool,
    /// Test mode: input held back for the next frame (a click's release).
    test_input_next_frame: Vec<egui::Event>,
    /// Content height last sent to the window, in points.
    last_height: f32,
    /// Window width last sent to the window, in points.
    last_width: f32,
    /// Typed into the search box the first time the launcher is shown (--query).
    first_query: Option<String>,
    /// Where the mouse pointer was when the window appeared under it.
    pointer_at_show: Option<egui::Pos2>,
    /// The mouse has moved since the window appeared; until then, hovering a row does
    /// not select it (the window can appear under a pointer that is standing still).
    pub pointer_moved_since_shown: bool,

    /// How bright the screen was where the window last appeared; the palette's tint
    /// opacity depends on it.
    brightness_behind: Option<window::BrightnessBehind>,

    answers: Answers,
    /// The answer shown above the search box.
    pub answer: Option<AnswerCard>,
    /// The chat opened from an answer; kept when the launcher hides, and resumed when
    /// the same answer is clicked again.
    pub chat: Option<Chat>,
    /// Messages the chat had when it was opened; later ones fade in.
    pub chat_messages_when_opened: usize,
    /// The view drawn last frame; a different one now fades in.
    drawn_view: View,
    /// Finished answers from this session, by question; shown again without asking.
    answered: HashMap<String, AnswerCard>,
    query_changed_at: Instant,
    /// The last question found no credential, so questions are not asked by themselves
    /// until a key is saved. The Ask AI hotkey still asks, and shows what is missing.
    no_key_found: bool,
    /// Whether a key is saved in Credential Manager; read on showing and after changes.
    /// The answer providers with a key saved in Credential Manager.
    pub saved_keys: Vec<Provider>,
    /// Why the last attempt to save a key failed.
    pub api_key_error: Option<String>,
    /// The pin being dragged on the Pinned settings page.
    pub dragged_pin: Option<settings_view::DraggedPin>,
    /// The next shortcut pressed becomes the launch shortcut (`hotkey::start_recording`).
    pub recording_shortcut: bool,
    /// Why the last shortcut recorded was not used.
    pub recorded_shortcut_problem: Option<&'static str>,
    /// Recording the Ask AI hotkey from the next key pressed in settings.
    pub recording_ask_key: bool,
    /// Why the key last pressed while recording the Ask AI hotkey cannot ask.
    pub ask_key_problem: Option<&'static str>,
    /// Pixels to move the window right at the start of the next frame: left by half the
    /// width it gained, so it stays centred where it was.
    window_shift_right: Option<i32>,
    /// How far the settings page is scrolled, as of the last frame that drew it.
    settings_scroll: f32,
    /// The settings page scrolled during this frame (it eases toward a wheel's target).
    settings_scrolling: bool,

    test_mode: Option<TestMode>,
    test_control: Option<TestControl>,
    pending_reply: Option<test_mode::PendingReply>,
    /// `unsettled_reasons` at the end of the last frame drawn while a command waited.
    waiting_for: Vec<&'static str>,
    frame_number: u64,
}

impl LauncherApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        show_on_start: bool,
        first_query: Option<String>,
        test_mode: Option<TestMode>,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        let hwnd = window::hwnd_from(cc);
        signal::set_ui(ctx.clone(), hwnd);
        let mut glass = None;
        if let Some(hwnd) = hwnd {
            window::make_launcher_window(hwnd, test_mode.is_some());
            window::turn_off_dwm_frame(hwnd);
            if !window::stop_raw_keyboard_input() {
                event_log::write("Windows kept the launcher on raw keyboard input; Start may open on a Win tap");
            }
            window::clip_to_shapes(hwnd, &[]);
            glass = Glass::new(hwnd).ok();
            let glass_window = glass.as_ref().map(|g| g.window());
            if test_mode.is_none() {
                dismiss::spawn(hwnd, glass_window);
            } else {
                dismiss::remember_windows(hwnd, glass_window);
            }
        }
        let windows_colours = theme::WindowsColours::read();
        let palette = theme::Palette::new(&config.appearance, windows_colours, glass.is_some(), None);
        theme::install_fonts(&ctx);
        theme::apply_style(&ctx, &palette);

        let wake = {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        };
        let test_control = test_mode.and_then(|_| TestControl::spawn(&crate::config::data_dir().join("control-port"), wake.clone()).ok());
        let mut app = Self {
            hwnd,
            history: LaunchHistory::load(),
            palette,
            windows_colours,
            glass,
            glass_shapes: Vec::new(),
            entrance_rise_next_frame: 0.0,
            window_clip: Vec::new(),
            apps: Vec::new(),
            apps_loaded_at: None,
            apps_incoming: None,
            file_search: FileSearch::spawn(wake.clone()),
            everything_problem: None,
            answers: Answers::spawn(test_mode.is_some(), config.answers.source.clone(), wake.clone()),
            answer: None,
            chat: None,
            chat_messages_when_opened: 0,
            drawn_view: View::Search,
            answered: HashMap::new(),
            query_changed_at: Instant::now(),
            no_key_found: false,
            saved_keys: saved_keys(),
            api_key_error: None,
            recording_shortcut: false,
            dragged_pin: None,
            recorded_shortcut_problem: None,
            recording_ask_key: false,
            ask_key_problem: None,
            window_shift_right: None,
            settings_scroll: 0.0,
            settings_scrolling: false,
            icons: IconCache::spawn(wake),
            search: Search::default(),
            pin_search: Search::default(),
            active_shape: ActiveShape::SearchBox,
            view: View::Search,
            settings_page: settings_view::Page::General,
            visible: false,
            focus: None,
            focus_query_next_frame: false,
            test_input_next_frame: Vec::new(),
            last_height: 0.0,
            last_width: 0.0,
            first_query,
            pointer_at_show: None,
            pointer_moved_since_shown: false,
            brightness_behind: None,
            test_mode,
            test_control,
            pending_reply: None,
            waiting_for: Vec::new(),
            frame_number: 0,
            config,
        };
        app.reload_apps(&ctx);
        step_times::ended("launcher ready");
        if show_on_start {
            signal::request_toggle(signal::ToggleSource::StartedWithShow);
        }
        app
    }

    fn reload_apps(&mut self, ctx: &egui::Context) {
        if self.apps_incoming.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let steam_enabled = self.config.search.steam_enabled;
        std::thread::spawn(move || {
            shell::init_com_for_this_thread();
            let mut apps = shell::list_installed_apps();
            let games = if steam_enabled { crate::steam::list_installed_games() } else { Vec::new() };
            // A Start menu entry with a game's name starts it without Steam; the Steam entry wins.
            apps.retain(|app| !games.iter().any(|game| game.name.eq_ignore_ascii_case(&app.name)));
            apps.extend(games);
            let _ = tx.send(apps);
            ctx.request_repaint();
        });
        self.apps_incoming = Some(rx);
    }

    fn show(&mut self, ctx: &egui::Context, trigger: &str) {
        step_times::ended("showing began");
        event_log::write(format_args!(
            "shown by {trigger}; {} was in front",
            event_log::describe_window(window::foreground_window())
        ));
        self.search.reset(self.first_query.take().unwrap_or_default());
        self.pin_search.reset(String::new());
        self.dragged_pin = None;
        self.active_shape = ActiveShape::SearchBox;
        self.view = View::Search;
        self.drawn_view = View::Search;
        motion::read_setting();
        motion::forget_all(ctx);
        motion::set(ctx, entrance_id(), 0.0);
        if self.config.appearance.match_windows {
            self.windows_colours = theme::WindowsColours::read();
        }
        if self.apps_loaded_at.is_none_or(|t| t.elapsed() > APP_LIST_MAX_AGE) {
            self.reload_apps(ctx);
        }
        if let Some(hwnd) = self.hwnd {
            match self.test_mode {
                Some(test) => window::place_at(hwnd, test.position),
                None => window::place_on_cursor_monitor(hwnd, (search_view::ANSWER_SPACE * ctx.pixels_per_point()).round() as i32),
            }
            // The screen behind what the shapes can cover: the room above the search box
            // only when the card goes there.
            let room = search_view::ANSWER_SPACE;
            let tallest = search_view::tallest_height(self.config.search.rows_shown);
            let (from_top, height) = if self.answers_above_search() { (0.0, room + tallest) } else { (room, tallest + self.answer_room()) };
            let pixels = |points: f32| (points * ctx.pixels_per_point()).ceil() as i32;
            step_times::ended("window placed");
            self.brightness_behind = window::brightness_behind(hwnd, pixels(from_top), pixels(height));
            step_times::ended("screen behind read");
        }
        self.refresh_palette(ctx);
        self.set_window_visible(ctx, true);
        step_times::ended("window shown");
        let now = Instant::now();
        self.focus = self.test_mode.is_none().then_some(FocusAttempts { shown_at: now, last: now, count: 0, tried_with_alt: false });
        // A request left from before this showing is stale.
        let _ = signal::take_hide_request();
        if self.test_mode.is_none() && self.config.behaviour.hide_when_focus_lost {
            dismiss::start_watching();
        }
        self.focus_query_next_frame = true;
        self.pointer_at_show = None;
        self.pointer_moved_since_shown = false;
        self.saved_keys = saved_keys();
    }

    fn hide(&mut self, ctx: &egui::Context, reason: &str) {
        event_log::write(format_args!("hidden: {reason}"));
        dismiss::stop_watching();
        self.stop_recording_shortcut();
        self.recorded_shortcut_problem = None;
        self.recording_ask_key = false;
        self.ask_key_problem = None;
        self.answers.stop();
        self.answer = None;
        if let Some(chat) = &mut self.chat {
            chat.stop_reply();
        }
        self.set_window_visible(ctx, false);
        // Otherwise the last shapes would show for a frame before the next ones are set.
        if let Some(glass) = &mut self.glass {
            glass.clear();
        }
        self.clip_windows(Vec::new());
    }

    /// Shows or hides the window without activating it; `take_focus_after_showing` takes
    /// focus. Windows refuses an activating show from a background process.
    fn set_window_visible(&mut self, ctx: &egui::Context, visible: bool) {
        match self.hwnd {
            Some(hwnd) => window::set_visible_without_activating(hwnd, visible),
            None => ctx.send_viewport_cmd(egui::ViewportCommand::Visible(visible)),
        }
        self.visible = visible;
    }

    /// Hides the window again when `window::wake_unseen` woke the launcher and nothing
    /// showed it.
    fn hide_if_woken_for_nothing(&self) {
        if let Some(hwnd) = self.hwnd.filter(|&hwnd| !self.visible && window::is_visible(hwnd)) {
            window::set_visible_without_activating(hwnd, false);
        }
    }

    /// Clips the window, and the glass window under it, to `clip`; clicks outside it reach
    /// the windows behind.
    fn clip_windows(&mut self, clip: Vec<window::RoundedRect>) {
        let windows = self.hwnd.into_iter().chain(self.glass.as_ref().map(Glass::window));
        for hwnd in windows {
            window::clip_to_shapes(hwnd, &clip);
        }
        self.window_clip = clip;
    }

    fn refresh_palette(&mut self, ctx: &egui::Context) {
        let palette = theme::Palette::new(&self.config.appearance, self.windows_colours, self.glass.is_some(), self.brightness_behind);
        if palette != self.palette {
            self.palette = palette;
            theme::apply_style(ctx, &palette);
        }
    }

    /// A shape with glass behind it, and `outline` inside its edge. The glass window draws
    /// the tint; without glass, the tint is a shape of its own reaching the edge, since egui
    /// draws no fill under an inside outline.
    pub fn glass_shape(&mut self, rect: egui::Rect, corner_radius: f32, outline: egui::Stroke) -> egui::Shape {
        self.moving_glass_shape(rect, rect, corner_radius, outline)
    }

    /// A glass shape at `rect` now and at `next_frame` a frame from now. The glass covers
    /// both, since its changes sometimes reach the screen a frame after egui's.
    pub fn moving_glass_shape(&mut self, rect: egui::Rect, next_frame: egui::Rect, corner_radius: f32, outline: egui::Stroke) -> egui::Shape {
        // A shape growing from nothing is at first shorter than its corners.
        let fit = |rect: egui::Rect| corner_radius.min(rect.height() / 2.0).min(rect.width() / 2.0).max(0.0);
        let glass_rect = rect.union(next_frame);
        let glass_rect = glass_rect.union(glass_rect.translate(egui::vec2(0.0, self.entrance_rise_next_frame)));
        self.glass_shapes.push((glass_rect, fit(glass_rect)));
        let corner_radius = fit(rect);
        let corners = egui::CornerRadius::same(corner_radius.round() as u8);
        let outline = egui::Shape::Rect(egui::epaint::RectShape::stroke(rect, corners, outline, egui::StrokeKind::Inside));
        if self.shows_glass() {
            return outline;
        }
        let tint = egui::Shape::Rect(egui::epaint::RectShape::filled(rect, corners, self.palette.tint));
        egui::Shape::Vec(vec![tint, outline])
    }

    fn shows_glass(&self) -> bool {
        self.glass.is_some() && self.config.appearance.backdrop == Backdrop::Glass
    }

    /// Puts glass behind this frame's shapes and clips the window to them. Open menus
    /// and tooltips are added to the clip, but get no glass (they are nearly opaque).
    fn update_window_shape(&mut self, ctx: &egui::Context) {
        let scale = ctx.pixels_per_point();
        let to_pixels = |rect: egui::Rect, radius: f32| window::RoundedRect {
            x: rect.min.x * scale,
            y: rect.min.y * scale,
            width: rect.width() * scale,
            height: rect.height() * scale,
            corner_radius: radius * scale,
        };
        let shapes: Vec<window::RoundedRect> = self.glass_shapes.iter().map(|(rect, radius)| to_pixels(*rect, *radius)).collect();
        if let Some(glass) = &mut self.glass {
            let wants_glass = self.config.appearance.backdrop == Backdrop::Glass;
            let [r, g, b, a] = self.palette.tint.to_srgba_unmultiplied();
            glass.set_shapes(if wants_glass { &shapes } else { &[] }, Tint { r, g, b, a });
        }

        // A new region takes effect a frame after what egui drew with it, so while shapes
        // move the window is clipped only to its rectangle.
        let clip = if motion::moving(ctx) {
            vec![to_pixels(ctx.input(|i| i.content_rect()), 0.0)]
        } else {
            let menu_radius = f32::from(ctx.global_style().visuals.menu_corner_radius.nw);
            shapes.into_iter().chain(popups(ctx).into_iter().map(|rect| to_pixels(rect, menu_radius))).collect()
        };
        if clip != self.window_clip {
            self.clip_windows(clip);
        }
    }

    fn receive_background_work(&mut self, ctx: &egui::Context) {
        if let Some(apps) = self.apps_incoming.as_ref().and_then(|rx| rx.try_recv().ok()) {
            step_times::ended("app list loaded");
            self.apps_loaded_at = Some(Instant::now());
            self.apps_incoming = None;
            // Searching again would move the highlight back to the first result.
            if apps != self.apps {
                self.apps = apps;
                self.search.search_again();
                self.pin_search.search_again();
            }
        }
        for outcome in self.file_search.outcomes.try_iter() {
            if let SearchOutcome::Hits { everything_problem, .. } = &outcome {
                self.everything_problem = everything_problem.clone();
            }
            let sources = Sources { apps: &self.apps, history: &self.history, pins: &self.config.pinned };
            if let Some(search) = [&mut self.search, &mut self.pin_search].into_iter().find(|s| s.answered_by(&outcome)) {
                search.take_files(outcome, &sources);
            }
        }
        self.icons.start_frame(ctx);
        for update in self.answers.updates.try_iter() {
            match update {
                // A chat opened while the card's answer is arriving shares its request.
                AnswerUpdate::Text { id, text } => {
                    if let Some(card) = self.answer.as_mut().filter(|c| c.request_id == id) {
                        card.text.push_str(&text);
                        card.state = AnswerState::Streaming;
                    }
                    if let Some(message) = self.chat.as_mut().and_then(|c| c.message_from_request(id)) {
                        message.text.push_str(&text);
                        message.state = AnswerState::Streaming;
                    }
                }
                AnswerUpdate::Finished { id, end } => {
                    if end == AnswerEnd::NoKey {
                        self.no_key_found = true;
                    }
                    if let Some(message) = self.chat.as_mut().and_then(|c| c.message_from_request(id)) {
                        message.state = AnswerState::Ended(end.clone());
                    }
                    if let Some(card) = self.answer.as_mut().filter(|c| c.request_id == id) {
                        let keep = matches!(end, AnswerEnd::Complete | AnswerEnd::CutOff | AnswerEnd::Declined);
                        card.state = AnswerState::Ended(end);
                        if keep {
                            self.answered.insert(card.question.clone(), card.clone());
                        }
                    }
                }
            }
        }
    }

    /// Whether the answer card goes in the room above the search box. The room is kept
    /// whatever the answer settings are, so the window does not move when they change.
    fn answers_above_search(&self) -> bool {
        let answers = &self.config.answers;
        answers.enabled && answers.position == AnswerPosition::AboveSearch
    }

    /// The most the answer card adds to the window's height, wherever it goes.
    fn answer_room(&self) -> f32 {
        if self.config.answers.enabled { search_view::ANSWER_SPACE } else { 0.0 }
    }

    /// Whether the query will be asked by itself once typing pauses.
    fn question_waiting_for_pause(&self) -> bool {
        let settings = &self.config.answers;
        self.visible
            && self.view == View::Search
            && settings.enabled
            && settings.ask_automatically
            && !self.no_key_found
            && self.answer.is_none()
            && answers::looks_like_question(&self.search.text)
    }

    fn ask_once_typing_pauses(&mut self, ctx: &egui::Context) {
        if !self.question_waiting_for_pause() {
            return;
        }
        let waited = self.query_changed_at.elapsed();
        if waited >= ASK_AFTER_PAUSE {
            self.ask();
        } else {
            ctx.request_repaint_after(ASK_AFTER_PAUSE - waited);
        }
    }

    fn ask(&mut self) {
        let question = self.search.text.trim().to_string();
        if question.is_empty() || !self.config.answers.enabled {
            return;
        }
        let request_id = self.answers.ask(&question);
        self.answer = Some(AnswerCard { question, request_id, text: String::new(), state: AnswerState::Waiting, copied_at: None });
    }

    fn start_search(&mut self) {
        let sources = Sources { apps: &self.apps, history: &self.history, pins: &self.config.pinned };
        self.search.start(&mut self.file_search, &self.config.search, &sources);
        self.active_shape = ActiveShape::SearchBox;
        self.query_changed_at = Instant::now();
        let question = self.search.text.trim();
        if self.answer.as_ref().is_none_or(|card| card.question != question) {
            if self.answer.as_ref().is_some_and(|card| !matches!(card.state, AnswerState::Ended(_))) {
                self.answers.stop();
            }
            self.answer = self.answered.get(question).cloned();
        }
    }

    fn start_pin_search(&mut self) {
        let sources = Sources { apps: &self.apps, history: &self.history, pins: &self.config.pinned };
        self.pin_search.start(&mut self.file_search, &self.config.search, &sources);
    }

    fn launch(&mut self, ctx: &egui::Context, target: LaunchTarget, as_admin: bool) {
        let launched = if as_admin { shell::launch_as_admin(&target) } else { shell::launch(&target) };
        if launched {
            self.history.record_launch(&target);
            if let LaunchTarget::Path { path } = &target
                && self.config.search.everything_enabled
            {
                self.file_search.record_opened(path, &self.config.search.everything_instance);
            }
            self.hide(ctx, "launched a result");
        }
    }

    pub fn apply(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Launch(target) => self.launch(ctx, target, false),
            Action::LaunchAsAdmin(target) => self.launch(ctx, target, true),
            Action::Reveal(target) => {
                if shell::reveal_in_explorer(&target) {
                    self.hide(ctx, "showed a result in its folder");
                }
            }
            Action::CopyPath(target) => ctx.copy_text(target.file_path().unwrap_or_else(|| target.shell_path())),
            Action::TogglePin { name, target } => {
                self.config.toggle_pin(&name, &target);
                self.config.save();
            }
            Action::MovePin { from, to } => {
                if self.config.move_pin(from, to) {
                    self.search.selected = to;
                    self.config.save();
                }
            }
            Action::OpenSettings => self.view = View::Settings,
            Action::BackToSearch => {
                self.stop_recording_shortcut();
                self.view = View::Search;
                self.focus_query_next_frame = true;
            }
            Action::OpenChat => {
                let Some(card) = &self.answer else { return };
                match &mut self.chat {
                    Some(chat) if chat.began_with(&card.question) => chat.focus_draft = true,
                    _ => self.chat = Some(Chat::from_card(card)),
                }
                self.chat_messages_when_opened = self.chat.as_ref().map_or(0, |c| c.messages.len());
                self.view = View::Chat;
            }
            Action::SendChat => {
                if let Some(chat) = &mut self.chat {
                    chat.send_draft(|conversation| self.answers.reply_in_chat(conversation));
                }
            }
            Action::CopyText(text) => ctx.copy_text(text),
            Action::Hide => self.hide(ctx, "Escape"),
            Action::Ask => {
                // A failed answer is asked again; one that arrived or is arriving is kept.
                let question = self.search.text.trim();
                let kept = self.answer.as_ref().is_some_and(|a| {
                    a.question == question && !matches!(a.state, AnswerState::Ended(AnswerEnd::Failed(_) | AnswerEnd::NoKey))
                });
                if !kept {
                    self.ask();
                }
            }
            Action::CopyAnswer => {
                if let Some(card) = &mut self.answer {
                    ctx.copy_text(card.text.trim().to_string());
                    card.copied_at = Some(Instant::now());
                }
            }
            Action::SaveApiKey(key) => match api_key::save(self.config.answers.source.provider, key.trim()) {
                Ok(()) => {
                    self.saved_keys = saved_keys();
                    self.api_key_error = None;
                    self.no_key_found = false;
                    self.answers.reconfigure(self.config.answers.source.clone());
                }
                Err(reason) => self.api_key_error = Some(reason),
            },
            Action::RevealSettingsFile => {
                let path = config::config_path().display().to_string();
                if shell::reveal_in_explorer(&LaunchTarget::Path { path }) {
                    self.hide(ctx, "showed the settings file");
                }
            }
            Action::RemoveApiKey => {
                api_key::remove(self.config.answers.source.provider);
                self.saved_keys = saved_keys();
                self.answers.reconfigure(self.config.answers.source.clone());
            }
            Action::RecordShortcut => {
                self.recording_shortcut = true;
                self.recorded_shortcut_problem = None;
                hotkey::start_recording();
            }
            Action::StopRecordingShortcut => {
                self.stop_recording_shortcut();
                self.recorded_shortcut_problem = None;
            }
        }
    }

    fn stop_recording_shortcut(&mut self) {
        if self.recording_shortcut {
            self.recording_shortcut = false;
            hotkey::stop_recording();
        }
    }

    /// Whether a shortcut can be recorded: the keyboard hook is running, or test mode's
    /// `record-shortcut` step stands in for it.
    pub fn can_record_shortcut(&self) -> bool {
        hotkey::is_running() || self.test_mode.is_some()
    }

    /// Uses the shortcut the keyboard hook recorded, unless it is not allowed.
    fn receive_recorded_shortcut(&mut self, ctx: &egui::Context) {
        let Some(outcome) = hotkey::take_recording_outcome() else { return };
        if !self.recording_shortcut {
            return;
        }
        match outcome {
            RecordingOutcome::Cancelled => {
                self.recording_shortcut = false;
                self.recorded_shortcut_problem = None;
            }
            RecordingOutcome::Recorded(shortcut) => match shortcut.problem() {
                Some(problem) => {
                    self.recorded_shortcut_problem = Some(problem);
                    hotkey::start_recording();
                }
                None => {
                    self.recording_shortcut = false;
                    self.recorded_shortcut_problem = None;
                    let previous = self.config.clone();
                    self.config.hotkeys.launch_with = shortcut;
                    self.settings_changed(ctx, &previous);
                }
            },
        }
    }

    /// Re-applies settings that live outside the config file.
    pub fn settings_changed(&mut self, ctx: &egui::Context, previous: &Config) {
        let width_gained = self.config.appearance.width - previous.appearance.width;
        if width_gained != 0.0 {
            self.window_shift_right = Some((-width_gained / 2.0 * ctx.pixels_per_point()).round() as i32);
            ctx.request_repaint();
        }
        let config = &self.config;
        if config.appearance != previous.appearance {
            if config.appearance.match_windows && !previous.appearance.match_windows {
                self.windows_colours = theme::WindowsColours::read();
            }
            self.refresh_palette(ctx);
        }
        let config = &self.config;
        if config.hotkeys != previous.hotkeys {
            hotkey::apply(&config.hotkeys);
        }
        if config.behaviour.start_with_windows != previous.behaviour.start_with_windows {
            shell::set_start_with_windows(config.behaviour.start_with_windows);
        }
        if config.search != previous.search {
            self.search.search_again();
            self.pin_search.search_again();
        }
        if config.search.steam_enabled != previous.search.steam_enabled {
            self.reload_apps(ctx);
        }
        if self.config.answers.source != previous.answers.source {
            self.answers.reconfigure(self.config.answers.source.clone());
            self.saved_keys = saved_keys();
            self.api_key_error = None;
            self.no_key_found = false;
            self.answered.clear();
        }
        self.config.save();
    }

    /// Sizes the window to its content's height and the configured width. It grows at
    /// once to the height the content is moving to, and shrinks only once nothing moves;
    /// the window region already hides whatever is not drawn.
    fn fit_height(&mut self, ctx: &egui::Context, shown: f32, settled: f32) {
        let wanted = shown.max(settled).ceil();
        let height = if motion::moving(ctx) { wanted.max(self.last_height) } else { wanted };
        let width = window_width(self.config.appearance.width);
        if (height - self.last_height).abs() >= 1.0 || width != self.last_width {
            self.last_height = height;
            self.last_width = width;
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(width, height)));
        }
    }

    fn track_pointer(&mut self, ctx: &egui::Context) {
        if self.pointer_moved_since_shown {
            return;
        }
        let position = ctx.input(|i| i.pointer.latest_pos());
        match (self.pointer_at_show, position) {
            (None, Some(p)) => self.pointer_at_show = Some(p),
            (Some(start), Some(p)) if start.distance(p) > 4.0 => self.pointer_moved_since_shown = true,
            _ => {}
        }
    }

    /// Asks for focus every frame after showing, until the window is in front or
    /// `FOCUS_ATTEMPT_WINDOW` has passed, and logs how that went.
    fn take_focus_after_showing(&mut self, ctx: &egui::Context) {
        let (Some(hwnd), Some(focus)) = (self.hwnd, &mut self.focus) else { return };
        if !window::is_visible(hwnd) {
            ctx.request_repaint();
            return;
        }
        // Taking focus while a Windows key is down lets Windows open Start when it comes up.
        if window::windows_key_is_down() {
            ctx.request_repaint_after(FOCUS_RETRY_INTERVAL);
            return;
        }
        let since_last = focus.last.elapsed();
        if focus.count > 0 && since_last < FOCUS_RETRY_INTERVAL {
            ctx.request_repaint_after(FOCUS_RETRY_INTERVAL - since_last);
            return;
        }
        focus.count += 1;
        focus.last = Instant::now();
        let result = window::take_focus(hwnd, !focus.tried_with_alt);
        if matches!(result, window::FocusResult::TookWithAltHeld | window::FocusResult::Refused) {
            focus.tried_with_alt = true;
        }
        let elapsed_ms = focus.shown_at.elapsed().as_millis();
        let attempts = focus.count;
        if result != window::FocusResult::Refused {
            self.focus = None;
            let focus_was_missing = window::take_keyboard_focus(hwnd);
            if result != window::FocusResult::AlreadyInFront || attempts > 1 || focus_was_missing {
                event_log::write(format_args!(
                    "window {} on attempt {attempts}, {elapsed_ms} ms after showing{}",
                    result.label(),
                    if focus_was_missing { ", without keyboard focus until given it" } else { "" }
                ));
            }
        } else if focus.shown_at.elapsed() >= FOCUS_ATTEMPT_WINDOW {
            self.focus = None;
            event_log::write(format_args!(
                "no focus after {attempts} attempts in {elapsed_ms} ms; {} is in front",
                event_log::describe_window(window::foreground_window())
            ));
        } else {
            ctx.request_repaint_after(FOCUS_RETRY_INTERVAL);
        }
    }

    /// Acts on the dismiss thread's requests.
    fn hide_when_dismissed(&mut self, ctx: &egui::Context) {
        let Some(reason) = signal::take_hide_request() else { return };
        if !self.visible || self.test_mode.is_some() || !self.config.behaviour.hide_when_focus_lost {
            return;
        }
        let describe = |raw: isize| event_log::describe_window(HWND(raw as *mut _));
        let why = match reason {
            HideReason::ClickedOutside { on } => format!("clicked outside, on {}", describe(on)),
            HideReason::OtherWindowInFront { window } => format!("{} came to the front", describe(window)),
        };
        self.hide(ctx, &why);
    }
}

impl eframe::App for LauncherApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if self.test_mode.is_none() {
            return;
        }
        // Test mode sees only the input the control channel sends.
        raw_input.events.clear();
        raw_input.focused = true;
        let mut injected = Vec::new();
        self.apply_test_commands(ctx, &mut injected);
        raw_input.events.extend(injected);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        step_times::ended("frame began");
        self.frame_number += 1;
        self.send_settled_reply(ctx);
        if let Some(source) = signal::take_toggle_request() {
            if self.visible { self.hide(ctx, source.label()) } else { self.show(ctx, source.label()) }
        }
        self.hide_when_dismissed(ctx);
        if window::take_key_without_focus() {
            event_log::write(format_args!(
                "a key arrived while the window was in front without keyboard focus; passed on as a plain key, focus given"
            ));
        }
        self.hide_if_woken_for_nothing();
        self.receive_background_work(ctx);
        self.receive_recorded_shortcut(ctx);
        if self.search.needs_search() {
            self.start_search();
        }
        if self.pin_search.needs_search() {
            self.start_pin_search();
        }
        self.ask_once_typing_pauses(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
        step_times::ended("frame drawn");
        if self.pending_reply.is_some() {
            self.note_whether_settled(&ui.ctx().clone());
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        window::transparent_clear_color()
    }
}

impl LauncherApp {
    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        motion::start_frame(&ctx);
        if !self.visible {
            return;
        }
        // Shown on a monitor of another scale, which egui knows from the next frame on.
        let scale_for_egui = ctx.native_pixels_per_point().unwrap_or(1.0);
        if self.hwnd.is_some_and(|hwnd| (window::scale(hwnd) - scale_for_egui).abs() > 0.01) {
            ctx.request_repaint();
            return;
        }
        self.take_focus_after_showing(&ctx);
        self.track_pointer(&ctx);
        if self.view != self.drawn_view {
            self.drawn_view = self.view;
            motion::set(&ctx, entrance_id(), VIEW_SWITCH_START);
        }
        let entrance = motion::ease(&ctx, entrance_id(), 1.0, motion::NORMAL);
        let entrance_next_frame = motion::next_frame(&ctx, entrance_id()).unwrap_or(entrance);
        let rise = (1.0 - entrance) * ENTRANCE_RISE;
        self.entrance_rise_next_frame = (entrance - entrance_next_frame) * ENTRANCE_RISE;
        ui.multiply_opacity(entrance);
        if let Some(glass) = &mut self.glass {
            glass.set_opacity(entrance_next_frame);
        }

        self.glass_shapes.clear();
        let mut actions = Vec::new();
        self.settings_scrolling = false;
        if let (Some(right), Some(hwnd)) = (self.window_shift_right.take(), self.hwnd) {
            let (x, y, _, _) = window::screen_rect(hwnd);
            window::place_at(hwnd, (x + right, y));
        }
        let content_area = ui.max_rect().shrink(EDGE_MARGIN).translate(egui::vec2(0.0, rise));
        let answer_space = search_view::ANSWER_SPACE;
        let view_area = content_area.with_min_y(content_area.top() + answer_space);
        let answer_area = content_area.with_max_y(view_area.top());
        let view_height: ViewHeight = ui
            .scope_builder(egui::UiBuilder::new().max_rect(view_area), |ui| match self.view {
                View::Search => search_view::draw(self, ui, &mut actions),
                View::Settings => settings_view::draw(self, ui, &mut actions),
                View::Chat => chat_view::draw(self, ui, &mut actions),
            })
            .inner;
        if self.view == View::Search && self.answers_above_search() {
            ui.scope_builder(egui::UiBuilder::new().max_rect(answer_area), |ui| search_view::answer_above_search(self, ui, &mut actions));
        }
        self.update_window_shape(&ctx);
        for action in actions {
            self.apply(&ctx, action);
        }
        let around = answer_space + 2.0 * EDGE_MARGIN;
        self.fit_height(&ctx, around + rise + view_height.shown, around + view_height.settled);
    }
}

/// The attempts to take focus after showing.
struct FocusAttempts {
    shown_at: Instant,
    last: Instant,
    count: u32,
    /// Whether one was made with Alt held (see `window::take_focus`).
    tried_with_alt: bool,
}

/// The open menus and tooltips.
fn popups(ctx: &egui::Context) -> Vec<egui::Rect> {
    ctx.memory(|memory| {
        memory
            .areas()
            .visible_layer_ids()
            .into_iter()
            .filter(|layer| matches!(layer.order, egui::Order::Foreground | egui::Order::Tooltip))
            .filter_map(|layer| memory.area_rect(layer.id))
            .collect()
    })
}
