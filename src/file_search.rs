//! File search on a worker thread: through Everything when it is turned on and running,
//! and through Windows Search otherwise. A newer search replaces any older one still
//! waiting.

use crate::{everything::Everything, windows_search::WindowsSearch};
use std::sync::mpsc::{self, Receiver, Sender};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

/// Most results asked of Windows Search for one query.
const WINDOWS_SEARCH_LIMIT: usize = 300;

#[derive(Clone, Debug)]
pub struct FileHit {
    pub name: String,
    pub full_path: String,
    pub is_folder: bool,
    /// How often it was opened, as Everything counts; 0 from Windows Search.
    pub opened_count: u32,
}

#[derive(Clone, Debug)]
pub struct SearchRequest {
    pub query_id: u64,
    pub text: String,
    pub excluded_paths: Vec<String>,
    /// The Everything instance to ask (empty for the unnamed one); None when Everything
    /// is turned off.
    pub everything_instance: Option<String>,
}

/// Which search found the files.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FileSource {
    Everything,
    WindowsSearch,
}

pub enum SearchOutcome {
    Hits {
        query_id: u64,
        hits: Vec<FileHit>,
        source: FileSource,
        /// Why Everything was not used though it is turned on.
        everything_problem: Option<String>,
    },
    /// Neither search could be used.
    Unavailable { query_id: u64, reason: String },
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

/// The hits whose path contains none of `excluded_paths`, ignoring case.
fn outside(hits: Vec<FileHit>, excluded_paths: &[String]) -> Vec<FileHit> {
    let excluded: Vec<String> = excluded_paths.iter().map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).collect();
    hits.into_iter().filter(|hit| !excluded.iter().any(|p| hit.full_path.to_lowercase().contains(p.as_str()))).collect()
}

impl Worker {
    fn handle(&mut self, request: &SearchRequest) -> SearchOutcome {
        let query_id = request.query_id;
        let mut everything_problem = None;
        if let Some(instance) = &request.everything_instance {
            let found = match &mut self.everything {
                Ok(everything) => everything.search(&request.text, &request.excluded_paths, instance),
                Err(reason) => Err(reason.clone()),
            };
            match found {
                Ok(hits) => return SearchOutcome::Hits { query_id, hits, source: FileSource::Everything, everything_problem: None },
                Err(reason) => everything_problem = Some(reason),
            }
        }
        match self.windows_search(&request.text, &request.excluded_paths) {
            Ok(hits) => SearchOutcome::Hits { query_id, hits, source: FileSource::WindowsSearch, everything_problem },
            Err(reason) => SearchOutcome::Unavailable {
                query_id,
                reason: match everything_problem {
                    Some(problem) => format!("{problem}, and {reason}"),
                    None => reason,
                },
            },
        }
    }

    fn windows_search(&mut self, text: &str, excluded_paths: &[String]) -> Result<Vec<FileHit>, String> {
        let search = match self.windows_search.take() {
            Some(search) => search,
            None => WindowsSearch::connect()?,
        };
        let hits = search.search(text, WINDOWS_SEARCH_LIMIT)?;
        self.windows_search = Some(search);
        Ok(outside(hits, excluded_paths))
    }
}

/// The UI's handle on the search worker.
pub struct FileSearch {
    jobs: Sender<Job>,
    pub outcomes: Receiver<SearchOutcome>,
}

impl FileSearch {
    /// Starts the worker. `on_outcome` runs after each outcome is sent, to wake the UI.
    pub fn spawn(on_outcome: impl Fn() + Send + 'static) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let (outcome_tx, outcome_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("file search".into())
            .spawn(move || {
                // Windows Search is queried from the multithreaded apartment, as Flow
                // Launcher's Explorer plugin does. From a single-threaded worker here a query
                // never returned, and a stuck query holds up the search service for every
                // program for minutes.
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                let mut worker = Worker { everything: Everything::load(), windows_search: None };
                while let Ok(first) = job_rx.recv() {
                    // Only the newest search matters; bookkeeping jobs all run.
                    let mut latest_search = None;
                    let mut pending = vec![first];
                    pending.extend(job_rx.try_iter());
                    for job in pending {
                        match job {
                            Job::Search(r) => latest_search = Some(r),
                            Job::RecordOpened { path, instance } => {
                                if let Ok(everything) = &mut worker.everything {
                                    everything.record_opened(&path, &instance);
                                }
                            }
                        }
                    }
                    let Some(request) = latest_search else { continue };
                    if outcome_tx.send(worker.handle(&request)).is_err() {
                        break;
                    }
                    on_outcome();
                }
            })
            .expect("spawn file search worker");
        Self { jobs: job_tx, outcomes: outcome_rx }
    }

    pub fn search(&self, request: SearchRequest) {
        let _ = self.jobs.send(Job::Search(request));
    }

    /// Adds one to the file's run count in Everything, which its search sorts by.
    pub fn record_opened(&self, path: &str, instance: &str) {
        let _ = self.jobs.send(Job::RecordOpened { path: path.to_string(), instance: instance.to_string() });
    }
}
