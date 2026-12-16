# Windows agent

A Windows guest agent for QEMU `-display dbus`, written in Rust. It replaces spice-vdagent-win:
the host and the agent talk over one virtio-serial port, with a peer-to-peer D-Bus session on it
and one versioned D-Bus interface per feature, as defined by
[qdw-agent-protocol](https://github.com/ameleo/qemu-dbus-webrtc/tree/main/crates/agent-protocol).

It provides the clipboard (text, images and files) and the signed-in user's consent before someone
views or controls the session. It also sets font smoothing to grayscale in the user's session, as
ClearType's colored fringes do not survive the video encoding.

The agent does not move the pointer: the host drives a USB tablet, which works from boot, on the
logon screen and without the agent. On several monitors, a mouse filter driver makes the tablet
cover the whole virtual desktop.

It runs on Windows 10 and Windows 11; its package needs Windows 10 version 2004 or later. The client cameras and printers are
not the agent's: the host redirects them as USB devices, a webcam and an IPP over USB printer,
which Windows drives with its own drivers.

## QEMU setup

```
-device virtio-serial-pci,id=virtserial1
-chardev dbus,id=agent0,name=fr.ameleo.agent.0
-device virtserialport,name=fr.ameleo.agent.0,chardev=agent0,bus=virtserial1.0,nr=1
```

The agent does not use the `qemu-vdagent` chardev or the `com.redhat.spice.0` port.

In the guest, the agent needs the virtio-serial driver (vioserial) of
[virtio-win](https://github.com/virtio-win/virtio-win-pkg-scripts): without it, Windows shows no
port and the agent waits for one, retrying every 5 seconds.

## Repository layout

| Crate | Role |
|---|---|
| `crates/windows` | `qdw-agent.exe`: the Windows service and the session agent |

The modules of `crates/windows/src`, by feature:

| Module | Role |
|---|---|
| `main`, `service`, `session`, `ifaces` | Entry points, the Windows service, the D-Bus session and its `Agent.*` interfaces |
| `channel/` | The virtio-serial port and the D-Bus sessions on it |
| `desktop/` | The desktop thread: the input desktop, the session state, the clipboard ownership and the font smoothing |
| `clipboard/` | The clipboard formats and their conversions |
| `file_clipboard/` | The clipboard of files: file lists, the virtual file data object and its helper process |
| `feature` | The features with their own interfaces |
| `consent` | The user's consent: the request dialog, the corner panel and the band around the screens |
| `host` | Calls from the agent's threads to the host, on the session task |
| `previous` | What earlier versions left in the guest, which `install` and `uninstall` remove |
| `user`, `win` | User session and Win32 helpers |

## Building

On Windows, with stable Rust:

```
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --release -p qdw-agent-windows --target-dir target\static
```

With the static C runtime, nothing else needs to be installed in the guest.
`packaging\msix.ps1` packs it into an MSIX package, and signs it when given a certificate; the
release workflow signs it with the `CN=Ameleo` certificate.

## Installing in the guest

Each release on the [releases page](https://github.com/ameleo/qdw-agent/releases) provides
`qdw-agent-<version>-x64.msix`, signed with the `CN=Ameleo` certificate, and that certificate,
`Ameleo.cer`. Windows installs the package once the certificate is trusted on the machine, in
`LocalMachine\TrustedPeople`, which holds for all its users. The package needs Windows 10
version 2004 or later and an administrator. From an elevated PowerShell:

```powershell
Import-Certificate -FilePath Ameleo.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople
Add-AppxPackage qdw-agent-<version>-x64.msix
```

The package registers the `qdw-agent` service, which runs as LocalSystem and starts with
Windows; if it is not running after the installation, `Start-Service qdw-agent` starts it. A
newer package installs over it the same way, and
`Get-AppxPackage Ameleo.QdwAgent | Remove-AppxPackage` removes it.

In the package, the session agent starts the clipboard helper through the Secondary Logon
service (`seclogon`), which Windows starts on demand. Where that service is disabled, as the
DISA STIG for Windows 11 requires (WN11-00-000175), the helper does not start: text and images
still go through the clipboard, files do not. An agent installed with `install` does not use
that service.

### From an agent installed with `install`

Up to 0.9 the agent came in a zip, and `qdw-agent.exe install` registered its service. That
service has the package's name: remove it first, with the version that installed it, from an
elevated prompt (in PowerShell, type `sc.exe`, because `sc` is an alias of `Set-Content`):

```
sc.exe stop qdw-agent
qdw-agent.exe uninstall
```

`install` and `uninstall` remain, to run a build of the agent without a package (Windows 10
version 1703 or later).

`install` and `uninstall` also remove what earlier versions left in the guest:

* Before 0.9, the agent applied the display effects the host asked for (wallpaper, font
  smoothing, animations), saved under `HKLM\SOFTWARE\qdw-agent`: the key goes. The effects were
  never written to the user's profile, so they end with the session.
* Before 0.8, the agent made the client printers, as virtual printers of a Print Support App:
  its package, `Ameleo.QdwAgent.Printers` (before 0.6 `Ameleo.DisplayAgent.Printers`), is
  removed for all users with its virtual printers. `qdw-agent-print.msix` and `.cer` may then be
  deleted; the `CN=Ameleo` certificate that `install` trusted stays in
  `LocalMachine\TrustedPeople`.
* Before 0.6, the agent was `ameleo-display-agent.exe`. Its service, `ameleo-display-agent`, is
  stopped and deleted (it holds the port), and its registry key,
  `HKLM\SOFTWARE\ameleo-display-agent`, goes. The old files (`ameleo-display-agent.exe`, the old `.msix` and
  `.cer`, `C:\ProgramData\ameleo-display-agent`) may then be deleted.
* Before 0.5, the agent made the client cameras: the registration of the virtual camera source,
  `vcam_source.dll`, and the AppContainer profile of its decoder go. The DLL may then be deleted.

If spice-vdagent (the `spice-agent` service) is installed, stop and disable it: both agents
would try to own the clipboard.

The service runs as LocalSystem and starts `qdw-agent.exe session` as SYSTEM in the
active console session. It restarts the session agent when it crashes and when the console moves
to another session.

### Debugging

`qdw-agent.exe console` runs the session agent in the foreground and writes its logs
to stderr. Stop the service first, because only one process can open the port. The console mode
must run elevated, because the vioserial port is not open to regular users (the error is
`Access denied (os error 5)`). Without SYSTEM rights, it cannot follow the logon screen and the
UAC secure desktop.

```powershell
$env:QDW_AGENT_LOG = "debug"
qdw-agent.exe console 2> agent.log
```

The service writes its logs to `C:\ProgramData\qdw-agent\qdw-agent-*.log`.
Logging never blocks the agent: if the writer falls behind, lines are dropped.

| Variable | Default | Effect |
|---|---|---|
| `QDW_AGENT_LOG` | `info` | The `tracing` filter, such as `debug` or `debug,qdw_agent::file_clipboard=trace` |

## How the agent implements the protocol

[qdw-agent-protocol](https://github.com/ameleo/qemu-dbus-webrtc/tree/main/crates/agent-protocol) documents the D-Bus
interfaces for hosts. This section describes how this agent implements them in Windows.

The agent follows the D-Bus framing on the stream and polls `HostConnected` on the port, because
vioserial does not complete a pending read when the host goes away.

### Clipboard

The agent offers the host's data with delayed rendering: nothing crosses the port until an app
pastes. A paste waits at most 5 seconds for the host, so the pasting app never looks hung.
`Clipboard1.Request` fails with `SessionLocked` while the session is locked: a locked user's
clipboard is not given out.

Files are exchanged the MS-RDPECLIP way (`FileClipboard1`, `Host.FileClipboard1`), as the
`FileGroupDescriptorW` type of `Clipboard1`:

* A copy of files in the guest (`CF_HDROP`, from Explorer) is announced as a file list. Windows
  hides such a copy from the session agent, which runs as SYSTEM, so the clipboard helper (see
  below), which runs as the logged on user while one is logged on, watches the clipboard and
  reports each copy of files to the agent. The agent builds the list, folders included, as the
  logged on user, when the host asks for it, and serves the files' contents by ranges.
* A file list from the host becomes a data object of virtual files (`FileGroupDescriptorW` and
  `FileContents`), which Explorer pastes from. Explorer gives up on the contents of a data
  object owned by another account, so the object lives in `qdw-agent.exe clipboard-helper`,
  which the session agent starts as the logged on user, as soon as one is logged on, and talks
  to over two pipes. It reads ahead, so a large paste streams.


### Consent

Before someone views or controls the session, the host asks the signed-in user
(`Consent1.Ask`):

* The request is a Windows task dialog: who asks, and whether to see the screen or to control
  it. Refuse is the default (Enter, Esc and closing refuse), Accept stays disabled for a
  second, and the request is refused after 30 seconds, as at once while the session is locked,
  the logon screen shows, or another request is shown.
* While a consent lasts, a panel in the bottom right corner says who sees or controls the
  session, with Take control back and Stop (`Host.Consent1.Stopped`); the user may reduce it to
  a tab, not hide it. A thin band runs around every screen, orange under control and blue when
  the screen is only seen. The remote viewer sees it too.
* The session's lock, the logon screen, a new D-Bus session and `Agent1.Reset` stop every
  consent.

The windows belong to the session agent (SYSTEM), so that User Interface Privilege Isolation
keeps the user's programs from clicking them. `cargo test -p qdw-agent-windows
consent::tests::preview -- --ignored` shows them on the desktop and saves pictures of them in
the temp directory.

## Comparison with spice-vdagent

| spice-vdagent | This agent |
|---|---|
| Absolute mouse, multiple monitors, 5 buttons, wheel | **Left to the host**: a USB tablet, with a mouse filter driver for several monitors; the protocol has no mouse interface any more |
| Clipboard text, both ways, on demand | Same; the agent converts line endings |
| Clipboard images in PNG and BMP | Same, plus the registered `PNG` format, which keeps transparency |
| No file copy and paste through the clipboard | Files and folders, both ways, the MS-RDPECLIP way (`FileClipboard1`) |
| Host clipboard lost when the desktop switches | Announced again on the new desktop |
| Maximum clipboard size | `Clipboard1.MaxSize` property |
| Disabling wallpaper, font smoothing and animations, kept across reboots and applied again at logon | Left out: no host asks for it; font smoothing goes to grayscale in every session |
| File transfer to Downloads, `name (n).ext`, disk space check, refused when locked, opens Explorer | Left out: files go through the clipboard (`FileClipboard1`) |
| Reset when the client disconnects | `Agent1.Reset()`, done implicitly on every new session; it releases the host clipboard and locks the session |
| The service restarts the agent after a crash or a console change | Same |
| Monitor configuration (`SetDisplayConfig`) | **Left out on purpose**: the layout belongs to the display driver |
| Color depth | Left out (meaningless on a virtual GPU) |
| Capability bitmask | Replaced by D-Bus interfaces and introspection |

## Not supported yet

* A certificate from a public certification authority: the package is signed with an
  internal one, `CN=Ameleo`, which each machine must trust.

## License

The agent is free software under the GNU General Public License, version 3 only; see
[LICENSE](../../LICENSE). The D-Bus interfaces it implements,
[qdw-agent-protocol](https://github.com/ameleo/qemu-dbus-webrtc/tree/main/crates/agent-protocol), are under the MIT
or Apache-2.0 license, so that other hosts and agents can implement them.
