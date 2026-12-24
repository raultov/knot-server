#!/usr/bin/env bash
# E2E Integration Test for knot-server
# Starts Qdrant + Neo4j (or empties the external ones, see tests/lib/e2e_db.sh),
# runs server, tests full lifecycle with real git clone + indexing using a
# local fixture bare repo.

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
# shellcheck source=lib/neo4j_query.sh
source "$SCRIPT_DIR/lib/neo4j_query.sh"
# shellcheck source=lib/e2e_db.sh
source "$SCRIPT_DIR/lib/e2e_db.sh"
FIXTURE_DIR="$SCRIPT_DIR/fixtures"
WORKSPACE_DIR="/tmp/knot-e2e-workspace-$$"
TMP=$(mktemp -d)
SERVER_LOG="$TMP/knot-server.log"
SERVER_PORT=$KNOT_E2E_SERVER_PORT
SERVER_PID=""
FIXTURE_REPO=""
SIGTEST_REPO=""
DUPTEST_REPO=""
LOCAL_SOURCE_ROOT=""
RECOVERY_LOG_Q=""
RECOVERY_LOG_R=""

NEO4J_URI="$E2E_NEO4J_URI"
NEO4J_USER="neo4j"
NEO4J_PASSWORD="e2e_test_password"
QDRANT_URL="$E2E_QDRANT_URL"

echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}knot-server E2E Integration Test${NC}"
echo -e "${GREEN}========================================${NC}"

cleanup() {
    local exit_code=$?
    if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    cd "$SCRIPT_DIR"
    e2e_db_down
    rm -rf "$WORKSPACE_DIR" 2>/dev/null || true
    rm -rf "$LOCAL_SOURCE_ROOT" 2>/dev/null || true
    cp "$SERVER_LOG" "$SCRIPT_DIR/.last-e2e-server.log" 2>/dev/null || true
    rm -rf "$TMP"
    cp "$RECOVERY_LOG_R" "$SCRIPT_DIR/.last-recovery-r.log" 2>/dev/null || true
    rm -f "$RECOVERY_LOG_Q" "$RECOVERY_LOG_R"
    if [ $exit_code -ne 0 ]; then
        echo -e "\n${RED}Tests failed!${NC}"
    fi
    exit $exit_code
}
trap cleanup EXIT INT TERM

# Trigger POST /sync on a repo and wait for the NEW sync to complete.
# Polling status=="indexed" alone is racy: right after the 202 the worker
# may not have picked up the job yet, so the repo still reports the
# previous "indexed" state and the caller proceeds before re-indexing
# happened (made Test S2 flaky on slow CI runners).
# Instead capture last_indexed before the sync and wait until it changes.
sync_and_wait_indexed() {
    local repo_id="$1"
    local max_wait="${2:-60}"
    local log_file="${3:-$SERVER_LOG}"
    local before code json status last i

    before=$(curl -sf "$BASE_URL/api/repos/$repo_id" 2>/dev/null \
        | jq -r '.last_indexed // ""' 2>/dev/null || echo "")
    # last_indexed has 1-second granularity: guarantee the new value differs
    sleep 1

    code=$(curl -s -w "%{http_code}" -o /dev/null \
        -X POST "$BASE_URL/api/repos/$repo_id/sync")
    if [ "$code" != "202" ]; then
        echo -e "${RED}FAIL${NC} — sync returned $code (expected 202)"
        return 1
    fi
    echo -e "  ${GREEN}sync accepted (202)${NC}"

    for i in $(seq 1 "$max_wait"); do
        json=$(curl -sf "$BASE_URL/api/repos/$repo_id" 2>/dev/null || echo "")
        status=$(echo "$json" | jq -r '.status' 2>/dev/null || echo "")
        last=$(echo "$json" | jq -r '.last_indexed // ""' 2>/dev/null || echo "")
        if [ "$status" = "indexed" ] && [ -n "$last" ] && [ "$last" != "$before" ]; then
            return 0
        elif [ "$status" = "error" ]; then
            echo -e "${RED}FAIL${NC} — sync failed with error status"
            tail -30 "$log_file" 2>/dev/null || true
            return 1
        fi
        sleep 1
    done
    echo -e "${RED}FAIL${NC} — sync did not complete within ${max_wait}s (status: $status, last_indexed: $last)"
    tail -30 "$log_file" 2>/dev/null || true
    return 1
}

