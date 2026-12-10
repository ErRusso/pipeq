PREFIX ?= $(HOME)/.local

all:
	cargo build --release

install: all
	install -Dm755 target/release/pipeq $(DESTDIR)$(PREFIX)/bin/pipeq
	install -Dm644 data/io.github.errusso.PipeQ.desktop $(DESTDIR)$(PREFIX)/share/applications/io.github.errusso.PipeQ.desktop
	# ~/.local/bin is not always on the desktop session's PATH.
	sed -i 's|^Exec=pipeq|Exec=$(PREFIX)/bin/pipeq|' $(DESTDIR)$(PREFIX)/share/applications/io.github.errusso.PipeQ.desktop

.PHONY: all install
