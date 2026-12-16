// SPDX-License-Identifier: GPL-3.0-only

//! Font smoothing in grayscale rather than ClearType, for the remote
//! session.

use windows_sys::Win32::UI::WindowsAndMessaging::{
    FE_FONTSMOOTHINGSTANDARD, SPI_GETFONTSMOOTHING, SPI_GETFONTSMOOTHINGTYPE,
    SPI_SETFONTSMOOTHINGTYPE, SPIF_SENDCHANGE, SystemParametersInfoW,
};

/// Font smoothing in grayscale rather than ClearType, for this session only
/// (not written to the profile). ClearType's colored subpixels are made for
/// the panel they are drawn on, not the client's unknown screen, and they
/// do not survive the video encoding: fringes, and more bits to send. A
/// session with smoothing off keeps it off.
///
/// Apps get `WM_SETTINGCHANGE`, but browsers often read the setting only
/// at start: done at logon, before the user starts them. Must run on a
/// thread attached to the user desktop.
pub fn grayscale() {
    let mut on = 0i32;
    let smoothing =
        unsafe { SystemParametersInfoW(SPI_GETFONTSMOOTHING, 0, (&mut on as *mut i32).cast(), 0) }
            != 0;
    if !smoothing || on == 0 {
        return;
    }
    let mut kind = 0u32;
    let known = unsafe {
        SystemParametersInfoW(
            SPI_GETFONTSMOOTHINGTYPE,
            0,
            (&mut kind as *mut u32).cast(),
            0,
        )
    } != 0;
    if known && kind == FE_FONTSMOOTHINGSTANDARD {
        return;
    }
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_SETFONTSMOOTHINGTYPE,
            0,
            FE_FONTSMOOTHINGSTANDARD as usize as *mut _,
            SPIF_SENDCHANGE,
        )
    } != 0;
    if ok {
        tracing::info!("font smoothing set to grayscale for the session");
    } else {
        tracing::warn!(
            "cannot set grayscale font smoothing: {}",
            std::io::Error::last_os_error()
        );
    }
}
