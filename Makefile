PREFIX ?= $(HOME)/.local

all:
	cargo build --release

install: all
	install -Dm755 target/release/pipeq $(DESTDIR)$(PREFIX)/bin/pipeq
	install -Dm644 data/io.github.errusso.PipeQ.desktop $(DESTDIR)$(PREFIX)/share/applications/io.github.errusso.PipeQ.desktop
	install -Dm644 assets/pipeq.svg $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/io.github.errusso.PipeQ.svg
	# ~/.local/bin is not always on the desktop session's PATH.
	sed -i 's|^Exec=pipeq|Exec=$(PREFIX)/bin/pipeq|' $(DESTDIR)$(PREFIX)/share/applications/io.github.errusso.PipeQ.desktop

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/pipeq
	rm -f $(DESTDIR)$(PREFIX)/share/applications/io.github.errusso.PipeQ.desktop
	rm -f $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/io.github.errusso.PipeQ.svg

# Source tarball of the working tree, where packaging/arch/pipeq builds it.
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)

dist:
	git ls-files -z --cached --others --exclude-standard | tar --null -T - \
		--transform 's,^,pipeq-$(VERSION)/,' -czf packaging/arch/pipeq/pipeq-$(VERSION).tar.gz

package: dist
	cd packaging/arch/pipeq && makepkg -f

# Flatpak: needs flatpak-builder and the runtime (see packaging/flatpak/README.md).
FLATPAK_DIR := packaging/flatpak

flatpak-sources:
	python3 $(FLATPAK_DIR)/generate-cargo-sources.py

flatpak: flatpak-sources
	cd $(FLATPAK_DIR) && flatpak-builder --user --install --force-clean \
		--state-dir=.flatpak-builder --disable-rofiles-fuse \
		flatpak-build io.github.errusso.PipeQ.yml

.PHONY: all install uninstall dist package flatpak flatpak-sources
