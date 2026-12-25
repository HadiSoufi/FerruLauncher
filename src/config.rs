//! Settings and launch history, stored as files in %APPDATA%\FerruLauncher.

use crate::{
    answers,
    shortcut::{Modifier, Shortcut},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fs, path::PathBuf};

/// What launching an item opens.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LaunchTarget {
    /// An entry of the Shell's Applications folder, by its parsing name: an AUMID for
    /// Store apps, or a path (possibly known-folder relative) for desktop apps.
    App { parsing_name: String },
    /// A file or folder on disk.
    Path { path: String },
    /// A game in the user's Steam library, by its Steam app id.
    SteamGame { app_id: u32 },
}

impl LaunchTarget {
    /// The string handed to ShellExecute and to the Shell's item parser.
    pub fn shell_path(&self) -> String {
        match self {
            LaunchTarget::App { parsing_name } => format!("shell:AppsFolder\\{parsing_name}"),
            LaunchTarget::Path { path } => path.clone(),
            LaunchTarget::SteamGame { app_id } => format!("steam://rungameid/{app_id}"),
        }
    }

    /// The key launch history and pins are recorded under.
    pub fn history_key(&self) -> String {
        match self {
            LaunchTarget::App { parsing_name } => format!("app:{parsing_name}"),
            LaunchTarget::Path { path } => format!("path:{}", path.to_lowercase()),
            LaunchTarget::SteamGame { app_id } => format!("steam:{app_id}"),
        }
    }

