// SPDX-License-Identifier: GPL-3.0-only

//! File lists on the clipboard, MS-RDPECLIP style: the CLIPRDR_FILELIST, the
//! packed `FILEGROUPDESCRIPTORW` that RDP puts on the wire, and the guest
//! lists the host may read. Walking and reading the guest files is each
//! agent's own.

use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;

use proto::Error;
use proto::file_contents::DESCRIPTOR_SIZE;

pub const FD_ATTRIBUTES: u32 = 0x0004;
pub const FD_WRITESTIME: u32 = 0x0020;
pub const FD_FILESIZE: u32 = 0x0040;
pub const FD_SHOWPROGRESSUI: u32 = 0x4000;
pub const FILE_ATTRIBUTE_READONLY: u32 = 0x01;
pub const FILE_ATTRIBUTE_HIDDEN: u32 = 0x02;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;
/// `cFileName` is `WCHAR[260]`, NUL included.
pub const MAX_NAME: usize = 259;
/// Guard against copying a whole disk by mistake.
pub const MAX_ENTRIES: usize = 100_000;
/// FILETIME of the Unix epoch, in 100 ns units.
pub const UNIX_EPOCH_FILETIME: u64 = 116_444_736_000_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Name relative to the copied items, `\` separated.
    pub name: String,
    pub attributes: u32,
    pub size: u64,
    /// FILETIME, 0 when unknown.
    pub write_time: u64,
    /// Absolute path in the guest (empty for host entries).
    pub path: PathBuf,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }

    /// The modification time, for the guest.
    pub fn mtime(&self) -> std::time::SystemTime {
        let units = self.write_time.saturating_sub(UNIX_EPOCH_FILETIME);
        std::time::UNIX_EPOCH + std::time::Duration::from_nanos(units.saturating_mul(100))
    }
}

/// CLIPRDR_FILELIST / FILEGROUPDESCRIPTORW.
pub fn encode(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + entries.len() * DESCRIPTOR_SIZE);
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for e in entries {
        let start = out.len();
        let flags = FD_ATTRIBUTES | FD_WRITESTIME | FD_FILESIZE | FD_SHOWPROGRESSUI;
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&[0; 16 + 8 + 8]); // clsid, sizel, pointl
        out.extend_from_slice(&e.attributes.to_le_bytes());
        out.extend_from_slice(&[0; 16]); // creation, last access
        out.extend_from_slice(&e.write_time.to_le_bytes());
        out.extend_from_slice(&((e.size >> 32) as u32).to_le_bytes());
        out.extend_from_slice(&(e.size as u32).to_le_bytes());
        let mut name = [0u16; MAX_NAME + 1];
        for (d, s) in name.iter_mut().zip(e.name.encode_utf16().take(MAX_NAME)) {
            *d = s;
        }
        for u in name {
            out.extend_from_slice(&u.to_le_bytes());
        }
        debug_assert_eq!(out.len() - start, DESCRIPTOR_SIZE);
    }
    out
}

/// Parses a CLIPRDR_FILELIST from the host. Names are checked: they become
/// paths in the guest.
pub fn decode(data: &[u8]) -> Result<Vec<Entry>, String> {
    let count = data.get(..4).ok_or("short file list")?;
    let count = u32::from_le_bytes(count.try_into().unwrap()) as usize;
    if count > MAX_ENTRIES || data.len() < 4 + count * DESCRIPTOR_SIZE {
        return Err(format!(
            "file list of {count} entries in {} bytes",
            data.len()
        ));
    }
    let mut out = Vec::with_capacity(count);
    for d in data[4..4 + count * DESCRIPTOR_SIZE]
        .as_chunks::<DESCRIPTOR_SIZE>()
        .0
    {
        let u32_at = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
        let flags = u32_at(0);
        let attributes = if flags & FD_ATTRIBUTES != 0 {
            u32_at(36)
        } else {
            0
        };
        let write_time = if flags & FD_WRITESTIME != 0 {
            u64::from_le_bytes(d[56..64].try_into().unwrap())
        } else {
            0
        };
        let size = if flags & FD_FILESIZE != 0 {
            (u64::from(u32_at(64)) << 32) | u64::from(u32_at(68))
        } else {
            0
        };
        let units: Vec<u16> = d[72..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|&u| u != 0)
            .collect();
        let name = String::from_utf16_lossy(&units);
        check_relative(&name)?;
        out.push(Entry {
            name,
            attributes,
            size,
            write_time,
            path: PathBuf::new(),
        });
    }
    Ok(out)
}

/// A host name must stay below the paste target: no root, no `..`, no
/// `/`, no reserved characters.
fn check_relative(name: &str) -> Result<(), String> {
    let bad = name.is_empty()
        || name.starts_with(['\\', '/'])
        || name.contains(['/', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
        || name
            .split('\\')
            .any(|c| c.is_empty() || c == "." || c == "..");
    if bad {
        Err(format!("invalid file name in the host list: {name:?}"))
    } else {
        Ok(())
    }
}

/// The file last read for the host, kept open: a client reads a file in
/// many File Contents Requests, and opening it costs more than the read
/// (as the user, on Windows).
pub type OpenFile = std::sync::Mutex<Option<(PathBuf, File)>>;

/// Guest file lists the host can read: the current one and the ones frozen
/// by `LockClipData`.
#[derive(Default)]
pub struct GuestFiles {
    /// Guest clipboard serial and its list, built on the first request.
    current: Option<(u32, Arc<Vec<Entry>>)>,
    /// Serial of the guest copy on the clipboard now, list built or not.
    serial: Option<u32>,
    locked: HashMap<u32, Locked>,
}

enum Locked {
    /// Taken before the list of the guest copy `serial` was built: bound
    /// to that copy's list only, never to a later one.
    Waiting {
        serial: Option<u32>,
    },
    List(Arc<Vec<Entry>>),
}

/// More locks than this is a host that forgets to unlock.
const MAX_LOCKS: usize = 64;

impl GuestFiles {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The list for guest clipboard `serial`, if already built.
    pub fn cached(&self, serial: u32) -> Option<Arc<Vec<Entry>>> {
        self.current
            .as_ref()
            .filter(|(s, _)| *s == serial)
            .map(|(_, e)| e.clone())
    }

    pub fn set_current(&mut self, serial: u32, entries: Arc<Vec<Entry>>) {
        // Locks taken on this copy before its list was built (MS-RDPECLIP:
        // a lock freezes the content of the moment it is taken).
        for lock in self.locked.values_mut() {
            if let Locked::Waiting { serial: s } = lock
                && s.is_none_or(|s| s == serial)
            {
                *lock = Locked::List(entries.clone());
            }
        }
        self.current = Some((serial, entries));
    }

    /// A new guest copy: the old list is not the current content anymore.
    pub fn clipboard_changed(&mut self, serial: u32) {
        self.current = None;
        self.serial = Some(serial);
    }

    pub fn lock(&mut self, id: u32) -> Result<(), Error> {
        if self.locked.len() >= MAX_LOCKS && !self.locked.contains_key(&id) {
            return Err(Error::Failed("too many clipboard locks".into()));
        }
        let lock = match &self.current {
            Some((s, e)) if self.serial.is_none_or(|serial| serial == *s) => {
                Locked::List(e.clone())
            }
            _ => Locked::Waiting {
                serial: self.serial,
            },
        };
        self.locked.insert(id, lock);
        Ok(())
    }

    pub fn unlock(&mut self, id: u32) {
        self.locked.remove(&id);
    }

    pub fn entries(&self, clip_data_id: Option<u32>) -> Result<Arc<Vec<Entry>>, Error> {
        match clip_data_id {
            Some(id) => match self.locked.get(&id) {
                Some(Locked::List(e)) => Ok(e.clone()),
                Some(Locked::Waiting { .. }) => Err(Error::NoData(format!(
                    "file list of lock {id} not requested yet"
                ))),
                None => Err(Error::NotFound(format!("clipboard lock {id}"))),
            },
            None => self
                .current
                .as_ref()
                .map(|(_, e)| e.clone())
                .ok_or_else(|| Error::NoData("no file list requested".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, dir: bool, size: u64) -> Entry {
        Entry {
            name: name.into(),
            attributes: if dir {
                FILE_ATTRIBUTE_DIRECTORY
            } else {
                FILE_ATTRIBUTE_ARCHIVE
            },
            size,
            write_time: 0x01DB_0000_1234_5678,
            path: PathBuf::new(),
        }
    }

    #[test]
    fn descriptor_roundtrip() {
        let list = vec![
            entry("dir", true, 0),
            entry("dir\\é.txt", false, 5_000_000_000),
            entry("b.bin", false, 3),
        ];
        let blob = encode(&list);
        assert_eq!(blob.len(), 4 + 3 * 592);
        assert_eq!(&blob[..4], &3u32.to_le_bytes());
        // nFileSizeHigh / nFileSizeLow of the second descriptor.
        let d = &blob[4 + 592..4 + 2 * 592];
        assert_eq!(u32::from_le_bytes(d[64..68].try_into().unwrap()), 1);
        assert_eq!(
            u32::from_le_bytes(d[68..72].try_into().unwrap()),
            (5_000_000_000u64 & 0xFFFF_FFFF) as u32
        );
        assert_eq!(decode(&blob).unwrap(), list);
    }

    #[test]
    fn host_names_stay_relative() {
        for bad in [
            "..\\x",
            "a\\..\\..\\x",
            "\\x",
            "C:\\x",
            "a\\\\b",
            "a/b",
            "a\\.\\b",
        ] {
            assert!(decode(&encode(&[entry(bad, false, 1)])).is_err(), "{bad}");
        }
        assert!(decode(&encode(&[entry("a\\b c\\d.txt", false, 1)])).is_ok());
        assert!(decode(&[1, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn filetimes() {
        let e = Entry {
            write_time: UNIX_EPOCH_FILETIME + 15 * 10_000_000,
            ..entry("a", false, 0)
        };
        assert_eq!(
            e.mtime(),
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(15)
        );
    }

    #[test]
    fn locks_before_the_list() {
        let mut g = GuestFiles::default();
        g.clipboard_changed(1);
        g.lock(7).unwrap();
        assert!(matches!(g.entries(Some(7)), Err(Error::NoData(_))));
        let list = Arc::new(vec![entry("a", false, 1)]);
        g.set_current(1, list.clone());
        assert_eq!(g.entries(Some(7)).unwrap(), list);
        g.clipboard_changed(2);
        g.set_current(2, Arc::new(vec![]));
        // The lock keeps the old content.
        assert_eq!(g.entries(Some(7)).unwrap(), list);
        assert!(g.entries(None).unwrap().is_empty());
        g.unlock(7);
        assert!(matches!(g.entries(Some(7)), Err(Error::NotFound(_))));
    }

    #[test]
    fn waiting_lock_keeps_its_copy() {
        // Locked on copy 1, whose list is never built; copy 2's list must
        // not be served under it.
        let mut g = GuestFiles::default();
        g.clipboard_changed(1);
        g.lock(7).unwrap();
        g.clipboard_changed(2);
        g.lock(8).unwrap();
        let list = Arc::new(vec![entry("b", false, 1)]);
        g.set_current(2, list.clone());
        assert!(matches!(g.entries(Some(7)), Err(Error::NoData(_))));
        assert_eq!(g.entries(Some(8)).unwrap(), list);
    }
}
