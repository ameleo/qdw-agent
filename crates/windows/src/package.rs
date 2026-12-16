//! Running the session agent out of the MSIX package.
//!
//! In a process of a package, `CreateProcessAsUser` with another user's
//! token crashes in Windows (an access violation in
//! `AppXPreCreationExtension`, in KERNELBASE), before the desktop app
//! policy that lets children leave the package is applied. The session
//! agent starts the clipboard helper that way, as the logged on user, so it
//! must not be in the package.
//!
//! The service starts the session agent with
//! `PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_ENABLE_PROCESS_TREE`: the session
//! agent is still in the package, but the processes it creates are not,
//! unless their program is one of the package's (a process of the
//! package's `qdw-agent.exe` always has its identity). So a session agent
//! in the package copies its program to [`out_of_package_dir`], starts the
//! session agent from there and waits for it. Nothing in the agent needs
//! the package identity.

use std::io;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{APPMODEL_ERROR_NO_PACKAGE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, GetExitCodeProcess, INFINITE,
    PROCESS_INFORMATION, ResumeThread, STARTUPINFOW, WaitForSingleObject,
};

use crate::win::{OwnedHandle, wide};

/// The argument after `session` that marks the copy out of the package.
pub const OUT_OF_PACKAGE: &str = "out-of-package";

/// True when this process runs with the identity of a package.
pub fn is_packaged() -> bool {
    let mut len = 0u32;
    let err = unsafe { GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) };
    err != APPMODEL_ERROR_NO_PACKAGE
}

/// `%ProgramFiles%\qdw-agent`: only administrators and SYSTEM write there,
/// as a program run as SYSTEM requires. The package does not remove it.
pub fn out_of_package_dir() -> PathBuf {
    std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| r"C:\Program Files".into())
        .join("qdw-agent")
}

/// Copies the package's program to [`out_of_package_dir`], unless the copy
/// there is the same, and returns the copy's path. Written under another
/// name then renamed, so that a copy is never half written.
fn copy_program() -> io::Result<PathBuf> {
    let src = std::env::current_exe()?;
    let dir = out_of_package_dir();
    std::fs::create_dir_all(&dir)?;
    let dst = dir.join("qdw-agent.exe");
    let program = std::fs::read(&src)?;
    if std::fs::read(&dst).is_ok_and(|copy| copy == program) {
        return Ok(dst);
    }
    let tmp = dir.join("qdw-agent.exe.new");
    std::fs::write(&tmp, &program)?;
    std::fs::rename(&tmp, &dst)?;
    tracing::info!(path = %dst.display(), "program copied out of the MSIX package");
    Ok(dst)
}

/// Starts `<copy> session out-of-package` and waits for it; returns its exit
/// code. The copy is in a job that is closed with this process: when the
/// service ends this process, the copy and its children end too. The stop
/// event of the service reaches the copy directly.
pub fn run_session_out_of_package() -> io::Result<u32> {
    unsafe {
        let job = OwnedHandle::new(CreateJobObjectW(std::ptr::null(), std::ptr::null()))?;
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }

        let exe = copy_program()?;
        let app = wide(&exe);
        let mut cmd = wide(format!("\"{}\" session {OUT_OF_PACKAGE}", exe.display()));
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(
            app.as_ptr(),
            cmd.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NO_WINDOW | CREATE_SUSPENDED,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let process = OwnedHandle(pi.hProcess);
        let thread = OwnedHandle(pi.hThread);
        if AssignProcessToJobObject(job.raw(), process.raw()) == 0 {
            let e = io::Error::last_os_error();
            windows_sys::Win32::System::Threading::TerminateProcess(process.raw(), 1);
            return Err(e);
        }
        ResumeThread(thread.raw());
        drop(thread);
        tracing::info!(
            pid = pi.dwProcessId,
            "session agent started out of the MSIX package"
        );
        if WaitForSingleObject(process.raw(), INFINITE) != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        let mut code = 0u32;
        GetExitCodeProcess(process.raw(), &mut code);
        Ok(code)
    }
}
