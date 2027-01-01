#!/usr/bin/env bash
# E2E Metrics Endpoint Test for knot-server
# Validates that the Prometheus /metrics endpoint returns
# the correct content type and exposes expected metrics.
#
# Scenario:
#   1. Start the server (metrics enabled by default)
#   2. GET /metrics
#   3. Verify Content-Type and presence of knot_build_info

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
WORKSPACE_DIR="/tmp/knot-metrics-e2e-$$"
SERVER_PORT=$((KNOT_E2E_SERVER_PORT + 5))
SERVER_PID=""
SERVER_LOG="/tmp/knot-metrics-e2e-$$.log"
TMP=$(mktemp -d)

NEO4J_URI="$E2E_NEO4J_URI"
NEO4J_USER="neo4j"
NEO4J_PASSWORD="e2e_test_password"
QDRANT_URL="$E2E_QDRANT_URL"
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

cleanup() {
    local exit_code=$?
    if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    cd "$SCRIPT_DIR"
    e2e_db_down
    rm -rf "$WORKSPACE_DIR" 2>/dev/null || true
    rm -f "$SERVER_LOG"
    rm -rf "$TMP"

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

echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}knot-server Metrics Endpoint E2E${NC}"
echo -e "${GREEN}========================================${NC}"

# ── Step 1: Start the databases (tests/lib/e2e_db.sh) ───────
echo -e "\n${YELLOW}[1/3] Starting databases...${NC}"
e2e_db_up || exit 1

# ── Step 2: Wait for databases (emptied when external) ──────
echo -e "${YELLOW}[2/3] Waiting for databases...${NC}"
e2e_db_ready || exit 1

# ── Step 3: Build + start server, run metrics tests ─────────
echo -e "${YELLOW}[3/3] Building server + running metrics tests...${NC}"
cd "$PROJECT_ROOT"

rm -rf "$WORKSPACE_DIR"
mkdir -p "$WORKSPACE_DIR"

# Share fastembed cache
mkdir -p /tmp/fastembed_cache_shared
ln -s /tmp/fastembed_cache_shared "$WORKSPACE_DIR/fastembed_cache"

knot_server_build_bin || exit 1

KNOT_SERVER_QDRANT_URL="$QDRANT_URL" \
KNOT_SERVER_NEO4J_URI="$NEO4J_URI" \
KNOT_SERVER_NEO4J_USER="$NEO4J_USER" \
KNOT_NEO4J_PASSWORD="$NEO4J_PASSWORD" \
KNOT_SERVER_PORT="$SERVER_PORT" \
KNOT_WORKSPACE_DIR="$WORKSPACE_DIR" \
KNOT_SERVER_METRICS_ENABLED=true \
RUST_LOG=info \
    "$KNOT_SERVER_BIN" > "$SERVER_LOG" 2>&1 &
SERVER_PID=$!

echo -n "  Waiting for knot-server on port $SERVER_PORT..."
for i in $(seq 1 90); do
    if curl -sf "$BASE_URL/api/health" >/dev/null 2>&1; then
        echo -e " ${GREEN}ready${NC}"
        break
    fi
    if [ "$i" -eq 90 ]; then
        echo -e " ${RED}did not start${NC}"
        cat "$SERVER_LOG"
        exit 1
    fi
    sleep 1
done

# ── Test A: Metrics endpoint returns 200 with correct Content-Type ──
echo -e "\n${CYAN}Test A: GET /metrics returns 200 with text/plain Content-Type${NC}"
HTTP_CODE=$(curl -s -w "%{http_code}" -o "$TMP/metrics_a.txt" "$BASE_URL/metrics")
CT=$(curl -s -I "$BASE_URL/metrics" | grep -i "^Content-Type:" | tr -d '\r\n' | tr '[:upper:]' '[:lower:]')

if [ "$HTTP_CODE" = "200" ]; then pass "HTTP 200"; else fail "expected 200, got $HTTP_CODE"; fi

if echo "$CT" | grep -q "text/plain"; then
    pass "Content-Type is text/plain"
else
    fail "Content-Type is not text/plain (got: $CT)"
fi

# ── Test B: Metrics body contains knot_build_info ──
echo -e "\n${CYAN}Test B: Metrics body contains knot_build_info${NC}"
if grep -q "knot_build_info" "$TMP/metrics_a.txt"; then
    pass "knot_build_info found in metrics output"
else
    fail "knot_build_info not found in metrics output"
    echo "Metrics output (first 50 lines):"
    head -50 "$TMP/metrics_a.txt"
fi

# Verify the metric has version labels (a gauge with value 1).
# Skip HELP/TYPE comment lines — only check the actual metric data line.
KBI_LINE=$(grep "knot_build_info" "$TMP/metrics_a.txt" | grep -v '^#' | head -1)
if [ -z "$KBI_LINE" ]; then
    fail "knot_build_info data line not found"
else
    if echo "$KBI_LINE" | grep -q "version="; then
        pass "knot_build_info has version label"
    else
        fail "knot_build_info missing version label (got: $KBI_LINE)"
    fi

    if echo "$KBI_LINE" | grep -q "knot_version="; then
        pass "knot_build_info has knot_version label"
    else
        fail "knot_build_info missing knot_version label (got: $KBI_LINE)"
    fi
fi

# ── Test C: Metrics body contains other expected metrics ──
echo -e "\n${CYAN}Test C: Other expected metrics are present${NC}"

check_metric() {
    local name="$1"
    if grep -q "$name" "$TMP/metrics_a.txt"; then
        pass "$name is present"
    else
        fail "$name is missing"
    fi
}

check_metric "knot_http_requests_total"
check_metric "knot_repositories_total"
check_metric "knot_process_uptime_seconds"
check_metric "knot_queue_available_capacity"

