//! Windows Shell: the installed-apps list (the Applications folder that Start uses),
//! item icons, launching, and the start-with-Windows registry entry.

use crate::config::LaunchTarget;
use std::{path::Path, sync::Once};
use windows::{
    Win32::{
        Foundation::{PROPERTYKEY, SIZE},
        Graphics::Gdi::{
            BITMAP, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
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
                BHID_EnumItems, ExtractIconExW, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2,
                PropertiesSystem::PSGetPropertyKeyFromName,
                IShellItemImageFactory, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SHCreateItemFromParsingName,
                SHELLEXECUTEINFOW, SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY,
                SIGDN_PARENTRELATIVEPARSING, SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_THUMBNAILONLY,
                ShellExecuteExW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w},
};

/// An app to list: an entry of the Applications folder, or a Steam game.
#[derive(Clone, Debug, PartialEq)]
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

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    /// Exported by number only.
    #[link_ordinal(660)]
    fn FileIconInit(restore_from_disk: BOOL) -> BOOL;
}

/// Sets up the Shell's icon list for this process. Without it, icons first asked for on
/// several threads at once can come back too small, or as Windows' generic ones, and the
/// Shell keeps some of those for the life of the process.
pub fn set_up_icon_list() {
    static SET_UP: Once = Once::new();
    SET_UP.call_once(|| {
        let _ = unsafe { FileIconInit(true.into()) };
    });
}

/// The text of a string the Shell allocated, which this frees.
fn take_co_string(text: PWSTR) -> Option<String> {
    unsafe {
        let string = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as *const _));
        string
    }
}

fn display_name(item: &IShellItem, kind: SIGDN) -> Option<String> {
    take_co_string(unsafe { item.GetDisplayName(kind) }.ok()?)
}

/// The property named `name` (such as "System.Link.TargetParsingPath").
fn property_key(name: &str) -> Option<PROPERTYKEY> {
    let mut key = PROPERTYKEY::default();
    unsafe { PSGetPropertyKeyFromName(&HSTRING::from(name), &mut key) }.ok().map(|()| key)
}

fn string_property(item: &IShellItem2, key: &PROPERTYKEY) -> Option<String> {
    take_co_string(unsafe { item.GetString(key) }.ok()?).filter(|text| !text.is_empty())
}

fn is_listed_as_app(name: &str, parsing_name: &str) -> bool {
    let parsing_name = parsing_name.to_lowercase();
    !name.to_lowercase().starts_with("uninstall") && !NON_APP_EXTENSIONS.iter().any(|ext| parsing_name.ends_with(ext))
}

