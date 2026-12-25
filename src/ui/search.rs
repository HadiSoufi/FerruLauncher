//! A search box's state, and what it shows for its text: matching pins first, then apps,
//! Steam games and files, ranked or in another sort order.

use crate::{
    config::{self, LaunchHistory, LaunchTarget, PinnedItem, SortOrder},
    file_search::{FileHit, FileSearch, FileSource, SearchOutcome},
    ranking::{self, Query, ResultKind},
    shell::InstalledApp,
    step_times, windows_text,
};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

/// Files are searched for once the query is at least this long.
const MIN_FILE_QUERY_CHARS: usize = 2;
/// Files of one name past this many go to the end of the list.
const MAX_FILES_WITH_SAME_NAME: usize = 2;
/// Everything's search syntax, which matches files in ways the scorers cannot see.
const SEARCH_SYNTAX: [char; 9] = [':', '"', '|', '<', '>', '!', '*', '?', '\\'];
/// Score for a file found through that syntax.
const SEARCH_SYNTAX_SCORE: i32 = 400;

#[derive(Clone, Debug)]
pub struct ResultItem {
    pub title: String,
    pub subtitle: String,
    pub kind: ResultKind,
    pub target: LaunchTarget,
    score: i32,
    part: ListPart,
    /// A file's, when known; see `FileHit`.
    pub modified: Option<u64>,
    pub size: Option<u64>,
}

impl ResultItem {
    /// A file's extension, without the dot. As in Windows, one holds no spaces.
    pub fn extension(&self) -> Option<&str> {
        let (_, extension) = self.title.rsplit_once('.').filter(|_| self.kind == ResultKind::File)?;
        (!extension.is_empty() && !extension.contains(' ')).then_some(extension)
    }

    fn type_group(&self) -> TypeGroup {
        match (self.kind, self.extension()) {
            (ResultKind::App, _) if matches!(self.target, LaunchTarget::SteamGame { .. }) => TypeGroup::SteamGame,
            (ResultKind::App, _) => TypeGroup::App,
            (ResultKind::Folder, _) => TypeGroup::Folder,
            (ResultKind::File, Some(extension)) => TypeGroup::FileWithExtension(extension.to_lowercase()),
            (ResultKind::File, None) => TypeGroup::FileWithoutExtension,
        }
    }
}

/// The groups that sorting by type makes, in their order.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum TypeGroup {
    App,
    SteamGame,
    Folder,
    FileWithExtension(String),
    FileWithoutExtension,
}

/// The parts of the list under the pins, from the top. Relevance ranks them together;
/// the other sort orders apply inside each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ListPart {
    /// Apps whose names hold what was typed, or start with its letters as initials.
    Apps,
    /// Files whose names hold what was typed.
    Files,
    /// Items with only its letters, in order, in their names, or its words in their folders'.
    LooseMatches,
}

#[derive(Default)]
pub enum FileSearchStatus {
    #[default]
    Off,
    Searching,
    Done,
    Unavailable(String),
}

/// What results are ranked from, besides the files found.
pub struct Sources<'a> {
    pub apps: &'a [InstalledApp],
    pub history: &'a LaunchHistory,
    pub pins: &'a [PinnedItem],
}

#[derive(Default)]
pub struct Search {
    pub text: String,
    pub sort: SortOrder,
    /// The text `results` are for; None until the next search.
    searched_for: Option<String>,
    pub results: Vec<ResultItem>,
    /// The highlighted result.
    pub selected: usize,
    file_hits: Vec<FileHit>,
    pub files_from: Option<FileSource>,
    pub file_status: FileSearchStatus,
    /// The id of the newest file search, 0 when the text is too short for one.
    file_search_id: u64,
}

impl Search {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// The text changed since the last search, or `search_again` was called.
    pub fn needs_search(&self) -> bool {
        self.searched_for.as_deref() != Some(self.text.as_str())
    }

    pub fn search_again(&mut self) {
        self.searched_for = None;
    }

    pub fn sort_by(&mut self, order: SortOrder) {
        if self.sort != order {
            self.sort = order;
            self.search_again();
        }
    }

    pub fn reset(&mut self, text: String, sort: SortOrder) {
        self.text = text;
        self.sort = sort;
        self.selected = 0;
        self.search_again();
    }

    pub fn waiting_for_files(&self) -> bool {
        matches!(self.file_status, FileSearchStatus::Searching)
    }

