#!/usr/bin/env bash
# E2E Distributed Tracing Test for knot-server
# Validates the full OpenTelemetry pipeline end to end:
#   span creation -> tracing-opentelemetry bridge -> batch processor ->
#   OTLP gRPC export -> Jaeger ingestion -> Jaeger query API.
#
# Assertions go through Jaeger's HTTP query API (no jq dependency, grep-based
# like run_metrics_e2e.sh). The batch span processor exports asynchronously
# (~5s), so every Jaeger assertion polls with a deadline instead of asserting
# immediately after the request — this is the main source of tracing-e2e
# flakiness, hence the generous poll windows.
#
# With KNOT_E2E_EXTERNAL_DB=1 the suite uses a Jaeger already up on the ports
# of tests/lib/e2e_db.sh and, when none answers, exits 77 (skipped). Its
# assertions only accept spans of this run, so a Jaeger left up by an
# earlier run cannot make it pass.

set -e
set -u

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
CYAN='\033[0;36m'
NC='\033[0m'

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
# shellcheck source=lib/knot_server_bin.sh
source "$SCRIPT_DIR/lib/knot_server_bin.sh"
# shellcheck source=lib/e2e_db.sh
source "$SCRIPT_DIR/lib/e2e_db.sh"
WORKSPACE_DIR="/tmp/knot-tracing-e2e-$$"
SERVER_PORT=$((KNOT_E2E_SERVER_PORT + 6))
SERVER_PID=""
SERVER_LOG="/tmp/knot-tracing-e2e-$$.log"

NEO4J_URI="$E2E_NEO4J_URI"
NEO4J_USER="neo4j"
NEO4J_PASSWORD="e2e_test_password"
QDRANT_URL="$E2E_QDRANT_URL"
OTLP_ENDPOINT="$E2E_JAEGER_OTLP"
JAEGER_QUERY="$E2E_JAEGER_QUERY"
BASE_URL="http://localhost:$SERVER_PORT"

PASSED=0
FAILED=0

pass() {
    echo -e "${GREEN}PASS${NC} — $1"
    PASSED=$((PASSED + 1))
}

fail() {
    echo -e "${RED}FAIL${NC} — $1"
    FAILED=$((FAILED + 1))
}

stop_server() {
    if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    SERVER_PID=""
}

cleanup() {
    local exit_code=$?
    stop_server
    cd "$SCRIPT_DIR"
    e2e_db_down
    rm -rf "$WORKSPACE_DIR" 2>/dev/null || true
    rm -f "$SERVER_LOG"

    echo ""
    if [ "$FAILED" -gt 0 ]; then
        echo -e "${RED}$FAILED test(s) failed${NC}"
    fi
    if [ "$PASSED" -gt 0 ]; then
        echo -e "${GREEN}$PASSED test(s) passed${NC}"
    fi
    exit "$exit_code"
}
trap cleanup EXIT INT TERM

# Poll a URL until its body contains all given needles, or a deadline elapses.
# Usage: poll_until <url> <deadline_secs> <needle> [needle...]
poll_until() {
    local url="$1"
    local deadline="$2"
    shift 2
    local body ok
    for _ in $(seq 1 "$deadline"); do
        body="$(curl -s "$url" 2>/dev/null || true)"
        ok=1
        for needle in "$@"; do
            if ! echo "$body" | grep -q "$needle"; then
                ok=0
                break
            fi
        done
        if [ "$ok" -eq 1 ]; then
            return 0
        fi
        sleep 1
    done
    # Leave the last body on stdout for debugging by the caller.
    echo "$body"
    return 1
}

