//! Installed Steam games, read from Steam's own files: the library folders listed in
//! `steamapps\libraryfolders.vdf`, and in each library's `steamapps` folder one
//! `appmanifest_<app id>.acf` per installed game. Both files are Valve's text "VDF"
//! format: quoted keys, each followed by a quoted value or a `{ ... }` section.

use crate::{config::LaunchTarget, shell::InstalledApp};
use std::{
    fs,
    path::{Path, PathBuf},
};
use windows::{
    Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
    core::w,
};

/// Apps with manifests that are not something to launch.
const NOT_LAUNCHABLE: &[(u32, &str)] = &[(228980, "Steamworks Common Redistributables")];

/// Bit of a manifest's `StateFlags` set once the game is fully installed (it stays set
/// while an update is waiting).
const FULLY_INSTALLED: u32 = 4;

/// Steam's own folder, from the `SteamPath` value Steam keeps in the registry. Steam
/// writes it with forward slashes, which the Shell's path parser rejects.
fn steam_folder() -> Option<PathBuf> {
    let mut buffer = [0u16; 512];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Valve\\Steam"),
            w!("SteamPath"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if read.is_err() {
        return None;
    }
    let length = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buffer[..length]).replace('/', "\\")))
}

/// Every installed game in every Steam library, by the name Steam shows.
pub fn list_installed_games() -> Vec<InstalledApp> {
    let Some(steam) = steam_folder() else { return Vec::new() };
    let mut games = Vec::new();
    for library in library_folders(&steam) {
        let Ok(entries) = fs::read_dir(library.join("steamapps")) else { continue };
        for entry in entries.flatten() {
            let file_name = entry.file_name().to_string_lossy().to_lowercase();
            if file_name.starts_with("appmanifest_")
                && file_name.ends_with(".acf")
                && let Some(game) = read_manifest(&entry.path())
            {
                games.push(game);
            }
        }
    }
    games.sort_by_key(|g| g.name.to_lowercase());
    games
}

/// The libraries in `libraryfolders.vdf`; Steam's own folder if the file is missing.
fn library_folders(steam: &Path) -> Vec<PathBuf> {
    let file = fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")).unwrap_or_default();
    let listed: Vec<PathBuf> = parse(&file)
        .get("libraryfolders")
        .map_or(&[][..], Vdf::entries)
        .iter()
        .filter_map(|(_, folder)| folder.text("path"))
        .map(PathBuf::from)
        .collect();
    if listed.is_empty() { vec![steam.to_path_buf()] } else { listed }
}

fn read_manifest(path: &Path) -> Option<InstalledApp> {
    let root = parse(&fs::read_to_string(path).ok()?);
    let state = root.get("AppState")?;
    let app_id: u32 = state.text("appid")?.parse().ok()?;
    let name = state.text("name")?.to_string();
    let state_flags: u32 = state.text("StateFlags").and_then(|f| f.parse().ok()).unwrap_or(0);
    if state_flags & FULLY_INSTALLED == 0 || NOT_LAUNCHABLE.iter().any(|(id, _)| *id == app_id) {
        return None;
    }
    let location = state.text("installdir").and_then(|folder| Some(path.parent()?.join("common").join(folder)));
    Some(InstalledApp { name, target: LaunchTarget::SteamGame { app_id }, location: location.map(|l| l.display().to_string()) })
}

/// The game's own program in its install folder: the shallowest executable, up to three
/// folders down, named like the install folder or the game; otherwise the only one at the
/// top that is not a helper (crash reporter, installer, uninstaller). Steam's launch
/// settings are in its binary app cache, which is not read.
pub fn game_executable(app_id: u32) -> Option<PathBuf> {
    const HELPER_NAME_PARTS: &[&str] = &["crash", "unins", "setup", "redist", "prereq", "anticheat", "battleye", "vc_"];
    let steam = steam_folder()?;
    let manifest = library_folders(&steam)
        .into_iter()
        .map(|library| library.join("steamapps").join(format!("appmanifest_{app_id}.acf")))
        .find(|path| path.is_file())?;
    let root = parse(&fs::read_to_string(&manifest).ok()?);
    let state = root.get("AppState")?;
    let install_folder = state.text("installdir")?;
    let folder = manifest.parent()?.join("common").join(install_folder);
    let letters = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let names = [letters(install_folder), letters(state.text("name").unwrap_or_default())];
    const FOLDERS_DOWN: usize = 3;
    let stem = |path: &PathBuf| path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut level = vec![folder];
    let mut top_executables = None;
    for _ in 0..=FOLDERS_DOWN {
        let (mut executables, mut folders) = (Vec::new(), Vec::new());
        for entry in level.iter().filter_map(|f| fs::read_dir(f).ok()).flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
                executables.push(path);
            }
        }
        if let Some(named) = executables.iter().find(|exe| names.contains(&letters(&stem(exe)))) {
            return Some(named.clone());
        }
        top_executables.get_or_insert(executables);
        level = folders;
    }
    let mut programs =
        top_executables?.into_iter().filter(|exe| !HELPER_NAME_PARTS.iter().any(|part| stem(exe).contains(part)));
    match (programs.next(), programs.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

/// The game's small icon, which Steam caches as `appcache\librarycache\<app id>\<sha1>.jpg`
/// (the folder's other images have plain names: header.jpg, logo.png, ...).
pub fn icon_file(app_id: u32) -> Option<PathBuf> {
    let folder = steam_folder()?.join("appcache").join("librarycache").join(app_id.to_string());
    fs::read_dir(folder).ok()?.flatten().map(|entry| entry.path()).find(|path| {
        let is_jpg = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg"));
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        is_jpg && stem.len() == 40 && stem.chars().all(|c| c.is_ascii_hexdigit())
    })
}

/// A VDF value: text, or a section of keyed values.
enum Vdf {
    Text(String),
    Section(Vec<(String, Vdf)>),
}

impl Vdf {
    fn entries(&self) -> &[(String, Vdf)] {
        match self {
            Vdf::Section(entries) => entries,
            Vdf::Text(_) => &[],
        }
    }

    /// The value under `key` in this section (keys compare without case).
    fn get(&self, key: &str) -> Option<&Vdf> {
        self.entries().iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, value)| value)
    }

    fn text(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Vdf::Text(text) => Some(text),
            Vdf::Section(_) => None,
        }
    }
}

enum Token {
    Text(String),
    Open,
    Close,
}

fn tokens(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => tokens.push(Token::Open),
            '}' => tokens.push(Token::Close),
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut value = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => value.push('\n'),
                            Some('t') => value.push('\t'),
                            Some(other) => value.push(other),
                            None => break,
                        },
                        other => value.push(other),
                    }
                }
                tokens.push(Token::Text(value));
            }
            _ => {}
        }
    }
    tokens
}

/// The whole file, as one section.
fn parse(text: &str) -> Vdf {
    Vdf::Section(parse_section(&mut tokens(text).into_iter()))
}

/// Reads `key value` and `key { ... }` pairs until a closing brace or the end.
fn parse_section(tokens: &mut impl Iterator<Item = Token>) -> Vec<(String, Vdf)> {
    let mut entries = Vec::new();
    while let Some(token) = tokens.next() {
        let key = match token {
            Token::Text(key) => key,
            Token::Close => break,
            Token::Open => continue,
        };
        match tokens.next() {
            Some(Token::Text(value)) => entries.push((key, Vdf::Text(value))),
            Some(Token::Open) => entries.push((key, Vdf::Section(parse_section(tokens)))),
            Some(Token::Close) | None => break,
        }
    }
    entries
}

