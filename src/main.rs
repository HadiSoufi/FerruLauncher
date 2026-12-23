#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod answers;
mod api_key;
mod config;
mod dismiss;
mod event_log;
mod everything;
mod file_search;
mod glass;
mod hotkey;
mod icons;
mod ranking;
mod shell;
mod shortcut;
mod signal;
mod steam;
mod step_times;
mod test_control;
mod ui;
mod window;
mod windows_search;

use eframe::egui;
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::{CreateEventW, CreateMutexW, INFINITE, SetEvent, WaitForSingleObject},
    },
    core::w,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};

/// Command-line usage:
///   ferrulauncher            start in the background (does nothing if already running)
///   ferrulauncher --show     start and show the window straight away
///   ferrulauncher --toggle   show or hide the running launcher
///   ferrulauncher --no-hotkeys   start without the global hotkeys (for testing beside another launcher)
///   ferrulauncher --show --query TEXT   show with TEXT already typed (for testing)
///   ferrulauncher --test --at X,Y --data-dir DIR
///       test mode, driven through `test_control` (see tools/drive.py): a separate
///       instance with its own data, no hotkeys, shown at screen pixel X,Y; it never
///       takes focus, never hides by itself, and ignores the real mouse and keyboard
fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value_of = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
    let show_on_start = args.iter().any(|a| a == "--show");
    let toggle_running = args.iter().any(|a| a == "--toggle");
    let first_query = value_of("--query");
    let test_mode = args.iter().any(|a| a == "--test").then(|| ui::TestMode {
        position: value_of("--at")
            .and_then(|at| {
                let (x, y) = at.split_once(',')?;
                Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
            })
            .unwrap_or((100, 100)),
    });
    if test_mode.is_some() {
        step_times::start();
        api_key::keep_in_memory_only(std::env::var("LAUNCHER_TEST_API_KEY").ok().filter(|key| !key.is_empty()));
        let dir = value_of("--data-dir").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("launcher-test"));
        let _ = std::fs::create_dir_all(&dir);
        config::use_data_dir(dir);
    }
    let hotkeys_enabled = test_mode.is_none() && !args.iter().any(|a| a == "--no-hotkeys");
    let (instance_name, toggle_name) = if test_mode.is_some() {
        (w!("Local\\FerruLauncher.Test.SingleInstance"), w!("Local\\FerruLauncher.Test.Toggle"))
    } else {
        (w!("Local\\FerruLauncher.SingleInstance"), w!("Local\\FerruLauncher.Toggle"))
    };

    unsafe {
        let _instance_lock = CreateMutexW(None, false, instance_name);
        let already_running = GetLastError() == ERROR_ALREADY_EXISTS;
        let toggle_event = CreateEventW(None, false, false, toggle_name).expect("create the toggle event");
        if already_running {
            if toggle_running || show_on_start {
                // This process was started by the user, so it may hand the running
                // launcher permission to take focus.
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = SetEvent(toggle_event);
            }
            return Ok(());
        }
        let event_handle = toggle_event.0 as usize;
        std::thread::spawn(move || {
            let event = windows::Win32::Foundation::HANDLE(event_handle as *mut _);
            loop {
                WaitForSingleObject(event, INFINITE);
                signal::request_toggle(signal::ToggleSource::SecondCopy);
            }
        });
    }

    let config = config::Config::load();
    if hotkeys_enabled {
        hotkey::spawn(&config.hotkeys);
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FerruLauncher")
            .with_inner_size([ui::window_width(config.appearance.width), 120.0])
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_visible(false),
        ..Default::default()
    };
    eframe::run_native(
        "FerruLauncher",
        options,
        Box::new(move |cc| Ok(Box::new(ui::LauncherApp::new(cc, config, show_on_start, first_query, test_mode)))),
    )
}
