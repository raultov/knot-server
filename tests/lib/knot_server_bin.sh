#!/usr/bin/env bash
# The knot-server binary under test, shared by every E2E suite (issue #18).
#
# Sourcing this file exports KNOT_SERVER_BIN, an absolute path:
#   - the caller's KNOT_SERVER_BIN when set (a relative path is taken from the
#     current directory);
#   - ${CARGO_TARGET_DIR:-<repo>/target}/release/knot-server with
#     KNOT_SKIP_BUILD=1;
#   - ${CARGO_TARGET_DIR:-<repo>/target}/debug/knot-server otherwise.
#
# knot_server_build_bin runs `cargo build` only in the last case, then checks
# that the binary is there and executable. Suites start the server through
# "$KNOT_SERVER_BIN" and never call cargo themselves, so the binary built
# elsewhere (the release build, a CI artifact, `--features ort-load-dynamic`)
# is the one tested. run_all_e2e.sh resolves it once and exports it.

_KNOT_SERVER_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

if [ -n "${KNOT_SERVER_BIN:-}" ]; then
    _KNOT_SERVER_BIN_MODE=provided
    case "$KNOT_SERVER_BIN" in
        /*) ;;
        *) KNOT_SERVER_BIN="$PWD/$KNOT_SERVER_BIN" ;;
    esac
else
    _KNOT_SERVER_TARGET_DIR="${CARGO_TARGET_DIR:-target}"
    case "$_KNOT_SERVER_TARGET_DIR" in
        /*) ;;
        *) _KNOT_SERVER_TARGET_DIR="$_KNOT_SERVER_ROOT/$_KNOT_SERVER_TARGET_DIR" ;;
    esac
    if [ "${KNOT_SKIP_BUILD:-0}" = "1" ]; then
        _KNOT_SERVER_BIN_MODE=release
        KNOT_SERVER_BIN="$_KNOT_SERVER_TARGET_DIR/release/knot-server"
    else
        _KNOT_SERVER_BIN_MODE=build
        KNOT_SERVER_BIN="$_KNOT_SERVER_TARGET_DIR/debug/knot-server"
    fi
fi
export KNOT_SERVER_BIN

knot_server_build_bin() {
    case "$_KNOT_SERVER_BIN_MODE" in
        provided)
            echo "KNOT_SERVER_BIN set — testing $KNOT_SERVER_BIN"
            ;;
        release)
            echo "KNOT_SKIP_BUILD=1 — testing the pre-built $KNOT_SERVER_BIN"
            ;;
        build)
            echo "Building knot-server (cargo build)..."
            if ! (
                set -o pipefail
                cd "$_KNOT_SERVER_ROOT" &&
                    cargo build --bin knot-server 2>&1 |
                    { grep -E "(Compiling|Finished|error)" || true; }
            ); then
                echo "ERROR: cargo build failed; run 'cargo build' for the full output" >&2
                return 1
            fi
            ;;
    esac

    if [ ! -f "$KNOT_SERVER_BIN" ] || [ ! -x "$KNOT_SERVER_BIN" ]; then
        echo "ERROR: $KNOT_SERVER_BIN is missing or not executable." >&2
        if [ "$_KNOT_SERVER_BIN_MODE" = "provided" ]; then
            echo "       Point KNOT_SERVER_BIN at a knot-server binary." >&2
        else
            echo "       Build it with 'cargo build --release', or point KNOT_SERVER_BIN at the binary." >&2
        fi
        return 1
    fi
}
