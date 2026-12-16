// SPDX-License-Identifier: GPL-3.0-only

//! The GNOME clipboard and the consent border, through the agent's GNOME
//! Shell extension
//! (`gnome-shell-extension/`): Mutter has no data control protocol, the
//! Shell has the clipboard. The extension serves
//! `fr.ameleo.DisplayAgent.Shell1` on the Shell's connection to the session
//! bus, and answers only this program.
//!
//! The Shell sets a selection with its data: when the host copies, the
//! agent fetches the host data at once (one type) instead of on paste.

use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::mpsc;

use super::wayland::Event;

/// The extension's uuid.
pub const EXTENSION: &str = "qdw-agent@ameleo.fr";
/// Its uuid up to 0.9, when the agent was ameleo-display-agent.
const OLD_EXTENSION: &str = "ameleo-display-agent@ameleo.fr";
/// How long the renamed extension may take to answer once enabled.
const ENABLE_WAIT: Duration = Duration::from_secs(5);

#[zbus::proxy(
    interface = "fr.ameleo.DisplayAgent.Shell1",
    default_service = "org.gnome.Shell",
    default_path = "/fr/ameleo/DisplayAgent/Shell"
)]
pub trait Shell {
    /// The types of the current selection.
    fn get_mimetypes(&self) -> zbus::Result<Vec<String>>;
    fn get_content(&self, mime: &str) -> zbus::Result<Vec<u8>>;
    /// Sets the selection: `data` as `mime` (text types are all offered
    /// for a text).
    fn set_content(&self, mime: &str, data: Vec<u8>) -> zbus::Result<()>;
    /// Empties the clipboard if the selection is still the agent's.
    fn clear(&self) -> zbus::Result<()>;
    /// Draws a border of `color` (`0xAARRGGBB`) around the screens, or
    /// removes it (0).
    fn set_border(&self, color: u32) -> zbus::Result<()>;
    /// The selection changed: its types; `ours` when the agent set it.
    #[zbus(signal)]
    fn owner_changed(&self, mimes: Vec<String>, ours: bool) -> zbus::Result<()>;
}

#[derive(Clone)]
pub struct Handle {
    shell: ShellProxy<'static>,
}

impl Handle {
    pub async fn read(&self, mime: &str) -> Result<Vec<u8>, String> {
        self.shell
            .get_content(mime)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn set(&self, mime: &str, data: Vec<u8>) -> Result<(), String> {
        self.shell
            .set_content(mime, data)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn clear(&self) {
        let _ = self.shell.clear().await;
    }

    pub async fn border(&self, color: Option<u32>) {
        if let Err(e) = self.shell.set_border(color.unwrap_or(0)).await {
            tracing::warn!("the GNOME Shell extension does not draw the border: {e}");
        }
    }
}

/// Connects to the extension and forwards the selection changes.
pub async fn connect(events: mpsc::UnboundedSender<Event>) -> anyhow::Result<Handle> {
    let conn = zbus::Connection::session().await?;
    let shell = ShellProxy::builder(&conn)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await?;
    let mut changes = shell.receive_owner_changed().await?;
    let mut first = shell.get_mimetypes().await;
    if first.is_err() && rename_extension().await {
        // The Shell enables it as soon as the setting changes.
        let deadline = tokio::time::Instant::now() + ENABLE_WAIT;
        while first.is_err() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(200)).await;
            first = shell.get_mimetypes().await;
        }
    }
    match first {
        Ok(mimes) => {
            tracing::info!("clipboard: GNOME Shell extension");
            if !mimes.is_empty() {
                let _ = events.send(Event::Selection(Some(mimes)));
            }
        }
        Err(e) => tracing::warn!(
            "the GNOME Shell extension does not answer ({e}): no clipboard until it is enabled \
             (gnome-extensions enable {EXTENSION})"
        ),
    }
    tokio::spawn(async move {
        while let Some(sig) = changes.next().await {
            let Ok(args) = sig.args() else { continue };
            if args.ours {
                continue;
            }
            let mimes = args.mimes;
            let _ = events.send(Event::Selection((!mimes.is_empty()).then_some(mimes)));
        }
    });
    Ok(Handle { shell })
}

