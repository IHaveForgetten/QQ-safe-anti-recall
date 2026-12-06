//! The taskbar button's icon.
//!
//! Tauri (through tao) only ever sets `ICON_SMALL`, which covers the title bar
//! and Alt+Tab. The taskbar asks for `ICON_BIG`; when that one is missing
//! Windows falls back to the icon of the shortcut the app was started from, so
//! a QQ-safe-anti-recall window launched from the QQ shortcut showed the QQ penguin. We set
//! `ICON_BIG` ourselves so the taskbar always shows the sidebar's mark.

use std::ffi::c_void;
use std::sync::Mutex;

use tauri::{WebviewWindow, Wry};

const WM_SETICON: u32 = 0x0080;
const ICON_BIG: usize = 1;

#[link(name = "user32")]
extern "system" {
    fn CreateIcon(
        instance: *mut c_void,
        width: i32,
        height: i32,
        planes: u8,
        bits_per_pixel: u8,
        and_bits: *const u8,
        xor_bits: *const u8,
    ) -> *mut c_void;
    fn SendMessageW(hwnd: *mut c_void, message: u32, wparam: usize, lparam: isize) -> isize;
    fn DestroyIcon(icon: *mut c_void) -> i32;
}

/// Icons we created, per window label. The window keeps using the newest one,
/// so the previous handle can be released on the next theme change.
static OWNED: Mutex<Vec<(String, isize)>> = Mutex::new(Vec::new());

/// Point the window's large (taskbar) icon at `rgba`, straight RGBA rows from
/// top to bottom.
pub fn set_taskbar_icon(window: &WebviewWindow<Wry>, rgba: Vec<u8>, width: u32, height: u32) -> Result<(), String> {
    if rgba.len() != width as usize * height as usize * 4 {
        return Err("图标像素数据与尺寸不一致".into());
    }
    let hwnd = window.hwnd().map_err(|e| e.to_string())?;

    let mut xor = rgba;
    let mut and_mask = Vec::with_capacity(xor.len() / 4);
    for pixel in xor.chunks_exact_mut(4) {
        and_mask.push(pixel[3].wrapping_sub(u8::MAX)); // inverted alpha, as tao does
        pixel.swap(0, 2); // CreateIcon expects BGRA
    }

    let icon = unsafe { CreateIcon(std::ptr::null_mut(), width as i32, height as i32, 1, 32, and_mask.as_ptr(), xor.as_ptr()) };
    if icon.is_null() {
        return Err("无法创建任务栏图标".into());
    }
    unsafe { SendMessageW(hwnd.0 as *mut c_void, WM_SETICON, ICON_BIG, icon as isize) };

    if let Ok(mut owned) = OWNED.lock() {
        if let Some(at) = owned.iter().position(|(label, _)| label == window.label()) {
            let (_, previous) = owned.remove(at);
            unsafe { DestroyIcon(previous as *mut c_void) };
        }
        owned.push((window.label().to_string(), icon as isize));
    }
    Ok(())
}