    /// Asks for files when the text is long enough, and ranks what is known now. The files
    /// found for the previous text stay until the last new ones arrive, scored against the
    /// new text.
    pub fn start(&mut self, file_search: &mut FileSearch, settings: &config::Search, sources: &Sources) {
        self.searched_for = Some(self.text.clone());
        self.selected = 0;
        let query = self.text.trim();
        if query.chars().count() >= MIN_FILE_QUERY_CHARS {
            self.file_search_id = file_search.search(query, self.sort, settings);
            self.file_status = FileSearchStatus::Searching;
        } else {
            self.file_search_id = 0;
            self.file_hits.clear();
            self.files_from = None;
            self.file_status = FileSearchStatus::Off;
        }
        self.rank(sources);
        step_times::ended("apps ranked");
    }

    pub fn answered_by(&self, outcome: &SearchOutcome) -> bool {
        outcome.id() == self.file_search_id
    }

    pub fn take_files(&mut self, outcome: SearchOutcome, sources: &Sources) {
        match outcome {
            SearchOutcome::Hits { hits, source, more_to_come, .. } => {
                let earlier = std::mem::replace(&mut self.file_hits, hits);
                if more_to_come {
                    let found: HashSet<&str> = self.file_hits.iter().map(|hit| hit.full_path.as_str()).collect();
                    let kept: Vec<FileHit> = earlier.into_iter().filter(|hit| !found.contains(hit.full_path.as_str())).collect();
                    self.file_hits.extend(kept);
                }
                self.files_from = Some(source);
                self.file_status = if more_to_come { FileSearchStatus::Searching } else { FileSearchStatus::Done };
            }
            SearchOutcome::Unavailable { reason, .. } => {
                self.file_hits.clear();
                self.files_from = None;
                self.file_status = FileSearchStatus::Unavailable(reason);
            }
        }
        self.rank(sources);
        step_times::ended("files ranked");
    }

    fn rank(&mut self, sources: &Sources) {
        self.results = results_for(&Query::new(&self.text), &self.file_hits, sources, self.sort);
        self.selected = self.selected.min(self.results.len().saturating_sub(1));
    }
}

fn results_for(query: &Query, file_hits: &[FileHit], sources: &Sources, sort: SortOrder) -> Vec<ResultItem> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut results = matching(query, file_hits, sources);
    sort_results(&mut results, sort);
    let pins_first = pins_matching(query, &results, sources);
    results.retain(|r| !pins_first.iter().any(|pin| pin.target == r.target));
    results.splice(0..0, pins_first);
    results
}

/// Apps and files matching `query`, with their scores, in no particular order.
fn matching(query: &Query, file_hits: &[FileHit], sources: &Sources) -> Vec<ResultItem> {
    let history_bonus = |target: &LaunchTarget| ranking::history_bonus(sources.history.get(target));
    let mut results: Vec<ResultItem> = sources
        .apps
        .iter()
        .filter_map(|app| {
            let score = ranking::name_match_score(&app.name, query)?;
            Some(ResultItem {
                title: app.name.clone(),
                subtitle: app.location.clone().unwrap_or_default(),
                kind: ResultKind::App,
                score: score + history_bonus(&app.target),
                target: app.target.clone(),
                part: if ranking::matches_closely(&app.name, query) { ListPart::Apps } else { ListPart::LooseMatches },
                modified: None,
                size: None,
            })
        })
        .collect();
    let app_paths: HashSet<String> = results.iter().filter_map(|r| r.target.file_path()).map(|path| path.to_lowercase()).collect();
    // Steam's Start menu entries are "<game name>.url" files.
    let steam_entries: HashSet<String> = results
        .iter()
        .filter(|r| matches!(r.target, LaunchTarget::SteamGame { .. }))
        .map(|r| format!("{}.url", r.title.to_lowercase()))
        .collect();
    let uses_search_syntax = query.text.contains(SEARCH_SYNTAX);

    for hit in file_hits {
        if app_paths.contains(&hit.full_path.to_lowercase()) || steam_entries.contains(&hit.name.to_lowercase()) {
            continue;
        }
        let (score, name_holds_query) = if query.text.contains('\\') {
            let score = ranking::typed_path_score(&hit.full_path, query);
            (score, score != Some(ranking::PATH_MATCH_SCORE))
        } else {
            let score = ranking::file_name_score(&hit.name, query)
                .or_else(|| ranking::contains_every_word(&hit.full_path, query).then_some(ranking::PATH_MATCH_SCORE));
            (score, uses_search_syntax || ranking::contains_every_word(&hit.name, query))
        };
        let Some(score) = score.or(uses_search_syntax.then_some(SEARCH_SYNTAX_SCORE)) else { continue };
        let kind = if hit.is_folder { ResultKind::Folder } else { ResultKind::File };
        let target = LaunchTarget::Path { path: hit.full_path.clone() };
        results.push(ResultItem {
            title: hit.name.clone(),
            subtitle: parent_folder(&hit.full_path).to_string(),
            kind,
            score: score + ranking::kind_adjustment(kind) + ranking::everything_opened_bonus(hit.opened_count) + history_bonus(&target),
            target,
            part: if name_holds_query { ListPart::Files } else { ListPart::LooseMatches },
            modified: hit.modified,
            size: hit.size,
        });
    }
    results
}