start_server() {
    local tracing_enabled="$1"
    rm -f "$SERVER_LOG"
    KNOT_SERVER_QDRANT_URL="$QDRANT_URL" \
    KNOT_SERVER_NEO4J_URI="$NEO4J_URI" \
    KNOT_SERVER_NEO4J_USER="$NEO4J_USER" \
    KNOT_NEO4J_PASSWORD="$NEO4J_PASSWORD" \
    KNOT_SERVER_PORT="$SERVER_PORT" \
    KNOT_WORKSPACE_DIR="$WORKSPACE_DIR" \
    KNOT_SERVER_METRICS_ENABLED=false \
    KNOT_SERVER_TRACING_ENABLED="$tracing_enabled" \
    KNOT_SERVER_OTLP_ENDPOINT="$OTLP_ENDPOINT" \
    RUST_LOG=info \
        "$KNOT_SERVER_BIN" > "$SERVER_LOG" 2>&1 &
    SERVER_PID=$!

    echo -n "  Waiting for knot-server on port $SERVER_PORT (tracing=$tracing_enabled)..."
    for i in $(seq 1 90); do
        if curl -sf "$BASE_URL/api/health" >/dev/null 2>&1; then
            echo -e " ${GREEN}ready${NC}"
            return 0
        fi
        if [ "$i" -eq 90 ]; then
            echo -e " ${RED}did not start${NC}"
            cat "$SERVER_LOG"
            return 1
        fi
        sleep 1
    done
}

echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}knot-server Distributed Tracing E2E${NC}"
echo -e "${GREEN}========================================${NC}"

# ── Step 1: Start the backends (tests/lib/e2e_db.sh) ────────
echo -e "\n${YELLOW}[1/3] Starting backends (neo4j, qdrant, jaeger)...${NC}"
# Databases that are already up may come without a Jaeger: nothing to test.
if e2e_db_external && ! e2e_jaeger_ready; then
    echo -e "${YELLOW}SKIPPED${NC} — KNOT_E2E_EXTERNAL_DB=1 and no Jaeger answers on localhost:$KNOT_E2E_JAEGER_OTLP_PORT (OTLP) and $E2E_JAEGER_QUERY (query API)"
    exit "$E2E_SKIPPED"
fi
e2e_db_up || exit 1

# ── Step 2: Wait for backends ────────────────────────────────
echo -e "${YELLOW}[2/3] Waiting for backends...${NC}"
e2e_wait_port "$KNOT_E2E_JAEGER_OTLP_PORT" "Jaeger OTLP gRPC" 60 || exit 1
e2e_wait_port "$KNOT_E2E_JAEGER_QUERY_PORT" "Jaeger query API" 60 || exit 1
e2e_db_ready || exit 1

# ── Step 3: Build + start server, run tracing tests ─────────
echo -e "${YELLOW}[3/3] Building server + running tracing tests...${NC}"
cd "$PROJECT_ROOT"

rm -rf "$WORKSPACE_DIR"
mkdir -p "$WORKSPACE_DIR"
mkdir -p /tmp/fastembed_cache_shared
ln -s /tmp/fastembed_cache_shared "$WORKSPACE_DIR/fastembed_cache"

knot_server_build_bin || exit 1

# A Jaeger left up by an earlier run (KNOT_E2E_EXTERNAL_DB=1) already lists
# knot-server and keeps its traces: trace searches only look at spans that
# started after this point (Jaeger's start= is in microseconds).
RUN_START_US="$(date +%s)000000"
start_server "true"

# ── Test A: service registers in Jaeger ──────────────────────
echo -e "\n${CYAN}Test A: knot-server appears in Jaeger's service list${NC}"
for _ in $(seq 1 5); do
    curl -sf "$BASE_URL/api/health" >/dev/null 2>&1 || true
done
TRACES_A_URL="$(curl -Gs -o /dev/null -w '%{url_effective}' \
    "$JAEGER_QUERY/api/traces" \
    --data-urlencode "service=knot-server" \
    --data-urlencode "start=$RUN_START_US")"
if poll_until "$JAEGER_QUERY/api/services" 40 '"knot-server"' >/dev/null \
    && poll_until "$TRACES_A_URL" 40 '"traceID"' >/dev/null; then
    pass "knot-server registered as a Jaeger service with spans of this run"
else
    fail "knot-server did not appear in $JAEGER_QUERY/api/services with spans of this run within deadline"
    curl -s "$JAEGER_QUERY/api/services" || true
