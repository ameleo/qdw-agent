# Release checklist

A release changes what runs in the guests, so it is tested by hand on real guests before the
tag. Copy this list into the release pull request and tick each item; a release is tagged only
when every item is ticked or explained.

Both agents share one version, `X.Y.Z`. Breaking a name, a path or an installation step that
the README documents needs a new minor version (a new major version from 1.0) and a migration
that the CHANGELOG describes.

## 1. Prepare the release pull request

- [ ] `version` in the root `Cargo.toml` is `X.Y.Z`, and `Cargo.lock` follows (`cargo update
      --workspace`).
- [ ] `crates/linux/packaging/qdw-agent.spec`: `Version: X.Y.Z`, `Release: 1%{?dist}`, and a
      `%changelog` entry for `X.Y.Z-1`. `make -C crates/linux rpm` refuses a spec whose version
      is not the workspace's.
- [ ] `CHANGELOG.md`: the `Unreleased` section becomes `## X.Y.Z — YYYY-MM-DD`. The release
      notes are taken from that section, which must exist.
- [ ] The `qdw-agent-protocol` dependency points to a commit on the main branch of
      qemu-dbus-webrtc, and the CHANGELOG names the server versions it works with.
- [ ] Every name, path and installation step in the READMEs matches the packages.
- [ ] Continuous integration passes on the pull request.

## 2. Build the candidate packages

The release workflow builds them, as it does for the tag, when it is run by hand on the branch
of the release pull request:

```
gh workflow run release.yml --ref <branch>
```

- [ ] The run passes: it also checks that the CHANGELOG has the version's section. It publishes
      nothing.
- [ ] The packages tested below are the run's artifacts, `windows` (the signed MSIX and
      `Ameleo.cer`) and `rpm-fc45`, built from the head of the pull request, which will be the
      tagged commit. A new commit on the branch needs a new run.

## 3. Test on Windows 11

On a Windows 11 guest with the vioserial driver and the agent port, connected to the server
version named in the CHANGELOG:

- [ ] A guest that never had the agent: `Import-Certificate` of `Ameleo.cer` into
      `LocalMachine\TrustedPeople`, then `Add-AppxPackage`. The `qdw-agent` service runs, as
      LocalSystem, and starts again after a reboot.
- [ ] A guest with the previous release: the new package installs over it, and the service
      runs the new version.
- [ ] A guest with an agent installed from the zip (up to 0.9.0): the steps of the README
      remove it, and the package installs.
- [ ] Text and an image, copied both ways.
- [ ] Files and a folder, copied both ways, one of them larger than 100 MB.
- [ ] Lock the session: the guest clipboard is not given out; unlock: it works again.
- [ ] Consent: refuse, accept to view, accept to control, Stop, Take control back, and the
      30-second timeout. The band and the panel show and go.
- [ ] Sign out and in, then switch users: the session agent follows the console session.
- [ ] The host disconnects and reconnects: the clipboard works again without a restart.
- [ ] `Get-AppxPackage Ameleo.QdwAgent | Remove-AppxPackage` removes the service.
- [ ] No error in `C:\ProgramData\qdw-agent\qdw-agent-*.log`.

## 4. Test on Fedora 45 (GNOME)

On a Fedora 45 Workstation guest with the agent port, connected to the server version named in
the CHANGELOG:

- [ ] A guest that never had the agent: `dnf install` of the RPM, then
      `gnome-extensions enable qdw-agent@ameleo.fr`, log out and in. `qdw-agent.service` runs,
      and so does the user's `qdw-agent-session.service`.
- [ ] A guest with the previous release: `dnf upgrade` replaces it; after logging out and in,
      the extension is still enabled and the clipboard works.
- [ ] Text and an image, copied both ways.
- [ ] Files and a folder, copied both ways, one of them larger than 100 MB; the host's files
      paste in Files (Nautilus).
- [ ] Lock the session: the guest clipboard is not given out; unlock: it works again.
- [ ] Consent: refuse, accept to view, accept to control, Stop, Take control back, and the
      30-second timeout. The border and the notification show and go.
- [ ] A reboot with the guest connected: the daemon starts on the port.
- [ ] The host disconnects and reconnects: the clipboard works again without a restart.
- [ ] `dnf remove qdw-agent` removes the units and the extension.
- [ ] No error in `journalctl -u qdw-agent` or `journalctl --user -u qdw-agent-session`.

Plasma and the wlroots compositors are tested when a release changes their code.

## 5. Tag and publish

- [ ] Merge the release pull request.
- [ ] Check that the pull request is merged and that main is on its merge commit, by its full
      hash.
- [ ] Tag that commit `vX.Y.Z` and push the tag. The release workflow checks that the tag is
      the workspace's version, signs the MSIX, builds the RPM and publishes the release, with
      the CHANGELOG section as its notes.
- [ ] Check the release: `qdw-agent-X.Y.Z-x64.msix`, `Ameleo.cer`, the RPM and the source RPM.
- [ ] Install the published MSIX and RPM on one guest each: the service starts.
