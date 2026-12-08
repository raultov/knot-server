#!/usr/bin/env bash
# E2E index lifecycle tests for knot-server: how registrations and syncs
# reach the index (knot 1.18.0, issue #23; knot 1.20.1, issues #24-#27).
#
# Scenario:
#   A. A cloned repository holding a file symlink to a file outside it: the
#      regular file is indexed, the symlink target never reaches search,
#      explore, Neo4j or Qdrant (knot#58).
#   B. A push that deletes a repository's last supported file: its entities
#      are in Neo4j and Qdrant before the sync and gone from both after it
#      (knot#62).
#   C. A working tree registered by file:// URL is indexed, and a sync picks
#      up its uncommitted edit (#24).
#   D. A repository registered on a tag syncs without error, and follows the
#      tag when it is force-moved (#25).
#   E. explore (REST and /mcp) offers the candidate for a filename with an
#      apostrophe, and the lookup leaves every entity in place (knot#71).
#   F. A Java route built from a statically imported constant resolves, and
#      follows a push editing only the constants file (knot#80).
#   G. A Kotlin route whose const val is declared nowhere resolves once a
#      push adds a file of its package declaring it (knot#81).
#   H. A dependency removed from a consumer's Cargo.toml loses its
#      DEPENDS_ON edge and its /deps entry on the next sync (knot#68).
#   I. A cloned repository whose .knot/index_state.json is truncated syncs:
#      the run indexes every file and writes the state again (knot#70).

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

