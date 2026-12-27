# The Linux guest agent for Fedora. `make rpm` builds it from the Git tree; the release
# workflow builds it for each tag. The build fetches the crates with cargo (Cargo.lock), so
# it needs the network.

# A Rust release build has no debug information to split.
%global debug_package %{nil}

Name:           qdw-agent
Version:        0.10.3
Release:        1%{?dist}
Summary:        Guest agent for QEMU -display dbus
License:        GPL-3.0-only
URL:            https://github.com/ameleo/qdw-agent
Source0:        %{name}-%{version}.tar.gz
ExclusiveArch:  x86_64

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  make
BuildRequires:  systemd-rpm-macros

# File clipboard: host files pasted in the guest.
Requires:       fuse3
# The package was ameleo-display-agent up to 0.9.0-1 (Fedora Packaging Guidelines,
# "Renaming/Replacing or Removing Existing Packages").
Provides:       ameleo-display-agent%{?_isa} = %{version}-%{release}
Obsoletes:      ameleo-display-agent < 0.9.0-2
%{?systemd_requires}

%description
The Linux guest agent of QEMU's -display dbus: it replaces spice-vdagent and implements the
D-Bus interfaces of qdw-agent-protocol over the virtio-serial port fr.ameleo.agent.0. A system daemon owns the
port; a session agent in each Wayland session (GNOME, Plasma, wlroots) handles the clipboard,
files copied both ways and the user's consent.

%prep
%autosetup

%build
make -C crates/linux

%install
%make_install -C crates/linux PREFIX=%{_prefix}

%post
%systemd_post qdw-agent.service
# Up to 0.7 the agent made CUPS queues for the client printers, and kept the
# desktop effects chosen by the host: they go.
if command -v lpstat >/dev/null 2>&1; then
    LC_ALL=C lpstat -v 2>/dev/null | sed -n 's/^device for \(.*\): ameleo:.*/\1/p' |
        while read -r q; do lpadmin -x "$q" >/dev/null 2>&1 || :; done
fi
rm -rf /var/lib/ameleo-display-agent
if [ $1 -eq 1 ]; then
    # Every graphical session starts the session agent.
    systemctl --global enable qdw-agent-session.service >/dev/null 2>&1 || :
    # A daemon installed before (make deploy) runs the new binary.
    systemctl try-restart qdw-agent.service >/dev/null 2>&1 || :
fi

%preun
%systemd_preun qdw-agent.service
if [ $1 -eq 0 ]; then
    systemctl --global disable qdw-agent-session.service >/dev/null 2>&1 || :
fi

%postun
%systemd_postun_with_restart qdw-agent.service
udevadm control --reload >/dev/null 2>&1 || :

# After the whole transaction: an upgrade from ameleo-display-agent has removed
# it by now, its scriptlets stopped its daemon and disabled its session agent,
# so the port is free. udev starts the daemon when the agent port is there, or
# it restarts on the new binary. A session agent started under the old name
# runs until the user logs out; the new one starts at the next login.
%posttrans
udevadm control --reload >/dev/null 2>&1 || :
udevadm trigger --action=add --subsystem-match=virtio-ports >/dev/null 2>&1 || :

%files
%license LICENSE
%doc crates/linux/README.md CHANGELOG.md
%{_bindir}/qdw-agent
%{_unitdir}/qdw-agent.service
%{_userunitdir}/qdw-agent-session.service
%{_udevrulesdir}/60-qdw-agent.rules
%{_datadir}/gnome-shell/extensions/qdw-agent@ameleo.fr/

%changelog
* Sun Dec 27 2026 Mickael Bourneuf - 0.10.3-1
- A user of the VM can no longer cut the service off from the system bus (zbus 6.9.0).
- Dependencies updated, among them tokio 1.55 and fuser 0.23 (the file clipboard).

* Wed Dec 16 2026 Mickael Bourneuf - 0.10.2-1
- Windows-only fixes (clipboard helper restart); no change to the Linux agent.

* Wed Dec 16 2026 Mickael Bourneuf - 0.10.1-1
- Windows-only fix (MSIX package removal); no change to the Linux agent.

* Wed Dec 16 2026 Mickael Bourneuf - 0.10.0-1
- Renamed qdw-agent; replaces ameleo-display-agent.
- GNOME Shell extension renamed qdw-agent@ameleo.fr, renamed in enabled-extensions.
- D-Bus contract from qemu-dbus-webrtc v0.8.1, the same as protocol 0.8.0.

* Tue Dec 15 2026 Mickael Bourneuf - 0.9.0-1
- Client printers, file transfer and desktop effects removed; protocol 0.8.0.
- Removes the CUPS queues and backend of earlier versions.

* Thu Dec 10 2026 Mickael Bourneuf - 0.7.0-1
- Mouse removed: the host places the pointer with QEMU's tablet.
- Protocol 0.7.0.

* Wed Dec 09 2026 Mickael Bourneuf - 0.3.0-1
- Client cameras and drives removed: cameras come through QEMU USB.
- No more PipeWire or OpenH264 dependency.

* Sat Dec 05 2026 Mickael Bourneuf - 0.2.0-1
- Protocol 0.4.0 (zbus 6); Reset locks the session.
- The user's consent before someone views or controls the session.
- The client cameras' decoder in a sandboxed process.

* Sun Nov 15 2026 Mickael Bourneuf - 0.1.0-1
- First release.
