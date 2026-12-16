// SPDX-License-Identifier: GPL-3.0-only

//! In the packaged session agent: leave when the package is removed or
//! updated.
//!
//! The session agent and its clipboard helper run outside the package's job
//! (see `service::launch_in_session` and `file_clipboard::seclogon`) but keep
//! its identity. A removal without forced shutdown (Settings, plain
//! `Remove-AppxPackage`) then waits for them before stopping the service, and
//! Windows cannot close them: it waits forever. `PackageCatalog` tells the
//! package's own processes that it is going, so the agent leaves on its own.

use anyhow::{Context, Result};
use windows::ApplicationModel::{
    PackageCatalog, PackageUninstallingEventArgs, PackageUpdatingEventArgs,
};
use windows::Foundation::TypedEventHandler;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

/// Watches the current package from a thread of its own; does nothing when
/// the agent is not packaged.
pub fn watch_removal() {
    if !crate::file_clipboard::seclogon::is_packaged() {
        return;
    }
    std::thread::spawn(|| {
        if let Err(e) = watch() {
            tracing::warn!("cannot watch the package for removal: {e:#}");
            return;
        }
        // The thread keeps the multithreaded apartment, and with it the
        // catalog and its handlers, for the life of the process.
        loop {
            std::thread::park();
        }
    });
}

fn watch() -> Result<()> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .context("CoInitializeEx")?;
    let catalog = PackageCatalog::OpenForCurrentPackage().context("OpenForCurrentPackage")?;
    catalog
        .PackageUninstalling(&TypedEventHandler::<
            PackageCatalog,
            PackageUninstallingEventArgs,
        >::new(|_, args| {
            if let Some(args) = args.as_ref() {
                tracing::info!(
                    "package being removed (progress {}), session agent leaving",
                    args.Progress().unwrap_or(-1.0)
                );
                crate::service::leave_for_package_change();
            }
            Ok(())
        }))
        .context("PackageUninstalling")?;
    catalog
        .PackageUpdating(
            &TypedEventHandler::<PackageCatalog, PackageUpdatingEventArgs>::new(|_, args| {
                if let Some(args) = args.as_ref() {
                    tracing::info!(
                        "package being updated (progress {}), session agent leaving",
                        args.Progress().unwrap_or(-1.0)
                    );
                    crate::service::leave_for_package_change();
                }
                Ok(())
            }),
        )
        .context("PackageUpdating")?;
    std::mem::forget(catalog);
    tracing::info!("watching the package for removal and updates");
    Ok(())
}