# register_repo <path> [branch]: registers file://<path>.
register_repo() {
    local response id
    response=$(curl -s -X POST "$BASE_URL/api/repos" -H 'Content-Type: application/json' \
        -d "$(jq -n --arg url "file://$1" --arg branch "${2:-main}" '{url: $url, branch: $branch}')")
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

# Commit every change of $FIXTURE_DIR/$1-src and push it to main.
push_change() {
    (cd "$FIXTURE_DIR/$1-src" && git add -A && $GIT commit -qm "$2" && git push -q origin main)
}

# Request a sync of $1 and wait for the job it starts to complete.
sync_and_wait() {
    local before code
    before=$(curl -sf "$BASE_URL/api/repos/$1" | jq -r '.last_indexed // ""')
    sleep 1 # last_indexed has a 1 s granularity
    code=$(curl -s -w "%{http_code}" -o /dev/null -X POST "$BASE_URL/api/repos/$1/sync")
    if [ "$code" != 202 ]; then
        echo -e "${RED}sync of '$1' answered $code${NC}"
        return 1
    fi
    wait_indexed "$1" "$before"
}

# HTTP endpoints of repository $1 ("GET /path", sorted, comma-separated).
endpoint_names() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/$1/graph?relationships=ROUTES_TO&kinds=endpoints" |
        jq -r '[.nodes[] | select(.kind == "http_endpoint") | .name] | sort | join(",")'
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

# ── Test C: a working tree registered by file:// URL (#24) ──
echo -e "\n${CYAN}Test C: a working tree registered by file:// URL is indexed and synced${NC}"
WT_FIRST=lifecycle_worktree_committed
WT_EDIT=lifecycle_worktree_uncommitted
mkdir -p "$FIXTURE_DIR/worktree"
printf 'def %s():\n    return 1\n' "$WT_FIRST" > "$FIXTURE_DIR/worktree/a.py"
(cd "$FIXTURE_DIR/worktree" && git init -q -b main && git add -A && $GIT commit -qm init)

WT_ID=$(register_repo "$FIXTURE_DIR/worktree")
echo "  registered as '$WT_ID'"
if wait_indexed "$WT_ID"; then
    pass "file:// working tree indexed"
else
    fail "file:// working tree indexed"
fi
expect "$(neo4j_entity_count "$WT_ID" "$WT_FIRST")" -ge 1 "working tree's entity in Neo4j"
printf 'def %s():\n    return 2\n' "$WT_EDIT" >> "$FIXTURE_DIR/worktree/a.py"
if sync_and_wait "$WT_ID"; then
    pass "sync of the file:// working tree completed"
else
    fail "sync of the file:// working tree completed"
fi
expect "$(neo4j_entity_count "$WT_ID" "$WT_EDIT")" -ge 1 "uncommitted edit indexed by the sync"

# ── Test D: a repository registered on a tag (#25) ──
echo -e "\n${CYAN}Test D: a repository registered on a tag syncs and follows the moved tag${NC}"
TAG_FIRST=lifecycle_tag_first
TAG_MOVED=lifecycle_tag_moved
mkdir -p "$FIXTURE_DIR/tagged-src"
printf 'def %s():\n    return 1\n' "$TAG_FIRST" > "$FIXTURE_DIR/tagged-src/a.py"
make_bare tagged
(cd "$FIXTURE_DIR/tagged-src" && git tag v1 && git push -q origin v1)

TAG_ID=$(register_repo "$FIXTURE_DIR/tagged.git" v1)
echo "  registered as '$TAG_ID' on tag v1"
wait_indexed "$TAG_ID" || exit 1
expect "$(neo4j_entity_count "$TAG_ID" "$TAG_FIRST")" -ge 1 "tag's entity in Neo4j"
if sync_and_wait "$TAG_ID"; then
    pass "sync of an unmoved tag completed"
else
    fail "sync of an unmoved tag completed"
fi

printf 'def %s():\n    return 2\n' "$TAG_MOVED" > "$FIXTURE_DIR/tagged-src/b.py"
(cd "$FIXTURE_DIR/tagged-src" && git add -A && $GIT commit -qm "move v1" &&
    git tag -f v1 >/dev/null && git push -q -f origin v1)
if sync_and_wait "$TAG_ID"; then
    pass "sync after the tag moved completed"
else
    fail "sync after the tag moved completed"
fi
expect "$(git -C "$WORKSPACE_DIR/$TAG_ID" rev-parse HEAD 2>/dev/null)" = \
    "$(git -C "$FIXTURE_DIR/tagged-src" rev-parse v1)" "mirror checked out at the moved tag"
expect "$(neo4j_entity_count "$TAG_ID" "$TAG_MOVED")" -ge 1 "moved tag's new entity in Neo4j"

# ── Test E: explore of a filename with an apostrophe (knot#71) ──
echo -e "\n${CYAN}Test E: explore offers the candidate for a filename with an apostrophe${NC}"
QUOTE_PROBE=lifecycle_quote_probe
QUOTED="it's_util.py"
CANDIDATE="pkg/$QUOTED"
mkdir -p "$FIXTURE_DIR/explore-src/pkg"
printf 'def %s():\n    return 1\n' "$QUOTE_PROBE" > "$FIXTURE_DIR/explore-src/$CANDIDATE"
printf 'def lifecycle_explore_neighbour():\n    return 2\n' > "$FIXTURE_DIR/explore-src/pkg/mod.py"
make_bare explore

EXPLORE_ID=$(register_repo "$FIXTURE_DIR/explore.git")
echo "  registered as '$EXPLORE_ID'"
wait_indexed "$EXPLORE_ID" || exit 1
ENTITIES_BEFORE=$(neo4j_query_value "MATCH (e:Entity) RETURN count(e)")

FUZZY=$(curl -s -G --data-urlencode "path=$QUOTED" "$BASE_URL/api/repos/$EXPLORE_ID/explore")
expect "$(jq --arg p "$CANDIDATE" '[.ambiguous_path_candidates[]?.file_path | select(. == $p)] | length' \
    <<<"$FUZZY" 2>/dev/null)" -ge 1 "REST explore of $QUOTED offers $CANDIDATE"
EXACT=$(curl -s -G --data-urlencode "path=$CANDIDATE" "$BASE_URL/api/repos/$EXPLORE_ID/explore")
expect "$(jq --arg n "$QUOTE_PROBE" '[.entities[]? | select(.name == $n)] | length' <<<"$EXACT" 2>/dev/null)" \
    -ge 1 "REST explore of $CANDIDATE lists its entity"
MCP_BODY=$(jq -n --arg path "$QUOTED" --arg repo "$EXPLORE_ID" \
    '{jsonrpc: "2.0", id: 1, method: "tools/call",
      params: {name: "explore_file", arguments: {file_path: $path, repo_name: $repo}}}')
MCP_TEXT=$(curl -s -X POST "$BASE_URL/mcp" -H 'Content-Type: application/json' \
    -H 'Accept: application/json' -d "$MCP_BODY" | jq -r '.result.content[0].text // empty' 2>/dev/null || true)
if grep -qF "$CANDIDATE" <<<"$MCP_TEXT"; then
    pass "/mcp explore_file of $QUOTED offers $CANDIDATE"
else
    fail "/mcp explore_file of $QUOTED offers $CANDIDATE (got: ${MCP_TEXT:0:300})"
fi
expect "$(neo4j_query_value "MATCH (e:Entity) RETURN count(e)")" = "$ENTITIES_BEFORE" \
    "the explore lookups left every entity in place"

# ── Test F: a Java route built from a statically imported constant (knot#80) ──
echo -e "\n${CYAN}Test F: a Java route from an 'import static' constant resolves and follows its file${NC}"
ST_PKG="$FIXTURE_DIR/javastatic-src/src/main/java/com/qa/st"
mkdir -p "$ST_PKG/web"
api_paths() {
    printf 'package com.qa.st;\n\npublic final class ApiPaths {\n    public static final String BASE = "/api/%s";\n}\n' \
        "$1" > "$ST_PKG/ApiPaths.java"
}
api_paths v1
printf 'package com.qa.st.web;\n\nimport static com.qa.st.ApiPaths.BASE;\n\n@RestController\n@RequestMapping(BASE + "/orders")\npublic class OrderController {\n    @GetMapping("/{id}")\n    public String read(@PathVariable long id) {\n        return "";\n    }\n}\n' \
    > "$ST_PKG/web/OrderController.java"
make_bare javastatic

ST_ID=$(register_repo "$FIXTURE_DIR/javastatic.git")
echo "  registered as '$ST_ID'"
wait_indexed "$ST_ID" || exit 1
expect "$(endpoint_names "$ST_ID")" = "GET /api/v1/orders/{id}" "statically imported route constant resolves"
api_paths v2
push_change javastatic "edit the route constant only"
if sync_and_wait "$ST_ID"; then
    pass "sync of the constants edit completed"
else
    fail "sync of the constants edit completed"
fi
expect "$(endpoint_names "$ST_ID")" = "GET /api/v2/orders/{id}" "the route follows a push editing only ApiPaths.java"

# ── Test G: a Kotlin route constant declared in a file pushed later (knot#81) ──
echo -e "\n${CYAN}Test G: a Kotlin route resolves once a pushed file declares its constant${NC}"
KT_PKG="$FIXTURE_DIR/kotlinconst-src/src/main/kotlin/com/qa/kadd"
mkdir -p "$KT_PKG"
# shellcheck disable=SC2016 # $VERSION is Kotlin string interpolation
printf 'package com.qa.kadd\n\n@RestController\n@RequestMapping("/meta")\nclass VersionController {\n    @GetMapping("/$VERSION/info")\n    fun info(): String = ""\n}\n' \
    > "$KT_PKG/VersionController.kt"
make_bare kotlinconst

KT_ID=$(register_repo "$FIXTURE_DIR/kotlinconst.git")
echo "  registered as '$KT_ID'"
wait_indexed "$KT_ID" || exit 1
expect "$(endpoint_names "$KT_ID")" = "GET /meta/<VERSION>/info" "a constant declared nowhere stays <VERSION>"
printf 'package com.qa.kadd\n\nconst val VERSION = "v3"\n' > "$KT_PKG/Routes.kt"
push_change kotlinconst "declare the route constant in a new file"
if sync_and_wait "$KT_ID"; then
    pass "sync of the new constants file completed"
else
    fail "sync of the new constants file completed"
fi
expect "$(endpoint_names "$KT_ID")" = "GET /meta/v3/info" "the route resolves without touching the controller"

# ── Test H: a dependency removed from a manifest (knot#68) ──
echo -e "\n${CYAN}Test H: a dependency removed from Cargo.toml loses its DEPENDS_ON edge${NC}"
# cargo_fixture <name> [dependency]: a crate at $FIXTURE_DIR/<name>-src.
cargo_fixture() {
    mkdir -p "$FIXTURE_DIR/$1-src/src"
    printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n' "$1" > "$FIXTURE_DIR/$1-src/Cargo.toml"
    if [ -n "${2:-}" ]; then
        printf '\n[dependencies]\n%s = "0.1.0"\n' "$2" >> "$FIXTURE_DIR/$1-src/Cargo.toml"
    fi
    printf 'pub fn value() -> u32 {\n    1\n}\n' > "$FIXTURE_DIR/$1-src/src/lib.rs"
}
depends_on_edges() {
    neo4j_query_value "MATCH (:Repository {name: '$1'})-[d:DEPENDS_ON]->(:Repository {name: '$2'}) RETURN count(d)"
}
deps_names() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/$1/deps?max_depth=1" |
        jq -r '[.dependencies[]?.repo_name] | sort | join(",")'
}
DEP_LIB=lifecycle-dep-lib
DEP_APP=lifecycle-dep-app
cargo_fixture "$DEP_LIB"
cargo_fixture "$DEP_APP" "$DEP_LIB"
make_bare "$DEP_LIB"
make_bare "$DEP_APP"

LIB_ID=$(register_repo "$FIXTURE_DIR/$DEP_LIB.git")
wait_indexed "$LIB_ID" || exit 1
APP_ID=$(register_repo "$FIXTURE_DIR/$DEP_APP.git")
wait_indexed "$APP_ID" || exit 1
echo "  registered '$LIB_ID' and its consumer '$APP_ID'"
expect "$(depends_on_edges "$APP_ID" "$LIB_ID")" -ge 1 "DEPENDS_ON edge before the removal"
expect "$(deps_names "$APP_ID")" = "$LIB_ID" "/deps lists the dependency before the removal"
cargo_fixture "$DEP_APP"
push_change "$DEP_APP" "drop the dependency"
if sync_and_wait "$APP_ID"; then
    pass "sync of the consumer completed"
else
    fail "sync of the consumer completed"
fi
expect "$(depends_on_edges "$APP_ID" "$LIB_ID")" -eq 0 "DEPENDS_ON edge removed by the sync"
DEPS_AFTER=$(deps_names "$APP_ID")
expect "${DEPS_AFTER:-none}" = none "/deps no longer lists the dependency"

# ── Test I: a cloned repository with a corrupt index state (knot#70) ──
echo -e "\n${CYAN}Test I: a cloned repository with a truncated index_state.json syncs${NC}"
CORRUPT=lifecycle_corrupt_state_marker
mkdir -p "$FIXTURE_DIR/corruptstate-src"
printf 'def %s():\n    return 1\n' "$CORRUPT" > "$FIXTURE_DIR/corruptstate-src/a.py"
make_bare corruptstate

CS_ID=$(register_repo "$FIXTURE_DIR/corruptstate.git")
echo "  registered as '$CS_ID'"
wait_indexed "$CS_ID" || exit 1
CS_STATE="$WORKSPACE_DIR/$CS_ID/.knot/index_state.json"
printf '{"version":4,"file_hashes":' > "$CS_STATE"
if sync_and_wait "$CS_ID"; then
    pass "sync with a truncated index_state.json completed"
else
    fail "sync with a truncated index_state.json completed"
fi
expect "$(neo4j_entity_count "$CS_ID" "$CORRUPT")" -eq 1 "entity indexed once after the full run"
if jq -e '.file_hashes' "$CS_STATE" >/dev/null 2>&1; then
    pass "index_state.json written again"
else
    fail "index_state.json written again"
fi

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
echo "  - A working tree registered by file:// URL is indexed and synced"
echo "  - A repository registered on a tag syncs and follows the moved tag"
echo "  - explore (REST, /mcp) handles a filename with an apostrophe"
echo "  - Java static-import and Kotlin route constants follow a push"
echo "  - A dependency removed from a manifest leaves DEPENDS_ON and /deps"
echo "  - A cloned repository with a corrupt index state re-indexes in full"

if [ "$FAILED" -gt 0 ]; then
    echo -e "\n${RED}Some tests FAILED${NC}"
    exit 1
else
    echo -e "\n${GREEN}All index lifecycle tests PASSED${NC}"
    exit 0
fi
