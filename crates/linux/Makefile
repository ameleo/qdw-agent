# Builds and installs the agent:
#
#   make                  build, as yourself
#   sudo make deploy      install, and (re)start the services
#   make restart-session  restart your session agent (no root needed)
#   make rpm              build the RPM and the source RPM in target/rpm
#
# Run it in crates/linux, or from the top of the repository with -C crates/linux.
#
# Run `sudo make deploy` again after each change: it puts the new binary in
# place and restarts the daemon if it runs.

PREFIX ?= /usr
DESTDIR ?=
BINDIR = $(PREFIX)/bin
LIBDIR = $(PREFIX)/lib
DATADIR = $(PREFIX)/share
EXTENSION = qdw-agent@ameleo.fr
# The workspace: its version and its target directory.
TOP = $(abspath $(CURDIR)/../..)
VERSION = $(shell sed -n 's/^version = "\(.*\)"/\1/p' $(TOP)/Cargo.toml | head -n 1)
TARGET = $(TOP)/target
RPMDIR = $(TARGET)/rpm
# The agent's name up to 0.9: deploy and uninstall remove what it installed.
OLD = ameleo-display-agent
# Where CUPS looks for its backends (the agent had one up to 0.7).
CUPS_SERVERBIN ?= $(shell cups-config --serverbin 2>/dev/null || echo $(PREFIX)/lib/cups)

.PHONY: all install setup deploy restart-session uninstall rpm

all:
	cargo build --release --locked -p qdw-agent-linux

install:
	install -Dm755 $(TARGET)/release/qdw-agent $(DESTDIR)$(BINDIR)/qdw-agent
	install -Dm644 packaging/qdw-agent.service $(DESTDIR)$(LIBDIR)/systemd/system/qdw-agent.service
	install -Dm644 packaging/qdw-agent-session.service $(DESTDIR)$(LIBDIR)/systemd/user/qdw-agent-session.service
	install -Dm644 packaging/60-qdw-agent.rules $(DESTDIR)$(LIBDIR)/udev/rules.d/60-qdw-agent.rules
	install -Dm644 gnome-shell-extension/metadata.json $(DESTDIR)$(DATADIR)/gnome-shell/extensions/$(EXTENSION)/metadata.json
	install -Dm644 gnome-shell-extension/extension.js $(DESTDIR)$(DATADIR)/gnome-shell/extensions/$(EXTENSION)/extension.js

# After install, as root: systemd and udev pick up the files, the daemon
# starts if the agent port is there (or restarts on the new binary), and
# every user's graphical session starts the session agent. What the agent
# made up to 0.7 goes: the client printers' CUPS queues and backend, and
# the desktop effects kept for the host.
setup:
	-LC_ALL=C lpstat -v 2>/dev/null | sed -n 's/^device for \(.*\): ameleo:.*/\1/p' | \
		while read -r q; do lpadmin -x "$$q"; done
	rm -f $(CUPS_SERVERBIN)/backend/ameleo
	rm -rf /var/lib/$(OLD)
	-systemctl stop $(OLD).service
	-systemctl --global disable $(OLD)-session.service
	rm -f $(BINDIR)/$(OLD) $(LIBDIR)/systemd/system/$(OLD).service \
		$(LIBDIR)/systemd/user/$(OLD)-session.service $(LIBDIR)/udev/rules.d/60-$(OLD).rules
	rm -rf $(DATADIR)/gnome-shell/extensions/$(OLD)@ameleo.fr
	systemctl daemon-reload
	udevadm control --reload
	udevadm trigger --action=add --subsystem-match=virtio-ports
	systemctl --global enable qdw-agent-session.service
	systemctl try-restart qdw-agent.service

deploy: install setup

# As the user of the graphical session.
restart-session:
	systemctl --user daemon-reload
	systemctl --user restart qdw-agent-session.service

uninstall:
	-systemctl stop qdw-agent.service
	-systemctl --global disable qdw-agent-session.service
	rm -f $(DESTDIR)$(BINDIR)/qdw-agent
	rm -f $(DESTDIR)$(LIBDIR)/systemd/system/qdw-agent.service
	rm -f $(DESTDIR)$(LIBDIR)/systemd/user/qdw-agent-session.service
	rm -f $(DESTDIR)$(LIBDIR)/udev/rules.d/60-qdw-agent.rules
	# Installed up to 0.9, under the old name.
	-systemctl stop $(OLD).service
	-systemctl --global disable $(OLD)-session.service
	rm -f $(DESTDIR)$(BINDIR)/$(OLD) $(DESTDIR)$(LIBDIR)/systemd/system/$(OLD).service \
		$(DESTDIR)$(LIBDIR)/systemd/user/$(OLD)-session.service $(DESTDIR)$(LIBDIR)/udev/rules.d/60-$(OLD).rules
	rm -rf $(DESTDIR)$(DATADIR)/gnome-shell/extensions/$(OLD)@ameleo.fr
	# Installed up to 0.3.0, for the uinput pointer.
	rm -f $(DESTDIR)$(LIBDIR)/modules-load.d/$(OLD).conf
	rm -rf $(DESTDIR)$(DATADIR)/gnome-shell/extensions/$(EXTENSION)
	# Installed up to 0.7, for the client printers.
	rm -f $(DESTDIR)$(CUPS_SERVERBIN)/backend/ameleo

# The sources are the whole Git tree (the workspace), uncommitted changes included. The spec's
# version must be Cargo.toml's.
rpm:
	@grep -q '^Version: *$(VERSION)$$' packaging/qdw-agent.spec || \
		{ echo "qdw-agent.spec: Version is not $(VERSION)"; exit 1; }
	mkdir -p $(RPMDIR)/SOURCES
	tree=$$(git -C $(TOP) stash create); git -C $(TOP) archive --format=tar.gz \
		--prefix=qdw-agent-$(VERSION)/ \
		-o $(RPMDIR)/SOURCES/qdw-agent-$(VERSION).tar.gz $${tree:-HEAD}
	rpmbuild -ba --define "_topdir $(RPMDIR)" packaging/qdw-agent.spec
