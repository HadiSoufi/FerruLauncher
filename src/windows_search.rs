//! File search through the Windows Search index (its SystemIndex catalog), queried with
//! SQL over OLE DB. Used when Everything is turned off or cannot be reached.

use crate::file_search::FileHit;
use std::mem::offset_of;
use windows::{
    Win32::System::{
        Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        Search::{
            DBACCESSOR_ROWDATA, DBBINDING, DBMEMOWNER_CLIENTOWNED, DBPARAMIO_NOTPARAM, DBPART_LENGTH,
            DBPART_STATUS, DBPART_VALUE, DBSTATUS_S_OK, DBTYPE_WSTR, HACCESSOR, IAccessor, ICommand, ICommandText,
            IDBCreateCommand, IDBCreateSession, IDBInitialize, IDataInitialize, IRowset, MSDAINITIALIZE,
        },
    },
    core::{GUID, HSTRING, IUnknown, Interface},
};

/// The command dialect that lets the provider pick its own (OLE DB's DBGUID_DEFAULT).
const DBGUID_DEFAULT: GUID = GUID::from_u128(0xc8b521fb_5cf3_11ce_ade5_00aa0044773d);
const CONNECTION: &str = "Provider=Search.CollatorDSO;Extended Properties='Application=Windows';";
/// What System.ItemType holds for a folder.
const FOLDER_ITEM_TYPE: &str = "Directory";
/// Rows asked of the provider at a time.
const ROWS_PER_FETCH: usize = 32;
/// Most results whose words are only in their folders' names, beside the name matches.
const PATH_MATCH_LIMIT: usize = 100;

/// A session with the Windows Search provider.
pub struct WindowsSearch {
    commands: IDBCreateCommand,
}

/// One result row as the accessor writes it: each column's status, length in bytes and
/// text. A longer value comes back truncated, with a status other than OK.
#[repr(C)]
struct Row {
    path_status: u32,
    path_bytes: usize,
    path: [u16; 1024],
    name_status: u32,
    name_bytes: usize,
    name: [u16; 512],
    item_type_status: u32,
    item_type_bytes: usize,
    item_type: [u16; 64],
}

fn text_of(status: u32, bytes: usize, text: &[u16]) -> Option<String> {
    (status == DBSTATUS_S_OK.0 as u32).then(|| String::from_utf16_lossy(&text[..(bytes / 2).min(text.len())]))
}

fn describe(error: windows::core::Error) -> String {
    let message = error.message();
    if message.is_empty() { format!("Windows Search failed ({})", error.code()) } else { format!("Windows Search: {message}") }
}

impl WindowsSearch {
    pub fn connect() -> Result<Self, String> {
        unsafe {
            let initializer: IDataInitialize = CoCreateInstance(&MSDAINITIALIZE, None, CLSCTX_INPROC_SERVER).map_err(describe)?;
            let mut source: Option<IUnknown> = None;
            initializer
                .GetDataSource(None, CLSCTX_INPROC_SERVER.0, &HSTRING::from(CONNECTION), &IDBInitialize::IID, &mut source)
                .map_err(describe)?;
            let source: IDBInitialize = source.ok_or("Windows Search returned no data source")?.cast().map_err(describe)?;
            source.Initialize().map_err(describe)?;
            let sessions: IDBCreateSession = source.cast().map_err(describe)?;
            let commands: IDBCreateCommand =
                sessions.CreateSession(None, &IDBCreateCommand::IID).map_err(describe)?.cast().map_err(describe)?;
            Ok(Self { commands })
        }
    }

    /// Files and folders for `text` (see `queries`), in no particular order.
    pub fn search(&self, text: &str, limit: usize) -> Result<Vec<FileHit>, String> {
        let mut hits = Vec::new();
        for (sql, most) in queries(text, limit) {
            hits.extend(self.run(&sql, most)?);
        }
        let mut seen = std::collections::HashSet::new();
        hits.retain(|hit| seen.insert(hit.full_path.to_lowercase()));
        Ok(hits)
    }

    fn run(&self, sql: &str, limit: usize) -> Result<Vec<FileHit>, String> {
        unsafe {
            let command: ICommandText =
                self.commands.CreateCommand(None, &ICommandText::IID).map_err(describe)?.cast().map_err(describe)?;
            command.SetCommandText(&DBGUID_DEFAULT, &HSTRING::from(sql)).map_err(describe)?;
            let command: ICommand = command.cast().map_err(describe)?;
            let mut rowset: Option<IUnknown> = None;
            command.Execute(None, &IRowset::IID, None, None, Some(&mut rowset)).map_err(describe)?;
            let rowset: IRowset = rowset.ok_or("Windows Search returned no rows")?.cast().map_err(describe)?;
            read_rows(&rowset, limit)
        }
    }
}

