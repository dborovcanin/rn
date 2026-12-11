PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
CARGO ?= cargo
# Seconds per fuzz target for `make fuzz`.
FUZZ_TIME ?= 30

BINS := rn rn-daemon
FUZZ_TARGETS := $(basename $(notdir $(wildcard fuzz/fuzz_targets/*.rs)))
PERF_TESTS := --test perf_e2e --test perf_rank --test perf_files --test perf_clipboard --test perf_calc

.PHONY: all build debug test perf fuzz lint fmt install uninstall clean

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
	$(CARGO) test --release $(PERF_TESTS) -- --test-threads=1 --nocapture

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

install: build
	for bin in $(BINS); do install -Dm755 target/release/$$bin $(DESTDIR)$(BINDIR)/$$bin; done

uninstall:
	for bin in $(BINS); do rm -f $(DESTDIR)$(BINDIR)/$$bin; done

clean:
	$(CARGO) clean
