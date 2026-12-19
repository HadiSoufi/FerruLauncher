//! The launcher window: state, show/hide, search and actions. Drawing lives in
//! `search_view` and `settings_view`.

mod chat_view;
pub mod motion;
mod search_view;
mod settings_view;
pub mod theme;
mod widgets;

use crate::{
    answers::{self, AnswerEnd, Answers, Speaker, Turn, Update as AnswerUpdate},
    api_key,
    config::{AnswerPosition, Backdrop, Config, LaunchHistory, LaunchTarget},
    file_search::{FileHit, FileSearch, FileSource, SearchOutcome, SearchRequest},
    glass::{Glass, GlassShape, Tint},
    hotkey,
    icons::IconCache,
    ranking::{self, ResultKind},
    shell::{self, InstalledApp},
    shortcut::RecordingOutcome,
    dismiss, event_log,
    signal::{self, HideReason},
    test_control::{Command, TestControl},
    window,
};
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
/// Everything is asked only once the query is at least this long.
const MIN_FILE_QUERY_CHARS: usize = 2;
/// File results with the same name, beyond this many, are left out.
const MAX_FILES_WITH_SAME_NAME: usize = 2;
/// Results listed under the Pinned settings page's search box.
/// Rows the Pinned settings page's search shows at once, at most.
pub const PIN_SEARCH_ROWS_SHOWN: usize = 5;
/// After showing, keep trying to take focus for this long.
pub const FOCUS_ATTEMPT_WINDOW: Duration = Duration::from_millis(600);
/// Time between attempts to take focus.
const FOCUS_RETRY_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Debug)]
pub struct ResultItem {
    pub title: String,
    pub subtitle: String,
    pub kind: ResultKind,
    pub target: LaunchTarget,
    pub score: i32,
}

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

/// Test mode (`--test`): see `main.rs` and `test_control`.
#[derive(Clone, Copy, Debug)]
pub struct TestMode {
    /// Screen pixel of the window's top-left corner.
    pub position: (i32, i32),
}

/// A test command waiting for the launcher to settle before it is answered.
struct PendingReply {
    /// The frame in which the launcher was last seen settled; the reply goes out in the
    /// next frame, by which time that frame is on screen.
    settled_in_frame: Option<u64>,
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
    CloseSettings,
    Hide,
    /// Asks Claude about the query (Tab).
    Ask,
    CopyAnswer,
    CopyText(String),
    /// Opens the chat that continues from the answer card.
    OpenChat,
    CloseChat,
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

impl Chat {
    fn from_card(card: &AnswerCard) -> Self {
        let question = ChatMessage { speaker: Speaker::You, text: card.question.clone(), state: AnswerState::Ended(AnswerEnd::Complete), request_id: 0 };
        let answer = ChatMessage { speaker: Speaker::Claude, text: card.text.clone(), state: card.state.clone(), request_id: card.request_id };
        Self { messages: vec![question, answer], draft: String::new(), focus_draft: true }
    }

    pub fn reply_arriving(&self) -> bool {
        self.messages.last().is_some_and(|m| m.speaker == Speaker::Claude && !matches!(m.state, AnswerState::Ended(_)))
    }

    fn message_from_request(&mut self, id: u64) -> Option<&mut ChatMessage> {
        self.messages.iter_mut().find(|m| m.speaker == Speaker::Claude && m.request_id == id)
    }