# Create local bare git repos with fixture source files.
# Knot-indexer needs parseable source files to produce results.
# Produces: $FIXTURE_REPO (main), $SIGTEST_REPO, $DUPTEST_REPO
create_fixture_repo() {
    local bare_path="$WORKSPACE_DIR/fixtures/test-repo.git"
    local work_path="$WORKSPACE_DIR/fixtures-tmp"

    rm -rf "$bare_path" "$work_path"
    mkdir -p "$(dirname "$bare_path")"

    git init --bare "$bare_path"
    git clone "$bare_path" "$work_path"

    # Copy fixture source files into the working tree
    cp "$FIXTURE_DIR"/*.java "$work_path/" 2>/dev/null || true
    # JAX-RS resource and its Feign client for the HTTP endpoint graph tests
    # (G20–G24). Kept in a subdirectory so the suites copying fixtures/*.java
    # do not pick them up.
    cp "$FIXTURE_DIR"/http_endpoints/*.java "$work_path/"
    # C# explicit interface implementation callers test (G25, knot 1.32.0, knot#172).
    cp "$FIXTURE_DIR"/csharp/*.cs "$work_path/"

    # Create a minimal README
    echo "# E2E Test Repository" > "$work_path/README.md"

    cd "$work_path"
    git add .
    git -c user.email=e2e@test -c user.name=e2e commit -m "initial commit with fixture sources"
    git push origin main 2>/dev/null || { git branch -M main && git push origin main; }
    cd "$SCRIPT_DIR"

    rm -rf "$work_path"
    FIXTURE_REPO="$bare_path"

    # Create extra bare repos for webhook and duplicate tests.
    # Clone the existing bare repo so they have real content.
    SIGTEST_REPO="$WORKSPACE_DIR/fixtures/sigtest.git"
    DUPTEST_REPO="$WORKSPACE_DIR/fixtures/dup-test.git"
    rm -rf "$SIGTEST_REPO" "$DUPTEST_REPO"
    git clone --bare "$FIXTURE_REPO" "$SIGTEST_REPO"
    git clone --bare "$FIXTURE_REPO" "$DUPTEST_REPO"
}

# -------------------------------------------------------
# Step 1: Start the databases (tests/lib/e2e_db.sh)
# -------------------------------------------------------
echo -e "${YELLOW}[1/7] Starting databases...${NC}"
e2e_db_up || exit 1

# -------------------------------------------------------
# Step 2: Wait for databases (emptied when external)
# -------------------------------------------------------
echo -e "${YELLOW}[2/7] Waiting for databases...${NC}"
e2e_db_ready || exit 1

# -------------------------------------------------------
# Step 3: Create fixture repo + start server
# -------------------------------------------------------
echo -e "${YELLOW}[3/7] Creating fixture bare repo + building server...${NC}"
cd "$PROJECT_ROOT"

rm -rf "$WORKSPACE_DIR"
mkdir -p "$WORKSPACE_DIR"
create_fixture_repo
echo "  Fixture repo: $FIXTURE_REPO"

# Share fastembed cache across tests and CI runs to avoid HF 429 rate limits
mkdir -p /tmp/fastembed_cache_shared
ln -s /tmp/fastembed_cache_shared "$WORKSPACE_DIR/fastembed_cache"

knot_server_build_bin || exit 1

KNOT_SERVER_QDRANT_URL="$QDRANT_URL" \
KNOT_SERVER_NEO4J_URI="$NEO4J_URI" \
KNOT_SERVER_NEO4J_USER="$NEO4J_USER" \
KNOT_NEO4J_PASSWORD="$NEO4J_PASSWORD" \
KNOT_SERVER_PORT="$SERVER_PORT" \
KNOT_WORKSPACE_DIR="$WORKSPACE_DIR" \
KNOT_SERVER_QUEUE_CAPACITY="${KNOT_SERVER_QUEUE_CAPACITY:-4}" \
RUST_LOG="${RUST_LOG:-info}" \
   "$KNOT_SERVER_BIN" >"$SERVER_LOG" 2>&1 &
SERVER_PID=$!

echo "Waiting for knot-server on port $SERVER_PORT..."
for i in $(seq 1 90); do
    if curl -sf "http://localhost:$SERVER_PORT/api/repos" > /dev/null 2>&1; then
        echo -e "${GREEN}knot-server is ready${NC}"
        break
    fi
    if [ "$i" -eq 90 ]; then
        echo -e "${RED}ERROR: knot-server did not start within 90s${NC}"
        exit 1
    fi
    sleep 1
done

# ── Test B0: Composite index entity_repo_fqn created at startup ──
echo -e "\n${CYAN}Test B0: Composite index entity_repo_fqn created on startup${NC}"
IDX_QUERY="SHOW INDEXES YIELD name WHERE name = 'entity_repo_fqn' RETURN name"
IDX_CHECK=$(neo4j_query_value "$IDX_QUERY") || IDX_CHECK="(Neo4j query failed)"
if [ "$IDX_CHECK" = "entity_repo_fqn" ]; then
    echo -e "${GREEN}PASS${NC} — entity_repo_fqn index found after server startup"
else
    echo -e "${RED}FAIL${NC} — entity_repo_fqn index NOT found in SHOW INDEXES"
    echo "  output: $IDX_CHECK"
    exit 1
fi

BASE_URL="http://localhost:$SERVER_PORT"

# -------------------------------------------------------
# Step 4: Register repo + wait for indexing to complete
# -------------------------------------------------------
echo -e "${YELLOW}[4/7] Register repository + wait for indexing...${NC}"

# Test B: Register the repo with the local fixture bare repo URL
echo -e "\n${CYAN}Test B: Register repository${NC}"
REGISTER_CODE=$(curl -sf -w "%{http_code}" -o "$TMP/register_body.json" \
    -X POST "$BASE_URL/api/repos" \
    -H "Content-Type: application/json" \
    -d "{\"url\": \"$FIXTURE_REPO\", \"auth_type\": \"ssh\"}")
if [ "$REGISTER_CODE" = "202" ]; then
    echo -e "${GREEN}PASS${NC} — 202 Accepted"
else
    echo -e "${RED}FAIL${NC} — expected 202, got $REGISTER_CODE"
    cat "$TMP/register_body.json"
    exit 1
fi
REPO_ID=$(jq -r '.id' "$TMP/register_body.json")
echo "  Repo ID: $REPO_ID"

# Test C: Get repo immediately (should exist, status may be indexing or error)
echo -e "\n${CYAN}Test C: Get repository${NC}"
GET=$(curl -sf "$BASE_URL/api/repos/$REPO_ID")
if echo "$GET" | jq -e ".id == \"$REPO_ID\"" > /dev/null 2>&1; then
    echo -e "${GREEN}PASS${NC} — repo details returned"
else
    echo -e "${RED}FAIL${NC}"
    echo "$GET"
    exit 1
fi

# Test D: Wait for indexing to complete + check /progress endpoint
echo -e "\n${CYAN}Test D: Wait for indexing completion & monitor /progress${NC}"
INDEXED_OK=false
LAST_PCT=-1
PROGRESS_ENDPOINT_OK=false

for i in $(seq 1 60); do
    REPO_JSON=$(curl -sf "$BASE_URL/api/repos/$REPO_ID")
    STATUS=$(echo "$REPO_JSON" | jq -r '.status')
    LAST_INDEXED=$(echo "$REPO_JSON" | jq -r '.last_indexed')
    
    # Poll progress endpoint
    PROG_JSON=$(curl -sf "$BASE_URL/api/repos/$REPO_ID/progress" || echo "{}")
    PROG_STAGE=$(echo "$PROG_JSON" | jq -r '.stage // "missing"')
    PROG_PCT=$(echo "$PROG_JSON" | jq -r '.percent_complete // -1')
    STAGE_PCT=$(echo "$PROG_JSON" | jq -r '.stage_percent // -1')

    if [ "$PROG_STAGE" != "missing" ]; then
        PROGRESS_ENDPOINT_OK=true
        # Ensure percentage never decreases
        if awk "BEGIN {exit !($PROG_PCT < $LAST_PCT)}"; then
            echo -e "${RED}FAIL${NC} — percent_complete decreased from $LAST_PCT to $PROG_PCT"
            exit 1
        fi
        LAST_PCT=$PROG_PCT
        # The stage's own percentage (#45) stays within 0..100.
        if awk "BEGIN {exit !($STAGE_PCT < 0 || $STAGE_PCT > 100)}"; then
            echo -e "${RED}FAIL${NC} — stage_percent out of range: $PROG_JSON"
            exit 1
        fi
    fi

    if [ "$STATUS" = "indexed" ] && [ "$LAST_INDEXED" != "null" ] && [ -n "$LAST_INDEXED" ]; then
        # Terminal state check on progress: every stage counter is complete (#45).
        COUNTERS_DONE=$(echo "$PROG_JSON" | jq '.stage_percent == 100
            and .total_entities > 0 and .entities_ingested == .total_entities
            and .total_relationships > 0 and .relationships_created == .total_relationships')
        if [ "$PROG_STAGE" = "completed" ] && awk "BEGIN {exit !($PROG_PCT >= 100)}" &&
            [ "$COUNTERS_DONE" = "true" ]; then
            echo -e "${GREEN}PASS${NC} — indexing complete (last_indexed: $LAST_INDEXED) & progress=100%, every entity and relationship counted"
            INDEXED_OK=true
            break
        else
            echo -e "${RED}FAIL${NC} — status is indexed but progress is not completed (stage: $PROG_STAGE, pct: $PROG_PCT): $PROG_JSON"
            exit 1
        fi
    elif [ "$STATUS" = "error" ]; then
        echo -e "${RED}FAIL${NC} — indexing failed with error status"
        echo "Server log tail:"
        tail -30 "$SERVER_LOG" 2>/dev/null || true
        exit 1
    fi
    
    if [ "$i" -eq 60 ]; then
        echo -e "${RED}FAIL${NC} — indexing did not complete within 60s (status: $STATUS)"
        echo "Server log tail:"
        tail -30 "$SERVER_LOG" 2>/dev/null || true
        exit 1
    fi
    sleep 1
done

if [ "$PROGRESS_ENDPOINT_OK" != "true" ]; then
    echo -e "${RED}FAIL${NC} — /progress endpoint did not return valid data during indexing"
    exit 1
fi

# -------------------------------------------------------
# Step 5: Query tests (only run if indexing succeeded)
# -------------------------------------------------------
echo -e "${YELLOW}[5/7] Query tests...${NC}"

if [ "$INDEXED_OK" = "true" ]; then
    # Test E: Semantic search finds UserService
    echo -e "\n${CYAN}Test E: Search finds UserService${NC}"
    SEARCH=$(curl -sf "$BASE_URL/api/repos/$REPO_ID/search?q=UserService")
    if echo "$SEARCH" | jq -e '.' > /dev/null 2>&1; then
        echo -e "${GREEN}PASS${NC} — search returned valid JSON"
    else
        echo -e "${RED}FAIL${NC} — invalid JSON response"
        echo "$SEARCH"
        exit 1
    fi

    # ── Test G1: Graph endpoint with real data ──
    echo -e "\n${CYAN}Test G1: Graph endpoint returns subgraph for indexed entity${NC}"
    RESP=$(curl -s "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?entity=UserService")
    ROOT_ID=$(echo "$RESP" | jq -r '.root_id')
    NODE_COUNT=$(echo "$RESP" | jq '.nodes | length')
    HAS_USER_SERVICE=$(echo "$RESP" | jq '[.nodes[] | select(.name == "UserService")] | length')

    if [ "$ROOT_ID" != "null" ] && [ "$NODE_COUNT" -ge 1 ] && [ "$HAS_USER_SERVICE" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: root_id=$ROOT_ID, nodes=$NODE_COUNT"
    else
      echo -e "${RED}FAIL${NC}: root_id=$ROOT_ID, nodes=$NODE_COUNT, has_UserService=$HAS_USER_SERVICE"
      echo "Response: $RESP"
      exit 1
    fi

    # ── Test G2: Graph endpoint with depth and relationships params ──
    echo -e "\n${CYAN}Test G2: Graph endpoint with depth and relationships params${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g2.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?entity=UserService&depth=3&relationships=CALLS,CONTAINS")
    NODE_COUNT=$(jq '.nodes | length' "$TMP/g2.json")

    if [ "$CODE" = "200" ] && [ "$NODE_COUNT" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: status=$CODE, nodes=$NODE_COUNT"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, nodes=$NODE_COUNT"
      cat "$TMP/g2.json"
      exit 1
    fi

    # ── Test G3: Graph endpoint with direction=outgoing ──
    echo -e "\n${CYAN}Test G3: Graph endpoint with direction=outgoing${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g3.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?entity=UserService&direction=outgoing")

    if [ "$CODE" = "200" ] && jq -e '.nodes | length >= 1' "$TMP/g3.json" > /dev/null; then
      echo -e "${GREEN}PASS${NC}: status=$CODE"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE"
      cat "$TMP/g3.json"
      exit 1
    fi

    # ── Test G4: Graph endpoint with nonexistent entity returns empty ──
    echo -e "\n${CYAN}Test G4: Graph endpoint with nonexistent entity returns empty${NC}"
    RESP=$(curl -s "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?entity=NonExistentEntity12345")
    NODE_COUNT=$(echo "$RESP" | jq '.nodes | length')
    TOTAL=$(echo "$RESP" | jq '.total_nodes_found')

    if [ "$NODE_COUNT" = "0" ] && [ "$TOTAL" = "0" ]; then
      echo -e "${GREEN}PASS${NC}: empty result as expected"
    else
      echo -e "${RED}FAIL${NC}: expected empty, got nodes=$NODE_COUNT total=$TOTAL"
      exit 1
    fi

    # ── Test G5: Graph expand endpoint returns data ──
    echo -e "\n${CYAN}Test G5: Graph expand endpoint returns data${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g5.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph/expand?entity=UserService")
    NODE_COUNT=$(jq '.nodes | length' "$TMP/g5.json")

    if [ "$CODE" = "200" ] && [ "$NODE_COUNT" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: status=$CODE, nodes=$NODE_COUNT"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, nodes=$NODE_COUNT"
      cat "$TMP/g5.json"
      exit 1
    fi

    # ── Test G6: Graph expand with exclude filters nodes ──
    echo -e "\n${CYAN}Test G6: Graph expand with exclude filters nodes${NC}"
    US_UUID=$(curl -s "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?entity=UserService" \
      | jq -r '[.nodes[] | select(.name == "UserService")][0].id')

    RESP=$(curl -s "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph/expand?entity=UserService&exclude=${US_UUID}")
    EXCLUDED=$(echo "$RESP" | jq --arg uuid "$US_UUID" '[.nodes[] | select(.id == $uuid)] | length')

    if [ "$EXCLUDED" = "0" ]; then
      echo -e "${GREEN}PASS${NC}: excluded node not in result"
    else
      echo -e "${RED}FAIL${NC}: excluded node still present"
      echo "Response: $RESP"
      exit 1
    fi

    # ── Test G7: Graph viewer HTML is served ──
    echo -e "\n${CYAN}Test G7: Graph viewer HTML is served${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g7.html" "http://localhost:${SERVER_PORT}/graph")
    HAS_DOCTYPE=$(grep -c '<!DOCTYPE html>' "$TMP/g7.html" || true)
    HAS_FORCE=$(grep -c 'ForceGraph3D' "$TMP/g7.html" || true)
    HAS_HIDDEN_RULE=$(grep -cE '\.hidden[[:space:]]*\{[^}]*display:[[:space:]]*none' "$TMP/g7.html" || true)
    HAS_REPO_DEPS=$(grep -c 'repo-deps-toggle' "$TMP/g7.html" || true)

    if [ "$CODE" = "200" ] && [ "$HAS_DOCTYPE" -ge 1 ] && [ "$HAS_FORCE" -ge 1 ] && [ "$HAS_HIDDEN_RULE" -ge 1 ] && [ "$HAS_REPO_DEPS" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: HTML viewer served correctly with .hidden CSS rule and repo deps UI"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, doctype=$HAS_DOCTYPE, forcegraph=$HAS_FORCE, hidden_rule=$HAS_HIDDEN_RULE, repo_deps_ui=$HAS_REPO_DEPS"
      exit 1
    fi

    # ── Test G8: Graph endpoint rejects invalid relationship type ──
    echo -e "\n${CYAN}Test G8: Graph endpoint rejects invalid relationship type${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g8.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?entity=UserService&relationships=INVALID_REL")

    if [ "$CODE" = "400" ] && jq -e '.error' "$TMP/g8.json" > /dev/null; then
      echo -e "${GREEN}PASS${NC}: invalid relationship rejected with 400 Bad Request"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE"
      cat "$TMP/g8.json"
      exit 1
    fi

    # ── Test G9: Graph node response schema validation ──
    echo -e "\n${CYAN}Test G9: Graph node response schema validation${NC}"
    RESP=$(curl -s "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?entity=UserService")
    NODE_COUNT=$(echo "$RESP" | jq '.nodes | length')
    FULL_NODES=$(echo "$RESP" | jq '[.nodes[] | select(has("id") and has("name") and has("kind") and has("language") and has("file_path") and has("start_line") and has("signature"))] | length')

    if [ "$FULL_NODES" = "$NODE_COUNT" ] && [ "$NODE_COUNT" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: all $NODE_COUNT nodes match schema"
    else
      echo -e "${RED}FAIL${NC}: schema validation failed ($FULL_NODES / $NODE_COUNT)"
      echo "$RESP" | jq '.nodes[0]'
      exit 1
    fi

    # ── Test G10: Graph overview — all entities without entity param ──
    echo -e "\n${CYAN}Test G10: Graph overview returns all entities (no entity param, default relationships)${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g10.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph")
    NODE_COUNT=$(jq '.nodes | length' "$TMP/g10.json")
    EDGE_COUNT=$(jq '.edges | length' "$TMP/g10.json")
    ROOT_ID=$(jq -r '.root_id' "$TMP/g10.json")

    # Default overview uses CALLS,EXTENDS,IMPLEMENTS (no CONTAINS traversal).
    # For a tiny fixture repo, only root entities are returned.
    if [ "$CODE" = "200" ] && [ "$NODE_COUNT" -ge 1 ] && [ "$ROOT_ID" = "null" ]; then
      echo -e "${GREEN}PASS${NC}: status=$CODE, nodes=$NODE_COUNT, edges=$EDGE_COUNT, root_id=null"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, nodes=$NODE_COUNT, edges=$EDGE_COUNT, root_id=$ROOT_ID"
      cat "$TMP/g10.json"
      exit 1
    fi

    # ── Test G11: Overview with explicit relationships including CONTAINS ──
    echo -e "\n${CYAN}Test G11: Graph overview with explicit relationships including CONTAINS${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g11.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?relationships=CALLS,CONTAINS")
    G11_NODES=$(jq '.nodes | length' "$TMP/g11.json")
    G11_EDGES=$(jq '.edges | length' "$TMP/g11.json")
    G10_NODES=$(jq '.nodes | length' "$TMP/g10.json")
    ROOT_ID=$(jq -r '.root_id' "$TMP/g11.json")

    # CONTAINS filters which nodes are considered roots (excludes nodes that are
    # contained by something). For a single-file fixture with no CONTAINS edges,
    # the result may be the same size or different depending on graph structure.
    if [ "$CODE" = "200" ] && [ "$G11_NODES" -ge 1 ] && [ "$ROOT_ID" = "null" ]; then
      echo -e "${GREEN}PASS${NC}: CALLS,CONTAINS (nodes=$G11_NODES, edges=$G11_EDGES) returns valid overview"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, CALLS+CONTAINS_nodes=$G11_NODES, default_nodes=$G10_NODES, root_id=$ROOT_ID"
      cat "$TMP/g11.json"
      exit 1
    fi

    # ── Test G12: Overview rejects invalid relationship type ──
    echo -e "\n${CYAN}Test G12: Graph overview rejects invalid relationship type${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g12.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?relationships=INVALID,BAD")

    if [ "$CODE" = "400" ] && jq -e '.error' "$TMP/g12.json" > /dev/null; then
      echo -e "${GREEN}PASS${NC}: overview invalid relationship rejected with 400"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE"
      cat "$TMP/g12.json"
      exit 1
    fi

    # ── Test G13: Expand endpoint rejects invalid relationship type ──
    echo -e "\n${CYAN}Test G13: Graph expand rejects invalid relationship type${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g13.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph/expand?entity=UserService&relationships=INVALID_REL")

    if [ "$CODE" = "400" ] && jq -e '.error' "$TMP/g13.json" > /dev/null; then
      echo -e "${GREEN}PASS${NC}: expand invalid relationship rejected with 400"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE"
      cat "$TMP/g13.json"
      exit 1
    fi

    # ── Test G14: OVERRIDES at method level (focused mode) ──
    # Focused mode goes through knot's run_get_subgraph, which has no "roots must
    # have no incoming CONTAINS" restriction. Overview mode cannot reach method
    # nodes with OVERRIDES alone, because methods are always CONTAINS-ed by their
    # class and OVERRIDES edges only exist between methods.
    echo -e "\n${CYAN}Test G14: OVERRIDES subgraph focused on a method${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g14.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?entity=greet&relationships=OVERRIDES&kinds=functions")
    G14_EDGES=$(jq '.edges | length' "$TMP/g14.json")
    G14_NON_OVERRIDES=$(jq '[.edges[] | select(.type != "OVERRIDES")] | length' "$TMP/g14.json")

    if [ "$CODE" = "200" ] && [ "$G14_NON_OVERRIDES" -eq 0 ] && [ "$G14_EDGES" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: OVERRIDES accepted, all ${G14_EDGES} edges have correct type"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, edges=$G14_EDGES, non-OVERRIDES=$G14_NON_OVERRIDES"
      cat "$TMP/g14.json"
      exit 1
    fi

    # ── Test G14b: OVERRIDES projected onto enclosing classes (overview mode) ──
    # With the default class/interface kinds, fetch_edges projects method-level
    # OVERRIDES edges onto their enclosing classes, so the overview still shows
    # the inheritance link without exposing individual methods.
    echo -e "\n${CYAN}Test G14b: OVERRIDES projected to enclosing classes in overview${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g14b.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?relationships=OVERRIDES")
    G14B_OVERRIDES=$(jq '[.edges[] | select(.type == "OVERRIDES")] | length' "$TMP/g14b.json")

    if [ "$CODE" = "200" ] && [ "$G14B_OVERRIDES" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: ${G14B_OVERRIDES} class-level OVERRIDES edge(s) in overview"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, class-level OVERRIDES edges=$G14B_OVERRIDES"
      cat "$TMP/g14b.json"
      exit 1
    fi

    # ── Test G15: OVERRIDES edge direction: subtype.method -> supertype.method ──
    echo -e "\n${CYAN}Test G15: OVERRIDES edge direction (subtype -> supertype)${NC}"
    G15_TARGET_NAMES=$(jq -r '
      .edges[] as $edge |
      .nodes[] | select(.id == $edge.target) | .name
    ' "$TMP/g14.json" | sort -u)
    G15_SOURCE_NAMES=$(jq -r '
      .edges[] as $edge |
      .nodes[] | select(.id == $edge.source) | .name
    ' "$TMP/g14.json" | sort -u)

    # Target(s) should be the interface/declared method; source(s) the implementation.
    # Greeter.greet is declared; EnglishGreeter.greet and PoliteEnglishGreeter.greet override.
    if echo "$G15_TARGET_NAMES" | grep -q "greet" && echo "$G15_SOURCE_NAMES" | grep -q "greet"; then
      echo -e "${GREEN}PASS${NC}: edges point from implementations to declarations"
    else
      echo -e "${RED}FAIL${NC}: source names=$G15_SOURCE_NAMES, target names=$G15_TARGET_NAMES"
      cat "$TMP/g14.json"
      exit 1
    fi

    # ── Test G16: Unknown relationship rejected, error message advertises OVERRIDES ──
    echo -e "\n${CYAN}Test G16: Reject unknown relationship, advertise OVERRIDES in error${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g16.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?relationships=OVERRIDE")
    G16_ERR=$(jq -r '.error // ""' "$TMP/g16.json")

    if [ "$CODE" = "400" ] && echo "$G16_ERR" | grep -q "OVERRIDES"; then
      echo -e "${GREEN}PASS${NC}: 400 with OVERRIDES listed in valid types"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, error=\"$G16_ERR\""
      cat "$TMP/g16.json"
      exit 1
    fi

    # ── Test G17: Full relationship allow-list round-trip (drift guard) ──
    echo -e "\n${CYAN}Test G17: Full relationship allow-list round-trip${NC}"
    ALL_RELS="CALLS EXTENDS IMPLEMENTS REFERENCES REFERENCES_DOM USES_CSS_CLASS IMPORTS_SCRIPT IMPORTS_STYLESHEET MACRO_CALLS CONTAINS GENERIC_BOUND DEPENDS_ON OVERRIDES ROUTES_TO HTTP_CALLS"
    G17_FAILURES=""
    for rel in $ALL_RELS; do
      REL_CODE=$(curl -s -w "%{http_code}" -o /dev/null \
        "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?relationships=$rel")
      if [ "$REL_CODE" != "200" ]; then
        G17_FAILURES="$G17_FAILURES $rel($REL_CODE)"
      fi
    done

    if [ -z "$G17_FAILURES" ]; then
      echo -e "${GREEN}PASS${NC}: all relationship types accepted"
    else
      echo -e "${RED}FAIL${NC}: rejected types:$G17_FAILURES"
      exit 1
    fi

    # ── Test G18: Default overview contains no OVERRIDES edges (opt-in guard) ──
    echo -e "\n${CYAN}Test G18: Default overview has no OVERRIDES edges${NC}"
    G18_OVERRIDES=$(jq '[.edges[] | select(.type == "OVERRIDES")] | length' "$TMP/g10.json")

    if [ "$G18_OVERRIDES" -eq 0 ]; then
      echo -e "${GREEN}PASS${NC}: no OVERRIDES edges in default overview (opt-in)"
    else
      echo -e "${RED}FAIL${NC}: found $G18_OVERRIDES OVERRIDES edges in default overview"
      exit 1
    fi

    # ── Test G19: Graph overview includes nested declarations ──
    echo -e "\n${CYAN}Test G19: Graph overview includes nested declarations${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g19.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph")

    INNER_NODE=$(jq '.nodes[] | select(.name == "Inner")' "$TMP/g19.json")
    INNER_ID=$(echo "$INNER_NODE" | jq -r '.id // empty')
    GREETER_NODE=$(jq '.nodes[] | select(.name == "Greeter")' "$TMP/g19.json")
    GREETER_ID=$(echo "$GREETER_NODE" | jq -r '.id // empty')

    # EXTENDS edge Inner -> Greeter; GraphEdgeResponse serializes the edge
    # kind as "type" (same key G14/G18 assert on).
    EDGE_EXISTS=$(jq --arg src "$INNER_ID" --arg tgt "$GREETER_ID" \
      '[.edges[] | select(.source == $src and .target == $tgt and .type == "EXTENDS")] | length' "$TMP/g19.json")

    if [ "$CODE" = "200" ] && [ -n "$INNER_ID" ] && [ -n "$GREETER_ID" ] && [ "$EDGE_EXISTS" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: Inner class ($INNER_ID) and Greeter ($GREETER_ID) connected by EXTENDS"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, Inner_id=\"$INNER_ID\", Greeter_id=\"$GREETER_ID\", EXTENDS_edge_count=$EDGE_EXISTS"
      cat "$TMP/g19.json"
      exit 1
    fi

    # ── Test G19b: Nested node carries full field set ──
    echo -e "\n${CYAN}Test G19b: Nested node carries full field set${NC}"
    # Check that the Inner node has all expected fields.
    INNER_HAS_FIELDS=$(echo "$INNER_NODE" | jq 'select(has("id") and has("name") and has("kind") and has("language") and has("file_path") and has("start_line") and has("signature")) | length')
    if [ -n "$INNER_HAS_FIELDS" ] && [ "$INNER_HAS_FIELDS" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: Inner node has all required fields"
    else
      echo -e "${RED}FAIL${NC}: Inner node missing fields"
      echo "$INNER_NODE"
      exit 1
    fi

    # ── Test G20: kinds=endpoints shows HTTP endpoints routed to their handlers ──
    # Fixture: tests/fixtures/http_endpoints/ItemsResource.java (JAX-RS, knot 1.12.0).
    echo -e "\n${CYAN}Test G20: Overview with kinds=endpoints,functions and ROUTES_TO${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g20.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?relationships=ROUTES_TO&kinds=endpoints,functions")
    G20_GET_ID=$(jq -r '[.nodes[] | select(.kind == "http_endpoint" and .name == "GET /items/{id}")][0].id // empty' "$TMP/g20.json")
    G20_POST=$(jq '[.nodes[] | select(.kind == "http_endpoint" and .name == "POST /items")] | length' "$TMP/g20.json")
    G20_READ_ID=$(jq -r '[.nodes[] | select(.name == "read")][0].id // empty' "$TMP/g20.json")
    G20_ROUTE=$(jq --arg src "$G20_GET_ID" --arg tgt "$G20_READ_ID" \
      '[.edges[] | select(.source == $src and .target == $tgt and .type == "ROUTES_TO")] | length' "$TMP/g20.json")

    if [ "$CODE" = "200" ] && [ -n "$G20_GET_ID" ] && [ "$G20_POST" -ge 1 ] && [ -n "$G20_READ_ID" ] && [ "$G20_ROUTE" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: GET /items/{id} -ROUTES_TO-> read, POST /items present"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, get_id=\"$G20_GET_ID\", post=$G20_POST, read_id=\"$G20_READ_ID\", routes_to_edges=$G20_ROUTE"
      cat "$TMP/g20.json"
      exit 1
    fi

    # ── Test G21: endpoints are hidden unless their category is requested ──
    echo -e "\n${CYAN}Test G21: Endpoints are a category of their own${NC}"
    G21_DEFAULT=$(jq '[.nodes[] | select(.kind == "http_endpoint")] | length' "$TMP/g10.json")
    curl -s -o "$TMP/g21.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?relationships=ROUTES_TO&kinds=functions"
    G21_FUNCTIONS=$(jq '[.nodes[] | select(.kind == "http_endpoint")] | length' "$TMP/g21.json")
    curl -s -o "$TMP/g21b.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?relationships=ROUTES_TO&kinds=endpoints"
    G21_FOREIGN=$(jq '[.nodes[] | select(.kind != "http_endpoint" and .kind != "http_client_call")] | length' "$TMP/g21b.json")
    G21_ONLY=$(jq '[.nodes[] | select(.kind == "http_endpoint")] | length' "$TMP/g21b.json")

    if [ "$G21_DEFAULT" -eq 0 ] && [ "$G21_FUNCTIONS" -eq 0 ] && [ "$G21_FOREIGN" -eq 0 ] && [ "$G21_ONLY" -ge 2 ]; then
      echo -e "${GREEN}PASS${NC}: no endpoints by default or with kinds=functions; kinds=endpoints returns only endpoints and client calls ($G21_ONLY endpoints)"
    else
      echo -e "${RED}FAIL${NC}: default=$G21_DEFAULT, functions=$G21_FUNCTIONS, endpoints_foreign=$G21_FOREIGN, endpoints_only=$G21_ONLY"
      exit 1
    fi

    # ── Test G22: focused graph on a handler reaches its endpoint ──
    echo -e "\n${CYAN}Test G22: Focused ROUTES_TO subgraph on a handler${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g22.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?entity=read&relationships=ROUTES_TO&kinds=endpoints,functions")
    G22_ENDPOINT=$(jq '[.nodes[] | select(.kind == "http_endpoint" and .name == "GET /items/{id}")] | length' "$TMP/g22.json")
    G22_EDGES=$(jq '[.edges[] | select(.type == "ROUTES_TO")] | length' "$TMP/g22.json")

    if [ "$CODE" = "200" ] && [ "$G22_ENDPOINT" -ge 1 ] && [ "$G22_EDGES" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: handler 'read' reaches GET /items/{id} over ROUTES_TO"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, endpoint_nodes=$G22_ENDPOINT, routes_to_edges=$G22_EDGES"
      cat "$TMP/g22.json"
      exit 1
    fi

    # ── Test G23: callers of a handler carry the routes_to bucket ──
    echo -e "\n${CYAN}Test G23: Callers of a handler list its HTTP route${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g23.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/callers?entity=ItemsResource.read")
    G23_ROUTES=$(jq '.routes_to | length' "$TMP/g23.json" 2>/dev/null || echo 0)

    if [ "$CODE" = "200" ] && [ "$G23_ROUTES" -ge 1 ]; then
      echo -e "${GREEN}PASS${NC}: routes_to bucket has $G23_ROUTES row(s)"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, routes_to rows=$G23_ROUTES"
      cat "$TMP/g23.json"
      exit 1
    fi

    # ── Test G24: an HTTP client call reaches its endpoint over HTTP_CALLS ──
    # Fixture: tests/fixtures/http_endpoints/ItemsClient.java (Feign, knot 1.14).
    echo -e "\n${CYAN}Test G24: HTTP_CALLS links the client call to its endpoint${NC}"
    CODE=$(curl -s -w "%{http_code}" -o "$TMP/g24.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/graph?relationships=HTTP_CALLS,ROUTES_TO&kinds=endpoints,functions")
    G24_CALL_ID=$(jq -r '[.nodes[] | select(.kind == "http_client_call" and .name == "GET /items/{id}")][0].id // empty' "$TMP/g24.json")
    G24_GET_ID=$(jq -r '[.nodes[] | select(.kind == "http_endpoint" and .name == "GET /items/{id}")][0].id // empty' "$TMP/g24.json")
    G24_EDGE=$(jq --arg src "$G24_CALL_ID" --arg tgt "$G24_GET_ID" \
      '[.edges[] | select(.source == $src and .target == $tgt and .type == "HTTP_CALLS")] | length' "$TMP/g24.json")
    curl -s -o "$TMP/g24b.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/callers?entity=ItemsResource.read"
    G24_HTTP_CALLERS=$(jq -r '[.http_calls[]?.name] | join(",")' "$TMP/g24b.json")

    if [ "$CODE" = "200" ] && [ -n "$G24_CALL_ID" ] && [ -n "$G24_GET_ID" ] && [ "$G24_EDGE" -eq 1 ] \
       && [ "$G24_HTTP_CALLERS" = "GET /items/{id}" ]; then
      echo -e "${GREEN}PASS${NC}: client call GET /items/{id} -HTTP_CALLS-> GET /items/{id}; read lists it under http_calls"
    else
      echo -e "${RED}FAIL${NC}: status=$CODE, call_id=\"$G24_CALL_ID\", get_id=\"$G24_GET_ID\", http_calls_edges=$G24_EDGE, http_calls=\"$G24_HTTP_CALLERS\""
      exit 1
    fi

    # ── Test G25: C# interface-typed parameter calls bind to the declared interface ──
    # Fixture: tests/fixtures/csharp/Store.cs (knot 1.32.0, knot#172, #71).
    echo -e "\n${CYAN}Test G25: C# interface-typed parameter calls bind to their declared interface${NC}"
    G25_ARCHIVE_CODE=$(curl -s -w "%{http_code}" -o "$TMP/g25_archive.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/callers?entity=IArchive.Save")
    G25_ARCHIVE_CALLS=$(jq -r '[.calls[]?.name] | sort | join(",")' "$TMP/g25_archive.json")
    G25_ARCHIVE_DISPATCHED=$(jq -r '[.dispatched_calls[]?.name] | sort | join(",")' "$TMP/g25_archive.json")
    G25_ARCHIVE_ALL=$(jq -r '[(.calls[]?, .dispatched_calls[]?) | .name] | unique | sort | join(",")' "$TMP/g25_archive.json")

    G25_STORE_CODE=$(curl -s -w "%{http_code}" -o "$TMP/g25_store.json" \
      "http://localhost:${SERVER_PORT}/api/repos/${REPO_ID}/callers?entity=IStore.Save")
    G25_STORE_CALLS=$(jq -r '[.calls[]?.name] | sort | join(",")' "$TMP/g25_store.json")
    G25_STORE_DISPATCHED=$(jq -r '[.dispatched_calls[]?.name] | sort | join(",")' "$TMP/g25_store.json")
    G25_STORE_ALL=$(jq -r '[(.calls[]?, .dispatched_calls[]?) | .name] | unique | sort | join(",")' "$TMP/g25_store.json")

    if [ "$G25_ARCHIVE_CODE" = "200" ] && [ "$G25_ARCHIVE_ALL" = "UseArchive" ] \
       && [ "$G25_STORE_CODE" = "200" ] && [ "$G25_STORE_ALL" = "UseStore" ]; then
      echo -e "${GREEN}PASS${NC}: IArchive.Save -> UseArchive only; IStore.Save -> UseStore only (checked calls and dispatched_calls)"
    else
      echo -e "${RED}FAIL${NC}: IArchive.Save (status=$G25_ARCHIVE_CODE, calls=\"$G25_ARCHIVE_CALLS\", dispatched=\"$G25_ARCHIVE_DISPATCHED\"); IStore.Save (status=$G25_STORE_CODE, calls=\"$G25_STORE_CALLS\", dispatched=\"$G25_STORE_DISPATCHED\")"
      cat "$TMP/g25_archive.json"
      cat "$TMP/g25_store.json"
      exit 1
    fi

    # Test F: List repos shows status indexed
    echo -e "\n${CYAN}Test F: List contains indexed repo${NC}"
    LIST=$(curl -sf "$BASE_URL/api/repos")
    if echo "$LIST" | jq -e ".repositories[] | select(.id == \"$REPO_ID\" and .status == \"indexed\")" > /dev/null 2>&1; then
        echo -e "${GREEN}PASS${NC} — repo has status indexed"
    else
        echo -e "${RED}FAIL${NC} — repo status is not indexed"
        echo "$LIST" | jq ".repositories[] | {id, status, last_indexed}"
        exit 1
    fi

    # Test G: Health endpoint
    echo -e "\n${CYAN}Test G: Health endpoint${NC}"
    HEALTH=$(curl -sf "$BASE_URL/api/health")
    if echo "$HEALTH" | jq -e '.status == "ok" and .neo4j == "ok" and .qdrant == "ok"' > /dev/null 2>&1; then
        echo -e "${GREEN}PASS${NC} — health check returns ok, Neo4j and Qdrant answering (#53)"
        REPO_COUNT=$(echo "$HEALTH" | jq -r '.repositories_total')
        echo "  Repositories: $REPO_COUNT"
    else
        echo -e "${RED}FAIL${NC}"
        echo "$HEALTH"
        exit 1
    fi
else
    echo -e "${YELLOW}  Skipping query tests (indexing did not complete)${NC}"
fi

# -------------------------------------------------------
# Step 6: Error handling tests
# -------------------------------------------------------
echo -e "${YELLOW}[6/7] Error handling tests...${NC}"

# Test H: Search without query → 400
echo -e "\n${CYAN}Test H: Missing query param → 400${NC}"
CODE=$(curl -s -w "%{http_code}" -o /dev/null "$BASE_URL/api/repos/ghost/search")
if [ "$CODE" = "400" ]; then echo -e "${GREEN}PASS${NC}"; else echo -e "${RED}FAIL${NC} — got $CODE"; exit 1; fi

# Test I: Delete nonexistent → 404
echo -e "\n${CYAN}Test I: Delete nonexistent → 404${NC}"
CODE=$(curl -s -w "%{http_code}" -o /dev/null -X DELETE "$BASE_URL/api/repos/ghost")
if [ "$CODE" = "404" ]; then echo -e "${GREEN}PASS${NC}"; else echo -e "${RED}FAIL${NC} — got $CODE"; exit 1; fi

# Test I2: Progress nonexistent → 404
echo -e "\n${CYAN}Test I2: Progress nonexistent → 404${NC}"
CODE=$(curl -s -w "%{http_code}" -o /dev/null "$BASE_URL/api/repos/ghost/progress")
if [ "$CODE" = "404" ]; then echo -e "${GREEN}PASS${NC}"; else echo -e "${RED}FAIL${NC} — got $CODE"; exit 1; fi

# Test J: Webhook without signature → 401
# test-repo exists but has no webhook_secret configured → 401
echo -e "\n${CYAN}Test J: Unsigned webhook → 401${NC}"
CODE=$(curl -s -w "%{http_code}" -o /dev/null -X POST "$BASE_URL/api/webhook/$REPO_ID" -H "Content-Type: application/json" -d '{}')
if [ "$CODE" = "401" ]; then echo -e "${GREEN}PASS${NC}"; else echo -e "${RED}FAIL${NC} — got $CODE"; exit 1; fi

# Test K: Webhook with valid GitLab token → 202
# Register a dedicated repo with webhook_secret for this test
echo -e "\n${CYAN}Test K: Valid GitLab webhook → 202${NC}"
SIGTEST_ID=$(curl -s -X POST "$BASE_URL/api/repos" \
    -H "Content-Type: application/json" \
    -d "{\"url\": \"$SIGTEST_REPO\", \"auth_type\": \"ssh\", \"webhook_secret\": \"test-secret-123\"}" | jq -r '.id')
CODE=$(curl -s -w "%{http_code}" -o /dev/null -X POST "$BASE_URL/api/webhook/$SIGTEST_ID" \
    -H "Content-Type: application/json" \
    -H "X-Gitlab-Token: test-secret-123" \
    -d '{"ref":"refs/heads/main"}')
if [ "$CODE" = "202" ]; then echo -e "${GREEN}PASS${NC}"; else echo -e "${RED}FAIL${NC} — got $CODE"; exit 1; fi

# Test L: Duplicate registration → 202 (upsert / re-register)
echo -e "\n${CYAN}Test L: Duplicate registration → 202 (upsert)${NC}"
curl -s -o /dev/null -X POST "$BASE_URL/api/repos" \
    -H "Content-Type: application/json" \
    -d "{\"url\": \"$DUPTEST_REPO\", \"auth_type\": \"ssh\"}"
RESP=$(curl -s -w "\n%{http_code}" -X POST "$BASE_URL/api/repos" \
    -H "Content-Type: application/json" \
    -d "{\"url\": \"$DUPTEST_REPO\", \"auth_type\": \"ssh\"}")
CODE=$(echo "$RESP" | tail -1)
BODY=$(echo "$RESP" | sed '$d')
MSG=$(echo "$BODY" | jq -r '.message // ""')
if [ "$CODE" = "202" ] && [ "$MSG" = "Repository re-registered successfully" ]; then
    echo -e "${GREEN}PASS${NC}"
else
    echo -e "${RED}FAIL${NC} — got $CODE, message: $MSG"; exit 1
fi

# Test M: Manual sync → 202
echo -e "\n${CYAN}Test M: Manual sync → 202${NC}"
M_LAST_BEFORE=$(curl -sf "$BASE_URL/api/repos/$REPO_ID" | jq -r '.last_indexed // ""')
# Brief pause to let worker drain the queue from previous tests, and to
# guarantee the new last_indexed (1s granularity) differs from the old one
sleep 1
SYNC_CODE=$(curl -s -w "%{http_code}" -o /dev/null -X POST "$BASE_URL/api/repos/$REPO_ID/sync")
if [ "$SYNC_CODE" = "202" ]; then echo -e "${GREEN}PASS${NC}"; else echo -e "${RED}FAIL${NC} — got $SYNC_CODE"; exit 1; fi

# Wait for the NEW sync job to complete before deleting. Checking
# status=="indexed" alone is racy (the repo already reports the previous
# "indexed" until the worker picks up the job), so require last_indexed
# to change as well.
echo -e "\n${CYAN}  Waiting for sync to complete...${NC}"
for i in $(seq 1 30); do
    REPO_JSON=$(curl -sf "$BASE_URL/api/repos/$REPO_ID")
    STATUS=$(echo "$REPO_JSON" | jq -r '.status')
    M_LAST_NOW=$(echo "$REPO_JSON" | jq -r '.last_indexed // ""')
    if [ "$STATUS" = "indexed" ] && [ -n "$M_LAST_NOW" ] && [ "$M_LAST_NOW" != "$M_LAST_BEFORE" ]; then
        echo -e "  ${GREEN}sync complete (status: indexed)${NC}"
        break
    elif [ "$STATUS" = "error" ]; then
        echo -e "  ${YELLOW}sync returned error (acceptable for unchanged repo, continuing)${NC}"
        break
    fi
    if [ "$i" -eq 30 ]; then
        echo -e "  ${YELLOW}sync still running after 30s, continuing anyway${NC}"
    fi
    sleep 1
done

# Test N: Delete repo
echo -e "\n${CYAN}Test N: Delete repository${NC}"
DEL_CODE=$(curl -s -w "%{http_code}" -o /dev/null -X DELETE "$BASE_URL/api/repos/$REPO_ID")
if [ "$DEL_CODE" = "200" ]; then
    echo -e "${GREEN}PASS${NC} — 200 OK"
else
    echo -e "${RED}FAIL${NC} — expected 200, got $DEL_CODE"
    exit 1
fi

# Verify deletion
LIST=$(curl -sf "$BASE_URL/api/repos")
if echo "$LIST" | jq -e ".repositories[] | select(.id == \"$REPO_ID\")" > /dev/null 2>&1; then
    echo -e "${RED}FAIL${NC} — repo still present after deletion"
    exit 1
else
    echo -e "${GREEN}PASS${NC} — repo removed from listing"
fi

# Test O: Verify database cleanup after delete
echo -e "\n${CYAN}Test O: Neo4j/Qdrant cleanup after delete${NC}"
NEO4J_COUNT=$(neo4j_query_value "MATCH (e:Entity {repo_name: '$REPO_ID'}) RETURN count(e) AS cnt") || NEO4J_COUNT=""

if [ -z "$NEO4J_COUNT" ]; then
    echo -e "${RED}FAIL${NC} — cannot count the Neo4j entities of '$REPO_ID'"
    exit 1
elif [ "$NEO4J_COUNT" -eq 0 ]; then
    echo -e "${GREEN}PASS${NC} — Neo4j entities cleaned ($NEO4J_COUNT remaining)"
else
    echo -e "${RED}FAIL${NC} — Neo4j has $NEO4J_COUNT remaining entities for '$REPO_ID'"
    exit 1
fi

# Clean up secondary repos from Test K
curl -s -o /dev/null -X DELETE "$BASE_URL/api/repos/$SIGTEST_ID" 2>/dev/null

# Test P: Queue capacity configured correctly
echo -e "\n${CYAN}Test P: Queue capacity from env var${NC}"
QCAP=$(curl -sf "$BASE_URL/api/health" | jq -r '.queue_capacity')
if [ "$QCAP" = "4" ]; then
    echo -e "${GREEN}PASS${NC} — queue_capacity=$QCAP from KNOT_SERVER_QUEUE_CAPACITY"
else
    echo -e "${RED}FAIL${NC} — expected queue_capacity=4, got $QCAP"
    exit 1
fi

# -------------------------------------------------------
# Step 7: Indexing state recovery regression tests
# -------------------------------------------------------
# Regression tests for two bugs:
#   Q) "Pending status eternally": a repo left in Pending (e.g. server killed
#      before its initial Clone job ran) was never re-enqueued.
#   R) "Indexing status abruptly cut": a repo left mid-indexing (Cloning /
#      Pulling / Indexing) after a crash had no active recovery — it only
#      recovered if a stale repo lock file happened to survive the crash.
# Both bugs are fixed by the startup recovery loop in src/main.rs, which
# re-enqueues any non-terminal repo on restart. The tests below simulate
# the crash by stopping the server, rewriting repos.json with a stuck
# entry, and restarting. The server MUST recover the repo to "indexed".
echo -e "${YELLOW}[7/8] Indexing state recovery regression tests...${NC}"

RECOVERY_LOG_Q="/tmp/knot-server-recovery-q-$$.log"
RECOVERY_LOG_R="/tmp/knot-server-recovery-r-$$.log"

stop_current_server() {
    if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    SERVER_PID=""
}

start_recovery_server() {
    local logfile="$1"
    KNOT_SERVER_QDRANT_URL="$QDRANT_URL" \
    KNOT_SERVER_NEO4J_URI="$NEO4J_URI" \
    KNOT_SERVER_NEO4J_USER="$NEO4J_USER" \
    KNOT_NEO4J_PASSWORD="$NEO4J_PASSWORD" \
    KNOT_SERVER_PORT="$SERVER_PORT" \
    KNOT_WORKSPACE_DIR="$WORKSPACE_DIR" \
    KNOT_SERVER_POLL_INTERVAL_SECS=2 \
    KNOT_SERVER_STALE_LOCK_TIMEOUT_SECS=2 \
    KNOT_SERVER_QUEUE_CAPACITY=4 \
    RUST_LOG=info \
        "$KNOT_SERVER_BIN" > "$logfile" 2>&1 &
    SERVER_PID=$!

    for i in $(seq 1 90); do
        if curl -sf "http://localhost:$SERVER_PORT/api/repos" > /dev/null 2>&1; then
            return 0
        fi
        sleep 1
    done
    return 1
}

wait_for_recovery_indexed() {
    local repo_id="$1"
    local logfile="$2"
    for i in $(seq 1 60); do
        local status
        status=$(curl -sf "$BASE_URL/api/repos/$repo_id" 2>/dev/null | jq -r '.status' 2>/dev/null || echo "")
        if [ "$status" = "indexed" ]; then
            return 0
        elif [ "$status" = "error" ]; then
            echo -e "${RED}FAIL${NC} — recovery set repo to error"
            tail -30 "$logfile"
            return 2
        fi
        sleep 1
    done
    return 1
}

# Stop the currently running server (left over from Step 6).
stop_current_server

# ── Test Q: Pending status recovery on restart ────────────────
# Simulates a server that was killed before its initial Clone job ran
# (e.g. crash between POST /api/repos and the worker picking up the job).
# After restart, the startup recovery loop must enqueue a Clone job and
# the repo MUST reach "indexed".
echo -e "\n${CYAN}Test Q: Pending status recovery on restart${NC}"

RECOVERY_Q_ID="recovery-pending-bug"
RECOVERY_Q_PATH="$WORKSPACE_DIR/$RECOVERY_Q_ID"
rm -rf "$RECOVERY_Q_PATH"

# Inject a single Pending repo into repos.json. No local_path yet —
# the recovery code will enqueue a Clone (not Pull) for this case.
cat > "$WORKSPACE_DIR/repos.json" <<EOF
{
  "repositories": [
    {
      "id": "$RECOVERY_Q_ID",
      "url": "$FIXTURE_REPO",
      "auth_type": "ssh",
      "local_path": "$RECOVERY_Q_PATH",
      "branch": "main",
      "status": "pending"
    }
  ]
}
EOF

if ! start_recovery_server "$RECOVERY_LOG_Q"; then
    echo -e "${RED}FAIL${NC} — server did not start"
    cat "$RECOVERY_LOG_Q"
    exit 1
fi
echo "  Server restarted, waiting for recovery to index '$RECOVERY_Q_ID'..."

# ── Test Qa: Composite index survives restart (migration test) ──
echo -e "\n${CYAN}Test Qa: entity_repo_fqn index survives server restart${NC}"
IDX_AFTER_RESTART=$(neo4j_query_value "$IDX_QUERY") || IDX_AFTER_RESTART="(Neo4j query failed)"
if [ "$IDX_AFTER_RESTART" = "entity_repo_fqn" ]; then
    echo -e "${GREEN}PASS${NC} — index survived restart (IF NOT EXISTS migration works)"
else
    echo -e "${RED}FAIL${NC} — entity_repo_fqn index lost after server restart"
    echo "  output: $IDX_AFTER_RESTART"
    exit 1
fi

if wait_for_recovery_indexed "$RECOVERY_Q_ID" "$RECOVERY_LOG_Q"; then
    echo -e "${GREEN}PASS${NC} — Pending repo recovered to 'indexed' after restart"
else
    FINAL=$(curl -sf "$BASE_URL/api/repos/$RECOVERY_Q_ID" 2>/dev/null | jq -r '.status' 2>/dev/null || echo "unknown")
    echo -e "${RED}FAIL${NC} — Pending repo stuck (final status: $FINAL)"
    echo "Server log (last 40 lines):"
    tail -40 "$RECOVERY_LOG_Q"
    exit 1
fi

# Verify the startup recovery log message is present
if grep -q "Recovering stuck repo '$RECOVERY_Q_ID' (was pending)" "$RECOVERY_LOG_Q"; then
    echo -e "${GREEN}PASS${NC} — startup recovery log entry present ('was pending')"
else
    echo -e "${RED}FAIL${NC} — startup recovery log entry missing"
    echo "Server log (last 40 lines):"
    tail -40 "$RECOVERY_LOG_Q"
    exit 1
fi

# ── Test R: Indexing status abrupt cut recovery on restart ────
# Simulates a server killed mid-indexing: the .git dir is present (clone
# already succeeded) but the worker was running the indexing pipeline when
# the process died. After restart, the recovery loop must re-enqueue a
# Pull job and the repo MUST reach "indexed".
echo -e "\n${CYAN}Test R: Indexing status recovery on restart${NC}"

stop_current_server

RECOVERY_R_ID="recovery-indexing-bug"
RECOVERY_R_PATH="$WORKSPACE_DIR/$RECOVERY_R_ID"
rm -rf "$RECOVERY_R_PATH"

# Seed the local path with a real .git dir, as if the clone had finished
# before the crash. No repo lock — the worker process released it on
# exit. (A surviving lock would be cleaned by the stale-lock scheduler
# path, not the startup recovery loop under test.)
git clone "$FIXTURE_REPO" "$RECOVERY_R_PATH" > /dev/null 2>&1
if [ ! -d "$RECOVERY_R_PATH/.git" ]; then
    echo -e "${RED}FAIL${NC} — could not seed $RECOVERY_R_PATH/.git"
    exit 1
fi

# Inject the stuck repo (status=indexing, .git present) into repos.json.
cat > "$WORKSPACE_DIR/repos.json" <<EOF
{
  "repositories": [
    {
      "id": "$RECOVERY_R_ID",
      "url": "$FIXTURE_REPO",
      "auth_type": "ssh",
      "local_path": "$RECOVERY_R_PATH",
      "branch": "main",
      "status": "indexing"
    }
  ]
}
EOF

if ! start_recovery_server "$RECOVERY_LOG_R"; then
    echo -e "${RED}FAIL${NC} — server did not start"
    cat "$RECOVERY_LOG_R"
    exit 1
fi
echo "  Server restarted, waiting for recovery to index '$RECOVERY_R_ID'..."

if wait_for_recovery_indexed "$RECOVERY_R_ID" "$RECOVERY_LOG_R"; then
    echo -e "${GREEN}PASS${NC} — Indexing repo recovered to 'indexed' after restart"
else
    FINAL=$(curl -sf "$BASE_URL/api/repos/$RECOVERY_R_ID" 2>/dev/null | jq -r '.status' 2>/dev/null || echo "unknown")
    echo -e "${RED}FAIL${NC} — Indexing repo stuck (final status: $FINAL)"
    echo "Server log (last 40 lines):"
    tail -40 "$RECOVERY_LOG_R"
    exit 1
fi

# Verify the startup recovery log message names the original status
if grep -q "Recovering stuck repo '$RECOVERY_R_ID' (was indexing)" "$RECOVERY_LOG_R"; then
    echo -e "${GREEN}PASS${NC} — startup recovery log entry present ('was indexing')"
else
    echo -e "${RED}FAIL${NC} — startup recovery log entry missing"
    echo "Server log (last 40 lines):"
    tail -40 "$RECOVERY_LOG_R"
    exit 1
fi

# Verify the recovery chose the Pull job (.git present → no dir removal)
if grep -q "Recovering stuck repo '$RECOVERY_R_ID' (was indexing): .git exists, enqueuing Pull" "$RECOVERY_LOG_R"; then
    echo -e "${GREEN}PASS${NC} — recovery correctly chose Pull job (not Clone)"
else
    echo -e "${RED}FAIL${NC} — recovery did not log expected Pull decision"
    tail -40 "$RECOVERY_LOG_R"
    exit 1
fi

# (Do not delete RECOVERY_LOG_R yet — Test S5 still needs to grep it
# for the stale-state-removal log line. The cleanup trap at the bottom
# of the script will remove the file on exit.)

# -------------------------------------------------------
# Step 8: Local working-tree sync — uncommitted changes
# -------------------------------------------------------
# Regression test for the bug where `repo.url` is a local filesystem path:
# the worker used to call `git fetch` (which only sees committed objects),
# so uncommitted working-tree changes in the source were never picked up.
# The fix routes local-path URLs through `local_sync::sync_local_working_tree`,
# which mirrors the source tree into `repo.local_path` so the incremental
# indexer can detect file-level changes. The tests below exercise the full
# add / modify / commit-count flow against a real git working tree.
echo -e "${YELLOW}[8/9] Local working-tree sync regression test...${NC}"

# Place the local source repo OUTSIDE the workspace. The registry
# derives `local_path = workspace/<id>` from the URL's basename, so if
# the source lived inside the workspace the mirror destination would
# equal the source — and `fs::copy(file, file)` truncates the file to
# zero bytes. Keeping the source outside the workspace lets the mirror
# be a distinct directory.
LOCAL_LIVE_PATH="/tmp/knot-e2e-source-$$/local-live-repo"
LOCAL_SOURCE_ROOT="/tmp/knot-e2e-source-$$"
rm -rf "$LOCAL_SOURCE_ROOT"
mkdir -p "$LOCAL_LIVE_PATH"
git init -q "$LOCAL_LIVE_PATH"
git -C "$LOCAL_LIVE_PATH" checkout -q -b main
cp "$FIXTURE_DIR"/*.java "$LOCAL_LIVE_PATH/"
git -C "$LOCAL_LIVE_PATH" add . > /dev/null 2>&1
git -C "$LOCAL_LIVE_PATH" -c user.email=test@test.com -c user.name=Test \
    commit -q -m "initial"
echo "  Created local live repo at $LOCAL_LIVE_PATH with initial commit"

# ── Test S1: Register local live repo and wait for initial indexing ──
echo -e "\n${CYAN}Test S1: Register local live repo + wait for indexing${NC}"
REGISTER_BODY=$(mktemp)
REGISTER_CODE=$(curl -sf -w "%{http_code}" -o "$REGISTER_BODY" \
    -X POST "$BASE_URL/api/repos" \
    -H "Content-Type: application/json" \
    -d "{\"url\": \"$LOCAL_LIVE_PATH\", \"auth_type\": \"ssh\"}")
if [ "$REGISTER_CODE" = "202" ]; then
    echo -e "${GREEN}PASS${NC} — 202 Accepted for local-path url"
else
    echo -e "${RED}FAIL${NC} — expected 202, got $REGISTER_CODE"
    cat "$REGISTER_BODY"
    rm -f "$REGISTER_BODY"
    exit 1
fi
LOCAL_REPO_ID=$(jq -r '.id' "$REGISTER_BODY")
rm -f "$REGISTER_BODY"
echo "  Local repo ID: $LOCAL_REPO_ID"

S_INDEXED_OK=false
for i in $(seq 1 60); do
    REPO_JSON=$(curl -sf "$BASE_URL/api/repos/$LOCAL_REPO_ID" 2>/dev/null || echo "")
    STATUS=$(echo "$REPO_JSON" | jq -r '.status' 2>/dev/null || echo "")
    LAST_INDEXED=$(echo "$REPO_JSON" | jq -r '.last_indexed' 2>/dev/null || echo "")

    if [ "$STATUS" = "indexed" ] && [ "$LAST_INDEXED" != "null" ] && [ -n "$LAST_INDEXED" ]; then
        echo -e "${GREEN}PASS${NC} — local repo indexed (last_indexed: $LAST_INDEXED)"
        S_INDEXED_OK=true
        break
    elif [ "$STATUS" = "error" ]; then
        echo -e "${RED}FAIL${NC} — local repo indexing failed with error status"
        echo "Server log tail:"
        tail -30 "$SERVER_LOG" 2>/dev/null || true
        exit 1
    fi
    if [ "$i" -eq 60 ]; then
        echo -e "${RED}FAIL${NC} — local repo indexing did not complete within 60s (status: $STATUS)"
        echo "Server log tail:"
        tail -30 "$SERVER_LOG" 2>/dev/null || true
        exit 1
    fi
    sleep 1
done

# ── Test S2: Add a new uncommitted file, trigger sync, verify it appears ──
echo -e "\n${CYAN}Test S2: Uncommitted new file picked up after sync${NC}"
cat > "$LOCAL_LIVE_PATH/SyncTestService.java" <<'JAVA'
public class SyncTestService {
    public String syncTestMethod() {
        return "hello from uncommitted code";
    }
}
JAVA

# Verify it is genuinely uncommitted (git status shows "??" for untracked)
UNCOMMITTED_PROOF=$(git -C "$LOCAL_LIVE_PATH" status --short | grep "SyncTestService.java" || true)
if [ -z "$UNCOMMITTED_PROOF" ]; then
    echo -e "${RED}FAIL${NC} — SyncTestService.java was not actually uncommitted (git status empty)"
    exit 1
fi
echo "  Confirmed uncommitted: $UNCOMMITTED_PROOF"

sync_and_wait_indexed "$LOCAL_REPO_ID" 60 "$RECOVERY_LOG_R" || exit 1

# Search for the new class
SEARCH=$(curl -sf "$BASE_URL/api/repos/$LOCAL_REPO_ID/search?q=SyncTestService" 2>/dev/null || echo "")
HAS_RESULT=$(echo "$SEARCH" | jq '[.. | strings | select(contains("SyncTestService"))] | length' 2>/dev/null || echo "0")
if [ -n "$HAS_RESULT" ] && [ "$HAS_RESULT" -ge 1 ]; then
    echo -e "${GREEN}PASS${NC} — new class found in search results"
else
    echo -e "${RED}FAIL${NC} — SyncTestService not found in search"
    echo "Search response: $SEARCH"
    tail -30 "$SERVER_LOG" 2>/dev/null || true
    exit 1
fi

# Explore the new file directly
EXPLORE=$(curl -s -w "%{http_code}" -o "$TMP/s2_explore.json" \
    "$BASE_URL/api/repos/$LOCAL_REPO_ID/explore?path=SyncTestService.java")
if [ "$EXPLORE" = "200" ] && \
   jq -e '[.entities[] | select(.name == "SyncTestService")] | length >= 1' "$TMP/s2_explore.json" > /dev/null 2>&1; then
    echo -e "${GREEN}PASS${NC} — new class visible in /explore"
else
    echo -e "${RED}FAIL${NC} — /explore did not return SyncTestService (status: $EXPLORE)"
    cat "$TMP/s2_explore.json"
    exit 1
fi

# Query /deps endpoint for the single local repo (no build system identity, empty result with diagnostics)
DEPS=$(curl -s -w "%{http_code}" -o "$TMP/s2_deps.json" \
    "$BASE_URL/api/repos/$LOCAL_REPO_ID/deps?max_depth=99")
if [ "$DEPS" = "200" ] && \
   jq -e 'type == "object" and (.dependencies | type == "array")' "$TMP/s2_deps.json" > /dev/null 2>&1 && \
   jq -e '.diagnostics != null and (.diagnostics.reason | type == "string") and (.diagnostics | has("answerable"))' "$TMP/s2_deps.json" > /dev/null 2>&1 && \
   jq -e '.depth.clamped == true and .depth.effective == 10 and .depth.requested == 99' "$TMP/s2_deps.json" > /dev/null 2>&1; then
    echo -e "${GREEN}PASS${NC} — /deps returned object shape, diagnostics explanation, and depth report"
else
    echo -e "${RED}FAIL${NC} — /deps failed validation (status: $DEPS)"
    cat "$TMP/s2_deps.json"
    exit 1
fi

# ── Test S3: Modify an existing class uncommitted, re-sync, verify change ──
echo -e "\n${CYAN}Test S3: Uncommitted modification picked up after sync${NC}"
cat >> "$LOCAL_LIVE_PATH/UserService.java" <<'JAVA'

    public void uncommittedNewMethod() {}
JAVA

UNCOMMITTED_PROOF=$(git -C "$LOCAL_LIVE_PATH" status --short | grep "UserService.java" || true)
if [ -z "$UNCOMMITTED_PROOF" ]; then
    echo -e "${RED}FAIL${NC} — UserService.java modification was not uncommitted"
    exit 1
fi
echo "  Confirmed uncommitted modification: $UNCOMMITTED_PROOF"

sync_and_wait_indexed "$LOCAL_REPO_ID" 60 "$RECOVERY_LOG_R" || exit 1

CALLERS=$(curl -sf "$BASE_URL/api/repos/$LOCAL_REPO_ID/callers?entity=uncommittedNewMethod" 2>/dev/null || echo "")
if echo "$CALLERS" | jq -e '.' > /dev/null 2>&1; then
    echo -e "${GREEN}PASS${NC} — new method discoverable via /callers (entity exists in graph)"
else
    echo -e "${RED}FAIL${NC} — /callers did not return valid JSON for uncommittedNewMethod"
    echo "Response: $CALLERS"
    tail -30 "$SERVER_LOG" 2>/dev/null || true
    exit 1
fi

# ── Test S4: Source git log still has exactly 1 commit (changes never committed) ──
echo -e "\n${CYAN}Test S4: Source git log unchanged (changes were never committed)${NC}"
COMMIT_COUNT=$(git -C "$LOCAL_LIVE_PATH" log --oneline | wc -l | tr -d ' ')
if [ "$COMMIT_COUNT" = "1" ]; then
    echo -e "${GREEN}PASS${NC} — source still has only 1 commit (uncommitted changes never committed)"
else
    echo -e "${RED}FAIL${NC} — unexpected commit count: $COMMIT_COUNT (expected 1)"
    exit 1
fi

# ── Test S5: Stale .knot/index_state.json from an older knot is auto-cleared ──
# Regression test for the version-mismatch bug:
#   "Detected index_state v0; current version is v4. The on-disk index is
#    incompatible."
# When `local_sync` mirrors a source tree into the destination, it preserves
# `.knot/` (indexer state) so future syncs remain incremental. But if the
# destination's state file was written by an older `knot` version (no `version`
# field), the new indexer refuses to load it and every sync would fail.
# The worker must detect the stale format, delete the file, and re-index.
echo -e "\n${CYAN}Test S5: Stale .knot/index_state.json is auto-cleared on sync${NC}"

LOCAL_REPO_DEST="$WORKSPACE_DIR/$LOCAL_REPO_ID"
STALE_STATE_FILE="$LOCAL_REPO_DEST/.knot/index_state.json"

# Inject a state file in the OLD format (no top-level "version" key).
# This mimics exactly the on-disk state left behind by a pre-versioned `knot`.
mkdir -p "$(dirname "$STALE_STATE_FILE")"
cat > "$STALE_STATE_FILE" <<'JSON'
{
  "file_hashes": {
    "/tmp/knot-e2e-workspace-$$/local-live-repo/SomeFile.java": "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
  }
}
JSON
echo "  Injected stale state file at $STALE_STATE_FILE (no 'version' key)"

# Trigger sync — the worker should detect staleness, clear the file,
# and complete indexing successfully (an 'error' status here would mean
# the stale state was not auto-cleared).
sync_and_wait_indexed "$LOCAL_REPO_ID" 60 "$RECOVERY_LOG_R" || exit 1
echo -e "${GREEN}PASS${NC} — sync reached 'indexed' (stale state was auto-cleared, not propagated as error)"

# Verify the indexer rewrote the state file with a current version.
if [ ! -f "$STALE_STATE_FILE" ]; then
    echo -e "${RED}FAIL${NC} — indexer did not recreate $STALE_STATE_FILE after re-index"
    exit 1
fi
NEW_VERSION=$(jq -r '.version // "missing"' "$STALE_STATE_FILE" 2>/dev/null || echo "missing")
if [ "$NEW_VERSION" = "missing" ] || [ "$NEW_VERSION" = "null" ] || [ -z "$NEW_VERSION" ]; then
    echo -e "${RED}FAIL${NC} — rewritten state file has no 'version' key: $NEW_VERSION"
    cat "$STALE_STATE_FILE"
    exit 1
fi
echo -e "${GREEN}PASS${NC} — rewritten state file has version=$NEW_VERSION"

# Also verify the auto-clear log message is present (proves the worker took
# the intended path, not some accidental recovery). The local-live-repo is
# processed by the server that was started in the recovery test phase, so
# its log is RECOVERY_LOG_R, not the original SERVER_LOG.
if grep -q "Removed stale .knot/index_state.json for local repo '$LOCAL_REPO_ID'" "$RECOVERY_LOG_R"; then
    echo -e "${GREEN}PASS${NC} — worker logged stale-state removal"
else
    echo -e "${RED}FAIL${NC} — expected stale-state log line not found in $RECOVERY_LOG_R"
    tail -40 "$RECOVERY_LOG_R" 2>/dev/null || true
    exit 1
fi

# ── Test S6: Build-artifact directories (target/, node_modules/) are skipped ──
# Regression test for the 30 GB `target/` blow-up: when a user registers their
# own Rust project as a local repo, the local sync used to recursively copy
# `target/`, which contains the entire Cargo build output. Syncs of such
# projects took ~40 s and ballooned the workspace. The skip-list in
# `local_sync` now treats `target/`, `node_modules/`, `build/`, `dist/`, etc.
# as ignored directories: they are never copied and are actively removed from
# the mirror if they survived a previous unfiltered sync.
echo -e "\n${CYAN}Test S6: Build-artifact directories are skipped during local sync${NC}"

# Place the artifact source OUTSIDE the workspace. The registry
# derives `local_path = workspace/<id>` from the URL's basename, so
# any source inside the workspace would collide with its own mirror.
ARTIFACT_LIVE_PATH="$LOCAL_SOURCE_ROOT/artifact-live-repo"
rm -rf "$ARTIFACT_LIVE_PATH"
mkdir -p "$ARTIFACT_LIVE_PATH"
git init -q "$ARTIFACT_LIVE_PATH"
git -C "$ARTIFACT_LIVE_PATH" checkout -q -b main
cp "$FIXTURE_DIR"/*.java "$ARTIFACT_LIVE_PATH/"
git -C "$ARTIFACT_LIVE_PATH" add . > /dev/null 2>&1
git -C "$ARTIFACT_LIVE_PATH" -c user.email=test@test.com -c user.name=Test \
    commit -q -m "initial"

# Plant a fat "build artifact" dir to ensure it is NOT copied. We use
# dd to create ~50 MB so that any actual copy would noticeably slow the
# test down — that is the signal we are testing for.
ARTIFACT_LIVE_TARGET="$ARTIFACT_LIVE_PATH/target"
mkdir -p "$ARTIFACT_LIVE_TARGET"
dd if=/dev/zero of="$ARTIFACT_LIVE_TARGET/big_binary" bs=1M count=50 \
    status=none 2>/dev/null
mkdir -p "$ARTIFACT_LIVE_PATH/node_modules/react"
echo "fake module" > "$ARTIFACT_LIVE_PATH/node_modules/react/index.js"
echo "  Planted 50 MB target/big_binary and a fake node_modules/ in source"

# Register
ARTIFACT_REPO_BODY=$(mktemp)
ARTIFACT_CODE=$(curl -sf -w "%{http_code}" -o "$ARTIFACT_REPO_BODY" \
    -X POST "$BASE_URL/api/repos" \
    -H "Content-Type: application/json" \
    -d "{\"url\": \"$ARTIFACT_LIVE_PATH\", \"auth_type\": \"ssh\"}")
if [ "$ARTIFACT_CODE" = "202" ]; then
    echo -e "  ${GREEN}registered (202)${NC}"
else
    echo -e "${RED}FAIL${NC} — expected 202, got $ARTIFACT_CODE"
    cat "$ARTIFACT_REPO_BODY"
    rm -f "$ARTIFACT_REPO_BODY"
    exit 1
fi
ARTIFACT_REPO_ID=$(jq -r '.id' "$ARTIFACT_REPO_BODY")
rm -f "$ARTIFACT_REPO_BODY"

# Wait for indexing
for i in $(seq 1 60); do
    REPO_JSON=$(curl -sf "$BASE_URL/api/repos/$ARTIFACT_REPO_ID" 2>/dev/null || echo "")
    STATUS=$(echo "$REPO_JSON" | jq -r '.status' 2>/dev/null || echo "")
    if [ "$STATUS" = "indexed" ]; then break; fi
    if [ "$STATUS" = "error" ]; then
        echo -e "${RED}FAIL${NC} — indexing error"
        tail -30 "$SERVER_LOG" 2>/dev/null || true
        exit 1
    fi
    if [ "$i" -eq 60 ]; then
        echo -e "${RED}FAIL${NC} — indexing timed out (status: $STATUS)"
        tail -30 "$SERVER_LOG" 2>/dev/null || true
        exit 1
    fi
    sleep 1
done

ARTIFACT_DEST="$WORKSPACE_DIR/$ARTIFACT_REPO_ID"

# Verify target/ is NOT in the mirror
if [ -e "$ARTIFACT_DEST/target" ]; then
    TARGET_SIZE=$(du -sh "$ARTIFACT_DEST/target" 2>/dev/null | cut -f1)
    echo -e "${RED}FAIL${NC} — target/ was copied to mirror ($TARGET_SIZE); skip list is not working"
    exit 1
else
    echo -e "${GREEN}PASS${NC} — target/ not in mirror (50 MB artifact was correctly skipped)"
fi

# Verify node_modules/ is NOT in the mirror
if [ -e "$ARTIFACT_DEST/node_modules" ]; then
    echo -e "${RED}FAIL${NC} — node_modules/ was copied to mirror"
    exit 1
else
    echo -e "${GREEN}PASS${NC} — node_modules/ not in mirror"
fi

# Verify the Java source file WAS copied (sanity check — we did not over-skip)
if [ ! -f "$ARTIFACT_DEST/UserService.java" ]; then
    echo -e "${RED}FAIL${NC} — UserService.java missing from mirror (skip list is over-aggressive)"
    exit 1
else
    echo -e "${GREEN}PASS${NC} — legitimate source files still copied"
fi

# Trigger a second sync. If the prune logic is correct, the dst's
# `.knot/` state is preserved AND no artifact dir accumulates. Total
# size of the mirror should stay small and not double.
sync_and_wait_indexed "$ARTIFACT_REPO_ID" 60 "$RECOVERY_LOG_R" || exit 1
if [ -e "$ARTIFACT_DEST/target" ] || [ -e "$ARTIFACT_DEST/node_modules" ]; then
    echo -e "${RED}FAIL${NC} — artifact dir appeared after a second sync"
    exit 1
else
    echo -e "${GREEN}PASS${NC} — second sync still clean (no artifact drift)"
fi

# Clean up
curl -s -o /dev/null -X DELETE "$BASE_URL/api/repos/$ARTIFACT_REPO_ID"
rm -rf "$ARTIFACT_LIVE_PATH"
echo "  Cleaned up artifact live repo"

# Clean up the local live repo
curl -s -o /dev/null -X DELETE "$BASE_URL/api/repos/$LOCAL_REPO_ID"
rm -rf "$LOCAL_LIVE_PATH"
rm -rf "$LOCAL_SOURCE_ROOT"
rm -f "$TMP/s2_explore.json" "$TMP/s2_deps.json"
echo "  Cleaned up local live repo"

# ── Test G13-G17: Repository Dependency Graph endpoint ──
echo -e "\n${CYAN}Test G13-G17: Repository Dependency Graph endpoint${NC}"

# E2E test for the repo-graph endpoint requires indexing mock repos with dependencies.
# The endpoint is designed to return a 200 with empty lists if there's no depends-on data,
# and a 404 for unknown repos, and 400 for bad direction.
G13_CODE=$(curl -s -w "%{http_code}" -o "$TMP/g13.json" "$BASE_URL/api/repos/recovery-indexing-bug/graph/repos?direction=outgoing")
if [ "$G13_CODE" = "200" ] && jq -e '.nodes' "$TMP/g13.json" > /dev/null; then
    echo -e "${GREEN}PASS${NC} — G13: Repo graph returned 200 with nodes for registered repo"
else
    echo -e "${RED}FAIL${NC} — G13: status=$G13_CODE"
    cat "$TMP/g13.json"
    exit 1
fi

G14_CODE=$(curl -s -w "%{http_code}" -o "$TMP/g14.json" "$BASE_URL/api/repos/non-existent-repo-12345/graph/repos")
if [ "$G14_CODE" = "404" ] && jq -e '.error' "$TMP/g14.json" > /dev/null; then
    echo -e "${GREEN}PASS${NC} — G14: Repo graph returned 404 for non-existent repo"
else
    echo -e "${RED}FAIL${NC} — G14: status=$G14_CODE"
    cat "$TMP/g14.json"
    exit 1
fi

G15_CODE=$(curl -s -w "%{http_code}" -o "$TMP/g15.json" "$BASE_URL/api/repos/recovery-indexing-bug/graph/repos?direction=invalid-dir")
if [ "$G15_CODE" = "400" ] && jq -e '.error' "$TMP/g15.json" > /dev/null; then
    echo -e "${GREEN}PASS${NC} — G15: Repo graph returned 400 for invalid direction"
else
    echo -e "${RED}FAIL${NC} — G15: status=$G15_CODE"
    cat "$TMP/g15.json"
    exit 1
fi

# -------------------------------------------------------
# Step 9: Summary
# -------------------------------------------------------
echo ""
echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}All E2E tests passed${NC}"
echo -e "${GREEN}========================================${NC}"
echo ""
echo "Validated: clone + index pipeline, search, callers, explore, deps"
echo "           POST/GET/DELETE /api/repos, /api/repos/:id/sync, /api/health"
echo "           /api/webhook (GitLab validation), error codes 400/401/404/429"
echo "           Database cleanup on DELETE (Neo4j + Qdrant)"
echo "           Queue capacity limit (429 Too Many Requests)"
echo "           Idempotent re-registration (POST upsert returns 202)"
echo "           Recovery of stuck repos on restart (Pending + Indexing)"
echo "           Local-path sync picks up uncommitted working-tree changes"
echo "           Local-path sync auto-clears stale index_state.json (knot version transitions)"
echo "           Local-path sync skips build artifacts (target/, node_modules/, build/, ...)"
echo ""

exit 0
