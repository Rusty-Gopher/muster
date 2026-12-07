PREFIX ?= $(HOME)/.local
BIN = target/release/muster

.PHONY: build check install uninstall

build:
	cargo build --release --locked

check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace
	cargo deny check
	cargo audit

install: build
	install -Dm755 $(BIN) $(DESTDIR)$(PREFIX)/bin/muster
	install -Dm644 dist/muster.1 $(DESTDIR)$(PREFIX)/share/man/man1/muster.1
	install -Dm644 dist/muster.bash $(DESTDIR)$(PREFIX)/share/bash-completion/completions/muster
	@echo "installed $(DESTDIR)$(PREFIX)/bin/muster; run 'muster doctor' next"

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/muster
	rm -f $(DESTDIR)$(PREFIX)/share/man/man1/muster.1
	rm -f $(DESTDIR)$(PREFIX)/share/bash-completion/completions/muster
	@echo "kept: ~/.config/muster, ~/.local/state/muster, and any hooks in ~/.claude/settings.json"