fi

# ── Test B: root span shape (operation, route, status) ───────
echo -e "\n${CYAN}Test B: GET /api/repos root span has http.route + status code${NC}"
curl -sf "$BASE_URL/api/repos" >/dev/null 2>&1 || true
# Jaeger query: filter by service + operation (our otel span name "GET /api/repos").
TRACES_B_URL="$(curl -Gs -o /dev/null -w '%{url_effective}' \
    "$JAEGER_QUERY/api/traces" \
    --data-urlencode "service=knot-server" \
    --data-urlencode "operation=GET /api/repos" \
    --data-urlencode "start=$RUN_START_US")"
if poll_until "$TRACES_B_URL" 40 'http.route' >/dev/null; then
    pass "root span exposes http.route attribute"
else
    fail "no http.route attribute found for operation 'GET /api/repos'"
    curl -s "$TRACES_B_URL" | head -c 2000 || true
fi
if poll_until "$TRACES_B_URL" 20 'http.response.status_code' >/dev/null; then
    pass "root span exposes http.response.status_code attribute"
else
    fail "no http.response.status_code attribute found"
fi

# ── Test C: W3C traceparent propagation over the wire ────────
echo -e "\n${CYAN}Test C: inbound W3C traceparent becomes the span's parent trace${NC}"
# A trace id of this run: a fixed one would find an earlier run's trace.
TRACE_ID="$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')"
curl -sf -H "traceparent: 00-${TRACE_ID}-b7ad6b7169203331-01" \
    "$BASE_URL/api/repos" >/dev/null 2>&1 || true
if poll_until "$JAEGER_QUERY/api/traces/${TRACE_ID}" 40 "\"traceID\"" "knot-server" >/dev/null; then
    pass "remote trace-id $TRACE_ID contains a knot-server span (propagation works)"
else
    fail "trace $TRACE_ID not found in Jaeger or missing knot-server span"
    curl -s "$JAEGER_QUERY/api/traces/${TRACE_ID}" | head -c 2000 || true
fi

# ── Test E: kill switch — tracing disabled produces no OTLP errors ──
echo -e "\n${CYAN}Test E: KNOT_SERVER_TRACING_ENABLED=false disables the exporter cleanly${NC}"
stop_server
start_server "false"
if curl -sf "$BASE_URL/api/health" >/dev/null 2>&1; then
    pass "server healthy with tracing disabled"
else
    fail "server unhealthy with tracing disabled"
fi
# Exercise a few requests; none should trigger any OTLP/OTel export machinery.
for _ in $(seq 1 3); do curl -sf "$BASE_URL/api/repos" >/dev/null 2>&1 || true; done
sleep 2
if grep -iE "otlp|opentelemetry|failed to export|tonic.*error" "$SERVER_LOG" >/dev/null 2>&1; then
    fail "OTLP/OTel error surfaced in logs while tracing was disabled"
    grep -iE "otlp|opentelemetry|failed to export|tonic.*error" "$SERVER_LOG" | head -10
else
    pass "no OTLP/OTel errors logged with tracing disabled"
fi

# ── Summary ──────────────────────────────────────────────────
echo ""
echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}Tracing E2E: Results${NC}"
echo -e "${GREEN}========================================${NC}"
echo -e "  Passed: ${GREEN}$PASSED${NC}"
echo -e "  Failed: ${RED}$FAILED${NC}"
echo ""
echo "Validated:"
echo "  - Service registers in Jaeger (span export pipeline works end to end)"
echo "  - HTTP root span carries http.route + status code attributes"
echo "  - Inbound W3C traceparent is honored as the parent trace"
echo "  - Kill switch: tracing disabled → no exporter, no OTLP errors"

if [ "$FAILED" -gt 0 ]; then
    echo -e "\n${RED}Some tracing tests FAILED${NC}"
    exit 1
else
    echo -e "\n${GREEN}All tracing tests PASSED${NC}"
    exit 0
fi
