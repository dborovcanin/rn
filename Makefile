PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
ICONDIR ?= $(PREFIX)/share/icons/hicolor
APPDIR ?= $(PREFIX)/share/applications
FISHDIR ?= $(PREFIX)/share/fish/vendor_completions.d
ZSHDIR ?= $(PREFIX)/share/zsh/site-functions
BASHDIR ?= $(PREFIX)/share/bash-completion/completions
CARGO ?= cargo
# Seconds per fuzz target for `make fuzz`.
FUZZ_TIME ?= 30
VERSION := $(shell sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n 1)

BINS := rn rn-daemon
# The logo at each size, from assets/icon.svg: hicolor/<size>/apps/rn.png.
ICONS := $(patsubst assets/icons/hicolor/%,%,$(wildcard assets/icons/hicolor/*/apps/rn.*))
FUZZ_TARGETS := $(basename $(notdir $(wildcard fuzz/fuzz_targets/*.rs)))
PERF_TESTS := --test perf_e2e --test perf_rank --test perf_files --test perf_clipboard --test perf_calc --test perf_shell --test perf_planner

.PHONY: all build debug test perf fuzz lint fmt install uninstall aur aur-check clean

all: build

build:
	$(CARGO) build --release

debug:
	$(CARGO) build

# Unit tests and the end-to-end tests (headless sway; skipped without it).
test:
	$(CARGO) test

# Speed and memory against their budgets, release build, one at a time so
# they do not slow each other down.
perf:
	$(CARGO) test --release --features diagnostics $(PERF_TESTS) -- --test-threads=1 --nocapture

# Every fuzz target for FUZZ_TIME seconds; needs nightly and cargo-fuzz.
fuzz:
	cd fuzz && for target in $(FUZZ_TARGETS); do \
		$(CARGO) +nightly fuzz run $$target -- -max_total_time=$(FUZZ_TIME) || exit 1; \
	done

lint:
	$(CARGO) fmt --check
	$(CARGO) clippy --all-targets -- -D warnings

fmt:
	$(CARGO) fmt

# Installs into BINDIR (on PATH as ~/.local/bin), the logo into ICONDIR as
# the icon `rn`, a desktop entry into APPDIR and the shell completions. A
# daemon already running is restarted from the new binary, unless installing
# into a DESTDIR.
install: build
	for bin in $(BINS); do install -Dm755 target/release/$$bin $(DESTDIR)$(BINDIR)/$$bin; done
	for icon in $(ICONS); do install -Dm644 assets/icons/hicolor/$$icon $(DESTDIR)$(ICONDIR)/$$icon; done
	install -Dm644 assets/rn.desktop $(DESTDIR)$(APPDIR)/rn.desktop
	install -Dm644 assets/completions/rn.fish $(DESTDIR)$(FISHDIR)/rn.fish
	install -Dm644 assets/completions/_rn $(DESTDIR)$(ZSHDIR)/_rn
	install -Dm644 assets/completions/rn.bash $(DESTDIR)$(BASHDIR)/rn
	@if [ -z "$(DESTDIR)" ] && pgrep -u "$$(id -u)" -x rn-daemon >/dev/null; then \
		$(BINDIR)/rn quit; \
		for _ in $$(seq 30); do pgrep -u "$$(id -u)" -x rn-daemon >/dev/null || break; sleep 0.1; done; \
		setsid -f $(BINDIR)/rn-daemon >/dev/null 2>&1; \
		echo "rn-daemon restarted"; \
	fi
	@case ":$$PATH:" in *":$(BINDIR):"*) ;; *) echo "note: $(BINDIR) is not on PATH";; esac

uninstall:
	for bin in $(BINS); do rm -f $(DESTDIR)$(BINDIR)/$$bin; done
	for icon in $(ICONS); do rm -f $(DESTDIR)$(ICONDIR)/$$icon; done
	rm -f $(DESTDIR)$(APPDIR)/rn.desktop
	rm -f $(DESTDIR)$(FISHDIR)/rn.fish $(DESTDIR)$(ZSHDIR)/_rn $(DESTDIR)$(BASHDIR)/rn

# Updates the AUR packages to the released VERSION; the release workflow does
# this for a tag. aur-check only rewrites packaging/aur, for review.
aur:
	packaging/aur/publish.sh $(VERSION)

aur-check:
	packaging/aur/publish.sh --no-push $(VERSION)

clean:
	$(CARGO) clean
