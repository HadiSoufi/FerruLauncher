//! `events.log` in the data folder: a line for every show, hide and focus outcome, so
//! misbehaviour in everyday use can be read back afterwards. Past `LARGEST_LOG` bytes the
//! file is renamed to `events.previous.log` and started afresh.

use crate::config;
use std::{
    fmt::Display,
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    sync::{OnceLock, mpsc},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, SYSTEMTIME},
        System::{
            SystemInformation::GetLocalTime,
            Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
        },
        UI::WindowsAndMessaging::{GetClassNameW, GetWindowThreadProcessId},
    },
    core::PWSTR,
};

const LARGEST_LOG: u64 = 512 * 1024;

fn log_path() -> PathBuf {
    config::data_dir().join("events.log")
}

type Line = Box<dyn FnOnce() -> String + Send>;

static WRITER: OnceLock<mpsc::Sender<(SYSTEMTIME, Line)>> = OnceLock::new();

/// Appends a line, prefixed with the local date and time to the millisecond. The file is
/// written on a thread of its own, so callers never wait on the disk.
pub fn write(line: impl Display) {
    let line = line.to_string();
    write_later(move || line);
}

/// Like `write`, with the line worked out on the log's thread: for the keyboard hook,
/// which Windows removes if it takes too long to return.
pub fn write_later(line: impl FnOnce() -> String + Send + 'static) {
    let now = unsafe { GetLocalTime() };
    let writer = WRITER.get_or_init(|| {
        let (lines, incoming) = mpsc::channel::<(SYSTEMTIME, Line)>();
        std::thread::Builder::new()
            .name("event log".into())
            .spawn(move || {
                for (at, line) in incoming {
                    append(at, &line());
                }
            })
            .expect("spawn event log thread");
        lines
    });
    let _ = writer.send((now, Box::new(line)));
}

fn append(t: SYSTEMTIME, line: &str) {
    let path = log_path();
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LARGEST_LOG) {
        let _ = std::fs::rename(&path, path.with_file_name("events.previous.log"));
    }
    let stamped = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}  {line}\n",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    );
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(stamped.as_bytes());
    }
}

/// The owning program and the window's class, such as `explorer.exe (Shell_TrayWnd)`.
pub fn describe_window(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return "no window".into();
    }
    let mut class = [0u16; 128];
    let length = unsafe { GetClassNameW(hwnd, &mut class) };
    format!("{} ({})", program_of(hwnd), String::from_utf16_lossy(&class[..length.max(0) as usize]))
}

/// The file name of the program that owns a window, such as `chrome.exe`; "no window"
/// for a null handle and "an unreadable process" when Windows refuses to say.
pub fn program_of(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return "no window".into();
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return "an unreadable process".into();
        };
        let mut buffer = [0u16; 512];
        let mut length = buffer.len() as u32;
        let read = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length);
        let _ = CloseHandle(process);
        if read.is_err() {
            return "an unreadable process".into();
        }
        let full = String::from_utf16_lossy(&buffer[..length as usize]);
        full.rsplit('\\').next().unwrap_or(&full).to_string()
    }
}
