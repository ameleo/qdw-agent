# qdw-agent

Guest agents for QEMU `-display dbus`, written in Rust, for Windows and Linux guests. They replace
spice-vdagent: the host and the agent talk over one virtio-serial port, with a peer-to-peer D-Bus
session on it and one versioned D-Bus interface per feature, as defined by
[qdw-agent-protocol](https://github.com/ameleo/qemu-dbus-webrtc/tree/main/crates/agent-protocol).

They provide the clipboard (text, images and files) and the signed-in user's consent before
someone views or controls the session. The rest no longer goes through an agent: the pointer
uses QEMU's own tablet, and client cameras and printers reach the guest as USB devices over
usb-redir (USB video class, IPP over USB), which the guest drives with its own drivers.

## QEMU setup

```
-device virtio-serial-pci,id=virtserial1
-chardev dbus,id=agent0,name=fr.ameleo.agent.0
-device virtserialport,name=fr.ameleo.agent.0,chardev=agent0,bus=virtserial1.0,nr=1
```

The agents do not use the `qemu-vdagent` chardev or the `com.redhat.spice.0` port.

## Agents

| Crate | Program | Guests | Documentation |
|---|---|---|---|
| `crates/windows` | `qdw-agent.exe`, a Windows service and its session agent | Windows 10 (2004 or later for the package) and 11 | [crates/windows](crates/windows/README.md) |
| `crates/linux` | `qdw-agent`, a system daemon and a session agent per graphical session | Wayland sessions of GNOME, Plasma and the wlroots compositors | [crates/linux](crates/linux/README.md) |

`crates/common` holds the code both agents share, with nothing of either system: the D-Bus
framing of the port stream, the zbus transport over it, and the MS-RDPECLIP file lists with
their locks.

Each agent builds on its own system only, so build one at a time:

```
cargo build --release -p qdw-agent-windows    # on Windows
cargo build --release -p qdw-agent-linux      # on Linux
```

Each release on the [releases page](https://github.com/ameleo/qdw-agent/releases) provides the
Windows agent as an MSIX package, signed with an internal certificate that comes with it, and
the Linux agent as an RPM for Fedora 45. Both agents share
one version. Up to 0.9.0 they had repositories of their own,
[qdw-agent-win](https://github.com/ameleo/qdw-agent-win) and
[qdw-agent-linux](https://github.com/ameleo/qdw-agent-linux).

## License

The agents are free software under the GNU General Public License, version 3 only; see
[LICENSE](LICENSE). The D-Bus interfaces they implement,
[qdw-agent-protocol](https://github.com/ameleo/qemu-dbus-webrtc/tree/main/crates/agent-protocol),
are under the MIT or Apache-2.0 license, so that other hosts and agents can implement them.
