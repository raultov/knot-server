#!/usr/bin/env bash
# The E2E databases of this checkout, started by hand: for a suite run several
# times or for the steps of an issue.
#
# Usage:
#   eval "$(./tests/e2e_db.sh up)"   start them and export their ports
#   ./tests/e2e_db.sh down           remove them
#
# `up` prints only `export` lines on stdout, so a file can keep them for other
# shells: ./tests/e2e_db.sh up > /tmp/knot-server-e2e.env. They are the ports
# of tests/lib/e2e_db.sh, which KNOT_E2E_EXTERNAL_DB=1 ./tests/run_e2e.sh then
# uses.

set -euo pipefail

TESTS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
unset KNOT_E2E_EXTERNAL_DB # these are started here, not already up
# shellcheck source=lib/e2e_db.sh
source "$TESTS_DIR/lib/e2e_db.sh"

case "${1:-}" in
    up)
        e2e_db_start >&2
        cat <<EOF
export KNOT_E2E_NEO4J_HTTP_PORT=$KNOT_E2E_NEO4J_HTTP_PORT KNOT_E2E_NEO4J_BOLT_PORT=$KNOT_E2E_NEO4J_BOLT_PORT
export KNOT_E2E_QDRANT_REST_PORT=$KNOT_E2E_QDRANT_REST_PORT KNOT_E2E_QDRANT_GRPC_PORT=$KNOT_E2E_QDRANT_GRPC_PORT
export KNOT_E2E_JAEGER_OTLP_PORT=$KNOT_E2E_JAEGER_OTLP_PORT KNOT_E2E_JAEGER_QUERY_PORT=$KNOT_E2E_JAEGER_QUERY_PORT
EOF
        ;;
    down)
        e2e_db_down_all >&2 # those of an interrupted run_all_e2e.sh too
        ;;
    *)
        echo "Usage: $0 up|down" >&2
        exit 2
        ;;
esac
