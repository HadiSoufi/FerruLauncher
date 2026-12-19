//! File search on a worker thread: through Everything when it is turned on and running,
//! and through Windows Search otherwise. A newer search replaces any older one still
//! waiting.

use crate::{config, everything::Everything, windows_search::WindowsSearch};
use std::sync::mpsc::{self, Receiver, Sender};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

#[derive(Clone, Debug)]
pub struct FileHit {
    pub name: String,
    pub full_path: String,
    pub is_folder: bool,
    /// How often it was opened, as Everything counts; 0 from Windows Search.
    pub opened_count: u32,
}

struct SearchRequest {
    id: u64,
    text: String,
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

struct Worker {
    /// Err when the Everything SDK could not be loaded.
    everything: Result<Everything, String>,
    /// Connected on first use, and again after a failure.
    windows_search: Option<WindowsSearch>,
}

impl Worker {
    fn search(&mut self, request: &SearchRequest) -> SearchOutcome {
        let id = request.id;
        let mut everything_problem = None;
        if let Some(instance) = &request.everything_instance {
            let found = match &mut self.everything {
                Ok(everything) => everything.search(&request.text, &request.excluded_paths, instance),
                Err(reason) => Err(reason.clone()),
            };
            match found {
                Ok(hits) => return SearchOutcome::Hits { id, hits, source: FileSource::Everything, everything_problem: None },
                Err(reason) => everything_problem = Some(reason),
            }
        }
        match self.windows_search(&request.text) {
            Ok(hits) => {
                let hits = without_excluded(hits, &request.excluded_paths);
                SearchOutcome::Hits { id, hits, source: FileSource::WindowsSearch, everything_problem }
            }
            Err(reason) => SearchOutcome::Unavailable {
                id,
                reason: match everything_problem {
                    Some(problem) => format!("{problem}, and {reason}"),
                    None => reason,
                },
            },
        }
    }

    fn windows_search(&mut self, text: &str) -> Result<Vec<FileHit>, String> {
        let search = match self.windows_search.take() {
            Some(search) => search,
            None => WindowsSearch::connect()?,
        };
        let hits = search.search(text)?;
        self.windows_search = Some(search);
        Ok(hits)
    }

    fn run(mut self, jobs: Receiver<Job>, outcomes: Sender<SearchOutcome>, on_outcome: impl Fn()) {
        while let Ok(first) = jobs.recv() {
            let mut latest_search = None;
            for job in std::iter::once(first).chain(jobs.try_iter()) {
                match job {
                    Job::Search(request) => latest_search = Some(request),
                    Job::RecordOpened { path, instance } => {
                        if let Ok(everything) = &mut self.everything {
                            everything.record_opened(&path, &instance);
                        }
                    }
                }
            }
            let Some(request) = latest_search else { continue };
            if outcomes.send(self.search(&request)).is_err() {
                return;
            }
            on_outcome();
        }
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
                Worker { everything: Everything::load(), windows_search: None }.run(job_rx, outcome_tx, on_outcome);
            })
            .expect("spawn file search worker");
        Self { jobs: job_tx, outcomes: outcome_rx, last_id: 0 }
    }

    /// Searches for `text` with the file search settings; returns the id its outcome will
    /// carry. Ids start at 1.
    pub fn search(&mut self, text: &str, settings: &config::Search) -> u64 {
        self.last_id += 1;
        let excluded_paths =
            settings.excluded_paths.iter().map(|path| path.trim().to_lowercase()).filter(|path| !path.is_empty()).collect();
        let request = SearchRequest {
            id: self.last_id,
            text: text.to_string(),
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
