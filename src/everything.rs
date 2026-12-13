//! File search through Everything 1.5's SDK3 (Everything3_x64.dll, loaded from the
//! executable's folder). Searches run on a worker thread; a newer query replaces
//! any older one still waiting.

use std::{
    ffi::c_void,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
};

/// Everything's property ids, as returned by Everything3_FindPropertyW on 1.5.
mod property {
    pub const NAME: u32 = 0;
    pub const DATE_MODIFIED: u32 = 5;
    pub const RUN_COUNT: u32 = 10;
    pub const FULL_PATH: u32 = 240;
}

/// Characters that make a query Everything search syntax rather than plain words.
const SEARCH_SYNTAX_CHARS: &[char] = &[':', '"', '|', '<', '>', '!', '*', '?'];

#[derive(Clone, Debug)]
pub struct FileHit {
    pub name: String,
    pub full_path: String,
    pub is_folder: bool,
    pub opened_count: u32,
}

#[derive(Clone, Debug)]
pub struct SearchRequest {
    pub query_id: u64,
    pub text: String,
    pub excluded_paths: Vec<String>,
    pub instance: String,
}

pub enum SearchOutcome {
    Hits { query_id: u64, hits: Vec<FileHit> },
    /// Everything is not running, or the DLL is missing.
    Unavailable { query_id: u64, reason: String },
}

type ConnectW = unsafe extern "system" fn(*const u16) -> *mut c_void;
type DestroyClient = unsafe extern "system" fn(*mut c_void) -> i32;
type CreateSearchState = unsafe extern "system" fn() -> *mut c_void;
type DestroySearchState = unsafe extern "system" fn(*mut c_void) -> i32;
type SetSearchTextW = unsafe extern "system" fn(*mut c_void, *const u16) -> i32;
type AddSearchSort = unsafe extern "system" fn(*mut c_void, u32, i32) -> i32;
type AddSearchPropertyRequest = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type SetSearchViewportCount = unsafe extern "system" fn(*mut c_void, usize) -> i32;
type Search = unsafe extern "system" fn(*mut c_void, *mut c_void) -> *mut c_void;
type GetResultListViewportCount = unsafe extern "system" fn(*mut c_void) -> usize;
type GetResultStringW = unsafe extern "system" fn(*mut c_void, usize, *mut u16, usize) -> usize;
type GetResultRunCount = unsafe extern "system" fn(*mut c_void, usize) -> u32;
type IsFolderResult = unsafe extern "system" fn(*mut c_void, usize) -> i32;
type DestroyResultList = unsafe extern "system" fn(*mut c_void) -> i32;
type IncRunCountFromFilenameW = unsafe extern "system" fn(*mut c_void, *const u16) -> u32;

struct Sdk {
    _library: libloading::Library,
    connect: ConnectW,
    destroy_client: DestroyClient,
    create_search_state: CreateSearchState,
    destroy_search_state: DestroySearchState,
    set_search_text: SetSearchTextW,
    add_search_sort: AddSearchSort,
    add_property_request: AddSearchPropertyRequest,
    set_viewport_count: SetSearchViewportCount,
    search: Search,
    viewport_count: GetResultListViewportCount,
    result_name: GetResultStringW,
    result_full_path: GetResultStringW,
    result_run_count: GetResultRunCount,
    is_folder: IsFolderResult,
    destroy_result_list: DestroyResultList,
    inc_run_count: IncRunCountFromFilenameW,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn sdk_dll_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("Everything3_x64.dll")))
        .unwrap_or_else(|| "Everything3_x64.dll".into())
}

