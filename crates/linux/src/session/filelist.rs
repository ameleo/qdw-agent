// SPDX-License-Identifier: GPL-3.0-only

//! File lists on the clipboard, MS-RDPECLIP style.
//!
//! Guest to host: files copied in a file manager (`text/uri-list`) become a
//! CLIPRDR_FILELIST, the packed `FILEGROUPDESCRIPTORW` that RDP puts on the
//! wire, and file contents are read on demand
//! (`FileClipboard1.FileContents`). The session agent runs as the user, so
//! it reads only what the user can read.
//!
//! Host to guest: the host's list is decoded by `qdw_agent_common::filelist`,
//! and served by [`super::hostfiles`]. The list format and the locks of
//! both directions are there too.

use std::ffi::OsString;
use std::fs::File;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use proto::Error;
use proto::file_contents::{MAX_RANGE, RANGE, SIZE};
pub use qdw_agent_common::filelist::{Entry, GuestFiles, OpenFile, decode, encode};
use qdw_agent_common::filelist::{
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_READONLY, MAX_ENTRIES, MAX_NAME, UNIX_EPOCH_FILETIME,
};

/// The paths of a `text/uri-list` or `x-special/gnome-copied-files`: local
/// `file:` URIs only.
pub fn parse_uri_list(data: &[u8]) -> Vec<PathBuf> {
    String::from_utf8_lossy(data)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let rest = l
                .strip_prefix("file://localhost/")
                .map(|r| format!("/{r}"))
                .or_else(|| l.strip_prefix("file://").map(String::from))?;
            if !rest.starts_with('/') {
                return None; // another host
            }
            Some(PathBuf::from(OsString::from_vec(percent_decode(&rest))))
        })
        .collect()
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// A `file://` URI for `path`.
pub fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// Lists the copied items and everything below the copied directories,
/// each directory before its content.
pub fn walk(roots: &[PathBuf]) -> Result<Vec<Entry>, Error> {
    let mut out = Vec::new();
    for root in roots {
        let name = root
            .file_name()
            .map(component)
            .ok_or_else(|| Error::InvalidArgument(format!("cannot copy {}", root.display())))?;
        add(root, name, true, &mut out)?;
    }
    Ok(out)
}

/// A file name as one component of a `\` separated name.
fn component(name: &std::ffi::OsStr) -> String {
    name.to_string_lossy().replace('\\', "_")
}

fn add(path: &Path, name: String, root: bool, out: &mut Vec<Entry>) -> Result<(), Error> {
    if out.len() >= MAX_ENTRIES {
        return Err(Error::Failed(format!("more than {MAX_ENTRIES} files")));
    }
    if name.encode_utf16().count() > MAX_NAME {
        return Err(Error::Failed(format!(
            "path too long for the clipboard: {name}"
        )));
    }
    // A link to a file is copied as the file. A link to a directory is
    // not followed below the copied items (it could loop, or leave the
    // tree), only when it is one of them.
    let link = std::fs::symlink_metadata(path)
        .map_err(|e| Error::Failed(format!("{}: {e}", path.display())))?;
    let md = if link.file_type().is_symlink() {
        match std::fs::metadata(path) {
            Ok(md) if md.is_file() || (root && md.is_dir()) => md,
            _ => {
                tracing::debug!("not copied: {}", path.display());
                return Ok(());
            }
        }
    } else {
        link
    };
    if !md.is_file() && !md.is_dir() {
        // A pipe or a device: reading it would block or never end.
        tracing::debug!("not copied: {}", path.display());
        return Ok(());
    }
    let mut attributes = if md.is_dir() {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        FILE_ATTRIBUTE_ARCHIVE
    };
    if name.rsplit('\\').next().is_some_and(|n| n.starts_with('.')) {
        attributes |= FILE_ATTRIBUTE_HIDDEN;
    }
    if md.permissions().mode() & 0o222 == 0 {
        attributes |= FILE_ATTRIBUTE_READONLY;
    }
    let write_time = (md.mtime().max(0) as u64)
        .saturating_mul(10_000_000)
        .saturating_add(md.mtime_nsec().max(0) as u64 / 100)
        .saturating_add(UNIX_EPOCH_FILETIME);
    out.push(Entry {
        name: name.clone(),
        attributes,
        size: if md.is_dir() { 0 } else { md.len() },
        write_time,
        path: path.to_path_buf(),
    });
    if md.is_dir() {
        let mut children: Vec<_> = std::fs::read_dir(path)
            .map_err(|e| Error::Failed(format!("{}: {e}", path.display())))?
            .filter_map(|e| e.ok())
            .collect();
        children.sort_by_key(|e| e.file_name());
        for child in children {
            let child_name = format!("{name}\\{}", component(&child.file_name()));
            add(&child.path(), child_name, false, out)?;
        }
    }
    Ok(())
}

