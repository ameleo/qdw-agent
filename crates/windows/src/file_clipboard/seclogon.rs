// SPDX-License-Identifier: GPL-3.0-only

//! Starting the clipboard helper from the MSIX package.
//!
//! In a process of a package, `CreateProcessAsUser` with another user's
//! token crashes in Windows (an access violation in
//! `AppXPreCreationExtension`, in KERNELBASE). `CreateProcessWithTokenW`
//! has the Secondary Logon service create the process instead, out of the
//! package. That service does not pass the inherited handles, so the helper
//! talks to the session agent over two named pipes rather than its stdin
//! and stdout:
//!
//! * `<name>-in`: session agent -> helper;
//! * `<name>-out`: helper -> session agent.
//!
//! Only SYSTEM and the user may open them, a single instance each, local
//! only, and the session agent checks that the process connected is the
//! helper it started.

use std::fs::File;
use std::io;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    APPMODEL_ERROR_NO_PACKAGE, ERROR_INVALID_PARAMETER, ERROR_PIPE_CONNECTED, GENERIC_READ,
    GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LocalFree, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
    PIPE_ACCESS_OUTBOUND, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessWithTokenW, PROCESS_INFORMATION,
    STARTF_USESHOWWINDOW, STARTUPINFOW, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::win::{OwnedHandle, wide};

/// The argument of `clipboard-helper` before the pipes' name.
pub const PIPE_ARG: &str = "--pipe";

/// How long the helper has to connect to its pipes.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// True when this process runs with the identity of a package.
pub fn is_packaged() -> bool {
    let mut len = 0u32;
    let err = unsafe { GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) };
    err != APPMODEL_ERROR_NO_PACKAGE
}

/// Starts `<exe> clipboard-helper --pipe <name>` as the logged on user with
/// `CreateProcessWithTokenW`; returns its process, the pipe to it and the
/// pipe from it.
pub fn spawn() -> io::Result<(OwnedHandle, File, File)> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let token = crate::user::token()?;
    let name = format!(
        r"\\.\pipe\qdw-agent-helper-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let sddl = format!("D:P(A;;GA;;;SY)(A;;GRGW;;;{})", user_sid(token.raw())?);
    let to_child = create_pipe(&format!("{name}-in"), PIPE_ACCESS_OUTBOUND, &sddl)?;
    let from_child = create_pipe(&format!("{name}-out"), PIPE_ACCESS_INBOUND, &sddl)?;

    let exe = std::env::current_exe()?;
    let app = wide(&exe);
    let mut env: *mut core::ffi::c_void = std::ptr::null_mut();
    unsafe { CreateEnvironmentBlock(&mut env, token.raw(), 0) };
    let create = |flags: u32| -> io::Result<PROCESS_INFORMATION> {
        let mut cmd = wide(format!(
            "\"{}\" clipboard-helper {PIPE_ARG} {name}",
            exe.display()
        ));
        let mut desktop = wide(r"winsta0\default");
        let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
        si.cb = size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = desktop.as_mut_ptr();
        si.dwFlags = STARTF_USESHOWWINDOW;
        si.wShowWindow = SW_HIDE as u16;
        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            CreateProcessWithTokenW(
                token.raw(),
                0,
                app.as_ptr(),
                cmd.as_mut_ptr(),
                flags | CREATE_UNICODE_ENVIRONMENT,
                env,
                std::ptr::null(),
                &si,
                &mut pi,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(pi)
        }
    };
    // CREATE_NO_WINDOW may not be accepted: the window is hidden anyway.
    let res = match create(CREATE_NO_WINDOW) {
        Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
            tracing::info!("CreateProcessWithTokenW refused CREATE_NO_WINDOW, retrying without");
            create(0)
        }
        r => r,
    };
    if !env.is_null() {
        unsafe { DestroyEnvironmentBlock(env) };
    }
    let pi = res.map_err(|e| io::Error::new(e.kind(), format!("CreateProcessWithTokenW: {e}")))?;
    drop(OwnedHandle(pi.hThread));
    let process = OwnedHandle(pi.hProcess);
    let pid = pi.dwProcessId;

    accept(
        &to_child,
        &format!("{name}-in"),
        GENERIC_READ,
        &process,
        pid,
    )?;
    accept(
        &from_child,
        &format!("{name}-out"),
        GENERIC_WRITE,
        &process,
        pid,
    )?;
    let to_child = unsafe { File::from_raw_handle(to_child.into_raw() as RawHandle) };
    let from_child = unsafe { File::from_raw_handle(from_child.into_raw() as RawHandle) };
    Ok((process, to_child, from_child))
}