impl Sdk {
    fn load() -> Result<Self, String> {
        unsafe {
            let library = libloading::Library::new(sdk_dll_path())
                .map_err(|e| format!("cannot load Everything3_x64.dll: {e}"))?;
            macro_rules! sym {
                ($name:literal) => {
                    *library
                        .get(concat!($name, "\0").as_bytes())
                        .map_err(|e| format!("Everything3_x64.dll has no {}: {e}", $name))?
                };
            }
            Ok(Self {
                connect: sym!("Everything3_ConnectW"),
                destroy_client: sym!("Everything3_DestroyClient"),
                create_search_state: sym!("Everything3_CreateSearchState"),
                destroy_search_state: sym!("Everything3_DestroySearchState"),
                set_search_text: sym!("Everything3_SetSearchTextW"),
                add_search_sort: sym!("Everything3_AddSearchSort"),
                add_property_request: sym!("Everything3_AddSearchPropertyRequest"),
                set_viewport_count: sym!("Everything3_SetSearchViewportCount"),
                search: sym!("Everything3_Search"),
                viewport_count: sym!("Everything3_GetResultListViewportCount"),
                result_name: sym!("Everything3_GetResultNameW"),
                result_full_path: sym!("Everything3_GetResultFullPathNameW"),
                result_run_count: sym!("Everything3_GetResultRunCount"),
                is_folder: sym!("Everything3_IsFolderResult"),
                destroy_result_list: sym!("Everything3_DestroyResultList"),
                inc_run_count: sym!("Everything3_IncRunCountFromFilenameW"),
                _library: library,
            })
        }
    }
}

/// A connection to one Everything instance.
struct Connection {
    client: *mut c_void,
    instance: String,
}

struct Worker {
    sdk: Sdk,
    connection: Option<Connection>,
}

impl Worker {
    fn connect(&mut self, instance: &str) -> Result<*mut c_void, String> {
        if let Some(c) = &self.connection {
            if c.instance == instance {
                return Ok(c.client);
            }
            unsafe { (self.sdk.destroy_client)(c.client) };
            self.connection = None;
        }
        let name = wide(instance);
        let name_ptr = if instance.is_empty() { std::ptr::null() } else { name.as_ptr() };
        let client = unsafe { (self.sdk.connect)(name_ptr) };
        if client.is_null() {
            return Err(if instance.is_empty() {
                "Everything is not running".into()
            } else {
                format!("no Everything instance named \"{instance}\" is running")
            });
        }
        self.connection = Some(Connection { client, instance: instance.to_string() });
        Ok(client)
    }

    fn drop_connection(&mut self) {
        if let Some(c) = self.connection.take() {
            unsafe { (self.sdk.destroy_client)(c.client) };
        }
    }

    /// Runs one Everything search. `None` means the connection failed mid-search.
    fn run(&self, client: *mut c_void, text: &str, limit: usize) -> Option<Vec<FileHit>> {
        let sdk = &self.sdk;
        unsafe {
            let state = (sdk.create_search_state)();
            if state.is_null() {
                return None;
            }
            let text_w = wide(text);
            (sdk.set_search_text)(state, text_w.as_ptr());
            // Most opened first, then most recently modified.
            (sdk.add_search_sort)(state, property::RUN_COUNT, 0);
            (sdk.add_search_sort)(state, property::DATE_MODIFIED, 0);
            // Requesting any property drops the defaults, so name and path are asked for too.
            for p in [property::NAME, property::FULL_PATH, property::RUN_COUNT] {
                (sdk.add_property_request)(state, p);
            }
            (sdk.set_viewport_count)(state, limit);
            let results = (sdk.search)(client, state);
            (sdk.destroy_search_state)(state);
            if results.is_null() {
                return None;
            }
            let count = (sdk.viewport_count)(results);
            let mut buf = vec![0u16; 1024];
            let mut read = |getter: GetResultStringW, index: usize| -> String {
                let needed = getter(results, index, std::ptr::null_mut(), 0) + 1;
                if needed > buf.len() {
                    buf.resize(needed, 0);
                }
                let len = getter(results, index, buf.as_mut_ptr(), buf.len());
                String::from_utf16_lossy(&buf[..len.min(buf.len())])
            };
            let mut hits = Vec::with_capacity(count);
            for i in 0..count {
                hits.push(FileHit {
                    name: read(sdk.result_name, i),
                    full_path: read(sdk.result_full_path, i),
                    is_folder: (sdk.is_folder)(results, i) != 0,
                    opened_count: (sdk.result_run_count)(results, i),
                });
            }
            (sdk.destroy_result_list)(results);
            Some(hits)
        }
    }

