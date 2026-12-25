//! How well a name matches what was typed, and how launch history and result kind
//! move it up or down. Higher scores rank first.

use crate::config::{LaunchRecord, unix_now};

/// What was typed, trimmed, with its lowercase forms worked out once for every name it is
/// scored against.
pub struct Query {
    pub text: String,
    phrase: String,
    words: Vec<String>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let text = text.trim().to_string();
        let phrase = text.to_lowercase();
        let words = phrase.split_whitespace().map(str::to_string).collect();
        Self { text, phrase, words }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
}

/// Score for a name matching the query, or `None` if it does not match.
///
/// Every space-separated word of the query must match somewhere in the name.
/// Per word, best first: the whole name; the start of the name; the start of a
/// word in the name; the name's initials ("vsc" → "Visual Studio Code"); anywhere
/// in the name; the letters in order with gaps.
pub fn name_match_score(name: &str, query: &Query) -> Option<i32> {
    if query.is_empty() {
        return None;
    }
    let (name_lower, starts) = lowercase_with_word_starts(name);
    let initials = initials(&name_lower, &starts);

    let mut total = 0;
    for word in &query.words {
        total += word_score(&name_lower, word, &starts, &initials)?;
    }
    // The query typed as one phrase at the start of the name beats the same words scattered.
    if query.words.len() > 1 && name_lower.starts_with(&query.phrase) {
        total += 200;
    }
    Some(total / query.words.len() as i32)
}

/// Whether every word of the query appears somewhere in the name, ignoring case: "s" and
/// "proj" are both in "Sample.uproject".
pub fn contains_every_word(name: &str, query: &Query) -> bool {
    let name = name.to_lowercase();
    !query.is_empty() && query.words.iter().all(|word| name.contains(word.as_str()))
}

/// Whether every word of the query is somewhere in the name or starts its initials, rather
/// than only having its letters in the name in order.
pub fn matches_closely(name: &str, query: &Query) -> bool {
    let (name, starts) = lowercase_with_word_starts(name);
    let initials = initials(&name, &starts);
    !query.is_empty() && query.words.iter().all(|word| name.contains(word.as_str()) || starts_initials(word, &initials))
}

/// The name in lowercase, and the byte offsets in that lowercase string where a word
/// starts: the first character, any letter or digit after a separator, and an
/// uppercase letter after a lowercase one (camelCase, read from the original case).
fn lowercase_with_word_starts(name: &str) -> (String, Vec<usize>) {
    let mut lower = String::with_capacity(name.len());
    let mut starts = Vec::new();
    let mut previous: Option<char> = None;
    for c in name.chars() {
        let starts_word = match previous {
            None => c.is_alphanumeric(),
            Some(p) => {
                (!p.is_alphanumeric() && c.is_alphanumeric()) || (p.is_lowercase() && c.is_uppercase())
            }
        };
        if starts_word {
            starts.push(lower.len());
        }
        lower.extend(c.to_lowercase());
        previous = Some(c);
    }
    (lower, starts)
}

/// The first character of each word of a lowercase name.
fn initials(name: &str, starts: &[usize]) -> String {
    starts.iter().filter_map(|&i| name[i..].chars().next()).collect()
}

fn starts_initials(word: &str, initials: &str) -> bool {
    word.len() >= 2 && initials.starts_with(word)
}

fn word_score(name: &str, word: &str, starts: &[usize], initials: &str) -> Option<i32> {
    let length_gap = (name.len() as i32 - word.len() as i32).clamp(0, 100);
    if name == word {
        return Some(1000);
    }
    if name.starts_with(word) {
        return Some(900 - length_gap);
    }
    if let Some(word_index) = starts.iter().position(|&i| name[i..].starts_with(word)) {
        return Some(700 - (word_index as i32 * 10).min(100) - length_gap / 4);
    }
    if starts_initials(word, initials) {
        return Some(650);
    }
    if let Some(pos) = name.find(word) {
        return Some(500 - (pos as i32).min(100));
    }
    in_order_score(name, word)
}

/// The word's letters appear in the name in order. Runs of consecutive letters score
/// higher; long gaps score lower.
fn in_order_score(name: &str, word: &str) -> Option<i32> {
    let mut name_chars = name.chars().enumerate();
    let mut previous_index: Option<usize> = None;
    let mut consecutive = 0;
    let mut gaps = 0;
    for wc in word.chars() {
        let (index, _) = name_chars.by_ref().find(|&(_, nc)| nc == wc)?;
        match previous_index {
            Some(p) if index == p + 1 => consecutive += 1,
            Some(p) => gaps += (index - p - 1) as i32,
            None => {}
        }
        previous_index = Some(index);
    }
    Some(200 + consecutive * 15 - gaps.min(150))
}

