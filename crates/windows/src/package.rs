// SPDX-License-Identifier: GPL-3.0-only

//! In the packaged clipboard helper: leave when the package is removed or
//! updated.
//!
//! A removal without forced shutdown (Settings, plain `Remove-AppxPackage`)
//! waits, before it stops the service, for the package's processes of the
//! user it is registered for. The clipboard helper is the only one: it runs
//! as the logged on user, outside the package's job (see
//! `file_clipboard::seclogon`), so Windows cannot close it and waits forever.
//! The service and the session agent run as SYSTEM and do not hold the
//! removal up (measured): once the helper is gone, Windows stops the service,
//! which stops the session agent.
//!
//! `PackageCatalog` tells the package's processes of that user that it is
//! going; the SYSTEM ones are never told.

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
                    "package being removed (progress {}), clipboard helper leaving",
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
                        "package being updated (progress {}), clipboard helper leaving",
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
