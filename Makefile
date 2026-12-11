PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
CARGO ?= cargo

BIN := target/release/rn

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
	install -Dm755 $(BIN) $(DESTDIR)$(BINDIR)/rn

uninstall:
	rm -f $(DESTDIR)$(BINDIR)/rn

clean:
	$(CARGO) clean