unsafe fn read_rows(rowset: &IRowset, limit: usize) -> Result<Vec<FileHit>, String> {
    let binding = |column: usize, value: usize, bytes: usize, status: usize, max_bytes: usize| DBBINDING {
        iOrdinal: column,
        obValue: value,
        obLength: bytes,
        obStatus: status,
        dwPart: (DBPART_VALUE.0 | DBPART_LENGTH.0 | DBPART_STATUS.0) as u32,
        dwMemOwner: DBMEMOWNER_CLIENTOWNED.0 as u32,
        eParamIO: DBPARAMIO_NOTPARAM.0 as u32,
        cbMaxLen: max_bytes,
        wType: DBTYPE_WSTR.0 as u16,
        ..Default::default()
    };
    // The columns of `query_sql`'s SELECT, in order.
    let bindings = [
        binding(1, offset_of!(Row, path), offset_of!(Row, path_bytes), offset_of!(Row, path_status), size_of::<[u16; 1024]>()),
        binding(2, offset_of!(Row, name), offset_of!(Row, name_bytes), offset_of!(Row, name_status), size_of::<[u16; 512]>()),
        binding(
            3,
            offset_of!(Row, item_type),
            offset_of!(Row, item_type_bytes),
            offset_of!(Row, item_type_status),
            size_of::<[u16; 64]>(),
        ),
    ];
    unsafe {
        let accessors: IAccessor = rowset.cast().map_err(describe)?;
        let mut accessor = HACCESSOR::default();
        accessors
            .CreateAccessor(DBACCESSOR_ROWDATA.0 as u32, bindings.len(), bindings.as_ptr(), size_of::<Row>(), &mut accessor, None)
            .map_err(describe)?;
        let mut hits = Vec::new();
        let mut row: Box<Row> = Box::new(std::mem::zeroed());
        let result = loop {
            if hits.len() >= limit {
                break Ok(());
            }
            let mut handles = [0usize; ROWS_PER_FETCH];
            let mut handles_at = handles.as_mut_ptr();
            let mut obtained = 0usize;
            let wanted = ROWS_PER_FETCH.min(limit - hits.len());
            // The generated wrapper takes the handle array's length from a slice of
            // pointers, so the method is called through the vtable instead.
            let fetched = (rowset.vtable().GetNextRows)(rowset.as_raw(), 0, 0, wanted as isize, &mut obtained, &mut handles_at);
            if fetched.is_err() {
                break Err(describe(fetched.into()));
            }
            for &handle in &handles[..obtained] {
                if rowset.GetData(handle, accessor, (&mut *row as *mut Row).cast()).is_err() {
                    continue;
                }
                let (Some(full_path), Some(name)) = (
                    text_of(row.path_status, row.path_bytes, &row.path),
                    text_of(row.name_status, row.name_bytes, &row.name),
                ) else {
                    continue;
                };
                let item_type = text_of(row.item_type_status, row.item_type_bytes, &row.item_type).unwrap_or_default();
                hits.push(FileHit { name, full_path, is_folder: item_type == FOLDER_ITEM_TYPE, opened_count: 0 });
            }
            if obtained > 0 {
                let _ = rowset.ReleaseRows(obtained, handles.as_ptr(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut());
            }
            // Fewer rows than asked for means the end of the results.
            if obtained < wanted {
                break Ok(());
            }
        };
        let _ = accessors.ReleaseAccessor(accessor, None);
        result.map(|()| hits)
    }
}

/// The SQL queries for `text`, each with the most rows to read from it. Every query
/// matches words through the index of words in names and folder paths (CONTAINS), which
/// finds a word by its start. A query without one reads the whole index: LIKE '%text%'
/// took up to 4 minutes here, and SCOPE='file:' alone over 6, holding up every other
/// client's queries meanwhile. Each query takes about 70 ms; ordering the rows (by
/// System.Search.Rank) added 40 to 80, and the launcher ranks them itself.
///
/// A typed folder path ("D:\Projects\la") finds what is inside that folder by the rest of
/// what was typed, or lists the folder when nothing follows its last backslash. Otherwise
/// every word must start a word in the name; and separately, up to `PATH_MATCH_LIMIT`
/// items where each word starts a word in the name or in a folder above it.
fn queries(text: &str, limit: usize) -> Vec<(String, usize)> {
    let select = |condition: String, most: usize| {
        (
            format!(
                "SELECT TOP {most} System.ItemPathDisplay, System.FileName, System.ItemType FROM SystemIndex \
                 WHERE SCOPE='file:' AND {condition}"
            ),
            most,
        )
    };
    let text = text.trim();
    if let Some((folder, rest)) = typed_folder(text) {
        let folder = folder.replace('\'', "''");
        let words = index_words(rest);
        let condition = if words.is_empty() {
            format!("DIRECTORY='file:{folder}'")
        } else {
            format!("SCOPE='file:{folder}' AND CONTAINS(System.FileName, '{}')", prefixes(&words))
        };
        return vec![select(condition, limit)];
    }
    let words = index_words(text);
    if words.is_empty() {
        return Vec::new();
    }
    let in_name_or_folders: Vec<String> = words
        .iter()
        .map(|word| {
            let prefix = prefixes(std::slice::from_ref(word));
            format!("(CONTAINS(System.FileName, '{prefix}') OR CONTAINS(System.ItemFolderPathDisplay, '{prefix}'))")
        })
        .collect();
    vec![
        select(format!("CONTAINS(System.FileName, '{}')", prefixes(&words)), limit),
        select(in_name_or_folders.join(" AND "), PATH_MATCH_LIMIT),
    ]
}

/// `"word*" AND "word*"`: each word as the start of a word.
fn prefixes(words: &[String]) -> String {
    words.iter().map(|word| format!("\"{word}*\"")).collect::<Vec<_>>().join(" AND ")
}

/// A typed path starting with a drive ("D:\Projects\la"): the folder before its last
/// backslash, and what follows it.
fn typed_folder(text: &str) -> Option<(&str, &str)> {
    let mut chars = text.chars();
    let starts_with_drive = chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && text[1..].starts_with(":\\");
    if !starts_with_drive {
        return None;
    }
    let (folder, rest) = text.rsplit_once('\\')?;
    // "D:" alone is the drive's current folder; its root is "D:\".
    Some((if folder.len() == 2 { &text[..3] } else { folder }, rest))
}

/// The words of `text`, split at spaces and backslashes, as they can go in a CONTAINS
/// phrase inside single quotes: without quotes, wildcards and colons.
fn index_words(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c == '\\')
        .map(|word| word.chars().filter(|c| !matches!(c, '"' | '\'' | '*' | '?' | '(' | ')' | ':')).collect::<String>())
        .filter(|word| !word.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_match_names_and_separately_paths() {
        let queries = queries("calc rs", 50);
        assert_eq!(queries.len(), 2);
        assert!(queries[0].0.contains("CONTAINS(System.FileName, '\"calc*\" AND \"rs*\"')"), "{}", queries[0].0);
        assert!(queries[0].0.starts_with("SELECT TOP 50 "), "{}", queries[0].0);
        assert!(queries[1].0.contains("CONTAINS(System.ItemFolderPathDisplay, '\"rs*\"')"), "{}", queries[1].0);
        assert_eq!(queries[1].1, PATH_MATCH_LIMIT);
    }

    #[test]
    fn a_typed_folder_is_searched_inside() {
        let queries = queries("D:\\Projects\\la", 10);
        assert_eq!(queries.len(), 1);
        assert!(queries[0].0.contains("SCOPE='file:D:\\Projects' AND CONTAINS(System.FileName, '\"la*\"')"), "{}", queries[0].0);
        assert!(queries_for_listing("D:\\Projects\\").contains("DIRECTORY='file:D:\\Projects'"));
        assert!(queries_for_listing("D:\\").contains("DIRECTORY='file:D:\\'"));
    }

    fn queries_for_listing(text: &str) -> String {
        queries(text, 10).remove(0).0
    }

    #[test]
    fn a_path_without_a_drive_is_searched_by_its_words() {
        let queries = queries("projects\\launcher", 10);
        assert!(queries[0].0.contains("'\"projects*\" AND \"launcher*\"'"), "{}", queries[0].0);
    }

    #[test]
    fn quotes_and_wildcards_cannot_break_out() {
        assert_eq!(index_words("it's \"a*b?\" c:"), vec!["its", "ab", "c"]);
        assert!(queries("\"\" ' *", 10).is_empty());
        assert!(queries("D:\\it's\\", 10)[0].0.contains("DIRECTORY='file:D:\\it''s'"));
    }

    /// Runs a query against this computer's own index: `cargo test -- --ignored windows_search`.
    #[test]
    #[ignore]
    fn windows_search_finds_files_here() {
        crate::shell::init_com_for_this_thread();
        let started = std::time::Instant::now();
        let search = WindowsSearch::connect().expect("connect");
        println!("connected in {:?}", started.elapsed());
        for query in ["calc", "launcher", "readme", "calc rs", "projects launcher", "D:\\Projects\\", "D:\\Projects\\la", "zzzqqqxxnothing"] {
            let started = std::time::Instant::now();
            let hits = search.search(query, 120).expect("search");
            println!("{query:?}: {} hits in {:?}", hits.len(), started.elapsed());
            for hit in hits.iter().take(4) {
                println!("    {}{}  ({})", hit.name, if hit.is_folder { " [folder]" } else { "" }, hit.full_path);
            }
        }
    }
}
