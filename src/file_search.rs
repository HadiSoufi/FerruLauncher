//! File search on a worker thread: through Everything when it is turned on and running,
//! and through Windows Search otherwise. A newer search replaces any older one still
//! waiting.

use crate::{
    config::{self, SortOrder},
    everything::{self, Everything, Query},
    step_times,
    windows_search::WindowsSearch,
};
use std::{
    collections::HashSet,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

#[derive(Clone, Debug, Default)]
pub struct FileHit {
    pub name: String,
    pub full_path: String,
    pub is_folder: bool,
    /// How often it was opened, as Everything counts; 0 from Windows Search.
    pub opened_count: u32,
    /// When it was last changed, as a FILETIME: 100 ns steps since 1601, in UTC.
    pub modified: Option<u64>,
    /// In bytes. Windows Search knows no folder's size.
    pub size: Option<u64>,
}

struct SearchRequest {
    id: u64,
    text: String,
    /// Decides which files are read when more match than are read.
    sort: SortOrder,
    /// Trimmed, lowercase and not empty.
    excluded_paths: Vec<String>,
    /// The Everything instance to ask (empty for the unnamed one); None when Everything
    /// is turned off.
    everything_instance: Option<String>,
}

/// Which search found the files.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FileSource {
    Everything,
    WindowsSearch,
}

pub enum SearchOutcome {
    Hits {
        id: u64,
        hits: Vec<FileHit>,
        source: FileSource,
        /// Another outcome with these files and more follows, unless a newer search
        /// replaces this one.
        more_to_come: bool,
        /// Why Everything was not used though it is turned on.
        everything_problem: Option<String>,
    },
    /// Neither search could be used.
    Unavailable { id: u64, reason: String },
}

impl SearchOutcome {
    /// The id `FileSearch::search` gave the search this answers.
    pub fn id(&self) -> u64 {
        match self {
            SearchOutcome::Hits { id, .. } | SearchOutcome::Unavailable { id, .. } => *id,
        }
    }
}

enum Job {
    Search(SearchRequest),
    RecordOpened { path: String, instance: String },
}

/// How long typing must pause before the path query is sent: it takes 0.2 s or more, and
/// holds up the next key's search until it ends.
const PATH_QUERY_PAUSE: Duration = Duration::from_millis(100);

/// The files found so far for one search, each once.
#[derive(Default)]
struct Found {
    hits: Vec<FileHit>,
    lowercase_paths: HashSet<String>,
}

impl Found {
    fn add(&mut self, hits: Vec<FileHit>) {
        for hit in hits {
            if !hit.full_path.is_empty() && self.lowercase_paths.insert(hit.full_path.to_lowercase()) {
                self.hits.push(hit);
            }
        }
    }
}

/// How a search through Everything ended.
enum EverythingSearch {
    Finished(Vec<FileHit>),
    /// A newer search came in.
    Replaced,
}

struct Worker<F: Fn()> {
    /// Err when the Everything SDK could not be loaded.
    everything: Result<Everything, String>,
    /// Connected on first use, and again after a failure.
    windows_search: Option<WindowsSearch>,
    jobs: Receiver<Job>,
    outcomes: Sender<SearchOutcome>,
    /// Runs after each outcome is sent, to wake the UI.
    on_outcome: F,
    /// The newest search not yet begun.
    waiting: Option<SearchRequest>,
}

impl<F: Fn()> Worker<F> {
    fn run(mut self) {
        loop {
            while self.waiting.is_none() {
                let Ok(job) = self.jobs.recv() else { return };
                self.take_in(job);
            }
            self.replaced_within(Duration::ZERO);
            if let Some(request) = self.waiting.take()
                && let Some(outcome) = self.search(&request)
            {
                step_times::ended("files found");
                self.send(outcome);
            }
        }
    }

    fn take_in(&mut self, job: Job) {
        match job {
            Job::Search(request) => self.waiting = Some(request),
            Job::RecordOpened { path, instance } => {
                if let Ok(everything) = &mut self.everything {
                    everything.record_opened(&path, &instance);
                }
            }
        }
    }