    fn handle(&mut self, request: &SearchRequest) -> SearchOutcome {
        let query_id = request.query_id;
        let client = match self.connect(&request.instance) {
            Ok(c) => c,
            Err(reason) => return SearchOutcome::Unavailable { query_id, reason },
        };
        let exclusions: String = request
            .excluded_paths
            .iter()
            .filter(|p| !p.trim().is_empty())
            .map(|p| format!(" !\"{}\"", p.trim()))
            .collect();
        let text = request.text.trim();

        // Plain words: also ask for names that start with the query, so the best
        // name matches are found even when the general search has many more results.
        let plain_words = !text.contains(SEARCH_SYNTAX_CHARS);
        let mut hits = Vec::new();
        if plain_words {
            match self.run(client, &format!("startwith:\"{text}\"{exclusions}"), 60) {
                Some(h) => hits.extend(h),
                None => {
                    self.drop_connection();
                    return SearchOutcome::Unavailable { query_id, reason: "lost connection to Everything".into() };
                }
            }
        }
        match self.run(client, &format!("{text}{exclusions}"), 120) {
            Some(h) => hits.extend(h),
            None => {
                self.drop_connection();
                return SearchOutcome::Unavailable { query_id, reason: "lost connection to Everything".into() };
            }
        }
        let mut seen = std::collections::HashSet::new();
        hits.retain(|h| !h.full_path.is_empty() && seen.insert(h.full_path.to_lowercase()));
        SearchOutcome::Hits { query_id, hits }
    }
}

enum Job {
    Search(SearchRequest),
    RecordOpened { path: String, instance: String },
}

/// The UI's handle on the search worker.
pub struct EverythingSearch {
    jobs: Sender<Job>,
    pub outcomes: Receiver<SearchOutcome>,
}

impl EverythingSearch {
    /// Starts the worker. `on_outcome` runs after each outcome is sent, to wake the UI.
    pub fn spawn(on_outcome: impl Fn() + Send + 'static) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let (outcome_tx, outcome_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("everything".into())
            .spawn(move || {
                let sdk = Sdk::load();
                let mut worker = sdk.map(|sdk| Worker { sdk, connection: None });
                while let Ok(first) = job_rx.recv() {
                    // Only the newest search matters; bookkeeping jobs all run.
                    let mut latest_search = None;
                    let mut pending = vec![first];
                    pending.extend(job_rx.try_iter());
                    for job in pending {
                        match job {
                            Job::Search(r) => latest_search = Some(r),
                            Job::RecordOpened { path, instance } => {
                                if let Ok(w) = worker.as_mut() {
                                    if let Ok(client) = w.connect(&instance) {
                                        let path_w = wide(&path);
                                        unsafe { (w.sdk.inc_run_count)(client, path_w.as_ptr()) };
                                    }
                                }
                            }
                        }
                    }
                    let Some(request) = latest_search else { continue };
                    let outcome = match worker.as_mut() {
                        Ok(w) => w.handle(&request),
                        Err(reason) => {
                            SearchOutcome::Unavailable { query_id: request.query_id, reason: reason.clone() }
                        }
                    };
                    if outcome_tx.send(outcome).is_err() {
                        break;
                    }
                    on_outcome();
                }
            })
            .expect("spawn Everything worker");
        Self { jobs: job_tx, outcomes: outcome_rx }
    }

    pub fn search(&self, request: SearchRequest) {
        let _ = self.jobs.send(Job::Search(request));
    }

    /// Adds one to the file's run count in Everything, which the search sorts by.
    pub fn record_opened(&self, path: &str, instance: &str) {
        let _ = self.jobs.send(Job::RecordOpened { path: path.to_string(), instance: instance.to_string() });
    }
}
