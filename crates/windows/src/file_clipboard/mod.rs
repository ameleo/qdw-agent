// SPDX-License-Identifier: GPL-3.0-only

//! The clipboard of files, MS-RDPECLIP style, as `FileClipboard1` defines
//! it. It adds the [`mime::FILE_LIST`] type to `Clipboard1`.
//!
//! * Guest to host: a copy of files (`CF_HDROP`, from Explorer) is
//!   announced as [`mime::FILE_LIST`]. Windows hides it from the session
//!   agent (SYSTEM), so the clipboard helper, running as the user, watches
//!   the clipboard and reports it ([`watch`]). When the host asks for it, the file
//!   list is built as the user ([`filelist`]), and the host reads the files
//!   through `FileClipboard1`.
//! * Host to guest: when the host's clipboard holds a file list, the
//!   clipboard helper, running as the user ([`helper`]), puts a data object
//!   of virtual files on the guest clipboard ([`olecb`]). Explorer pastes
//!   from it, and the helper reads the files from the host through
//!   `Host.Clipboard1` and `Host.FileClipboard1`.

mod call;
pub mod filelist;
pub mod helper;
mod olecb;
pub(crate) mod seclogon;
mod watch;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use proto::{AGENT_PATH, Error, Result, iface, mime};
use zbus::connection::Builder;

use crate::clipboard::MakeData;
use crate::feature::Feature;
use crate::host::Host;
use filelist::GuestFiles;
use olecb::OleCmd;

struct State {
    /// Guest file lists the host may read (file copy in the guest).
    files: Mutex<GuestFiles>,
    /// Guest file being read by the host.
    open_file: filelist::OpenFile,
    locked: Arc<AtomicBool>,
    helper: helper::Helper,
}

/// The clipboard of files, as a feature.
pub struct FileClipboard(Arc<State>);

impl FileClipboard {
    pub fn new(host: Host, locked: Arc<AtomicBool>) -> Self {
        Self(Arc::new(State {
            helper: helper::Helper::new(Arc::new(host)),
            files: Mutex::default(),
            open_file: Mutex::new(None),
            locked,
        }))
    }

    /// Its clipboard type, for the desktop thread.
    pub fn formats(&self) -> Arc<FileFormats> {
        Arc::new(FileFormats(self.0.clone()))
    }
}

impl Feature for FileClipboard {
    fn channels(&self) -> Vec<&'static str> {
        vec![iface::FILE_CLIPBOARD]
    }

    fn serve<'a>(&self, builder: Builder<'a>) -> zbus::Result<Builder<'a>> {
        Ok(builder.serve_at(AGENT_PATH, FileClipboardIface(self.0.clone())))
    }

    fn reset(&self) {
        self.0.files.lock().unwrap().reset();
        *self.0.open_file.lock().unwrap() = None;
        self.0.helper.send(OleCmd::Clear);
    }

    fn stop(&self) {
        self.reset();
    }

    /// A user is logged on: the clipboard helper runs, to see the guest's
    /// copies of files.
    fn session_locked(&self, locked: bool) {
        if locked {
            return;
        }
        let state = self.0.clone();
        std::thread::spawn(move || {
            if let Err(e) = state.helper.ensure() {
                tracing::warn!("cannot start the clipboard helper (no file copy and paste): {e}");
            }
        });
    }
}

impl State {
    /// The CLIPRDR_FILELIST of the guest copy `serial`, from its raw
    /// `CF_HDROP`, built once per copy, as the user.
    fn file_list(&self, serial: u32, raw: &[u8]) -> Result<Vec<u8>> {
        if let Some(entries) = self.files.lock().unwrap().cached(serial) {
            return Ok(filelist::encode(&entries));
        }
        let paths = filelist::hdrop_paths(raw)?;
        let entries = Arc::new(filelist::walk(&paths)?);
        tracing::info!(serial, files = entries.len(), "guest file list built");
        self.files
            .lock()
            .unwrap()
            .set_current(serial, entries.clone());
        Ok(filelist::encode(&entries))
    }
}

/// The `mime::FILE_LIST` type of `Clipboard1`, for the desktop thread, which
/// calls these methods: they must answer quickly.
pub struct FileFormats(Arc<State>);