    /// Takes in the jobs that have come, waiting up to `pause` for one; returns whether a
    /// newer search is among them.
    fn replaced_within(&mut self, mut pause: Duration) -> bool {
        while let Ok(job) = self.jobs.recv_timeout(pause) {
            self.take_in(job);
            pause = Duration::ZERO;
        }
        self.waiting.is_some()
    }

    fn send(&self, outcome: SearchOutcome) {
        let _ = self.outcomes.send(outcome);
        (self.on_outcome)();
    }

    /// The search's last outcome; None when a newer search came in.
    fn search(&mut self, request: &SearchRequest) -> Option<SearchOutcome> {
        let id = request.id;
        let mut everything_problem = None;
        if let Some(instance) = &request.everything_instance {
            match self.search_everything(request, instance) {
                Ok(EverythingSearch::Finished(hits)) => {
                    return Some(SearchOutcome::Hits { id, hits, source: FileSource::Everything, more_to_come: false, everything_problem: None });
                }
                Ok(EverythingSearch::Replaced) => return None,
                Err(reason) => everything_problem = Some(reason),
            }
        }
        Some(match self.windows_search(&request.text, request.sort) {
            Ok(hits) => {
                let hits = without_excluded(hits, &request.excluded_paths);
                SearchOutcome::Hits { id, hits, source: FileSource::WindowsSearch, more_to_come: false, everything_problem }
            }
            Err(reason) => SearchOutcome::Unavailable {
                id,
                reason: match everything_problem {
                    Some(problem) => format!("{problem}, and {reason}"),
                    None => reason,
                },
            },
        })
    }

    /// Runs the queries from quickest to slowest, sending what each finds, and stops when a
    /// newer search comes in. Names starting with the text, and files opened before, are
    /// looked for separately only when the sort order reads the best matches.
    fn search_everything(&mut self, request: &SearchRequest, instance: &str) -> Result<EverythingSearch, String> {
        let text = request.text.trim();
        let mut found = Found::default();
        if !everything::is_plain_words(text) {
            found.add(self.everything_query(Query::Syntax, request, instance)?);
            return Ok(EverythingSearch::Finished(found.hits));
        }
        let best_matches = request.sort.reads_best_matches();
        if best_matches {
            found.add(self.everything_query(Query::StartsWith, request, instance)?);
            self.send_so_far(request, &found);
            if self.replaced_within(Duration::ZERO) {
                return Ok(EverythingSearch::Replaced);
            }
        }
        found.add(self.everything_query(Query::Folders, request, instance)?);
        let names = self.everything_query(Query::InName, request, instance)?;
        let more_names = names.len() >= Query::InName.limit();
        found.add(names);
        if more_names && !best_matches {
            return Ok(EverythingSearch::Finished(found.hits));
        }
        self.send_so_far(request, &found);
        let (last_query, pause) = if more_names {
            // Files matching by path alone rank below every name, so hundreds down here.
            (Query::OpenedBefore, Duration::ZERO)
        } else {
            (Query::InPath, PATH_QUERY_PAUSE)
        };
        if self.replaced_within(pause) {
            return Ok(EverythingSearch::Replaced);
        }
        found.add(self.everything_query(last_query, request, instance)?);
        Ok(EverythingSearch::Finished(found.hits))
    }

    fn everything_query(&mut self, query: Query, request: &SearchRequest, instance: &str) -> Result<Vec<FileHit>, String> {
        let everything = self.everything.as_mut().map_err(|reason| reason.clone())?;
        everything.search(query, request.text.trim(), request.sort, &request.excluded_paths, instance)
    }

    fn send_so_far(&self, request: &SearchRequest, found: &Found) {
        self.send(SearchOutcome::Hits {
            id: request.id,
            hits: found.hits.clone(),
            source: FileSource::Everything,
            more_to_come: true,
            everything_problem: None,
        });
    }

    fn windows_search(&mut self, text: &str, sort: SortOrder) -> Result<Vec<FileHit>, String> {
        let search = match self.windows_search.take() {
            Some(search) => search,
            None => WindowsSearch::connect()?,
        };
        let hits = search.search(text, sort)?;
        self.windows_search = Some(search);
        Ok(hits)
    }
}

