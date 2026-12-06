#!/usr/bin/env bash
# E2E index lifecycle tests for knot-server (knot 1.18.0, issue #23)
#
# Scenario:
#   A. A cloned repository holding a file symlink to a file outside it: the
#      regular file is indexed, the symlink target never reaches search,
#      explore, Neo4j or Qdrant (knot#58).
#   B. A push that deletes a repository's last supported file: its entities
#      are in Neo4j and Qdrant before the sync and gone from both after it
#      (knot#62).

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
WORKSPACE_DIR="/tmp/knot-lifecycle-e2e-$$"
FIXTURE_DIR="/tmp/knot-lifecycle-e2e-fixtures-$$"
SERVER_PORT=18088
SERVER_PID=""
SERVER_LOG="/tmp/knot-lifecycle-e2e-$$.log"

NEO4J_URI="bolt://localhost:17687"
NEO4J_USER="neo4j"
NEO4J_PASSWORD="e2e_test_password"
QDRANT_URL="http://localhost:16334"
QDRANT_COLLECTION="knot_lifecycle_e2e"
BASE_URL="http://localhost:$SERVER_PORT"

GIT="git -c user.email=e2e@knot-server.local -c user.name=knot-server-e2e"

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
    rm -rf "$WORKSPACE_DIR" "$FIXTURE_DIR" 2>/dev/null || true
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

# expect <actual> <test operator> <expected> <what>
expect() {
    if [ -n "$1" ] && [ "$1" "$2" "$3" ]; then
        pass "$4"
    else
        fail "$4 (got: ${1:-no answer})"
    fi
}

# Entities named $2 in repository $1, in Neo4j.
neo4j_entity_count() {
    neo4j_query_value "MATCH (e:Entity {repo_name: '$1', name: '$2'}) RETURN count(e)"
}

# Points named $2 in repository $1, in the suite's Qdrant collection.
qdrant_point_count() {
    local body
    body=$(jq -n --arg repo "$1" --arg name "$2" \
        '{exact: true, filter: {must: [
            {key: "repo_name", match: {value: $repo}},
            {key: "name", match: {value: $name}}]}}')
    curl -sS -f --max-time 30 -X POST -H 'Content-Type: application/json' -d "$body" \
        "$E2E_QDRANT_HTTP/collections/$QDRANT_COLLECTION/points/count" | jq -r '.result.count'
}

# Search results of repository $1 for $2 whose name is exactly $2.
search_hits() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/$1/search?q=$2" |
        jq --arg n "$2" '[.. | objects | select(.name? == $n)] | length'
}

register_repo() {
    local response id
    response=$(curl -s -X POST "$BASE_URL/api/repos" -H 'Content-Type: application/json' \
        -d "{\"url\": \"file://$1\", \"branch\": \"main\"}")
    id=$(jq -r '.id // empty' <<<"$response" 2>/dev/null)
    if [ -z "$id" ]; then
        echo -e "${RED}registering file://$1 failed:${NC} $response" >&2
        return 1
    fi
    echo "$id"
}

wait_indexed() {
    local repo_id="$1" before="${2:-}" json status last _
    for _ in $(seq 1 180); do
        json=$(curl -sf "$BASE_URL/api/repos/$repo_id" 2>/dev/null || echo "")
        status=$(echo "$json" | jq -r '.status' 2>/dev/null || echo "")
        last=$(echo "$json" | jq -r '.last_indexed // ""' 2>/dev/null || echo "")
        if [ "$status" = "indexed" ] && [ -n "$last" ] && [ "$last" != "$before" ]; then
            return 0
        elif [ "$status" = "error" ]; then
            echo -e "${RED}'$repo_id' failed:${NC} $(echo "$json" | jq -r '.last_error // ""')"
            tail -30 "$SERVER_LOG"
            return 1
        fi
        sleep 1
    done
    echo -e "${RED}'$repo_id' not indexed after 180s (status: $status)${NC}"
    tail -30 "$SERVER_LOG"
    return 1
}

# A working tree at $FIXTURE_DIR/$1-src and its bare clone at $FIXTURE_DIR/$1.git.
make_bare() {
    (cd "$FIXTURE_DIR/$1-src" && git init -q -b main && git add -A && $GIT commit -qm init)
    git clone -q --bare "$FIXTURE_DIR/$1-src" "$FIXTURE_DIR/$1.git"
    (cd "$FIXTURE_DIR/$1-src" && git remote add origin "$FIXTURE_DIR/$1.git")
}

echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}knot-server Index Lifecycle E2E${NC}"
echo -e "${GREEN}========================================${NC}"

# ── Step 1: Databases (tests/lib/e2e_db.sh) ──────────────────
echo -e "\n${YELLOW}[1/3] Starting databases...${NC}"
e2e_db_up || exit 1
e2e_db_ready || exit 1

# ── Step 2: Server ───────────────────────────────────────────
echo -e "${YELLOW}[2/3] Starting knot-server...${NC}"
cd "$PROJECT_ROOT"
rm -rf "$WORKSPACE_DIR" "$FIXTURE_DIR"
mkdir -p "$WORKSPACE_DIR" "$FIXTURE_DIR"
mkdir -p /tmp/fastembed_cache_shared
ln -s /tmp/fastembed_cache_shared "$WORKSPACE_DIR/fastembed_cache"

knot_server_build_bin || exit 1