/// Items without a date or size come after those with one, best match first.
fn sort_results(results: &mut Vec<ResultItem>, order: SortOrder) {
    results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.len().cmp(&b.title.len())));
    match order {
        SortOrder::Relevance => move_later_copies_last(results),
        SortOrder::Name => results.sort_by_cached_key(|r| (r.part, windows_text::name_sort_key(&r.title))),
        SortOrder::DateModified => results.sort_by_key(|r| (r.part, Reverse(r.modified))),
        SortOrder::Type => results.sort_by_cached_key(|r| (r.part, r.type_group())),
        SortOrder::Size => results.sort_by_key(|r| (r.part, Reverse(r.size))),
    }
}

/// Moves a file's copies, past the first few files of one name, to the end.
fn move_later_copies_last(results: &mut Vec<ResultItem>) {
    let mut copies_seen: HashMap<String, usize> = HashMap::new();
    let is_later_copy = |r: &mut ResultItem| {
        if r.kind == ResultKind::App {
            return false;
        }
        let seen = copies_seen.entry(r.title.to_lowercase()).or_default();
        *seen += 1;
        *seen > MAX_FILES_WITH_SAME_NAME
    };
    let later_copies: Vec<ResultItem> = results.extract_if(.., is_later_copy).collect();
    results.extend(later_copies);
}

/// Pins whose name contains every word of the query: the best name match first, then in
/// pin order. A pinned file is listed even when the file search did not find it.
fn pins_matching(query: &Query, found: &[ResultItem], sources: &Sources) -> Vec<ResultItem> {
    let mut matching: Vec<(i32, ResultItem)> = sources
        .pins
        .iter()
        .filter(|pin| ranking::contains_every_word(&pin.name, query))
        .map(|pin| (ranking::name_match_score(&pin.name, query).unwrap_or(0), pin_as_result(pin, found, sources.apps)))
        .collect();
    matching.sort_by(|a, b| b.0.cmp(&a.0));
    matching.into_iter().map(|(_, item)| item).collect()
}

/// The pin as the search shows it: the row found for it, if any.
fn pin_as_result(pin: &PinnedItem, found: &[ResultItem], apps: &[InstalledApp]) -> ResultItem {
    if let Some(found) = found.iter().find(|r| r.target == pin.target) {
        return found.clone();
    }
    let kind = match &pin.target {
        LaunchTarget::Path { path } if std::path::Path::new(path).is_dir() => ResultKind::Folder,
        LaunchTarget::Path { .. } => ResultKind::File,
        LaunchTarget::App { .. } | LaunchTarget::SteamGame { .. } => ResultKind::App,
    };
    ResultItem {
        title: pin.name.clone(),
        subtitle: location(&pin.target, apps),
        kind,
        target: pin.target.clone(),
        score: 0,
        part: ListPart::Files,
        modified: None,
        size: None,
    }
}

/// A file's folder, or an app's location.
pub fn location(target: &LaunchTarget, apps: &[InstalledApp]) -> String {
    match target {
        LaunchTarget::Path { path } => parent_folder(path).to_string(),
        LaunchTarget::App { .. } | LaunchTarget::SteamGame { .. } => {
            apps.iter().find(|app| &app.target == target).and_then(|app| app.location.clone()).unwrap_or_default()
        }
    }
}

