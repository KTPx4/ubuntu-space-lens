# SpaceLens build entry points. Everything runs in the build container
# (scripts/dev.sh) unless NATIVE=1 is given.
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
RUN := $(if $(NATIVE),,./scripts/dev.sh)
DEB := dist/spacelens_$(VERSION)_amd64.deb

.PHONY: all build release gui test test-rust test-gui test-fixtures lint fmt bench deb install clean help

all: build

help:
	@echo "make build     debug build of slens + slens-helper"
	@echo "make release   optimized build (lto=fat, panic=abort, strip)"
	@echo "make gui       build the Tauri GUI (spacelens-gui)"
	@echo "make test      fmt + clippy + unit/integration tests + GUI unit tests"
	@echo "make bench     run benchmarks (results appended to docs/BENCHMARKS.md data)"
	@echo "make deb       build $(DEB)"
	@echo "make install   sudo apt install ./$(DEB)"

build:
	$(RUN) cargo build

release:
	$(RUN) cargo build --release -p slens-cli -p slens-helper

gui:
	$(RUN) sh -c 'cd gui && pnpm install --frozen-lockfile && pnpm tauri build --no-bundle'

fmt:
	$(RUN) cargo fmt --all

lint:
	$(RUN) cargo fmt --all -- --check
	$(RUN) cargo clippy --all-targets -- -D warnings

test-rust:
	$(RUN) cargo test --workspace

test-fixtures: build
	$(RUN) ./tests/fixture-e2e.sh

test-gui:
	$(RUN) sh -c 'cd gui && pnpm install --frozen-lockfile && pnpm test'

test: lint test-rust test-fixtures test-gui

bench: release
	./scripts/bench.sh

deb:
	$(RUN) ./packaging/build-deb.sh

install: $(DEB)
	sudo apt install ./$(DEB)

clean:
	$(RUN) cargo clean
	rm -rf dist gui/dist