/// The string SID of the token's user.
fn user_sid(token: HANDLE) -> io::Result<String> {
    let mut len = 0u32;
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
    let mut buf = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
    if unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let mut s: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut s) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = unsafe {
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s.cast());
        sid
    };
    Ok(sid)
}

/// A new pipe server `name`, the first and only instance, with the DACL
/// `sddl`.
fn create_pipe(name: &str, access: u32, sddl: &str) -> io::Result<OwnedHandle> {
    let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
    let sddl = wide(sddl);
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    let name = wide(name);
    let h = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            access | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 * 1024,
            64 * 1024,
            0,
            &sa,
        )
    };
    let err = io::Error::last_os_error();
    unsafe { LocalFree(sd) };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::new(
            err.kind(),
            format!("CreateNamedPipe: {err}"),
        ));
    }
    Ok(OwnedHandle(h))
}

/// Waits for the helper `pid` to connect to `pipe`. If it exits or takes
/// too long, the session agent connects itself to end the wait, and the
/// check of the client's process fails.
fn accept(
    pipe: &OwnedHandle,
    name: &str,
    client_access: u32,
    process: &OwnedHandle,
    pid: u32,
) -> io::Result<()> {
    let done = Arc::new(AtomicBool::new(false));
    let watchdog = {
        let done = done.clone();
        let process = process.raw() as usize;
        let name = wide(name);
        std::thread::spawn(move || {
            let start = Instant::now();
            while !done.load(Ordering::Acquire) {
                let gone = unsafe { WaitForSingleObject(process as HANDLE, 100) } != WAIT_TIMEOUT;
                if gone || start.elapsed() > CONNECT_TIMEOUT {
                    let h = unsafe {
                        CreateFileW(
                            name.as_ptr(),
                            client_access,
                            0,
                            std::ptr::null(),
                            OPEN_EXISTING,
                            0,
                            std::ptr::null_mut(),
                        )
                    };
                    if h != INVALID_HANDLE_VALUE {
                        drop(OwnedHandle(h));
                    }
                    return;
                }
            }
        })
    };
    let ok = unsafe { ConnectNamedPipe(pipe.raw(), std::ptr::null_mut()) };
    let err = io::Error::last_os_error();
    done.store(true, Ordering::Release);
    let _ = watchdog.join();
    if ok == 0 && err.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
        return Err(io::Error::new(
            err.kind(),
            format!("ConnectNamedPipe: {err}"),
        ));
    }
    let mut client = 0u32;
    unsafe { GetNamedPipeClientProcessId(pipe.raw(), &mut client) };
    if client != pid {
        return Err(io::Error::other(format!(
            "the clipboard helper did not connect to {name} (client {client})"
        )));
    }
    Ok(())
}

/// Helper side: opens the pipes `<name>-in` and `<name>-out`; returns the
/// pipe from the session agent and the pipe to it.
pub fn open_pipes(name: &str) -> io::Result<(File, File)> {
    let open = |suffix: &str, access: u32| -> io::Result<File> {
        let path = wide(format!("{name}-{suffix}"));
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                access,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_handle(h as RawHandle) })
    };
    let from_service = open("in", GENERIC_READ)?;
    let to_service = open("out", GENERIC_WRITE)?;
    Ok((from_service, to_service))
}