    /// The conversation to send: every exchange Claude answered, and your last message.
    /// An exchange whose reply failed or was declined is left out, so yours and
    /// Claude's messages alternate.
    fn conversation(&self) -> Vec<Turn> {
        let mut turns = Vec::new();
        let mut unanswered: Option<&ChatMessage> = None;
        for message in &self.messages {
            match message.speaker {
                Speaker::You => unanswered = Some(message),
                Speaker::Claude => {
                    let answered = matches!(message.state, AnswerState::Ended(AnswerEnd::Complete | AnswerEnd::CutOff))
                        && !message.text.trim().is_empty();
                    if let (Some(yours), true) = (unanswered.take(), answered) {
                        turns.push(Turn { speaker: Speaker::You, text: yours.text.clone() });
                        turns.push(Turn { speaker: Speaker::Claude, text: message.text.trim().to_string() });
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

/// State of the file search for the query on screen.
pub enum FileSearchStatus {
    Off,
    Searching,
    Done,
    Unavailable(String),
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
    /// Which search found the files on screen.
    files_from: Option<FileSource>,
    /// Why the last file search did not use Everything though it is turned on.
    pub everything_problem: Option<String>,
    /// Hits for the newest query Everything has answered.
    file_hits: Vec<FileHit>,
    pub file_status: FileSearchStatus,
    query_id: u64,

    pub icons: IconCache,

    pub query: String,
    /// The query `results` were computed for.
    results_query: String,
    pub results: Vec<ResultItem>,
    /// Highlighted result, or highlighted pinned tile when the query is empty.
    pub selected: usize,
    /// Which shape holds the highlight, and gets the accent outline.
    pub active_shape: ActiveShape,
    pub view: View,
    pub settings_page: settings_view::Page,

    visible: bool,
    shown_at: Instant,
    /// Set once the window is in front after showing, or `FOCUS_ATTEMPT_WINDOW` has passed.
    done_asking_for_focus: bool,
    focus_attempts: u32,
    last_focus_attempt: Instant,
    /// Whether this showing has tried taking focus with Alt held (see `window::take_focus`).
    tried_focus_with_alt: bool,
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
    /// until a key is saved. Tab still asks, and shows what is missing.
    no_key_found: bool,
    /// Whether a key is saved in Credential Manager; read on showing and after changes.
    pub api_key_saved: bool,
    /// Why the last attempt to save a key failed.
    pub api_key_error: Option<String>,
    /// What is typed in the Pinned settings page's search box.
    pub pin_search: String,
    /// The `pin_search` that `pin_search_results` are for.
    pin_search_done_for: String,
    /// The highlighted row of the Pinned page's search.
    pub pin_search_selected: usize,
    /// The pin being dragged on the Pinned settings page.
    pub dragged_pin: Option<settings_view::DraggedPin>,
    pub pin_search_results: Vec<ResultItem>,
    pin_file_hits: Vec<FileHit>,
    /// The Everything search for `pin_search`, and whether its answer is still to come.
    pin_file_search_id: u64,
    pin_file_search_pending: bool,
    /// The last id given to an Everything search, by either search box.
    last_search_id: u64,
    /// The next shortcut pressed becomes the launch shortcut (`hotkey::start_recording`).
    pub recording_shortcut: bool,
    /// Why the last shortcut recorded was not used.
    pub recorded_shortcut_problem: Option<&'static str>,
    /// Pixels to move the window right at the start of the next frame: left by half the
    /// width it gained, so it stays centred where it was.
    window_shift_right: Option<i32>,
    /// How far the settings page is scrolled, as of the last frame that drew it.
    settings_scroll: f32,
    /// The settings page scrolled during this frame (it eases toward a wheel's target).
    settings_scrolling: bool,

    test_mode: Option<TestMode>,
    test_control: Option<TestControl>,
    pending_reply: Option<PendingReply>,
    /// `unsettled_reasons` at the end of the last frame drawn while a command waited.
    waiting_for: Vec<&'static str>,
    frame_number: u64,
}

impl LauncherApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        show_on_start: bool,
        first_query: Option<String>,
        test_mode: Option<TestMode>,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        signal::set_ui_context(ctx.clone());
        let config = Config::load();
        let hwnd = window::hwnd_from(cc);
        let mut glass = None;
        if let Some(hwnd) = hwnd {
            window::make_launcher_window(hwnd, test_mode.is_some());
            window::turn_off_dwm_frame(hwnd);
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
            files_from: None,
            everything_problem: None,
            answers: Answers::spawn(test_mode.is_some(), wake.clone()),
            answer: None,
            chat: None,
            chat_messages_when_opened: 0,
            drawn_view: View::Search,
            answered: HashMap::new(),
            query_changed_at: Instant::now(),
            no_key_found: false,
            api_key_saved: api_key::read().is_some(),
            api_key_error: None,
            recording_shortcut: false,
            pin_search: String::new(),
            pin_search_done_for: String::new(),
            pin_search_selected: 0,
            dragged_pin: None,
            pin_search_results: Vec::new(),
            pin_file_hits: Vec::new(),
            pin_file_search_id: 0,
            pin_file_search_pending: false,
            last_search_id: 0,
            recorded_shortcut_problem: None,
            window_shift_right: None,
            settings_scroll: 0.0,
            settings_scrolling: false,
            file_hits: Vec::new(),
            file_status: FileSearchStatus::Off,
            query_id: 0,
            icons: IconCache::spawn(wake),
            query: String::new(),
            results_query: String::new(),
            results: Vec::new(),
            selected: 0,
            active_shape: ActiveShape::SearchBox,
            view: View::Search,
            settings_page: settings_view::Page::General,
            visible: false,
            shown_at: Instant::now(),
            done_asking_for_focus: true,
            focus_attempts: 0,
            last_focus_attempt: Instant::now(),
            tried_focus_with_alt: false,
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
        event_log::write(format_args!(
            "shown by {trigger}; {} was in front",
            event_log::describe_window(window::foreground_window())
        ));
        self.query = self.first_query.take().unwrap_or_default();
        self.results_query = String::from("\u{0}"); // forces a recompute
        self.pin_search.clear();
        self.dragged_pin = None;
        self.selected = 0;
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
            // What the shapes can cover: the room above the search box only when the card
            // goes there.
            let room = search_view::ANSWER_SPACE;
            let tallest = search_view::tallest_height(self.config.search.rows_shown);
            let (from_top, height) = if self.answers_above_search() { (0.0, room + tallest) } else { (room, tallest + self.answer_room()) };
            let pixels = |points: f32| (points * ctx.pixels_per_point()).ceil() as i32;
            self.brightness_behind = window::brightness_behind(hwnd, pixels(from_top), pixels(height));
        }
        self.refresh_palette(ctx);
        // Shown without activating, and focus is then taken by `take_focus_after_showing`
        // in this same frame. egui's Visible command shows the window with an activating
        // show, which Windows refuses from a background process; while it was refused,
        // the window showed a title bar. egui's Focus command is not used either: winit
        // presses Alt for it, which reaches whichever window is in front.
        match self.hwnd {
            Some(hwnd) => window::set_visible_without_activating(hwnd, true),
            None => ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true)),
        }
        self.visible = true;
        self.shown_at = Instant::now();
        self.done_asking_for_focus = self.test_mode.is_some();
        self.focus_attempts = 0;
        self.tried_focus_with_alt = false;
        window::report_frame_messages_again();
        // A request left from before this showing is stale.
        let _ = signal::take_hide_request();
        if self.test_mode.is_none() && self.config.behaviour.hide_when_focus_lost {
            dismiss::start_watching();
        }
        self.focus_query_next_frame = true;
        self.pointer_at_show = None;
        self.pointer_moved_since_shown = false;
        self.api_key_saved = api_key::read().is_some();
    }

    fn hide(&mut self, ctx: &egui::Context, reason: &str) {
        event_log::write(format_args!("hidden: {reason}"));
        dismiss::stop_watching();
        self.stop_recording_shortcut();
        self.recorded_shortcut_problem = None;
        self.answers.stop();
        self.answer = None;
        if let Some(message) = self.chat.as_mut().and_then(|c| c.messages.last_mut()).filter(|m| !matches!(m.state, AnswerState::Ended(_))) {
            message.state = AnswerState::Ended(if message.text.trim().is_empty() {
                AnswerEnd::Failed("Stopped when the launcher closed.".into())
            } else {
                AnswerEnd::CutOff
            });
        }
        match self.hwnd {
            Some(hwnd) => window::set_visible_without_activating(hwnd, false),
            None => ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false)),
        }
        self.visible = false;
        // Otherwise the last shapes would show for a frame before the next ones are set.
        if let Some(glass) = &mut self.glass {
            glass.clear();
        }
        if let Some(hwnd) = self.hwnd {
            window::clip_to_shapes(hwnd, &[]);
        }
        if let Some(glass) = &self.glass {
            window::clip_to_shapes(glass.window(), &[]);
        }
        self.window_clip.clear();
    }

