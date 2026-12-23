//! File search through Everything 1.5's SDK3 (Everything3_x64.dll, loaded from the
//! executable's folder). `file_search` runs it on its worker thread.

use crate::{file_search::FileHit, step_times};
use std::{ffi::c_void, path::PathBuf};
use windows::core::HSTRING;

/// Everything's property ids, as returned by Everything3_FindPropertyW on 1.5.
mod property {
    pub const NAME: u32 = 0;
    pub const DATE_MODIFIED: u32 = 5;
    pub const RUN_COUNT: u32 = 10;
    pub const FULL_PATH: u32 = 240;
}

/// Characters that make a query Everything search syntax rather than plain words.
const SEARCH_SYNTAX_CHARS: &[char] = &[':', '"', '|', '<', '>', '!', '*', '?'];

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

/// One of the queries a search is made of. Everything answers one at a time, whichever
/// connection they come from, and finishes a query even when its connection is closed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Query {
    /// Names starting with the text.
    StartsWith,
    /// The text anywhere in names (or paths, for text with a backslash).
    InName,
    /// Like `InName`, among files opened before.
    OpenedBefore,
    /// Every word anywhere in the path; by far the slowest.
    InPath,
    /// The text as Everything's own search syntax.
    Syntax,
}

impl Query {
    /// Most results read.
    pub fn limit(self) -> usize {
        match self {
            Query::StartsWith => 200,
            Query::InName | Query::Syntax => 500,
            Query::OpenedBefore | Query::InPath => 100,
        }
    }

    fn text(self, typed: &str) -> String {
        match self {
            Query::StartsWith => format!("startwith:\"{typed}\""),
            Query::InName | Query::Syntax => typed.to_string(),
            Query::OpenedBefore => format!("runcount:>0 {typed}"),
            Query::InPath => typed.split_whitespace().map(|word| format!("path:\"{word}\"")).collect::<Vec<_>>().join(" "),
        }
    }

    /// Everything keeps files sorted by each single property, so only a sort by two makes
    /// it sort every match: 0.6 s for a two-letter query, against 0.2 s.
    fn sorts(self) -> &'static [u32] {
        match self {
            Query::StartsWith | Query::InName | Query::InPath => &[property::DATE_MODIFIED],
            Query::OpenedBefore | Query::Syntax => &[property::RUN_COUNT, property::DATE_MODIFIED],
        }
    }
}

/// Whether the text is plain words, and not Everything's search syntax.
pub fn is_plain_words(text: &str) -> bool {
    !text.contains(SEARCH_SYNTAX_CHARS)
}

/// The SDK, and a connection to the instance last searched.
pub struct Everything {
    sdk: Sdk,
    connection: Option<Connection>,
}

impl Everything {
    /// Loads the SDK; fails when the DLL is missing.
    pub fn load() -> Result<Self, String> {
        Ok(Self { sdk: Sdk::load()?, connection: None })
    }

    fn connect(&mut self, instance: &str) -> Result<*mut c_void, String> {
        match &self.connection {
            Some(c) if c.instance == instance => return Ok(c.client),
            _ => self.drop_connection(),
        }
        let name = HSTRING::from(instance);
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
    fn run(&self, client: *mut c_void, text: &str, sorts: &[u32], limit: usize) -> Option<Vec<FileHit>> {
        let sdk = &self.sdk;
        unsafe {
            let state = (sdk.create_search_state)();
            if state.is_null() {
                return None;
            }
            let text = HSTRING::from(text);
            (sdk.set_search_text)(state, text.as_ptr());
            for &sort in sorts {
                (sdk.add_search_sort)(state, sort, 0);
            }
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

    /// The files and folders `query` finds for the typed `text` outside `excluded_paths`.
    /// Fails when the instance is not running or the connection is lost.
    pub fn search(&mut self, query: Query, text: &str, excluded_paths: &[String], instance: &str) -> Result<Vec<FileHit>, String> {
        let client = self.connect(instance)?;
        let exclusions: String = excluded_paths.iter().map(|path| format!(" !\"{path}\"")).collect();
        let found = self.run(client, &format!("{}{exclusions}", query.text(text)), query.sorts(), query.limit());
        step_times::ended(match query {
            Query::StartsWith => "names starting with it found",
            Query::InName => "names holding it found",
            Query::OpenedBefore => "opened files found",
            Query::InPath => "paths found",
            Query::Syntax => "syntax search done",
        });
        found.ok_or_else(|| {
            self.drop_connection();
            "lost connection to Everything".into()
        })
    }

    /// Adds one to the file's run count in Everything, which the search sorts by.
    pub fn record_opened(&mut self, path: &str, instance: &str) {
        if let Ok(client) = self.connect(instance) {
            unsafe { (self.sdk.inc_run_count)(client, HSTRING::from(path).as_ptr()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_in_everything_syntax() {
        assert_eq!(Query::StartsWith.text("my note"), "startwith:\"my note\"");
        assert_eq!(Query::InName.text("my note"), "my note");
        assert_eq!(Query::OpenedBefore.text("my note"), "runcount:>0 my note");
        assert_eq!(Query::InPath.text("my note"), "path:\"my\" path:\"note\"");
    }

    #[test]
    fn plain_words_and_search_syntax() {
        assert!(is_plain_words("my note") && is_plain_words("projects\\la"));
        assert!(!is_plain_words("ext:txt") && !is_plain_words("*.rs"));
    }
}
