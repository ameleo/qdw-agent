// SPDX-License-Identifier: GPL-3.0-only

//! In the packaged clipboard helper: tell the session agent when the
//! package is removed or updated.
//!
//! The session agent and its clipboard helper run outside the package's job
//! (see `service::launch_in_session` and `file_clipboard::seclogon`) but keep
//! its identity. A removal without forced shutdown (Settings, plain
//! `Remove-AppxPackage`) then waits for them before stopping the service, and
//! Windows cannot close them. `PackageCatalog` tells the package's own
//! processes that it is going, but only those of a user the package is
//! registered for: the session agent, SYSTEM, is never told. The helper runs
//! as the logged on user, so it watches the catalog and tells the session
//! agent, which leaves; the helper follows when its pipe closes.

use anyhow::{Context, Result};
use windows::ApplicationModel::{
    PackageCatalog, PackageUninstallingEventArgs, PackageUpdatingEventArgs,
};
use windows::Foundation::TypedEventHandler;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

/// Watches the current package from a thread of its own and calls
/// `changing` when it is being removed or updated; does nothing when the
/// process is not packaged.
pub fn watch_removal(changing: impl Fn() + Send + Sync + 'static) {
    if !crate::file_clipboard::seclogon::is_packaged() {
        tracing::info!("no package identity, not watching the package");
        return;
    }
    std::thread::spawn(move || {
        if let Err(e) = watch(changing) {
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

fn watch(changing: impl Fn() + Send + Sync + 'static) -> Result<()> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .context("CoInitializeEx")?;
    let changing = std::sync::Arc::new(changing);
    let catalog = PackageCatalog::OpenForCurrentPackage().context("OpenForCurrentPackage")?;
    let on_removal = changing.clone();
    catalog
        .PackageUninstalling(&TypedEventHandler::<
            PackageCatalog,
            PackageUninstallingEventArgs,
        >::new(move |_, args| {
            if let Some(args) = args.as_ref() {
                tracing::info!(
                    "package being removed (progress {}), telling the session agent",
                    args.Progress().unwrap_or(-1.0)
                );
                on_removal();
            }
            Ok(())
        }))
        .context("PackageUninstalling")?;
    catalog
        .PackageUpdating(
            &TypedEventHandler::<PackageCatalog, PackageUpdatingEventArgs>::new(move |_, args| {
                if let Some(args) = args.as_ref() {
                    tracing::info!(
                        "package being updated (progress {}), telling the session agent",
                        args.Progress().unwrap_or(-1.0)
                    );
                    changing();
                }
                Ok(())
            }),
        )
        .context("PackageUpdating")?;
    std::mem::forget(catalog);
    tracing::info!("watching the package for removal and updates");
    Ok(())
}
