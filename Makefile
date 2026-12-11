PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
CARGO ?= cargo

BINS := rn rn-daemon

.PHONY: all build debug test lint fmt install uninstall clean

all: build

build:
	$(CARGO) build --release

debug:
	$(CARGO) build

test:
	$(CARGO) test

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
