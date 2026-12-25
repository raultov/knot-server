#!/usr/bin/env bash
# Runs every knot-server E2E suite against one binary, several at a time.
#
# Usage: ./tests/run_all_e2e.sh
#
# Lanes: the suites run in KNOT_E2E_JOBS lanes (default: half the CPUs, 1 to
# 6, and no more than fit in the free memory at 3 GB each). A lane has a Neo4j,
# a Qdrant, a Jaeger, ports and a share of the CPUs of its own and runs one
# suite after another on them, taking the next one that no lane has taken. Each
# suite runs with KNOT_E2E_EXTERNAL_DB=1: it empties the databases at its start
# instead of recreating them. KNOT_E2E_JOBS=1 is the sequential run.
#
# Output: one line per suite. That of each suite is in tests/.e2e_logs/, and is
# printed at the end for those that fail.
#
# Databases (tests/lib/e2e_db.sh): by default this script starts
# tests/docker-compose.e2e.yml once per lane and removes it at the end, or when
# it is interrupted. With KNOT_E2E_EXTERNAL_DB=1 it uses the Neo4j and Qdrant
# already up on the e2e ports, in one lane, runs no Docker command and leaves
# them running.
#
# Binary (tests/lib/knot_server_bin.sh): resolved, and built if needed, once
# here, then exported as KNOT_SERVER_BIN to every suite.
#
# A suite exiting 77 is listed as skipped (run_tracing_e2e.sh without a
# Jaeger); skipped is not a failure.
set -euo pipefail

BLUE='\033[0;34m'
GREEN='\033[0;32m'
RED='\033[0;31m'
YELLOW='\033[1;33m'
NC='\033[0m'

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=lib/knot_server_bin.sh
source "$PROJECT_ROOT/tests/lib/knot_server_bin.sh"
# shellcheck source=lib/e2e_db.sh
source "$PROJECT_ROOT/tests/lib/e2e_db.sh"
cd "$PROJECT_ROOT"

echo -e "${BLUE}========================================${NC}"
echo -e "${BLUE}knot-server E2E Test Suite${NC}"
echo -e "${BLUE}========================================${NC}"

# Resolve the binary once (building it if needed) and export it: every suite
# tests this binary and none invokes cargo. See tests/lib/knot_server_bin.sh.
echo -e "\n${YELLOW}Preparing knot-server...${NC}"
knot_server_build_bin || exit 1
export KNOT_SERVER_BIN
echo -e "${GREEN}Testing $KNOT_SERVER_BIN${NC}"

# The slowest first: started last, one would keep the others waiting.
SUITES=(
    "run_index_lifecycle_e2e.sh"
    "run_index_updates_e2e.sh"
    "run_index_schedule_e2e.sh"
    "run_index_recovery_e2e.sh"
    "run_e2e.sh"
    "run_cross_repo_search_e2e.sh"
    "run_cluster_e2e.sh"
    "run_mcp_e2e.sh"
    "run_reindex_recovery_e2e.sh"
    "run_progress_cluster_e2e.sh"
    "run_embed_guard_e2e.sh"
    "run_tracing_e2e.sh"
    "run_metrics_e2e.sh"
)

MANAGE_DB=1
if e2e_db_external; then MANAGE_DB=0; fi

CPUS=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)
JOBS="${KNOT_E2E_JOBS:-}"
if [ -z "$JOBS" ]; then
    JOBS=$((CPUS / 2))
    [ "$JOBS" -le 6 ] || JOBS=6
    # Linux only; elsewhere KNOT_E2E_JOBS is the way to ask for fewer.
    FREE_KB=$(awk '/^MemAvailable:/ {print $2}' /proc/meminfo 2>/dev/null || true)
    [ -z "$FREE_KB" ] || [ "$JOBS" -le $((FREE_KB / 3000000)) ] || JOBS=$((FREE_KB / 3000000))
    [ "$JOBS" -ge 1 ] || JOBS=1
fi
if ! [[ "$JOBS" =~ ^[1-9][0-9]*$ ]]; then
    echo -e "${RED}ERROR: KNOT_E2E_JOBS must be a positive number, not '$JOBS'${NC}" >&2
    exit 1
