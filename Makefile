.PHONY: all fmt fmt-check clippy test dupes dupes-cleanup check check-all e2e e2e-lint build install help

# Default target: run all mandatory quality gates
all: check

# Auto-fix code formatting
fmt:
	cargo fmt

# Verify code formatting
fmt-check:
	cargo fmt -- --check

# Run linter checks
clippy:
	cargo clippy --all-targets --all-features -- -D warnings

# Run unit tests
test:
	cargo test --all-targets --all-features

# Check for code duplication (requires cargo-dupes)
dupes:
	@test -x "$$(command -v cargo-dupes)" || (echo "cargo-dupes not found. Installing..." && cargo install cargo-dupes --version 0.2.1 --locked)
	cargo dupes check

# Show stale duplication suppressions
dupes-cleanup:
	@test -x "$$(command -v cargo-dupes)" || (echo "cargo-dupes not found. Installing..." && cargo install cargo-dupes --version 0.2.1 --locked)
	cargo dupes cleanup --dry-run

# Static checks on the E2E scripts: no fixed port, container or /tmp file
e2e-lint:
	./tests/lint_e2e_scripts.sh

# Run all local quality gates sequentially (fmt, clippy, unit tests, dupes, e2e-lint)
check: fmt-check clippy test dupes e2e-lint

# Build release binary (default features: `--all-features` would turn on
# `ort-load-dynamic`, and the binary would then need ORT_DYLIB_PATH)
build:
	cargo build --release

# Detect OS binary extension
ifeq ($(OS),Windows_NT)
    EXT := .exe
else
    EXT :=
endif

# Install release binary to CARGO_HOME/bin (defaults to ~/.cargo/bin)
CARGO_HOME ?= $(HOME)/.cargo
DESTDIR ?= $(CARGO_HOME)/bin

install: build
	@mkdir -p "$(DESTDIR)"
	@cp -f target/release/knot-server$(EXT) "$(DESTDIR)/knot-server$(EXT)"
	@echo "Installed binary to $(DESTDIR):"
	@echo "  - knot-server$(EXT)"

# Run E2E integration tests (starts the databases with Docker; with
# KNOT_E2E_EXTERNAL_DB=1 uses the ones already up on the e2e ports instead)
e2e:
	./tests/run_all_e2e.sh

# Run all local quality gates AND all E2E integration tests
check-all: check e2e

# Display available make targets
help:
	@echo "Available targets:"
	@echo "  make (or make all) - Default target: alias for 'make check'"
	@echo "  make check         - Run all local quality gates (fmt-check, clippy, test, dupes, e2e-lint)"
	@echo "  make check-all     - Run all local quality gates AND E2E integration tests"
	@echo "  make fmt           - Auto-fix code formatting with cargo fmt"
	@echo "  make fmt-check     - Verify code formatting with cargo fmt -- --check"
	@echo "  make clippy        - Run linter checks with cargo clippy"
	@echo "  make test          - Run unit tests"
	@echo "  make dupes         - Run code duplication check with cargo-dupes (auto-installs if missing)"
	@echo "  make dupes-cleanup - Show stale duplication suppressions"
	@echo "  make e2e-lint      - Check the E2E scripts (syntax, no fixed port, container or /tmp file)"
	@echo "  make build         - Build release binary"
	@echo "  make install       - Build release binary and copy it to ~/.cargo/bin"
	@echo "  make e2e           - Run all E2E integration tests (Docker, or KNOT_E2E_EXTERNAL_DB=1)"
