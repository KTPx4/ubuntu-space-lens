# SpaceLens build entry points. Everything runs in the build container
# (scripts/dev.sh, needs only Docker) unless NATIVE=1 is given.
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
RUN := $(if $(NATIVE),,./scripts/dev.sh)
DEB := dist/spacelens_$(VERSION)_amd64.deb

.PHONY: all build release gui test test-rust test-gui lint fmt bench deb install clean help \
        test-container test-gui-e2e test-deb screenshots

all: build

help:
	@echo "make build          debug build of slens + slens-helper"
	@echo "make release        optimized build (lto=fat, panic=abort, strip)"
	@echo "make gui            build the Tauri GUI (target/release/spacelens-gui)"
	@echo "make test           fmt + clippy + Rust unit/integration tests + GUI unit tests/typecheck"
	@echo "make test-container destructive tests in a throwaway ubuntu:24.04 container (M4/M7)"
	@echo "make test-gui-e2e   AI plan -> GUI approval click (Xvfb) -> execute -> bytes freed"
	@echo "make test-deb       install/remove/purge the .deb in a clean container"
	@echo "make bench          benchmarks on this machine (read-only)"
	@echo "make deb            build $(DEB)"
	@echo "make install        sudo apt install ./$(DEB)"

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
	$(RUN) cargo clippy --workspace --all-targets -- -D warnings

test-rust:
	$(RUN) cargo test --workspace

test-gui:
	$(RUN) sh -c 'cd gui && pnpm install --frozen-lockfile && pnpm test && pnpm check'

test: lint test-rust test-gui

test-container: release
	./tests/container-e2e.sh

test-gui-e2e: release gui
	./tests/gui-e2e.sh

test-deb: deb
	./tests/deb-install.sh

screenshots: gui
	./scripts/gui-shots.sh $${SLENS_DATA_DIR:-$$HOME/.local/share/slens}

bench: release
	./scripts/bench.sh

deb:
	$(RUN) ./packaging/build-deb.sh

install: $(DEB)
	sudo apt install ./$(DEB)

clean:
	$(RUN) cargo clean
	rm -rf dist gui/dist