    /// The file this target lives at on disk, if it has one.
    pub fn file_path(&self) -> Option<String> {
        match self {
            LaunchTarget::Path { path } => Some(path.clone()),
            // Desktop apps outside known folders are listed by absolute path.
            LaunchTarget::App { parsing_name } if parsing_name.contains(":\\") => {
                Some(parsing_name.clone())
            }
            LaunchTarget::App { .. } | LaunchTarget::SteamGame { .. } => None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PinnedItem {
    pub name: String,
    pub target: LaunchTarget,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Backdrop {
    /// What is behind the launcher, blurred, under the tint.
    #[serde(alias = "acrylic", alias = "mica")]
    Glass,
    /// Plain tint colour only.
    Solid,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Appearance {
    pub backdrop: Backdrop,
    /// Takes light or dark mode and the accent colour from Windows; `tint` and
    /// `accent` are then unused.
    pub match_windows: bool,
    /// Colour laid over the backdrop, RGB.
    pub tint: [u8; 3],
    /// 0 = backdrop only, 1 = tint colour only.
    pub tint_opacity: f32,
    /// Selection highlight and focus colour, RGB.
    pub accent: [u8; 3],
    /// Window width in points.
    pub width: f32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            backdrop: Backdrop::Glass,
            match_windows: true,
            tint: [18, 18, 26],
            tint_opacity: 0.45,
            accent: [122, 162, 255],
            width: 680.0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Hotkeys {
    /// The shortcut that shows and hides the launcher.
    pub launch_with: Shortcut,
    /// While the shortcut is a Win tap, Windows sees a Windows key press only once another
    /// key joins it, so Start never opens from the key.
    pub keep_start_closed: bool,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self { launch_with: Shortcut::Tap(Modifier::Win), keep_start_closed: true }
    }
}

/// What search results are sorted by.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    /// Best match first.
    #[default]
    Relevance,
    /// A to Z.
    Name,
    /// Newest first.
    DateModified,
    /// Folders, then files by extension, the best match first in each group.
    Type,
    /// Largest first.
    Size,
}

impl SortOrder {
    pub const ALL: [SortOrder; 5] =
        [SortOrder::Relevance, SortOrder::Name, SortOrder::DateModified, SortOrder::Type, SortOrder::Size];

    pub fn label(self) -> &'static str {
        match self {
            SortOrder::Relevance => "Relevance",
            SortOrder::Name => "Name",
            SortOrder::DateModified => "Date modified",
            SortOrder::Type => "Type",
            SortOrder::Size => "Size",
        }
    }

    /// Whether, of more files than are read, the best matches are read rather than the first
    /// by this order. Sorted by type, the first could all be folders.
    pub fn reads_best_matches(self) -> bool {
        matches!(self, SortOrder::Relevance | SortOrder::Type)
    }

    /// The one after it in `ALL`, and the first after the last.
    pub fn next(self) -> SortOrder {
        let index = Self::ALL.iter().position(|order| *order == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Search {
    /// Files come from Everything when on (and running), and from Windows Search otherwise.
    pub everything_enabled: bool,
    /// Everything instance to connect to; empty for the unnamed instance.
    pub everything_instance: String,
    /// Installed Steam games are listed with the apps.
    pub steam_enabled: bool,
    /// Results shown at once; the list scrolls to the rest.
    #[serde(alias = "max_results")]
    pub rows_shown: usize,
    /// The sort order each showing of the launcher starts with.
    pub sort_by: SortOrder,
    /// Paths whose contents never appear in file results.
    pub excluded_paths: Vec<String>,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            everything_enabled: true,
            everything_instance: String::new(),
            steam_enabled: true,
            rows_shown: 9,
            sort_by: SortOrder::Relevance,
            excluded_paths: vec![
                "C:\\Windows\\Prefetch\\".into(),
                "C:\\Windows\\WinSxS\\".into(),
                "C:\\$Recycle.Bin\\".into(),
                // Store app files; the apps themselves come from the Applications folder.
                "C:\\Program Files\\WindowsApps\\".into(),
                "\\AppData\\Local\\Temp\\".into(),
                "\\node_modules\\".into(),
                "\\.git\\".into(),
                "\\site-packages\\".into(),
                "\\__pycache__\\".into(),
            ],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Behaviour {
    pub hide_when_focus_lost: bool,
    pub start_with_windows: bool,
    /// The graphics card draws the launcher instead of the processor.
    pub hardware_acceleration: bool,
}

impl Default for Behaviour {
    fn default() -> Self {
        Self { hide_when_focus_lost: true, start_with_windows: false, hardware_acceleration: false }
    }
}

/// Answers from a language model, in a card near the search box.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Answers {
    pub enabled: bool,
    /// Ask by itself once typing pauses on a query that looks like a question;
    /// `ask_with` asks about any query either way.
    pub ask_automatically: bool,
    /// The key that asks about the typed query, such as "Tab" or "Ctrl+Space".
    pub ask_with: String,
    pub position: AnswerPosition,
    #[serde(flatten)]
    pub source: answers::Source,
}

impl Default for Answers {
    fn default() -> Self {
        Self {
            enabled: true,
            ask_automatically: true,
            ask_with: crate::ui::ask_key::DEFAULT.into(),
            position: AnswerPosition::AboveSearch,
            source: answers::Source::default(),
        }
    }
}

/// Where the answer card is drawn.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnswerPosition {
    /// Its own card above the search box, in room kept for it so the box never moves.
    AboveSearch,
    /// Its own card between the search box and the results panel.
    BetweenSearchAndResults,
    /// At the top of the results panel, above the results.
    InsideResults,
    /// Its own card below the results panel.
    BelowResults,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Config {
    pub hotkeys: Hotkeys,
    pub appearance: Appearance,
    pub search: Search,
    pub behaviour: Behaviour,
    pub answers: Answers,
    pub pinned: Vec<PinnedItem>,
}

static DATA_DIR_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Keeps settings, pins and history in `dir` instead of %APPDATA%\FerruLauncher (test mode).
/// Call before anything is loaded.
pub fn use_data_dir(dir: PathBuf) {
    let _ = DATA_DIR_OVERRIDE.set(dir);
}

pub fn data_dir() -> PathBuf {
    if let Some(dir) = DATA_DIR_OVERRIDE.get() {
        return dir.clone();
    }
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| ".".into());
    base.join("FerruLauncher")
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.toml")
}

fn history_path() -> PathBuf {
    data_dir().join("history.json")
}

impl Config {
    /// Reads config.toml; a missing or unreadable file gives the defaults.
    pub fn load() -> Self {
        fs::read_to_string(config_path())
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let _ = fs::create_dir_all(data_dir());
        if let Ok(text) = toml::to_string_pretty(self) {
            let _ = fs::write(config_path(), text);
        }
    }

    pub fn is_pinned(&self, target: &LaunchTarget) -> bool {
        self.pinned.iter().any(|p| &p.target == target)
    }

    /// Moves the pin at `from` to `to`; false when either is not a pin's place.
    pub fn move_pin(&mut self, from: usize, to: usize) -> bool {
        if from.max(to) >= self.pinned.len() {
            return false;
        }
        let pin = self.pinned.remove(from);
        self.pinned.insert(to, pin);
        true
    }

    /// Pins the item, or unpins it if it is already pinned.
    pub fn toggle_pin(&mut self, name: &str, target: &LaunchTarget) {
        if let Some(index) = self.pinned.iter().position(|p| &p.target == target) {
            self.pinned.remove(index);
        } else {
            self.pinned.push(PinnedItem { name: name.to_string(), target: target.clone() });
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default)]
pub struct LaunchRecord {
    pub launches: u32,
    /// Seconds since the Unix epoch.
    pub last_launched: u64,
}

/// How often and how recently each item was opened from the launcher, keyed by
/// `LaunchTarget::history_key`.
#[derive(Serialize, Deserialize, Default)]
pub struct LaunchHistory {
    pub records: HashMap<String, LaunchRecord>,
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl LaunchHistory {
    pub fn load() -> Self {
        fs::read_to_string(history_path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn record_launch(&mut self, target: &LaunchTarget) {
        let record = self.records.entry(target.history_key()).or_default();
        record.launches += 1;
        record.last_launched = unix_now();
        let _ = fs::create_dir_all(data_dir());
        if let Ok(text) = serde_json::to_string(self) {
            let _ = fs::write(history_path(), text);
        }
    }

    pub fn get(&self, target: &LaunchTarget) -> LaunchRecord {
        self.records.get(&target.history_key()).copied().unwrap_or_default()
    }
}
