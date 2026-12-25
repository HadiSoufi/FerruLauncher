//! Dates, sizes and the order of names, as Windows writes and sorts them for this user.

use windows::{
    Win32::{
        Foundation::{FILETIME, LPARAM, SYSTEMTIME},
        Globalization::{
            DATE_SHORTDATE, GetDateFormatEx, GetTimeFormatEx, LCMAP_SORTKEY, LCMapStringEx, NORM_IGNORECASE, SORT_DIGITSASNUMBERS,
            SORT_STRINGSORT, TIME_NOSECONDS,
        },
        System::{
            SystemInformation::GetLocalTime,
            Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
        },
        UI::Shell::StrFormatByteSizeW,
    },
    core::PCWSTR,
};

/// The user's own language and formats.
const USER_LOCALE: PCWSTR = PCWSTR::null();

/// Bytes that sort as Windows sorts the names: ignoring case, with "file 9" before
/// "file 10".
pub fn name_sort_key(name: &str) -> Vec<u8> {
    let name: Vec<u16> = name.encode_utf16().collect();
    if name.is_empty() {
        return Vec::new();
    }
    let flags = LCMAP_SORTKEY | NORM_IGNORECASE.0 | SORT_DIGITSASNUMBERS.0 | SORT_STRINGSORT.0;
    // A sort key is bytes, though the function is declared to write 16-bit characters; its
    // length is in bytes too.
    let key_into = |space: Option<&mut [u16]>| unsafe { LCMapStringEx(USER_LOCALE, flags, &name, space, None, None, LPARAM(0)) };
    let length = key_into(None).max(0) as usize;
    let mut key = vec![0u16; length];
    let written = key_into(Some(&mut key)).max(0) as usize;
    key.iter().flat_map(|pair| pair.to_ne_bytes()).take(written).collect()
}

/// A FILETIME in this computer's time: the time of day when it is today, and otherwise
/// the short date.
pub fn time_or_date(filetime: u64) -> Option<String> {
    let filetime = FILETIME { dwLowDateTime: filetime as u32, dwHighDateTime: (filetime >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&filetime, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
        let now = GetLocalTime();
        let mut text = [0u16; 80];
        let is_today = (local.wYear, local.wMonth, local.wDay) == (now.wYear, now.wMonth, now.wDay);
        let length = if is_today {
            GetTimeFormatEx(USER_LOCALE, TIME_NOSECONDS, Some(&local), None, Some(&mut text))
        } else {
            GetDateFormatEx(USER_LOCALE, DATE_SHORTDATE, Some(&local), None, Some(&mut text), None)
        };
        // The length counts the closing zero.
        (length > 0).then(|| String::from_utf16_lossy(&text[..length as usize - 1]))
    }
}

/// A size in bytes as Explorer writes it, such as "1.38 MB".
pub fn file_size(bytes: u64) -> String {
    let mut text = [0u16; 32];
    unsafe { StrFormatByteSizeW(bytes.min(i64::MAX as u64) as i64, &mut text) };
    let length = text.iter().position(|c| *c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..length])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_sort_as_in_explorer() {
        let mut names = ["file 10.txt", "Zebra", "File 9.txt", "apple", "file 1.txt", "Éclair", "10 things", "2 things"];
        names.sort_by_cached_key(|name| name_sort_key(name));
        assert_eq!(names, ["2 things", "10 things", "apple", "Éclair", "file 1.txt", "File 9.txt", "file 10.txt", "Zebra"]);
        assert_eq!(name_sort_key("README.md"), name_sort_key("readme.md"));
    }

    #[test]
    fn today_shows_a_time_and_other_days_a_date() {
        const TICKS_PER_DAY: u64 = 86_400 * 10_000_000;
        let now = crate::config::unix_now() * 10_000_000 + 116_444_736_000_000_000;
        let (today, last_month) = (time_or_date(now).unwrap(), time_or_date(now - 31 * TICKS_PER_DAY).unwrap());
        assert!(today.contains(':'), "{today}");
        assert!(!last_month.contains(':') && last_month.contains("20"), "{last_month}");
        assert_eq!(time_or_date(u64::MAX), None);
    }

    #[test]
    fn sizes_have_a_unit() {
        assert!(file_size(512).starts_with("512 "), "{}", file_size(512));
        assert!(file_size(3 << 30).ends_with("GB"), "{}", file_size(3 << 30));
    }
}
