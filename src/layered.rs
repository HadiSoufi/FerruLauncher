//! The launcher window's picture: painted in memory and handed to Windows whole, with an
//! opacity for every pixel (a layered window). The graphics card takes no part until Windows
//! composes the desktop, so a program that keeps it busy does not hold the launcher up.
//! Clicks go through the clear pixels.

use crate::{painter::Picture, window::top_down_bitmap_info};
use windows::{
    Win32::{
        Foundation::{HWND, POINT, SIZE},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
            GdiFlush, HBITMAP, HDC, SelectObject,
        },
        UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow},
    },
    core::Result,
};

struct Bitmap {
    context: HDC,
    bitmap: HBITMAP,
    pixels: *mut u32,
    width: usize,
    height: usize,
}

impl Bitmap {
    fn new(width: usize, height: usize) -> Result<Self> {
        let info = top_down_bitmap_info(width as i32, height as i32);
        let mut pixels = std::ptr::null_mut();
        unsafe {
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0)?;
            let context = CreateCompatibleDC(None);
            SelectObject(context, bitmap.into());
            Ok(Self { context, bitmap, pixels: pixels.cast(), width, height })
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.context);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

/// The window's picture, kept as large as it has been.
#[derive(Default)]
pub struct WindowPicture {
    bitmap: Option<Bitmap>,
}

impl WindowPicture {
    /// Paints a `width` by `height` picture with `paint` and shows it in `hwnd`, which takes
    /// that size.
    pub fn show(&mut self, hwnd: HWND, width: usize, height: usize, paint: impl FnOnce(&mut Picture)) -> Result<()> {
        if self.bitmap.as_ref().is_none_or(|b| b.width != width || b.height < height) {
            self.bitmap = Some(Bitmap::new(width, height)?);
        }
        let Some(bitmap) = &self.bitmap else { return Ok(()) };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
        unsafe {
            // Windows may still be reading the last picture.
            let _ = GdiFlush();
            // The bitmap holds at least `height` rows of `width` pixels, and nothing else uses it.
            let pixels = std::slice::from_raw_parts_mut(bitmap.pixels, width * height);
            paint(&mut Picture { width, height, pixels });
            let size = SIZE { cx: width as i32, cy: height as i32 };
            UpdateLayeredWindow(hwnd, None, None, Some(&size), Some(bitmap.context), Some(&POINT::default()), Default::default(), Some(&blend), ULW_ALPHA)
        }
    }
}