/// Points added for having been launched from here: more launches and more recent
/// ones rank higher.
pub fn history_bonus(record: LaunchRecord) -> i32 {
    if record.launches == 0 {
        return 0;
    }
    let frequency = ((1.0 + record.launches as f32).ln() * 70.0) as i32;
    let age_seconds = unix_now().saturating_sub(record.last_launched);
    let recency = match age_seconds {
        s if s < 3_600 => 120,
        s if s < 86_400 => 80,
        s if s < 7 * 86_400 => 40,
        s if s < 30 * 86_400 => 15,
        _ => 0,
    };
    frequency + recency
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultKind {
    App,
    File,
    Folder,
}

/// Apps rank above files and folders: an app whose name merely contains a word of the
/// query still beats a file named exactly the query.
pub fn kind_adjustment(kind: ResultKind) -> i32 {
    match kind {
        ResultKind::App => 0,
        ResultKind::File => -350,
        ResultKind::Folder => -380,
    }
}

/// Points from Everything's own count of how often a file was opened.
pub fn everything_opened_bonus(opened_count: u32) -> i32 {
    ((1.0 + opened_count as f32).ln() * 40.0) as i32
}

/// Score for a file or folder whose name does not match but whose path holds every word
/// of the query: below every name match.
pub const PATH_MATCH_SCORE: i32 = 150;
/// Score for each item in a folder typed as a path ending in a backslash ("D:\Projects\").
const IN_TYPED_FOLDER_SCORE: i32 = 700;

/// Score for an item from a query typed as a path ("D:\Projects\la", "launcher\src\"): its
/// folder must end with what comes before the last backslash, and its name is scored
/// against what follows. Otherwise, `PATH_MATCH_SCORE` when the path holds the query.
pub fn typed_path_score(full_path: &str, query: &Query) -> Option<i32> {
    let (typed_folder, typed_name) = query.phrase.rsplit_once('\\')?;
    let (folder, name) = full_path.rsplit_once('\\')?;
    if !folder.to_lowercase().ends_with(typed_folder) {
        return contains_every_word(full_path, query).then_some(PATH_MATCH_SCORE);
    }
    let typed_name = Query::new(typed_name);
    if typed_name.is_empty() { Some(IN_TYPED_FOLDER_SCORE) } else { file_name_score(name, &typed_name) }
}

/// Score for a file: the better of its full name and its name without extension.
pub fn file_name_score(file_name: &str, query: &Query) -> Option<i32> {
    let stem = file_name.rsplit_once('.').map(|(stem, _)| stem).filter(|s| !s.is_empty());
    let full = name_match_score(file_name, query);
    let without_extension = stem.and_then(|s| name_match_score(s, query));
    full.max(without_extension)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str) -> Query {
        Query::new(text)
    }

    #[test]
    fn a_typed_path_scores_the_name_after_its_folder() {
        let launcher = "D:\\Projects\\launcher";
        assert!(typed_path_score(launcher, &q("D:\\Projects\\la")).unwrap() > PATH_MATCH_SCORE);
        assert_eq!(typed_path_score(launcher, &q("d:\\projects\\")), Some(IN_TYPED_FOLDER_SCORE));
        assert_eq!(typed_path_score("D:\\Projects", &q("D:\\")), Some(IN_TYPED_FOLDER_SCORE));
        // Deeper inside the typed folder: only the path holds the query.
        assert_eq!(typed_path_score("D:\\Projects\\launcher\\src\\main.rs", &q("projects\\launcher")), Some(PATH_MATCH_SCORE));
        assert_eq!(typed_path_score("D:\\Other\\launcher", &q("projects\\la")), None);
    }

    #[test]
    fn contained_words_match_anywhere_in_the_name() {
        assert!(contains_every_word("Sample.uproject", &q("s")));
        assert!(contains_every_word("Sample.uproject", &q("proj")));
        assert!(contains_every_word("Sample.uproject", &q("PROJ sample")));
        assert!(!contains_every_word("Sample.uproject", &q("sample x")));
        assert!(!contains_every_word("Sample.uproject", &q("  ")));
    }

    fn score(name: &str, query: &str) -> i32 {
        name_match_score(name, &q(query)).unwrap_or(i32::MIN)
    }

    #[test]
    fn exact_beats_prefix_beats_word_start_beats_substring() {
        assert!(score("Code", "code") > score("Code Insiders", "code"));
        assert!(score("Code Insiders", "code") > score("Visual Studio Code", "code"));
        assert!(score("Visual Studio Code", "code") > score("Unicode Viewer", "code"));
    }

    #[test]
    fn initials_match() {
        assert!(name_match_score("Visual Studio Code", &q("vsc")).is_some());
        assert!(score("Visual Studio Code", "vsc") > score("Visual Studio Installer", "vsc"));
    }

    #[test]
    fn camel_case_word_starts() {
        assert!(score("PowerToys", "toys") > score("Stoysomething", "toys"));
    }

    #[test]
    fn letters_in_order_match_but_rank_low() {
        let s = name_match_score("Firefox", &q("ffx")).expect("in-order letters match");
        assert!(s < score("Firefox", "fire"));
    }

    #[test]
    fn spread_letters_are_not_a_close_match() {
        assert!(matches_closely("Visual Studio Code", &q("vsc")));
        assert!(matches_closely("Visual Studio Code", &q("code vis")));
        assert!(!matches_closely("Firefox", &q("ffx")));
        assert!(!matches_closely("Firefox", &q("")));
    }

    #[test]
    fn missing_letters_do_not_match() {
        assert_eq!(name_match_score("Firefox", &q("fz")), None);
        assert_eq!(name_match_score("Firefox", &q("")), None);
    }

    #[test]
    fn every_query_word_must_match() {
        assert!(name_match_score("Visual Studio Code", &q("studio code")).is_some());
        assert_eq!(name_match_score("Visual Studio Code", &q("studio zzz")), None);
    }

    #[test]
    fn file_extension_does_not_hurt_an_exact_name() {
        assert_eq!(file_name_score("chrome.exe", &q("chrome")), Some(1000));
    }

    #[test]
    fn launches_raise_the_bonus() {
        let now = unix_now();
        let once = history_bonus(LaunchRecord { launches: 1, last_launched: now - 40 * 86_400 });
        let often = history_bonus(LaunchRecord { launches: 30, last_launched: now - 40 * 86_400 });
        let recent = history_bonus(LaunchRecord { launches: 1, last_launched: now });
        assert_eq!(history_bonus(LaunchRecord::default()), 0);
        assert!(often > once);
        assert!(recent > once);
    }
}
