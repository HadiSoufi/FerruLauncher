//! Windows Shell: the installed-apps list (the Applications folder that Start uses),
//! item icons, launching, and the start-with-Windows registry entry.

use crate::config::LaunchTarget;
use windows::{
    Win32::{
        Foundation::{PROPERTYKEY, SIZE},
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS,
            DeleteDC, DeleteObject, GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
        },
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree},
            Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
                RegOpenKeyExW, RegSetValueExW,
            },
        },
        UI::{
            Shell::{
                BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2,
                PropertiesSystem::PSGetPropertyKeyFromName,
                IShellItemImageFactory, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SHCreateItemFromParsingName,
                SHELLEXECUTEINFOW, SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY,
                SIGDN_PARENTRELATIVEPARSING, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_THUMBNAILONLY,
                ShellExecuteExW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{HSTRING, Interface, PCWSTR},
};

/// One entry of the Applications folder.
#[derive(Clone, Debug)]
pub struct InstalledApp {
    pub name: String,
    pub target: LaunchTarget,
    /// Where it is installed: the program a shortcut starts, a Store app's package folder,
    /// or a Steam game's folder.
    pub location: Option<String>,
}

/// File types listed in Start's folders that are documents, not apps.
const NON_APP_EXTENSIONS: &[&str] = &[".txt", ".htm", ".html", ".chm", ".pdf", ".rtf", ".url", ".md"];

pub fn init_com_for_this_thread() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

fn display_name(item: &IShellItem, kind: SIGDN) -> Option<String> {
    unsafe {
        let pwstr = item.GetDisplayName(kind).ok()?;
        let text = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        text
    }
}

/// The property named `name` (such as "System.Link.TargetParsingPath").
fn property_key(name: &str) -> Option<PROPERTYKEY> {
    let mut key = PROPERTYKEY::default();
    unsafe { PSGetPropertyKeyFromName(&HSTRING::from(name), &mut key) }.ok().map(|()| key)
}

fn string_property(item: &IShellItem2, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let pwstr = item.GetString(key).ok()?;
        let text = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        text.filter(|t| !t.is_empty())
    }
}

fn is_listed_as_app(name: &str, parsing_name: &str) -> bool {
    let parsing_lower = parsing_name.to_lowercase();
    let name_lower = name.to_lowercase();
    !name_lower.starts_with("uninstall")
        && !NON_APP_EXTENSIONS.iter().any(|ext| parsing_lower.ends_with(ext))
}

/// Every app in the Applications folder: Store apps and Start menu shortcuts alike.
/// Call from a thread that has COM initialised.
pub fn list_installed_apps() -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    // A desktop app's entry is a shortcut, which names the program it starts; a Store
    // app's entry names its package folder.
    let location_keys: Vec<PROPERTYKEY> =
        ["System.Link.TargetParsingPath", "System.AppUserModel.PackageInstallPath"].into_iter().filter_map(property_key).collect();
    unsafe {
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else {
            return apps;
        };
        let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else {
            return apps;
        };
        loop {
            let mut batch: [Option<IShellItem>; 64] = std::array::from_fn(|_| None);
            let mut fetched = 0u32;
            let _ = items.Next(&mut batch, Some(&mut fetched));
            if fetched == 0 {
                break;
            }
            for item in batch.iter().take(fetched as usize).flatten() {
                let (Some(name), Some(parsing_name)) = (
                    display_name(item, SIGDN_NORMALDISPLAY),
                    display_name(item, SIGDN_PARENTRELATIVEPARSING),
                ) else {
                    continue;
                };
                if is_listed_as_app(&name, &parsing_name) {
                    let location = item
                        .cast::<IShellItem2>()
                        .ok()
                        .and_then(|item| location_keys.iter().find_map(|key| string_property(&item, key)));
                    apps.push(InstalledApp { name, target: LaunchTarget::App { parsing_name }, location });
                }
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name) && a.target == b.target);
    apps
}

