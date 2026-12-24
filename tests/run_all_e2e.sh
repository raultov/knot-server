#!/usr/bin/env bash
# Runs every knot-server E2E suite against one binary and one set of databases.
#
# Databases (tests/lib/e2e_db.sh): by default this script starts
# tests/docker-compose.e2e.yml once for all suites and removes it at the end.
# With KNOT_E2E_EXTERNAL_DB=1 it uses the Neo4j and Qdrant already up on the
# e2e ports, runs no Docker command and leaves them running. Either way the
# suites run with KNOT_E2E_EXTERNAL_DB=1: each empties the databases at its
# start instead of recreating them.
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

# Start (Docker mode) or check (external) the databases once for all suites.
stop_databases() {
    echo -e "\n${YELLOW}Stopping Neo4j, Qdrant and Jaeger...${NC}"
    KNOT_E2E_EXTERNAL_DB=0 e2e_db_down
}
if e2e_db_external; then
    echo -e "\n${YELLOW}Checking the databases...${NC}"
    e2e_db_up || exit 1
    e2e_db_wait || exit 1
else
    echo -e "\n${YELLOW}Starting Neo4j, Qdrant and Jaeger (once for all suites)...${NC}"
    trap stop_databases EXIT
    e2e_db_up || exit 1
    e2e_db_wait || exit 1
    # The stack includes Jaeger: the tracing suite must run, not skip.
    e2e_wait_port "$KNOT_E2E_JAEGER_OTLP_PORT" "Jaeger OTLP gRPC" 60 || exit 1
    e2e_wait_port "$KNOT_E2E_JAEGER_QUERY_PORT" "Jaeger query API" 60 || exit 1
fi
# The suites reuse these databases and empty them at their start.
export KNOT_E2E_EXTERNAL_DB=1

FAILED_TESTS=()
PASSED_TESTS=()
SKIPPED_TESTS=()

run_test() {
    local test_name="$1"
    local test_script="$2"
    local status=0
    echo -e "\n${YELLOW}[Running: $test_name]${NC}"
    "$PROJECT_ROOT/tests/$test_script" || status=$?
    if [ "$status" -eq 0 ]; then
        echo -e "${GREEN}$test_name PASSED${NC}"
        PASSED_TESTS+=("$test_name")
    elif [ "$status" -eq "$E2E_SKIPPED" ]; then
        echo -e "${YELLOW}$test_name SKIPPED${NC}"
        SKIPPED_TESTS+=("$test_name")
    else
        echo -e "${RED}$test_name FAILED${NC}"
        FAILED_TESTS+=("$test_name")
    fi
    sleep 3
}

# Run suites
run_test "Full E2E: Lifecycle + Errors" "run_e2e.sh"
run_test "Startup Embed Guard (marker + dimension)" "run_embed_guard_e2e.sh"
run_test "Issue #7: Reindex/Recovery on Fail" "run_reindex_recovery_e2e.sh"
run_test "Cluster Coordination: Stale Lock Recovery" "run_cluster_e2e.sh"
run_test "Cluster Progress Coherence" "run_progress_cluster_e2e.sh"
run_test "Metrics Endpoint" "run_metrics_e2e.sh"
run_test "Distributed Tracing" "run_tracing_e2e.sh"
run_test "Cross-Repo Scopes: /api/search + /api/callers" "run_cross_repo_search_e2e.sh"
run_test "MCP Endpoint: stateless protocol + cluster" "run_mcp_e2e.sh"
run_test "Index Lifecycle: symlinks, file://, tags, routes, deps, graphs, shutdown" "run_index_lifecycle_e2e.sh"

# Summary
echo -e "\n${BLUE}========================================${NC}"
echo -e "${BLUE}E2E Summary${NC}"
echo -e "${BLUE}========================================${NC}"
echo -e "${GREEN}Passed (${#PASSED_TESTS[@]}):${NC}"
for t in "${PASSED_TESTS[@]}"; do echo -e "  ${GREEN}$t${NC}"; done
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