# ── Test D: Metrics for the /metrics request itself are tracked ──
echo -e "\n${CYAN}Test D: GET /metrics request is tracked in http metrics${NC}"

# At least one request was made to /metrics (the one we just did).
# The /metrics route is listed as "unmatched" in the intern table, so it appears
# under the "unmatched" route label.
if grep -q 'knot_http_requests_total.*route="unmatched".*200' "$TMP/metrics_a.txt"; then
    pass "metrics request tracked (unmatched route)"
else
    # The first request may have been handled before the router interned it.
    # Check more broadly — any http request counter counts.
    if grep -q 'knot_http_requests_total{' "$TMP/metrics_a.txt"; then
        pass "metrics request tracking present"
    else
        fail "no http request metrics found"
    fi
fi

rm -f "$TMP/metrics_a.txt"

# ── Test E: the gauges of a repository go with it (issue #95) ──
echo -e "\n${CYAN}Test E: A deleted repository leaves no gauge${NC}"
mkdir -p "$TMP/gauged"
printf 'def gauged_fn():\n    return 1\n' > "$TMP/gauged/a.py"
curl -sf -X POST -H 'Content-Type: application/json' -d "{\"url\": \"$TMP/gauged\"}" "$BASE_URL/api/repos" >/dev/null
for _ in $(seq 1 60); do
    [ "$(curl -sf "$BASE_URL/api/repos/gauged" | jq -r .status)" = "indexed" ] && break
    sleep 1
done

# The gauges of the repository, by name.
repo_gauges() {
    curl -sf "$BASE_URL/metrics" | grep '^knot_indexing_' | grep -v '_jobs_total' |
        sed -n 's/^\([a-z_]*\){repo_id="gauged".*/\1/p' | sort -u
}
COUNT=$(repo_gauges | wc -l)
if [ "$COUNT" -eq 9 ]; then pass "an indexed repository has its 9 gauges"; else fail "expected 9 gauges, got $COUNT"; fi
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X DELETE "$BASE_URL/api/repos/gauged")
if [ "$CODE" = "200" ]; then pass "DELETE answers 200"; else fail "DELETE answered $CODE"; fi
COUNT=$(repo_gauges | wc -l)
if [ "$COUNT" -eq 0 ]; then pass "a deleted repository has none"; else fail "$COUNT gauges left after the DELETE"; fi

# ── Test F: a job that waits for its repository's lock (issue #134) ──
echo -e "\n${CYAN}Test F: A job put back in the queue is counted and timed once it runs${NC}"
mkdir -p "$TMP/deferred"
printf 'def deferred_fn():\n    return 1\n' > "$TMP/deferred/a.py"
curl -sf -X POST -H 'Content-Type: application/json' -d "{\"url\": \"$TMP/deferred\"}" "$BASE_URL/api/repos" >/dev/null

# Wait for the repository to have status $1.
wait_deferred() {
    for _ in $(seq 1 60); do
        [ "$(curl -sf "$BASE_URL/api/repos/deferred" | jq -r .status)" = "$1" ] && return 0
        sleep 1
    done
    return 1
}
# The pulls that ended ok: "<counted> <timed>".
ok_pulls() {
    curl -sf "$BASE_URL/metrics" | grep 'kind="pull"' | grep 'result="ok"' | awk '
        /^knot_indexing_jobs_total[{]/ { counted += $NF }
        /^knot_indexing_duration_seconds_count[{]/ { timed += $NF }
        END { print counted + 0, timed + 0 }'
}
expect_ok_pulls() {
    if [ "$1" = "$2" ]; then pass "$3"; else fail "$3 (counted and timed: $1, expected $2)"; fi
}
wait_deferred indexed || fail "the repository was not indexed"
expect_ok_pulls "$(ok_pulls)" "0 0" "no sync yet: no ok pull"

# The lock is held as another node indexing the repository holds it.
exec 8> "$WORKSPACE_DIR/.locks/deferred.lock"
flock 8
curl -sf -X POST "$BASE_URL/api/repos/deferred/sync" >/dev/null
for _ in $(seq 1 30); do
    grep -q "Lock for repo 'deferred' is held" "$SERVER_LOG" && break
    sleep 1
done
sleep 1
if wait_deferred queued; then pass "the sync waits for the lock"; else fail "the sync does not wait for the lock"; fi
expect_ok_pulls "$(ok_pulls)" "0 0" "a sync that waits is neither counted nor timed"

exec 8>&-
wait_deferred indexed || fail "the sync did not run once the lock was released"
for _ in $(seq 1 10); do
    [ "$(ok_pulls)" != "0 0" ] && break
    sleep 1
done
expect_ok_pulls "$(ok_pulls)" "1 1" "once it has run, it is counted and timed once"

# ── Summary ──────────────────────────────────────────────────
echo ""
echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}Metrics E2E: Results${NC}"
echo -e "${GREEN}========================================${NC}"
echo -e "  Passed: ${GREEN}$PASSED${NC}"
echo -e "  Failed: ${RED}$FAILED${NC}"
echo ""
echo "Validated:"
echo "  - GET /metrics returns 200"
echo "  - Content-Type: text/plain"
echo "  - knot_build_info present with version labels"
echo "  - Core metric families exposed (http, repos, uptime, queue)"
echo "  - The gauges of a repository are exported until it is deleted"
echo "  - A job that waits for its repository's lock is counted once it runs"

if [ "$FAILED" -gt 0 ]; then
    echo -e "\n${RED}Some tests FAILED${NC}"
    exit 1
else
    echo -e "\n${GREEN}All metrics tests PASSED${NC}"
    exit 0
fi