fn parent_folder(path: &str) -> &str {
    path.rsplit_once('\\').map_or("", |(folder, _)| folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(names: &[&str], more_to_come: bool) -> SearchOutcome {
        let hits = names
            .iter()
            .map(|name| FileHit { name: name.to_string(), full_path: format!("C:\\files\\{name}"), ..Default::default() })
            .collect();
        SearchOutcome::Hits { id: 1, hits, source: FileSource::Everything, more_to_come, everything_problem: None }
    }

    #[test]
    fn earlier_files_stay_until_the_last_ones_arrive() {
        let history = LaunchHistory::default();
        let sources = Sources { apps: &[], history: &history, pins: &[] };
        let titles = |search: &Search| -> Vec<String> { search.results.iter().map(|r| r.title.clone()).collect() };
        let mut search = Search { text: "note".into(), ..Default::default() };
        search.take_files(found(&["my note.txt", "gone note.txt"], false), &sources);
        search.take_files(found(&["notes.txt"], true), &sources);
        assert!(search.waiting_for_files());
        assert_eq!(titles(&search).len(), 3);
        assert_eq!(titles(&search)[0], "notes.txt");
        search.take_files(found(&["notes.txt", "my note.txt"], false), &sources);
        assert!(!search.waiting_for_files());
        assert_eq!(titles(&search), ["notes.txt", "my note.txt"]);
    }

    #[test]
    fn a_sort_order_applies_under_pins_and_apps() {
        let app = |name: &str| InstalledApp {
            name: name.into(),
            target: LaunchTarget::App { parsing_name: name.into() },
            location: None,
        };
        let file = |name: &str, folder: &str, modified: Option<u64>, size: Option<u64>| FileHit {
            name: name.into(),
            full_path: format!("C:\\{folder}\\{name}"),
            modified,
            size,
            ..Default::default()
        };
        // The last two match loosely: letters spread over a name, and a folder's name.
        let apps = [app("Sticky Notes"), app("Note Taker"), app("Nostalgia Theme")];
        let files = [
            file("note 10.txt", "a", Some(10), Some(30)),
            file("Note 9.txt", "a", Some(30), Some(10)),
            file("a note", "b", Some(20), None),
            file("new.txt", "notes", Some(99), Some(99)),
        ];
        let pinned = [PinnedItem { name: "old note".into(), target: LaunchTarget::Path { path: "C:\\old note.txt".into() } }];
        let history = LaunchHistory::default();
        let sources = Sources { apps: &apps, history: &history, pins: &pinned };
        let sorted = |order| -> Vec<String> {
            results_for(&Query::new("note"), &files, &sources, order).into_iter().map(|r| r.title).collect()
        };
        assert_eq!(
            sorted(SortOrder::Name),
            ["old note", "Note Taker", "Sticky Notes", "a note", "Note 9.txt", "note 10.txt", "new.txt", "Nostalgia Theme"]
        );
        assert_eq!(
            sorted(SortOrder::DateModified),
            ["old note", "Note Taker", "Sticky Notes", "Note 9.txt", "a note", "note 10.txt", "new.txt", "Nostalgia Theme"]
        );
        assert_eq!(
            sorted(SortOrder::Size),
            ["old note", "Note Taker", "Sticky Notes", "note 10.txt", "Note 9.txt", "a note", "new.txt", "Nostalgia Theme"]
        );
        assert_eq!(sorted(SortOrder::Relevance)[..3], ["old note", "Note Taker", "Sticky Notes"]);
    }

    #[test]
    fn sorted_by_type_files_are_grouped_by_extension() {
        let names = ["note.txt", "Note", "note b.PDF", "my note.txt", "note a.pdf", "note 1.0 final"];
        let folder = FileHit { name: "note.d".into(), full_path: "C:\\note.d".into(), is_folder: true, ..Default::default() };
        let files: Vec<FileHit> =
            names.iter().map(|name| FileHit { name: (*name).into(), full_path: format!("C:\\{name}"), ..Default::default() }).chain([folder]).collect();
        let history = LaunchHistory::default();
        let sources = Sources { apps: &[], history: &history, pins: &[] };
        let results = results_for(&Query::new("note"), &files, &sources, SortOrder::Type);
        let types: Vec<Option<String>> = results.iter().map(|r| r.extension().map(str::to_lowercase)).collect();
        let [pdf, txt] = ["pdf", "txt"].map(|extension| Some(extension.to_string()));
        assert_eq!(results[0].title, "note.d");
        assert_eq!(types, [None, pdf.clone(), pdf, txt.clone(), txt, None, None]);
        assert_eq!(results[3].title, "note.txt", "the best match comes first in its group");
    }

    #[test]
    fn only_relevance_moves_later_copies_to_the_end() {
        let history = LaunchHistory::default();
        let sources = Sources { apps: &[], history: &history, pins: &[] };
        let copies: Vec<FileHit> = (1..=4)
            .map(|n| FileHit { name: "note.txt".into(), full_path: format!("C:\\{n}\\note.txt"), size: Some(100 - n), ..Default::default() })
            .chain([FileHit { name: "my old note.txt".into(), full_path: "C:\\my old note.txt".into(), size: Some(1), ..Default::default() }])
            .collect();
        let place_of_other = |order| results_for(&Query::new("note"), &copies, &sources, order).iter().position(|r| r.title == "my old note.txt");
        assert_eq!(place_of_other(SortOrder::Relevance), Some(MAX_FILES_WITH_SAME_NAME));
        assert_eq!(place_of_other(SortOrder::Size), Some(4));
    }
}