fn without_excluded(mut hits: Vec<FileHit>, excluded_paths: &[String]) -> Vec<FileHit> {
    hits.retain(|hit| {
        let path = hit.full_path.to_lowercase();
        !excluded_paths.iter().any(|excluded| path.contains(excluded.as_str()))
    });
    hits
}

/// The UI's handle on the search worker.
pub struct FileSearch {
    jobs: Sender<Job>,
    pub outcomes: Receiver<SearchOutcome>,
    last_id: u64,
}

impl FileSearch {
    /// Starts the worker. `on_outcome` runs after each outcome is sent, to wake the UI.
    pub fn spawn(on_outcome: impl Fn() + Send + 'static) -> Self {
        let (job_tx, job_rx) = mpsc::channel();
        let (outcome_tx, outcome_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("file search".into())
            .spawn(move || {
                // Windows Search queries never return from a single-threaded apartment.
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                Worker { everything: Everything::load(), windows_search: None, jobs: job_rx, outcomes: outcome_tx, on_outcome, waiting: None }.run();
            })
            .expect("spawn file search worker");
        Self { jobs: job_tx, outcomes: outcome_rx, last_id: 0 }
    }

    /// Searches for `text` with the file search settings, for a list sorted by `sort`;
    /// returns the id its outcome will carry. Ids start at 1.
    pub fn search(&mut self, text: &str, sort: SortOrder, settings: &config::Search) -> u64 {
        self.last_id += 1;
        let excluded_paths =
            settings.excluded_paths.iter().map(|path| path.trim().to_lowercase()).filter(|path| !path.is_empty()).collect();
        let request = SearchRequest {
            id: self.last_id,
            text: text.to_string(),
            sort,
            excluded_paths,
            everything_instance: settings.everything_enabled.then(|| settings.everything_instance.clone()),
        };
        let _ = self.jobs.send(Job::Search(request));
        self.last_id
    }

    /// Adds one to the file's run count in Everything, which its search sorts by.
    pub fn record_opened(&self, path: &str, instance: &str) {
        let _ = self.jobs.send(Job::RecordOpened { path: path.to_string(), instance: instance.to_string() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: u64, text: &str) -> SearchRequest {
        SearchRequest { id, text: text.into(), sort: SortOrder::Relevance, excluded_paths: Vec::new(), everything_instance: None }
    }

    fn worker() -> (Sender<Job>, Receiver<SearchOutcome>, Worker<fn()>) {
        let (job_tx, jobs) = mpsc::channel();
        let (outcomes, outcome_rx) = mpsc::channel();
        let everything = Err("not in this test".to_string());
        (job_tx, outcome_rx, Worker { everything, windows_search: None, jobs, outcomes, on_outcome: || {}, waiting: None })
    }

    #[test]
    fn only_the_newest_waiting_search_is_kept() {
        let (jobs, _outcomes, mut worker) = worker();
        assert!(!worker.replaced_within(Duration::ZERO));
        jobs.send(Job::Search(request(1, "no"))).unwrap();
        jobs.send(Job::Search(request(2, "not"))).unwrap();
        assert!(worker.replaced_within(Duration::ZERO));
        assert_eq!(worker.waiting.map(|r| r.id), Some(2));
    }

    #[test]
    fn a_new_search_ends_the_pause_at_once() {
        let (jobs, _outcomes, mut worker) = worker();
        jobs.send(Job::Search(request(1, "no"))).unwrap();
        let started = std::time::Instant::now();
        assert!(worker.replaced_within(Duration::from_secs(5)));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_file_found_by_several_queries_is_listed_once() {
        let hit = |path: &str| FileHit { name: "a.txt".into(), full_path: path.into(), ..Default::default() };
        let mut found = Found::default();
        found.add(vec![hit("C:\\a.txt"), hit("C:\\b\\a.txt")]);
        found.add(vec![hit("c:\\A.TXT"), hit(""), hit("C:\\c\\a.txt")]);
        let paths: Vec<&str> = found.hits.iter().map(|h| h.full_path.as_str()).collect();
        assert_eq!(paths, ["C:\\a.txt", "C:\\b\\a.txt", "C:\\c\\a.txt"]);
    }
}