/// Every app in the Applications folder: Store apps and Start menu shortcuts alike.
/// Call from a thread that has COM initialised.
pub fn list_installed_apps() -> Vec<InstalledApp> {
    let mut apps = Vec::new();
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
/// The pixel sizes Windows icons hold images at, largest first.
const ICON_IMAGE_SIZES: [i32; 5] = [256, 48, 32, 24, 16];

/// The item's largest icon image at its own size. A Steam game's is its executable's
/// icon, or when it has none, the small picture Steam keeps for it. Items ask for the
/// icon alone, as thumbnails can be slow.
pub fn load_largest_icon(target: &LaunchTarget) -> Option<IconPixels> {
    if let LaunchTarget::SteamGame { app_id } = target {
        let executable = crate::steam::game_executable(*app_id).filter(|exe| has_own_icon(exe));
        if let Some(image) = executable.and_then(|exe| largest_icon_image(&exe.to_string_lossy())) {
            return Some(image);
        }
        let picture = crate::steam::icon_file(*app_id)?.to_string_lossy().to_string();
        return shell_image(&picture, ICON_IMAGE_SIZES[0], SIIGBF_THUMBNAILONLY);
    }
    largest_icon_image(&target.shell_path())
}

/// Whether the file holds icons of its own; the Shell gives an executable without any
/// the generic program icon.
fn has_own_icon(path: &Path) -> bool {
    let path = HSTRING::from(path.as_os_str());
    unsafe { ExtractIconExW(&path, -1, None, None, 0) > 0 }
}

fn largest_icon_image(path: &str) -> Option<IconPixels> {
    let mut smaller = None;
    for size in ICON_IMAGE_SIZES {
        match shell_image(path, size, SIIGBF_ICONONLY) {
            Some(image) if !is_framed_smaller_image(&image) => return Some(image),
            Some(image) => smaller = Some(image),
            None => {}
        }
    }
    smaller
}

fn shell_image(path: &str, size: i32, kind: SIIGBF) -> Option<IconPixels> {
    unsafe {
        let path = HSTRING::from(path);
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&path, None).ok()?;
        let bitmap = factory.GetImage(SIZE { cx: size, cy: size }, kind | SIIGBF_BIGGERSIZEOK).ok()?;
        let pixels = bitmap_to_rgba(bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        pixels
    }
}

/// Asked for an icon larger than its largest image, the Shell centres that image in a
/// square with a faint frame along every edge (alpha at most 38 seen). An image of the
/// requested size reaches the edge, if at all, along part of it or at full strength.
fn is_framed_smaller_image(image: &IconPixels) -> bool {
    const FRAME_ALPHA_AT_MOST: u8 = 64;
    let (width, height) = (image.width, image.height);
    if width < 3 || height < 3 {
        return false;
    }
    let alpha = |x: usize, y: usize| image.rgba[(y * width + x) * 4 + 3];
    let edge: Vec<u8> = (0..width)
        .flat_map(|x| [alpha(x, 0), alpha(x, height - 1)])
        .chain((0..height).flat_map(|y| [alpha(0, y), alpha(width - 1, y)]))
        .collect();
    let covered = edge.iter().filter(|&&a| a > 0).count();
    covered * 10 >= edge.len() * 9 && edge.iter().all(|&a| a <= FRAME_ALPHA_AT_MOST)
}

unsafe fn bitmap_to_rgba(bitmap: HBITMAP) -> Option<IconPixels> {
    unsafe {
        let mut info = BITMAP::default();
        if GetObjectW(HGDIOBJ(bitmap.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as *mut _)) == 0 {
            return None;
        }
        let (width, height) = (info.bmWidth as usize, info.bmHeight as usize);
        let mut header = crate::window::top_down_bitmap_info(info.bmWidth, info.bmHeight);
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

/// Adds or removes this executable from the current user's Run key.
pub fn set_start_with_windows(enabled: bool) {
    const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const RUN_VALUE_NAME: PCWSTR = w!("FerruLauncher");
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE, &mut key).is_err() {
            return;
        }
        if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let command = HSTRING::from(format!("\"{}\"", exe.display()));
                // REG_SZ data is the string's UTF-16 bytes with its terminating null.
                let data = std::slice::from_raw_parts(command.as_ptr().cast::<u8>(), (command.len() + 1) * 2);
                let _ = RegSetValueExW(key, RUN_VALUE_NAME, None, REG_SZ, Some(data));
            }
        } else {
            let _ = RegDeleteValueW(key, RUN_VALUE_NAME);
        }
        let _ = RegCloseKey(key);
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn image(pixel: impl Fn(usize, usize) -> u8) -> IconPixels {
        let rgba = (0..256).flat_map(|y| (0..256).map(move |x| (x, y))).flat_map(|(x, y)| [255, 255, 255, pixel(x, y)]).collect();
        IconPixels { width: 256, height: 256, rgba }
    }

    fn on_edge(x: usize, y: usize) -> bool {
        x == 0 || y == 0 || x == 255 || y == 255
    }

    #[test]
    fn a_small_image_in_a_faint_frame_is_framed() {
        let framed = image(|x, y| if on_edge(x, y) { 30 } else if (104..152).contains(&x) && (104..152).contains(&y) { 255 } else { 0 });
        assert!(is_framed_smaller_image(&framed));
    }

    #[test]
    fn a_tile_filling_the_square_is_not_framed() {
        assert!(!is_framed_smaller_image(&image(|_, _| 255)));
    }

    #[test]
    fn an_icon_clear_at_its_edges_is_not_framed() {
        assert!(!is_framed_smaller_image(&image(|x, y| if (16..240).contains(&x) && (16..240).contains(&y) { 255 } else { 0 })));
    }
}