impl FileFormats {
    /// The file list type, when the guest clipboard holds files, as the
    /// clipboard helper last reported it.
    pub fn guest_mimes(&self) -> Vec<String> {
        if self.0.helper.guest_hdrop().is_some() {
            vec![mime::FILE_LIST.to_string()]
        } else {
            Vec::new()
        }
    }

    /// The guest clipboard changed and is announced to the host under
    /// `serial`.
    pub fn guest_changed(&self, serial: u32) {
        // A new guest copy: the previous file list is not current anymore.
        self.0.files.lock().unwrap().clipboard_changed(serial);
        // Do not keep a guest file open (and locked against deletion) once
        // it left the clipboard. A lock still in use reopens it.
        *self.0.open_file.lock().unwrap() = None;
    }

    /// The host reads the guest clipboard as `mime_type`, the clipboard being
    /// open: `None` when it is not the file list. The list is made by the
    /// returned function, on a blocking thread.
    pub fn read(
        &self,
        mime_type: &str,
        serial: u32,
    ) -> Option<std::result::Result<MakeData, String>> {
        if mime_type != mime::FILE_LIST {
            return None;
        }
        // The raw CF_HDROP that the clipboard helper reported for the
        // clipboard as it is; the file list off it.
        let raw = self.0.helper.guest_hdrop()?;
        let state = self.0.clone();
        Some(Ok(Box::new(move || state.file_list(serial, &raw))))
    }

    /// The host owns the clipboard with `mimes`: `true` when they hold files,
    /// which the clipboard helper puts on the clipboard itself.
    pub fn host_grab(&self, serial: u32, mimes: &[String]) -> bool {
        if !mimes.iter().any(|m| m == mime::FILE_LIST) {
            return false;
        }
        if let Err(e) = self.0.helper.ensure() {
            tracing::warn!("cannot start the clipboard helper (no file paste): {e}");
            return false;
        }
        self.0.helper.send(OleCmd::Offer {
            serial,
            mimes: mimes.to_vec(),
        });
        true
    }

    /// The host gave up the clipboard that it took, or another host grab
    /// replaced it.
    pub fn host_release(&self) {
        self.0.helper.send(OleCmd::Clear);
    }

    /// Process `pid` is the clipboard helper: its changes are not copies
    /// made by the user.
    pub fn owns(&self, pid: u32) -> bool {
        self.0.helper.pid() == Some(pid)
    }
}

/// `fr.ameleo.Agent.FileClipboard1`: the host reads the guest's files.
struct FileClipboardIface(Arc<State>);

#[zbus::interface(name = "fr.ameleo.Agent.FileClipboard1")]
impl FileClipboardIface {
    fn lock_clip_data(&self, clip_data_id: u32) -> Result<()> {
        tracing::debug!(clip_data_id, "lock clip data");
        self.0.files.lock().unwrap().lock(clip_data_id)
    }

    fn unlock_clip_data(&self, clip_data_id: u32) {
        tracing::debug!(clip_data_id, "unlock clip data");
        self.0.files.lock().unwrap().unlock(clip_data_id);
    }

    async fn file_contents(
        &self,
        lindex: i32,
        flags: u32,
        position: u64,
        requested: u32,
        clip_data_id: u32,
        has_clip_data_id: bool,
    ) -> Result<Vec<u8>> {
        if self.0.locked.load(Ordering::Relaxed) {
            return Err(Error::SessionLocked("the session is locked".into()));
        }
        let entries = self
            .0
            .files
            .lock()
            .unwrap()
            .entries(has_clip_data_id.then_some(clip_data_id))?;
        let state = self.0.clone();
        let t = std::time::Instant::now();
        let res = tokio::task::spawn_blocking(move || {
            filelist::contents(
                &entries,
                &state.open_file,
                lindex,
                flags,
                position,
                requested,
            )
        })
        .await
        .map_err(|e| Error::Failed(e.to_string()))?;
        match &res {
            Ok(d) => {
                tracing::debug!(lindex, flags, position, requested, bytes = d.len(), took = ?t.elapsed(), "guest file contents served")
            }
            Err(e) => tracing::warn!(
                lindex,
                flags,
                position,
                requested,
                "guest file contents failed: {e}"
            ),
        }
        res
    }
}

#[cfg(test)]
mod contract {
    use zbus::object_server::Interface;

    #[test]
    fn interface_names_follow_the_protocol() {
        assert_eq!(
            super::FileClipboardIface::name().as_str(),
            proto::iface::FILE_CLIPBOARD
        );
    }
}