    fn refresh_palette(&mut self, ctx: &egui::Context) {
        let palette = theme::Palette::new(&self.config.appearance, self.windows_colours, self.glass.is_some(), self.brightness_behind);
        if palette != self.palette {
            self.palette = palette;
            theme::apply_style(ctx, &palette);
        }
    }

    /// A shape with glass behind it: its tint, and `outline` inside its edge. egui does
    /// not draw a shape's fill under an inside outline, so the tint is a separate shape
    /// that reaches the edge. With glass, the glass window draws the tint, under the same
    /// edge as the blur.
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
            let glass_shapes: Vec<GlassShape> = if wants_glass {
                shapes
                    .iter()
                    .map(|s| GlassShape { x: s.x, y: s.y, width: s.width, height: s.height, corner_radius: s.corner_radius })
                    .collect()
            } else {
                Vec::new()
            };
            let [r, g, b, a] = self.palette.tint.to_srgba_unmultiplied();
            glass.set_shapes(&glass_shapes, Tint { r, g, b, a });
        }

        let menu_radius = ctx.global_style().visuals.menu_corner_radius.nw as f32;
        // A new region takes effect a frame after what egui drew with it, so while shapes
        // move the window is clipped only to its rectangle (nothing is drawn around the
        // shapes), and to the shapes again once nothing moves.
        let clip = if motion::moving(ctx) {
            let whole = ctx.input(|i| i.content_rect());
            vec![to_pixels(whole, 0.0)]
        } else {
            self.window_clip_for(ctx, shapes, menu_radius, to_pixels)
        };
        if clip != self.window_clip {
            if let Some(hwnd) = self.hwnd {
                window::clip_to_shapes(hwnd, &clip);
            }
            // So that clicks around the shapes reach the windows behind, not the glass.
            if let Some(glass) = &self.glass {
                window::clip_to_shapes(glass.window(), &clip);
            }
            self.window_clip = clip;
        }
    }

    /// The shapes, and any open menus and tooltips.
    fn window_clip_for(
        &self,
        ctx: &egui::Context,
        shapes: Vec<window::RoundedRect>,
        menu_radius: f32,
        to_pixels: impl Fn(egui::Rect, f32) -> window::RoundedRect,
    ) -> Vec<window::RoundedRect> {
        let mut clip = shapes;
        ctx.memory(|memory| {
            for layer in memory.areas().visible_layer_ids() {
                if matches!(layer.order, egui::Order::Foreground | egui::Order::Tooltip) {
                    if let Some(rect) = memory.area_rect(layer.id) {
                        clip.push(to_pixels(rect, menu_radius));
                    }
                }
            }
        });
        clip
    }

    fn receive_background_work(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.apps_incoming {
            if let Ok(apps) = rx.try_recv() {
                self.apps = apps;
                self.apps_loaded_at = Some(Instant::now());
                self.apps_incoming = None;
                self.results_query = String::from("\u{0}");
                self.pin_search_done_for = String::from("\u{0}");
            }
        }
        let mut file_results_changed = false;
        let mut pin_file_results_changed = false;
        for outcome in self.file_search.outcomes.try_iter() {
            if let SearchOutcome::Hits { everything_problem, .. } = &outcome {
                self.everything_problem = everything_problem.clone();
            }
            match outcome {
                SearchOutcome::Hits { query_id, hits, .. } if query_id == self.pin_file_search_id => {
                    self.pin_file_hits = hits;
                    self.pin_file_search_pending = false;
                    pin_file_results_changed = true;
                }
                SearchOutcome::Unavailable { query_id, .. } if query_id == self.pin_file_search_id => {
                    self.pin_file_hits.clear();
                    self.pin_file_search_pending = false;
                    pin_file_results_changed = true;
                }
                SearchOutcome::Hits { query_id, hits, source, .. } if query_id == self.query_id => {
                    self.file_hits = hits;
                    self.files_from = Some(source);
                    self.file_status = FileSearchStatus::Done;
                    file_results_changed = true;
                }
                SearchOutcome::Unavailable { query_id, reason } if query_id == self.query_id => {
                    self.file_hits.clear();
                    self.files_from = None;
                    self.file_status = FileSearchStatus::Unavailable(reason);
                    file_results_changed = true;
                }
                _ => {} // answer to an older query
            }
        }
        if file_results_changed {
            self.rebuild_results();
        }
        if pin_file_results_changed {
            self.rebuild_pin_search_results();
        }
        self.icons.receive(ctx);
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
            && answers::looks_like_question(&self.query)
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
        let question = self.query.trim().to_string();
        if question.is_empty() || !self.config.answers.enabled {
            return;
        }
        let request_id = self.answers.ask(&question);
        self.answer = Some(AnswerCard { question, request_id, text: String::new(), state: AnswerState::Waiting, copied_at: None });
    }

    /// Re-ranks apps for the current query and asks Everything for files.
    fn on_query_changed(&mut self) {
        self.results_query = self.query.clone();
        self.selected = 0;
        self.active_shape = ActiveShape::SearchBox;
        self.query_changed_at = Instant::now();
        let question = self.query.trim().to_string();
        if let Some(card) = &self.answer {
            if card.question != question {
                if !matches!(card.state, AnswerState::Ended(_)) {
                    self.answers.stop();
                }
                self.answer = self.answered.get(&question).cloned();
            }
        } else {
            self.answer = self.answered.get(&question).cloned();
        }
        let request = self.file_search_request(self.query.trim());
        self.query_id = self.new_search_id();
        match request {
            Some(request) => {
                self.file_search.search(SearchRequest { query_id: self.query_id, ..request });
                self.file_status = FileSearchStatus::Searching;
            }
            None => {
                self.file_hits.clear();
                self.files_from = None;
                self.file_status = FileSearchStatus::Off;
            }
        }
        // Until Everything answers, the previous file hits stay, re-scored against the
        // new query, so the list does not flicker on every keystroke.
        self.rebuild_results();
    }

    fn new_search_id(&mut self) -> u64 {
        self.last_search_id += 1;
        self.last_search_id
    }

    /// The file search for `query`, without its id; None when it is too short for one.
    fn file_search_request(&self, query: &str) -> Option<SearchRequest> {
        let search = &self.config.search;
        (query.chars().count() >= MIN_FILE_QUERY_CHARS).then(|| SearchRequest {
            query_id: 0,
            text: query.to_string(),
            excluded_paths: search.excluded_paths.clone(),
            everything_instance: search.everything_enabled.then(|| search.everything_instance.clone()),
        })
    }

    /// Runs the Pinned settings page's search when its text has changed.
    fn update_pin_search(&mut self) {
        if self.pin_search == self.pin_search_done_for {
            return;
        }
        self.pin_search_selected = 0;
        self.pin_search_done_for = self.pin_search.clone();
        let query = self.pin_search.trim().to_string();
        let request = self.file_search_request(&query);
        self.pin_file_search_id = self.new_search_id();
        self.pin_file_search_pending = request.is_some();
        match request {
            Some(request) => self.file_search.search(SearchRequest { query_id: self.pin_file_search_id, ..request }),
            None => self.pin_file_hits.clear(),
        }
        self.rebuild_pin_search_results();
    }

    fn rebuild_pin_search_results(&mut self) {
        let query = self.pin_search.trim().to_string();
        self.pin_search_results = self.search_results(&query, &self.pin_file_hits);
        self.pin_search_selected = self.pin_search_selected.min(self.pin_search_results.len().saturating_sub(1));
    }

    fn rebuild_results(&mut self) {
        let query = self.query.trim().to_string();
        self.results = self.search_results(&query, &self.file_hits);
        self.selected = self.selected.min(self.results.len().saturating_sub(1));
    }

    /// What the search shows for `query`: matching pins first, then the rest, ranked.
    fn search_results(&self, query: &str, file_hits: &[FileHit]) -> Vec<ResultItem> {
        let mut results = self.ranked_results(query, file_hits);
        if query.is_empty() {
            return results;
        }
        let pins_first = self.pins_containing(query, &results);
        results.retain(|r| !pins_first.iter().any(|pin| pin.target == r.target));
        results.splice(0..0, pins_first);
        results
    }

    /// Apps and files matching `query`, best first; past the first few files of one name,
    /// its copies come last.
    fn ranked_results(&self, query: &str, file_hits: &[FileHit]) -> Vec<ResultItem> {
        let mut results = Vec::new();
        if query.is_empty() {
            return results;
        }
        let uses_search_syntax = query.contains([':', '"', '|', '<', '>', '!', '*', '?', '\\']);

        for app in &self.apps {
            if let Some(score) = ranking::name_match_score(&app.name, query) {
                results.push(ResultItem {
                    title: app.name.clone(),
                    subtitle: app.location.clone().unwrap_or_default(),
                    kind: ResultKind::App,
                    score: score + ranking::history_bonus(self.history.get(&app.target)),
                    target: app.target.clone(),
                });
            }
        }
        let app_paths: std::collections::HashSet<String> = results
            .iter()
            .filter_map(|r| r.target.file_path().map(|p| p.to_lowercase()))
            .collect();
        // Steam's Start menu shortcuts are "<game name>.url" files.
        let steam_shortcut_names: std::collections::HashSet<String> = results
            .iter()
            .filter(|r| matches!(r.target, LaunchTarget::SteamGame { .. }))
            .map(|r| format!("{}.url", r.title.to_lowercase()))
            .collect();

        for hit in file_hits {
            if app_paths.contains(&hit.full_path.to_lowercase()) || steam_shortcut_names.contains(&hit.name.to_lowercase()) {
                continue;
            }
            let score = if query.contains('\\') {
                ranking::typed_path_score(&hit.full_path, query)
            } else {
                ranking::file_name_score(&hit.name, query)
                    .or_else(|| ranking::contains_every_word(&hit.full_path, query).then_some(ranking::PATH_MATCH_SCORE))
            };
            // Other search syntax matches in ways the scorers cannot see.
            let name_score = match score {
                Some(s) => s,
                None if uses_search_syntax => 400,
                None => continue,
            };
            let kind = if hit.is_folder { ResultKind::Folder } else { ResultKind::File };
            let target = LaunchTarget::Path { path: hit.full_path.clone() };
            let folder = hit.full_path.rsplit_once('\\').map_or("", |(dir, _)| dir).to_string();
            results.push(ResultItem {
                title: hit.name.clone(),
                subtitle: folder,
                kind,
                score: name_score
                    + ranking::kind_adjustment(kind)
                    + ranking::everything_opened_bonus(hit.opened_count)
                    + ranking::history_bonus(self.history.get(&target)),
                target,
            });
        }
        results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.len().cmp(&b.title.len())));
        // Copies of one file name in many folders would fill the top of the list: the best
        // few stay in place, and the rest go after everything else.
        let mut copies_seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let (mut in_place, later_copies): (Vec<ResultItem>, Vec<ResultItem>) = results.into_iter().partition(|r| {
            if r.kind == ResultKind::App {
                return true;
            }
            let seen = copies_seen.entry(r.title.to_lowercase()).or_default();
            *seen += 1;
            *seen <= MAX_FILES_WITH_SAME_NAME
        });
        in_place.extend(later_copies);
        in_place
    }

    /// Pins whose name contains every word of the query, as results to show above all
    /// others: the best name match first, then in pin order. A pinned file is listed even
    /// when Everything did not return it (it is not asked for one-letter queries).
    fn pins_containing(&self, query: &str, ranked: &[ResultItem]) -> Vec<ResultItem> {
        let mut found: Vec<(i32, ResultItem)> = self
            .config
            .pinned
            .iter()
            .filter(|pin| ranking::contains_every_word(&pin.name, query))
            .map(|pin| (ranking::name_match_score(&pin.name, query).unwrap_or(0), self.pin_as_result(pin, ranked)))
            .collect();
        // Stable, so equal scores keep the pins' order.
        found.sort_by(|a, b| b.0.cmp(&a.0));
        found.into_iter().map(|(_, item)| item).collect()
    }

    /// The pin as the search would show it: the same row when the search found it (it is
    /// among `found`).
    fn pin_as_result(&self, pin: &crate::config::PinnedItem, found: &[ResultItem]) -> ResultItem {
        if let Some(found) = found.iter().find(|r| r.target == pin.target) {
            return found.clone();
        }
        let (kind, subtitle) = match &pin.target {
            LaunchTarget::Path { path } => {
                let kind = if std::path::Path::new(path).is_dir() { ResultKind::Folder } else { ResultKind::File };
                (kind, path.rsplit_once('\\').map_or("", |(folder, _)| folder).to_string())
            }
            _ => {
                let location = self.apps.iter().find(|app| app.target == pin.target).and_then(|app| app.location.clone());
                (ResultKind::App, location.unwrap_or_default())
            }
        };
        ResultItem { title: pin.name.clone(), subtitle, kind, target: pin.target.clone(), score: 0 }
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
                let pins = &mut self.config.pinned;
                if from < pins.len() && to < pins.len() {
                    let item = pins.remove(from);
                    pins.insert(to, item);
                    self.selected = to;
                    self.config.save();
                }
            }
            Action::OpenSettings => self.view = View::Settings,
            Action::CloseSettings | Action::CloseChat => {
                self.stop_recording_shortcut();
                self.view = View::Search;
                self.focus_query_next_frame = true;
            }
            Action::OpenChat => {
                let Some(card) = &self.answer else { return };
                let resumes = self.chat.as_ref().is_some_and(|c| c.messages.first().is_some_and(|m| m.text == card.question));
                if resumes {
                    if let Some(chat) = &mut self.chat {
                        chat.focus_draft = true;
                    }
                } else {
                    self.chat = Some(Chat::from_card(card));
                }
                self.chat_messages_when_opened = self.chat.as_ref().map_or(0, |c| c.messages.len());
                self.view = View::Chat;
            }
            Action::SendChat => {
                let Some(chat) = &mut self.chat else { return };
                let text = chat.draft.trim().to_string();
                if text.is_empty() || chat.reply_arriving() {
                    return;
                }
                chat.draft.clear();
                chat.focus_draft = true;
                chat.messages.push(ChatMessage { speaker: Speaker::You, text, state: AnswerState::Ended(AnswerEnd::Complete), request_id: 0 });
                let request_id = self.answers.reply_in_chat(chat.conversation());
                chat.messages.push(ChatMessage { speaker: Speaker::Claude, text: String::new(), state: AnswerState::Waiting, request_id });
            }
            Action::CopyText(text) => ctx.copy_text(text),
            Action::Hide => self.hide(ctx, "Escape"),
            Action::Ask => {
                // A failed answer is asked again; one that arrived or is arriving is kept.
                let question = self.query.trim();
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
            Action::SaveApiKey(key) => match api_key::save(key.trim()) {
                Ok(()) => {
                    self.api_key_saved = api_key::read().is_some();
                    self.api_key_error = None;
                    self.no_key_found = false;
                    self.answers.key_changed();
                }
                Err(reason) => self.api_key_error = Some(reason),
            },
            Action::RevealSettingsFile => {
                let path = crate::config::data_dir().join("config.toml").display().to_string();
                if shell::reveal_in_explorer(&LaunchTarget::Path { path }) {
                    self.hide(ctx, "showed the settings file");
                }
            }
            Action::RemoveApiKey => {
                api_key::remove();
                self.api_key_saved = api_key::read().is_some();
                self.answers.key_changed();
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
            self.results_query = String::from("\u{0}");
            self.pin_search_done_for = String::from("\u{0}");
        }
        if config.search.steam_enabled != previous.search.steam_enabled {
            self.reload_apps(ctx);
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
    /// `FOCUS_ATTEMPT_WINDOW` has passed, and logs how that went. Hiding when focus is
    /// lost is `dismiss`'s job.
    fn take_focus_after_showing(&mut self, ctx: &egui::Context) {
        let Some(hwnd) = self.hwnd else { return };
        if self.done_asking_for_focus {
            return;
        }
        if !window::is_visible(hwnd) {
            ctx.request_repaint();
            return;
        }
        let since_last = self.last_focus_attempt.elapsed();
        if self.focus_attempts > 0 && since_last < FOCUS_RETRY_INTERVAL {
            ctx.request_repaint_after(FOCUS_RETRY_INTERVAL - since_last);
            return;
        }
        self.focus_attempts += 1;
        self.last_focus_attempt = Instant::now();
        let result = window::take_focus(hwnd, !self.tried_focus_with_alt);
        if matches!(result, window::FocusResult::TookWithAltHeld | window::FocusResult::Refused) {
            self.tried_focus_with_alt = true;
        }
        let elapsed_ms = self.shown_at.elapsed().as_millis();
        if result != window::FocusResult::Refused {
            self.done_asking_for_focus = true;
            let focus_was_missing = window::take_keyboard_focus(hwnd);
            if result != window::FocusResult::AlreadyInFront || self.focus_attempts > 1 || focus_was_missing {
                event_log::write(format_args!(
                    "window {} on attempt {}, {elapsed_ms} ms after showing{}",
                    result.label(),
                    self.focus_attempts,
                    if focus_was_missing { ", without keyboard focus until given it" } else { "" }
                ));
            }
        } else if self.shown_at.elapsed() >= FOCUS_ATTEMPT_WINDOW {
            self.done_asking_for_focus = true;
            event_log::write(format_args!(
                "no focus after {} attempts in {elapsed_ms} ms; {} is in front",
                self.focus_attempts,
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
        let program = |raw: isize| event_log::describe_window(HWND(raw as *mut _));
        let why = match reason {
            HideReason::ClickedOutside { on } => format!("clicked outside, on {}", program(on)),
            HideReason::OtherWindowInFront { window } => format!("{} came to the front", program(window)),
        };
        self.hide(ctx, &why);
    }
}

/// Test mode: applying control commands and answering them once settled.
impl LauncherApp {
    /// Applies waiting control commands; input commands become this frame's input.
    fn apply_test_commands(&mut self, ctx: &egui::Context, input: &mut Vec<egui::Event>) {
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
                        self.hide(ctx, "test command");
                    }
                }
                Command::Query(text) => {
                    self.query = text;
                    self.view = View::Search;
                }
                Command::Input(mut events) => {
                    // A real click's release arrives in a later frame than its press, and a
                    // slider moves only on a press it sees held.
                    let release = events.iter().position(|e| matches!(e, egui::Event::PointerButton { pressed: false, .. }));
                    if let Some(release) = release {
                        self.test_input_next_frame = events.split_off(release);
                        ctx.request_repaint();
                    }
                    input.extend(events);
                }
                Command::ClickTarget { x, y } => {
                    let (left, top, _, _) = self.hwnd.map(window::screen_rect).unwrap_or_default();
                    let point = windows::Win32::Foundation::POINT { x: left + x, y: top + y };
                    let lands = match dismiss::window_outside_launcher_at(point) {
                        Some(under) => format!("outside, on {}", event_log::program_of(under)),
                        None => "on the launcher".to_string(),
                    };
                    if let Some(control) = &self.test_control {
                        let _ = control.replies.send(format!("ok click at {x},{y} lands {lands}"));
                    }
                    continue;
                }
                Command::EndShortcutRecording(outcome) => hotkey::deliver_recording_outcome(outcome),
                Command::State => {
                    let reply = format!("ok {}", self.describe_state(ctx));
                    if let Some(control) = &self.test_control {
                        let _ = control.replies.send(reply);
                    }
                    continue;
                }
            }
            self.pending_reply = Some(PendingReply { settled_in_frame: None });
            ctx.request_repaint();
        }
    }

    pub fn note_settings_scroll(&mut self, offset: f32) {
        self.settings_scrolling = offset != self.settings_scroll;
        self.settings_scroll = offset;
    }

    /// What the launcher is still waiting for before a test command is answered; empty
    /// once settled.
    fn unsettled_reasons(&self, ctx: &egui::Context) -> Vec<&'static str> {
        let window_matches = self.hwnd.is_none_or(|hwnd| {
            let visible = window::is_visible(hwnd);
            let (_, _, width, height) = window::screen_rect(hwnd);
            let points = |pixels: i32| pixels as f32 / ctx.pixels_per_point();
            visible == self.visible
                && (!visible || ((points(height) - self.last_height).abs() < 1.5 && (points(width) - self.last_width).abs() < 1.5))
        });
        [
            (self.query != self.results_query, "search to run"),
            (self.settings_scrolling, "settings to stop scrolling"),
            (self.apps_incoming.is_some() || self.apps_loaded_at.is_none(), "app list"),
            (matches!(self.file_status, FileSearchStatus::Searching), "file search"),
            (self.icons.loading(), "icons"),
            (self.answer.as_ref().is_some_and(|a| !matches!(a.state, AnswerState::Ended(_))), "answer"),
            (self.chat.as_ref().is_some_and(|c| c.reply_arriving()), "chat reply"),
            (self.question_waiting_for_pause(), "pause before asking"),
            (self.pin_search != self.pin_search_done_for, "pin search to run"),
            (self.pin_file_search_pending, "pin file search"),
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
    fn note_whether_settled(&mut self, ctx: &egui::Context) {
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
    /// have ended settled. One is not enough: an action can switch the view at the end
    /// of a frame that was settled on the view it drew, and the next frame resizes the
    /// window for the new one.
    fn send_settled_reply(&mut self, ctx: &egui::Context) {
        let ready = self.pending_reply.as_ref().and_then(|p| p.settled_in_frame).is_some_and(|f| f + 1 < self.frame_number);
        if ready {
            self.pending_reply = None;
            let reply = format!("ok {}", self.describe_state(ctx));
            if let Some(control) = &self.test_control {
                let _ = control.replies.send(reply);
            }
        }
    }

    fn describe_state(&self, ctx: &egui::Context) -> String {
        let scale = ctx.pixels_per_point();
        let (x, y, width, height) = self.hwnd.map(window::screen_rect).unwrap_or_default();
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
        let file_search = match &self.file_status {
            FileSearchStatus::Off => "off".to_string(),
            FileSearchStatus::Searching => "searching".to_string(),
            FileSearchStatus::Done => "done".to_string(),
            FileSearchStatus::Unavailable(reason) => format!("unavailable({reason})"),
        };
        let files_from = match self.files_from {
            Some(FileSource::Everything) => "everything",
            Some(FileSource::WindowsSearch) => "windows-search",
            None => "none",
        };
        // The first rows, each as "name | line under it".
        let rows_of = |items: &[ResultItem]| -> Vec<String> {
            items.iter().take(12).map(|r| format!("{} | {}", r.title, r.subtitle)).collect()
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
                let from = if last.speaker == Speaker::You { "you" } else { "claude" };
                format!("messages={count} last_from={from} last_state={} last_text={:?}", state_name(&last.state), last.text)
            }
        };
        format!(
            "visible={} view={view} query={:?} results={} pinned={} selected={} active_shape={} file_search={file_search} \
             files_from={files_from} everything_problem={:?} result_rows={:?} answer={answer} chat={chat} \
             waiting_for={:?} launch_with={} recording_shortcut={} shortcut_problem={:?} pin_search={:?} pin_search_results={} \
             pin_search_rows={:?} pin_search_selected={} pinned_names={:?} dragged_pin={dragged_pin} \
             theme={} brightness_behind={behind} tint_opacity={:.2} \
             window={x},{y},{width}x{height} shapes_in_window_pixels=[{}] scale={scale}",
            if self.visible { "yes" } else { "no" },
            self.query,
            self.results.len(),
            self.config.pinned.len(),
            if self.active_shape == ActiveShape::AnswerCard { "answer-card".to_string() } else { self.selected.to_string() },
            self.active_shape.name(),
            self.everything_problem.as_deref().unwrap_or("none"),
            rows_of(&self.results),
            self.waiting_for,
            self.config.hotkeys.launch_with,
            if self.recording_shortcut { "yes" } else { "no" },
            self.recorded_shortcut_problem.unwrap_or("none"),
            self.pin_search,
            self.pin_search_results.len(),
            rows_of(&self.pin_search_results),
            self.pin_search_selected,
            self.config.pinned.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            if self.palette.dark { "dark" } else { "light" },
            f32::from(self.palette.tint.a()) / 255.0,
            shapes.join(" "),
        )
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
        self.frame_number += 1;
        self.send_settled_reply(ctx);
        if let Some(source) = signal::take_toggle_request() {
            if self.visible { self.hide(ctx, source.label()) } else { self.show(ctx, source.label()) }
        }
        self.hide_when_dismissed(ctx);
        if let Some(messages) = window::take_frame_messages() {
            event_log::write(format_args!("window got: {messages}"));
        }
        if window::take_key_without_focus() {
            event_log::write(format_args!(
                "a key arrived while the window was in front without keyboard focus; passed on as a plain key, focus given"
            ));
        }
        self.receive_background_work(ctx);
        self.receive_recorded_shortcut(ctx);
        if self.query != self.results_query {
            self.on_query_changed();
        }
        self.update_pin_search();
        self.ask_once_typing_pauses(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.draw(ui, &ctx);
        if self.pending_reply.is_some() {
            self.note_whether_settled(&ctx);
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        window::transparent_clear_color()
    }
}

impl LauncherApp {
    fn draw(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let ctx = ctx.clone();
        motion::start_frame(&ctx);
        if !self.visible {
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
