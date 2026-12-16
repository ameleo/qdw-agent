// SPDX-License-Identifier: GPL-3.0-only

//! The guest's copies of files, seen from the clipboard helper.
//!
//! Windows hides a copy of files (`CF_HDROP`, from Explorer) from the
//! session agent, which runs as SYSTEM: its clipboard shows no format at
//! all, while it shows text and images. The helper runs as the user and
//! sees them, so it watches the clipboard and tells the session agent,
//! after each change, the clipboard's sequence number and the raw
//! `CF_HDROP` if the clipboard holds one.

use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_HDROP;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetWindowThreadProcessId,
    HWND_MESSAGE, MSG, RegisterClassW, WM_CLIPBOARDUPDATE, WNDCLASSW,
};

use crate::win::wide;

const CF_HDROP_U: u32 = CF_HDROP as u32;
const CLASS_NAME: &str = "QdwAgentClipboardWatch";
/// The program that copies may still hold the clipboard open: how often
/// and how long to try opening it.
const OPEN_TRIES: u32 = 20;
const OPEN_RETRY: Duration = Duration::from_millis(25);

/// What the clipboard held at a change: its sequence number, and the raw
/// `CF_HDROP` of a copy of files.
pub type Report = (u32, Option<Vec<u8>>);

type Sink = Box<dyn Fn(Report)>;

thread_local! {
    static SINK: std::cell::RefCell<Option<Sink>> = const { std::cell::RefCell::new(None) };
}

/// Watches the clipboard on a thread of its own and calls `report` after
/// each change, and once at the start.
pub fn spawn(report: impl Fn(Report) + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("clipboard-watch".into())
        .spawn(move || run(Box::new(report)))?;
    Ok(())
}

fn run(report: Sink) {
    let class = wide(CLASS_NAME);
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: unsafe { GetModuleHandleW(std::ptr::null()) },
        lpszClassName: class.as_ptr(),
        ..unsafe { std::mem::zeroed() }
    };
    unsafe { RegisterClassW(&wc) };
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            wc.hInstance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() || unsafe { AddClipboardFormatListener(hwnd) } == 0 {
        tracing::error!(
            "cannot watch the clipboard, the guest's copies of files are not seen: {}",
            std::io::Error::last_os_error()
        );
        return;
    }
    report(read(hwnd));
    SINK.set(Some(report));
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        unsafe { DispatchMessageW(&msg) };
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CLIPBOARDUPDATE {
        let report = read(hwnd);
        SINK.with_borrow(|sink| {
            if let Some(sink) = sink {
                sink(report);
            }
        });
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// The clipboard's sequence number and, for a copy of files that is not the
/// helper's own, its raw `CF_HDROP`.
fn read(hwnd: HWND) -> Report {
    let seq = unsafe { GetClipboardSequenceNumber() };
    if own_clipboard() || unsafe { IsClipboardFormatAvailable(CF_HDROP_U) } == 0 {
        return (seq, None);
    }
    for _ in 0..OPEN_TRIES {
        if unsafe { OpenClipboard(hwnd) } != 0 {
            let raw = hdrop();
            unsafe { CloseClipboard() };
            // A later change has its own report.
            return (seq, raw);
        }
        std::thread::sleep(OPEN_RETRY);
    }
    tracing::warn!("the clipboard stayed open, a copy of files is not seen");
    (seq, None)
}

/// The clipboard owner is this process: the host's files offered by the
/// helper itself.
fn own_clipboard() -> bool {
    let owner = unsafe { GetClipboardOwner() };
    if owner.is_null() {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(owner, &mut pid) };
    pid == unsafe { GetCurrentProcessId() }
}

/// The raw `CF_HDROP`, the clipboard being open.
fn hdrop() -> Option<Vec<u8>> {
    let h = unsafe { GetClipboardData(CF_HDROP_U) };
    if h.is_null() {
        return None;
    }
    unsafe {
        let p = GlobalLock(h) as *const u8;
        if p.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(p, GlobalSize(h)).to_vec();
        GlobalUnlock(h);
        Some(bytes)
    }
}