fi
[ "$JOBS" -le "${#SUITES[@]}" ] || JOBS=${#SUITES[@]}
if [ "$MANAGE_DB" -eq 0 ]; then
    JOBS=1 # one set of databases
elif [ -z "$(ls -A /tmp/fastembed_cache_shared 2>/dev/null)" ]; then
    echo -e "${YELLOW}No embedding model in /tmp/fastembed_cache_shared: one lane, so that it is downloaded once${NC}"
    JOBS=1
fi

LOG_DIR="$PROJECT_ROOT/tests/.e2e_logs"
rm -rf "$LOG_DIR"
mkdir -p "$LOG_DIR"

if [ "$MANAGE_DB" -eq 1 ]; then
    echo -e "\n${YELLOW}Removing databases left by an earlier run...${NC}"
    e2e_db_down_all 2>/dev/null
else
    echo -e "\n${YELLOW}Checking the databases...${NC}"
    e2e_db_up || exit 1
    e2e_db_wait || exit 1
fi

# What the lanes tell each other and this script: a suite is taken by the lane
# that makes its directory, and done when `status` is in it.
RUN_DIR=$(mktemp -d)
LANE_PIDS=()

# Ctrl-C and SIGTERM reach this script only: each lane is a process group, and
# `timeout` puts the suite it runs in another one. The suites are waited for:
# they stop the servers they started.
finish() {
    local pid suites="" tries=150
    trap - EXIT INT TERM
    for pid in ${LANE_PIDS[@]+"${LANE_PIDS[@]}"}; do
        suites="$suites $(pgrep -P "$pid" || true)"
        kill -TERM -- "-$pid" 2>/dev/null || true
    done
    for pid in $suites; do
        kill -TERM "$pid" 2>/dev/null || true
    done
    for pid in $suites; do
        while kill -0 "$pid" 2>/dev/null && [ "$tries" -gt 0 ]; do
            sleep 0.1
            tries=$((tries - 1))
        done
    done
    if [ "$MANAGE_DB" -eq 1 ]; then
        echo -e "\n${YELLOW}Stopping the databases...${NC}"
        e2e_db_down_all 2>/dev/null
    fi
    rm -rf "$RUN_DIR"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Start the databases of a lane. The stack includes Jaeger: the tracing suite
# must run, not skip.
start_lane_databases() {
    e2e_db_up && e2e_db_wait &&
        e2e_wait_port "$KNOT_E2E_JAEGER_OTLP_PORT" "Jaeger OTLP gRPC" 60 &&
        e2e_wait_port "$KNOT_E2E_JAEGER_QUERY_PORT" "Jaeger query API" 60
}

# A suite that hangs is a failure (exit 124), not a run that never ends. macOS
# has no `timeout`.
TIMEOUT=()
if command -v timeout > /dev/null; then TIMEOUT=(timeout -k 10 1200); fi

# run_lane <lane>: start its databases and run on them the suites nobody took.
run_lane() {
    local suite log status cpu cpus=""
    # The server starts a thread per CPU it may use: with all of them in every
    # lane, they would spend their time waiting for each other.
    if [ "$JOBS" -gt 1 ] && [ "$JOBS" -le "$CPUS" ] && command -v taskset > /dev/null; then
        for ((cpu = $1 - 1; cpu < CPUS; cpu += JOBS)); do
            cpus="$cpus${cpus:+,}$cpu"
        done
        taskset -cp "$cpus" "$BASHPID" > /dev/null 2>&1 || true
    fi
    if [ "$MANAGE_DB" -eq 1 ]; then
        # The first lane has the ports this script was given, if any.
        [ "$1" -eq 1 ] || e2e_db_lane "$1"
        if ! start_lane_databases > "$LOG_DIR/lane_$1.log" 2>&1; then
            echo -e "${RED}✗ Lane $1: the databases did not start (tests/.e2e_logs/lane_$1.log)${NC}"
            return 1
        fi
        # The suites reuse these databases and empty them at their start.
        export KNOT_E2E_EXTERNAL_DB=1
    fi
    for suite in "${SUITES[@]}"; do
        mkdir "$RUN_DIR/$suite" 2>/dev/null || continue
        log="$LOG_DIR/${suite%.sh}.log"
        status=0
        SECONDS=0
        ${TIMEOUT[@]+"${TIMEOUT[@]}"} "$PROJECT_ROOT/tests/$suite" > "$log" 2>&1 || status=$?
        echo "$status" > "$RUN_DIR/$suite/status"
        case "$status" in
            0) echo -e "${GREEN}✓ $suite${NC} (${SECONDS} s)" ;;
            "$E2E_SKIPPED") echo -e "${YELLOW}- $suite skipped${NC}" ;;
            *) echo -e "${RED}✗ $suite${NC} (${SECONDS} s, exit $status)" ;;
        esac
    done
}

echo -e "\n${BLUE}── Running ${#SUITES[@]} suites in $JOBS lane(s) ──${NC}"
STARTED=$SECONDS
set -m # each lane in a process group of its own
for ((lane = 1; lane <= JOBS; lane++)); do
    run_lane "$lane" < /dev/null &
    LANE_PIDS+=("$!")
done
set +m
wait "${LANE_PIDS[@]}" || true
LANE_PIDS=()

# A suite without a status did not run: no lane was left to take it.
PASSED_TESTS=()
SKIPPED_TESTS=()
FAILED_TESTS=()
for suite in "${SUITES[@]}"; do
    case "$(cat "$RUN_DIR/$suite/status" 2>/dev/null)" in
        0) PASSED_TESTS+=("$suite") ;;
        "$E2E_SKIPPED") SKIPPED_TESTS+=("$suite") ;;
        *) FAILED_TESTS+=("$suite") ;;
    esac
done
for suite in ${FAILED_TESTS[@]+"${FAILED_TESTS[@]}"}; do
    echo -e "\n${RED}── Output of $suite ──${NC}"
    cat "$LOG_DIR/${suite%.sh}.log" 2>/dev/null || echo "It did not run."
done

# Summary
echo -e "\n${BLUE}========================================${NC}"
echo -e "${BLUE}E2E Summary: $((SECONDS - STARTED)) s in $JOBS lane(s)${NC}"
echo -e "${BLUE}========================================${NC}"
echo -e "${GREEN}Passed (${#PASSED_TESTS[@]}):${NC}"
for t in ${PASSED_TESTS[@]+"${PASSED_TESTS[@]}"}; do echo -e "  ${GREEN}$t${NC}"; done
if [ ${#SKIPPED_TESTS[@]} -gt 0 ]; then
    echo -e "${YELLOW}Skipped (${#SKIPPED_TESTS[@]}):${NC}"
    for t in "${SKIPPED_TESTS[@]}"; do echo -e "  ${YELLOW}$t${NC}"; done
fi
if [ ${#FAILED_TESTS[@]} -gt 0 ]; then
    echo -e "${RED}Failed (${#FAILED_TESTS[@]}):${NC}"
    for t in "${FAILED_TESTS[@]}"; do echo -e "  ${RED}$t${NC}"; done
    exit 1
else
    echo -e "\n${GREEN}All E2E tests passed!${NC}"
fi