/// Answers a File Contents Request on `entries`.
pub fn contents(
    entries: &[Entry],
    open: &OpenFile,
    lindex: i32,
    flags: u32,
    position: u64,
    requested: u32,
) -> Result<Vec<u8>, Error> {
    let entry = usize::try_from(lindex)
        .ok()
        .and_then(|i| entries.get(i))
        .ok_or_else(|| Error::NotFound(format!("file index {lindex}")))?;
    if entry.is_dir() {
        return Err(Error::InvalidArgument(format!(
            "{} is a directory",
            entry.name
        )));
    }
    let mut open = open.lock().unwrap();
    if open.as_ref().is_none_or(|(p, _)| *p != entry.path) {
        let file = File::open(&entry.path)
            .map_err(|e| Error::Failed(format!("{}: {e}", entry.path.display())))?;
        *open = Some((entry.path.clone(), file));
    }
    let file = &open.as_ref().unwrap().1;
    if flags & SIZE != 0 {
        let size = file
            .metadata()
            .map_err(|e| Error::Failed(e.to_string()))?
            .len();
        return Ok(size.to_le_bytes().to_vec());
    }
    if flags & RANGE == 0 {
        return Err(Error::InvalidArgument(format!("flags {flags:#x}")));
    }
    let want = requested.min(MAX_RANGE) as usize;
    let mut buf = vec![0u8; want];
    let mut got = 0;
    while got < want {
        match file.read_at(&mut buf[got..], position + got as u64) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(Error::Failed(e.to_string())),
        }
    }
    buf.truncate(got);
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_lists() {
        let list = b"# comment\r\nfile:///home/a/T%C3%A9l%C3%A9chargements/x%20y.pdf\r\n\
            file://localhost/tmp/b\r\nhttps://example.com/c\r\nfile://other/d\r\n";
        assert_eq!(
            parse_uri_list(list),
            [
                PathBuf::from("/home/a/Téléchargements/x y.pdf"),
                PathBuf::from("/tmp/b")
            ]
        );
        // Nautilus: the action, then the URIs.
        assert_eq!(
            parse_uri_list(b"copy\nfile:///a%2"),
            [PathBuf::from("/a%2")]
        );
        let p = Path::new("/run/user/1000/x y/é");
        assert_eq!(parse_uri_list(file_uri(p).as_bytes()), [p.to_path_buf()]);
    }

    #[test]
    fn walk_and_read() {
        let dir = std::env::temp_dir().join(format!("ada-walk-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("f.txt"), b"hello world").unwrap();
        std::fs::write(dir.join(".hidden"), b"").unwrap();
        // A link out of the tree is not followed, a pipe is left out.
        std::os::unix::fs::symlink("/", dir.join("root")).unwrap();
        rustix::fs::mknodat(
            rustix::fs::CWD,
            dir.join("pipe"),
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        let out = walk(std::slice::from_ref(&dir)).unwrap();
        let top = dir.file_name().unwrap().to_string_lossy().into_owned();
        let names: Vec<_> = out.iter().map(|e| e.name.clone()).collect();
        assert_eq!(
            names,
            [
                top.clone(),
                format!("{top}\\.hidden"),
                format!("{top}\\sub"),
                format!("{top}\\sub\\f.txt")
            ]
        );
        assert_eq!(
            out[1].attributes & FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_HIDDEN
        );
        assert_eq!(out[3].size, 11);

        let open = OpenFile::default();
        assert_eq!(
            contents(&out, &open, 3, SIZE, 0, 0).unwrap(),
            11u64.to_le_bytes()
        );
        assert_eq!(contents(&out, &open, 3, RANGE, 6, 100).unwrap(), b"world");
        assert!(contents(&out, &open, 3, RANGE, 11, 5).unwrap().is_empty());
        assert!(contents(&out, &open, 2, RANGE, 0, 5).is_err(), "directory");
        drop(open);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