/// Up to 0.9 the extension was [`OLD_EXTENSION`]: where the user had it
/// enabled, its uuid becomes [`EXTENSION`] in the Shell's
/// `enabled-extensions`. The Shell loads every installed extension at its
/// start, and enables one as soon as that setting lists it
/// (`js/ui/extensionSystem.js`), so the renamed one runs at once. Returns
/// whether the setting changed.
async fn rename_extension() -> bool {
    let out = match tokio::process::Command::new("gsettings")
        .args(["get", "org.gnome.shell", "enabled-extensions"])
        .output()
        .await
    {
        Ok(out) if out.status.success() => out.stdout,
        Ok(out) => {
            tracing::debug!("gsettings get enabled-extensions: {}", out.status);
            return false;
        }
        Err(e) => {
            tracing::debug!("gsettings: {e}");
            return false;
        }
    };
    let Some(list) = parse_strv(&String::from_utf8_lossy(&out)) else {
        tracing::warn!("enabled-extensions not understood: the extension is not renamed");
        return false;
    };
    let Some(renamed) = renamed(&list) else {
        return false;
    };
    match tokio::process::Command::new("gsettings")
        .args([
            "set",
            "org.gnome.shell",
            "enabled-extensions",
            &format_strv(&renamed),
        ])
        .status()
        .await
    {
        Ok(status) if status.success() => {
            tracing::info!("GNOME Shell extension {OLD_EXTENSION} renamed {EXTENSION}");
            true
        }
        Ok(status) => {
            tracing::warn!("gsettings set enabled-extensions: {status}");
            false
        }
        Err(e) => {
            tracing::warn!("gsettings: {e}");
            false
        }
    }
}

/// `list` with [`OLD_EXTENSION`] in place of [`EXTENSION`]; `None` when
/// there is nothing to change.
fn renamed(list: &[String]) -> Option<Vec<String>> {
    if !list.iter().any(|u| u == OLD_EXTENSION) {
        return None;
    }
    let mut out = Vec::with_capacity(list.len());
    for uuid in list {
        let uuid = if uuid == OLD_EXTENSION {
            EXTENSION
        } else {
            uuid
        };
        if !out.iter().any(|u| u == uuid) {
            out.push(uuid.to_string());
        }
    }
    Some(out)
}

/// A string array as gsettings prints it (`['a', 'b']`, `@as []`), for
/// extension uuids only: `None` for anything else, such as an escape.
fn parse_strv(text: &str) -> Option<Vec<String>> {
    let text = text.trim();
    let text = text.strip_prefix("@as ").unwrap_or(text);
    let inner = text.strip_prefix('[')?.strip_suffix(']')?.trim();
    if inner.is_empty() {
        return Some(Vec::new());
    }
    inner
        .split(',')
        .map(|item| {
            let item = item.trim();
            let uuid = item.strip_prefix('\'')?.strip_suffix('\'')?;
            (!uuid.is_empty() && !uuid.contains(['\'', '"', '\\'])).then(|| uuid.to_string())
        })
        .collect()
}

fn format_strv(list: &[String]) -> String {
    let items: Vec<String> = list.iter().map(|u| format!("'{u}'")).collect();
    format!("[{}]", items.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_uuid_is_renamed_in_place() {
        let list = parse_strv("['a@x', 'ameleo-display-agent@ameleo.fr', 'b@y']\n").unwrap();
        let new = renamed(&list).unwrap();
        assert_eq!(new, ["a@x", "qdw-agent@ameleo.fr", "b@y"]);
        assert_eq!(format_strv(&new), "['a@x', 'qdw-agent@ameleo.fr', 'b@y']");
        // Both listed: once.
        let both = parse_strv("['qdw-agent@ameleo.fr', 'ameleo-display-agent@ameleo.fr']").unwrap();
        assert_eq!(renamed(&both).unwrap(), ["qdw-agent@ameleo.fr"]);
    }

    #[test]
    fn nothing_changes_without_the_old_uuid() {
        assert_eq!(renamed(&parse_strv("@as []").unwrap()), None);
        assert_eq!(
            renamed(&parse_strv("['qdw-agent@ameleo.fr']").unwrap()),
            None
        );
    }

    #[test]
    fn only_plain_uuids_are_understood() {
        assert_eq!(parse_strv("['a\\'b']"), None);
        assert_eq!(parse_strv("a@x"), None);
        assert_eq!(parse_strv("['']"), None);
    }
}