KNOT_SERVER_QDRANT_URL="$QDRANT_URL" \
KNOT_SERVER_QDRANT_COLLECTION="$QDRANT_COLLECTION" \
KNOT_SERVER_NEO4J_URI="$NEO4J_URI" \
KNOT_SERVER_NEO4J_USER="$NEO4J_USER" \
KNOT_NEO4J_PASSWORD="$NEO4J_PASSWORD" \
KNOT_SERVER_PORT="$SERVER_PORT" \
KNOT_WORKSPACE_DIR="$WORKSPACE_DIR" \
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

echo -e "${YELLOW}[3/3] Running lifecycle tests...${NC}"

# ── Test A: a file symlink to outside the repository is not indexed ──
echo -e "\n${CYAN}Test A: a symlinked file outside a cloned repository is never indexed${NC}"
CONTROL=lifecycle_symlink_control
MARKER=lifecycle_secret_marker
mkdir -p "$FIXTURE_DIR/outside" "$FIXTURE_DIR/symlink-src"
printf 'def %s():\n    return "outside the repository"\n' "$MARKER" > "$FIXTURE_DIR/outside/secret.py"
printf 'def %s():\n    return 1\n' "$CONTROL" > "$FIXTURE_DIR/symlink-src/control.py"
ln -s "$FIXTURE_DIR/outside/secret.py" "$FIXTURE_DIR/symlink-src/leak.py"
make_bare symlink

SYMLINK_ID=$(register_repo "$FIXTURE_DIR/symlink.git")
echo "  registered as '$SYMLINK_ID'"
wait_indexed "$SYMLINK_ID" || exit 1
if [ -L "$WORKSPACE_DIR/$SYMLINK_ID/leak.py" ]; then
    pass "the clone holds the leak.py symlink"
else
    fail "the clone holds no leak.py symlink: the checks below would prove nothing"
fi

expect "$(neo4j_entity_count "$SYMLINK_ID" "$CONTROL")" -ge 1 "regular file indexed in Neo4j"
expect "$(qdrant_point_count "$SYMLINK_ID" "$CONTROL")" -ge 1 "regular file indexed in Qdrant"
expect "$(search_hits "$SYMLINK_ID" "$CONTROL")" -ge 1 "regular file found by search"
expect "$(neo4j_entity_count "$SYMLINK_ID" "$MARKER")" -eq 0 "symlink target absent from Neo4j"
expect "$(qdrant_point_count "$SYMLINK_ID" "$MARKER")" -eq 0 "symlink target absent from Qdrant"
expect "$(search_hits "$SYMLINK_ID" "$MARKER")" -eq 0 "symlink target not returned by search"
EXPLORE=$(curl -s "$BASE_URL/api/repos/$SYMLINK_ID/explore?path=leak.py")
expect "$(jq --arg n "$MARKER" '[.entities[]? | select(.name == $n)] | length' <<<"$EXPLORE" 2>/dev/null)" \
    -eq 0 "symlink target not returned by explore"

# ── Test B: deleting the last supported file removes its entities ──
echo -e "\n${CYAN}Test B: a push deleting the last supported file removes its entities${NC}"
LAST=lifecycle_last_file_marker
mkdir -p "$FIXTURE_DIR/lastfile-src"
printf 'pub fn %s() -> u32 {\n    1\n}\n' "$LAST" > "$FIXTURE_DIR/lastfile-src/lib.rs"
printf 'not source code\n' > "$FIXTURE_DIR/lastfile-src/notes.txt"
make_bare lastfile

LASTFILE_ID=$(register_repo "$FIXTURE_DIR/lastfile.git")
echo "  registered as '$LASTFILE_ID'"
wait_indexed "$LASTFILE_ID" || exit 1
expect "$(neo4j_entity_count "$LASTFILE_ID" "$LAST")" -ge 1 "last file's entity in Neo4j before the push"
expect "$(qdrant_point_count "$LASTFILE_ID" "$LAST")" -ge 1 "last file's entity in Qdrant before the push"

(cd "$FIXTURE_DIR/lastfile-src" && git rm -q lib.rs && $GIT commit -qm "delete the last source file" && git push -q origin main)
BEFORE=$(curl -sf "$BASE_URL/api/repos/$LASTFILE_ID" | jq -r '.last_indexed // ""')
sleep 1 # last_indexed has a 1 s granularity
CODE=$(curl -s -w "%{http_code}" -o /dev/null -X POST "$BASE_URL/api/repos/$LASTFILE_ID/sync")
expect "$CODE" = 202 "sync accepted"
wait_indexed "$LASTFILE_ID" "$BEFORE" || exit 1

expect "$(neo4j_entity_count "$LASTFILE_ID" "$LAST")" -eq 0 "last file's entity removed from Neo4j"
expect "$(qdrant_point_count "$LASTFILE_ID" "$LAST")" -eq 0 "last file's entity removed from Qdrant"

# ── Summary ──────────────────────────────────────────────────
echo ""
echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}Index Lifecycle E2E: Results${NC}"
echo -e "${GREEN}========================================${NC}"
echo -e "  Passed: ${GREEN}$PASSED${NC}"
echo -e "  Failed: ${RED}$FAILED${NC}"
echo ""
echo "Validated:"
echo "  - A file symlink to outside a cloned repository is never indexed"
echo "  - Deleting a repository's last supported file removes its entities"

if [ "$FAILED" -gt 0 ]; then
    echo -e "\n${RED}Some tests FAILED${NC}"
    exit 1
else
    echo -e "\n${GREEN}All index lifecycle tests PASSED${NC}"
    exit 0
fi