/// An icon as straight (non-premultiplied) RGBA pixels.
pub struct IconPixels {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// The item's icon at about `size` pixels. Call from a thread that has COM initialised.
pub fn load_icon(target: &LaunchTarget, size: i32) -> Option<IconPixels> {
    // A Steam game's icon is a picture file, so it is the file's thumbnail. For other
    // items only the icon is asked for: thumbnails of images and videos can take much
    // longer to make.
    let (path, kind) = match target {
        LaunchTarget::SteamGame { app_id } => (crate::steam::icon_file(*app_id)?.to_string_lossy().to_string(), SIIGBF_THUMBNAILONLY),
        _ => (target.shell_path(), SIIGBF_ICONONLY),
    };
    unsafe {
        let path = HSTRING::from(path);
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&path, None).ok()?;
        let bitmap = factory.GetImage(SIZE { cx: size, cy: size }, kind | SIIGBF_BIGGERSIZEOK).ok()?;
        let pixels = bitmap_to_rgba(bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        pixels
    }
}

unsafe fn bitmap_to_rgba(bitmap: HBITMAP) -> Option<IconPixels> {
    unsafe {
        let mut info = BITMAP::default();
        if GetObjectW(HGDIOBJ(bitmap.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as *mut _)) == 0 {
            return None;
        }
        let (width, height) = (info.bmWidth as usize, info.bmHeight as usize);
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // negative: rows top to bottom
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; width * height * 4];
        let dc = CreateCompatibleDC(None);
        let rows = GetDIBits(dc, bitmap, 0, height as u32, Some(bgra.as_mut_ptr() as *mut _), &mut header, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        if rows == 0 {
            return None;
        }
        // The Shell returns premultiplied BGRA; some icons have no alpha at all.
        let has_alpha = bgra.chunks_exact(4).any(|px| px[3] != 0);
        let mut rgba = Vec::with_capacity(bgra.len());
        for px in bgra.chunks_exact(4) {
            let (b, g, r, a) = (px[0], px[1], px[2], if has_alpha { px[3] } else { 255 });
            let unpremultiply = |c: u8| if a == 0 || !has_alpha { c } else { ((c as u32 * 255) / a as u32).min(255) as u8 };
            rgba.extend_from_slice(&[unpremultiply(r), unpremultiply(g), unpremultiply(b), a]);
        }
        Some(IconPixels { width, height, rgba })
    }
}

fn shell_execute(file: &str, parameters: Option<&str>, verb: Option<&str>) -> bool {
    let file = HSTRING::from(file);
    let parameters = parameters.map(HSTRING::from);
    let verb = verb.map(HSTRING::from);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: parameters.as_ref().map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
        lpVerb: verb.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info).is_ok() }
}

pub fn launch(target: &LaunchTarget) -> bool {
    shell_execute(&target.shell_path(), None, None)
}

pub fn launch_as_admin(target: &LaunchTarget) -> bool {
    shell_execute(&target.shell_path(), None, Some("runas"))
}

/// Opens Explorer at the item's folder with the item selected.
pub fn reveal_in_explorer(target: &LaunchTarget) -> bool {
    match target.file_path() {
        Some(path) => shell_execute("explorer.exe", Some(&format!("/select,\"{path}\"")), None),
        None => false,
    }
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE_NAME: &str = "Launcher";

/// Adds or removes this executable from the current user's Run key.
pub fn set_start_with_windows(enabled: bool) {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(RUN_KEY), None, KEY_SET_VALUE, &mut key).is_err() {
            return;
        }
        let value_name = HSTRING::from(RUN_VALUE_NAME);
        if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let command = format!("\"{}\"", exe.display());
                let data: Vec<u8> = command
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .flat_map(u16::to_le_bytes)
                    .collect();
                let _ = RegSetValueExW(key, &value_name, None, REG_SZ, Some(&data));
            }
        } else {
            let _ = RegDeleteValueW(key, &value_name);
        }
        let _ = RegCloseKey(key);
    }
}

