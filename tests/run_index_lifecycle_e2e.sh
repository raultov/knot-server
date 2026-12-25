#!/usr/bin/env bash
# E2E index lifecycle tests for knot-server: how registrations and syncs
# reach the index (knot 1.18.0, issue #23; knot 1.20.1, issues #24-#27;
# knot 1.22.0, issue #36; knot 1.23.0; knot 1.25.0, issue #54), and what the
# server makes of it (issues #28-#31, #34, #35, #37-#39, #41-#44, #52,
# #73-#77, #80-#85, #89).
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
#   J. A working tree registered by a path or file:// URL ending in '/' gets
#      the directory's id and is indexed (#31).
#   K. /graph/repos with the default direction labels a consumer 'dependent'
#      and a library 'dependency' (#29).
#   L. The class overview lifts a method call onto the class of the called
#      method, not onto a homonym in another package, and still lifts a Rust
#      impl in another file onto its struct. A call to a method of a hidden
#      interface lands on no class with the interface's name (#30).
#   N. In a cloned Java repository, a route constant read through a
#      committed symlink, and a constants file and an application config
#      left untracked in the checkout by .gitignore, never reach endpoints,
#      client calls or any entity, even when a sync re-parses their readers
#      (knot#85, knot#86).
#   O. this.m() bound to a grandparent's method keeps its CALLS edge after a
#      sync re-indexes only the subclass (knot#89).
#   P. A .csproj follows a push editing only its Directory.Packages.props,
#      and a gitignored props file left nearer in the checkout supplies no
#      version (knot#94, knot#98, knot#99).
#   Q. A URL ending in '/.' or '/..', or named like an entry of the workspace,
#      is rejected with 400, and the workspace, its parent and the other
#      repositories' checkouts and locks are left in place (#34).
#   R. KNOT_SERVER_QUEUE_CAPACITY, POLL_INTERVAL_SECS, BATCH_SIZE or
#      INGEST_CONCURRENCY set to 0 stops the server at startup with an error
#      naming the variable (#35), and so does BATCH_SIZE or INGEST_CONCURRENCY
#      over knot's maximum (knot 1.27.0, knot#139), or QUEUE_CAPACITY or
#      LOG_BUFFER_LINES over what the server can allocate (#75).
#   T. A local source at <workspace>/<id> (a working tree or a bare
#      repository), or inside it, is rejected with 400 and left in place
#      (#37).
#   U. A blank webhook_secret is rejected with 400 (#38).
#   V. A signed push of 3 MiB is accepted and synced; one over 25 MiB gets
#      413 (#41).
#   Y. A sync whose repository lock another process holds waits queued, runs
#      once the lock is released, and a later sync is enqueued (#43).
#   W. A second server, whose relative KNOT_WORKSPACE_DIR lies inside a local
#      source: the source is mirrored once, without the workspace (#39), its
#      file paths are repo-relative and explore finds them (#42), and a blank
#      webhook secret left in its registry by an earlier version counts as
#      none (#38).
#   X. A third server, whose KNOT_WORKSPACE_DIR is reached through a symlink:
#      file paths are repo-relative and explore finds them (#42).
#   Z. A fourth server: a file nested 20,000 levels deep is skipped with a
#      warning and the rest of its repository indexed (knot 1.23.0,
#      knot#109). knot-server parses in-process, and knot 1.22.0 overflowed
#      the stack of a fresh server's parse thread, which aborted the server.
#  AA. A clean sync (#44) answers 403 where KNOT_SERVER_ALLOW_CLEAN_SYNC is
#      unset. On a fifth server that allows it: stale entities a plain sync
#      leaves are gone, every file is rebuilt in both stores, the checkout
#      stays and the webhook secret still works. A server killed after the
#      clean pass deleted the index resumes the rebuild on restart. A clean
#      sync whose fetch fails (deleted branch) keeps the index and checkout
#      and stays pending, and one without a checkout answers 409.
#  AC. On the same server, a clean sync of a library keeps the consumer's
#      CALLS into it, and drops the one into a method it no longer declares
#      (knot 1.25.0, knot#125, #54).
#  AB. A nested Java class's method is qualified by, contained in and
#      dispatched from its own class (knot#115, #50). An Outer.Zeta receiver
#      and `extends Outer.Zeta` go through the imported Outer, and Python's
#      Outer.Worker(1) calls Outer.Worker.__init__ (knot#126, knot#127), as
#      models.Outer.Mid.Leaf(3) calls its own (knot#132); new Outer.Zeta()
#      .ping() calls the imported Outer's (knot#138, #55).
#  AD. On a sixth server ingesting one entity per batch, a repository deleted
#      while its sync ingests: once the job ends, nothing of it is left in
#      Neo4j, Qdrant or the workspace (#52).
#  AE. On a seventh server checking sources for changes every 2 s: unchanged
#      sources are not synced, and an uncommitted edit of a local source and
#      a push to a git remote are synced once. Restarted with a poll interval
#      of a day and a maximum age of 1 s, its first scheduler pass runs at
#      startup (#57).
#  AF. A signed push to refs/tags/main on a repository cloned on the branch
#      main, and to refs/heads/v1 on one cloned on the tag v1, answer 200 and
#      enqueue nothing; a push to each one's tracked ref syncs it (#58).
#  AG. A working tree's .git, registered on master while the tree is on a
#      feature branch with an uncommitted file, gets the tree's id and indexes
#      master's commits only; a sync follows a new commit on master (#59).
#  AI. A local source's mirror drops a deleted .knotes/ directory, leaves out
#      what a nested .gitignore ignores through an anchored pattern, and
#      follows a directory replaced by a file, a file replaced by a directory
#      and a file replaced by a symlink; the index follows it (#64-#66).
#  AL. Callers of a Java annotation (@CacheEvict) list the method it is
#      written on, not an unannotated one, and the index is built by knot
#      1.34.0 (knot#161, #70, #71).
#  AM. Transitive Cargo chain app -> mid -> lib at max_depth=2: REST /deps
#      returns flat rows carrying depth and via, MCP list_repo_dependencies
#      nests transitive deps under their parent, reverse traversal matches on
#      both surfaces, and truly empty results still carry diagnostics
#      (knot#173, #71).
#  AJ. On an eighth server, a local library's sync left queued when the
#      server stopped is resumed as a Pull: the consumer's CALLS into it are
#      kept (#69).
#  AK. On a ninth server ingesting one entity per batch, a registration over
#      an emptied repos.json answers 500 and leaves it as it is; the running
#      job of another repository keeps its entities and local dir (#67).
#  AN. A file deleted by one sync and restored by a later one gets back the
#      CALLS of the unchanged file that uses it (knot 1.33.0, knot#182).
#  AO. On a tenth server, a registration whose remote never answers ends in
#      error within a minute and the repository queued behind it is indexed
#      (#73); one whose remote asks for credentials ends in error naming the
#      cause (#76); and SIGTERM stops the server within 10 s while a git
#      waits on the silent remote, leaving no git behind (#74, #77).
#  AP. Plain syncs link what an unchanged file already uses: a method, and a
#      superclass, declared after it are called and extended once, and a
#      method whose parameter type changes keeps its caller (knot 1.33.1,
#      knot#192, knot#193, #85). One of a repository whose vectors are gone
#      from Qdrant indexes it again (knot 1.34.0, knot#199).
#  AQ. A re-registration on a branch that only matches as a pattern (mai*)
#      fails and keeps the index and the checkout (#84). So does one to a URL
#      that does not answer, and a sync after it reads that URL, not the old
#      one: it fails too, and indexes the new content once it answers (#80).
#  AR. A server killed during the first clone of a repository on a tag, with
#      a re-registration to another URL queued behind it: on restart, the tag
#      is cloned afresh and checked out (#81), and the queued one indexes the
#      new URL's content (#82). A sync of a checkout with the index.lock of a
#      killed git removes it and completes (#83).
#  AS. A server restarted once Qdrant has lost the vectors of a repository
#      indexes it again without a /sync request, and syncs neither the one
#      that kept its vectors nor one with nothing to index. On another
#      collection it only warns. Restarted once the whole collection is gone,
#      it indexes both again, one after the other (#89).
#   S. A cloned Rust crate with two directory links to itself is indexed
#      within the deadline (knot#87). knot 1.20.1 stalls the worker on it,
#      so it runs after the others.
#   M. SIGTERM stops the server within 10 s while a /api/logs/stream client
#      is connected (#28). It stops the server, so it runs last.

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
# The workspace's parent belongs to the suite: Test Q checks that nothing
# deletes it.
SUITE_DIR="/tmp/knot-lifecycle-e2e-$$"
WORKSPACE_DIR="$SUITE_DIR/ws"
FIXTURE_DIR="/tmp/knot-lifecycle-e2e-fixtures-$$"
SERVER_PORT=$((KNOT_E2E_SERVER_PORT + 8))
SERVER_PID=""
SERVER_LOG="/tmp/knot-lifecycle-e2e-$$.log"
# A second server of Tests W, X and Z.
SIDE_PID=""
# The server wait_indexed gives up on when it exits.
WATCH_PID=""

NEO4J_URI="$E2E_NEO4J_URI"
NEO4J_USER="neo4j"
NEO4J_PASSWORD="e2e_test_password"
QDRANT_URL="$E2E_QDRANT_URL"
QDRANT_COLLECTION="knot_lifecycle_e2e"
BASE_URL="http://localhost:$SERVER_PORT"
MAIN_URL="$BASE_URL"
MAIN_LOG="$SERVER_LOG"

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
    for PID in "$SERVER_PID" "$SIDE_PID"; do
        if [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; then
            kill "$PID" 2>/dev/null || true
            wait "$PID" 2>/dev/null || true
        fi
    done
    cd "$SCRIPT_DIR"
    e2e_db_down
    rm -rf "$SUITE_DIR" "$FIXTURE_DIR" 2>/dev/null || true
    rm -f "$MAIN_LOG"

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
        elif [ -n "$WATCH_PID" ] && ! kill -0 "$WATCH_PID" 2>/dev/null; then
            echo -e "${RED}the server exited while '$repo_id' was being indexed${NC}"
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

# register_json <body>: "<http code> <id or error>" of the registration.
register_json() {
    local response
    response=$(curl -s -w '\n%{http_code}' -X POST "$BASE_URL/api/repos" -H 'Content-Type: application/json' -d "$1")
    echo "${response##*$'\n'} $(jq -r '.id // .error' <<<"${response%$'\n'*}" 2>/dev/null)"
}

# expect_kept <file>...: each file is still there.
expect_kept() {
    local file
    for file in "$@"; do
        if [ -e "$file" ]; then
            pass "$file left in place"
        else
            fail "$file left in place"
        fi
    done
}

# Wait until no repository has a job queued or running.
wait_idle() {
    local busy _
    for _ in $(seq 1 60); do
        busy=$(curl -sf "$BASE_URL/api/repos" |
            jq '[.repositories[] | select(.status | IN("pending", "queued", "cloning", "pulling", "indexing"))] | length')
        [ "${busy:-1}" = 0 ] && return 0
        sleep 1
    done
}

# Entities named $3 that explore lists for path $2 of repository $1.
explored() {
    curl -s -G --data-urlencode "path=$2" "$BASE_URL/api/repos/$1/explore" |
        jq --arg n "$3" '[.entities[]? | select(.name == $n)] | length'
}

# The stored file path of the entity named $2 in repository $1.
stored_file_path() {
    neo4j_query_value "MATCH (e:Entity {repo_name: '$1', name: '$2'}) RETURN e.file_path LIMIT 1"
}

# A git working tree at $1 holding $2 (a Python function's name) in a.py.
make_tree() {
    mkdir -p "$1"
    printf 'def %s():\n    return 1\n' "$2" > "$1/a.py"
    (cd "$1" && git init -q -b main && git add a.py && $GIT commit -qm init)
}

# deliver_push <repo id> <secret> <body file>: http code of a GitHub push
# delivery signed with <secret>.
deliver_push() {
    local sig
    sig=$(openssl dgst -sha256 -hmac "$2" -r "$3" | cut -d' ' -f1)
    curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE_URL/api/webhook/$1" \
        -H 'Content-Type: application/json' -H 'X-GitHub-Event: push' \
        -H "X-Hub-Signature-256: sha256=$sig" --data-binary @"$3"
}

# start_side_server <port> <dir> <KNOT_WORKSPACE_DIR> <log> [VAR=value...]:
# another server on the suite's databases, run from <dir>, with the extra
# environment given. BASE_URL, SERVER_LOG and wait_indexed point at it until
# stop_side_server.
start_side_server() {
    (cd "$2" && exec env "${@:5}" KNOT_SERVER_QDRANT_URL="$QDRANT_URL" \
        KNOT_SERVER_QDRANT_COLLECTION="$QDRANT_COLLECTION" \
        KNOT_SERVER_NEO4J_URI="$NEO4J_URI" \
        KNOT_SERVER_NEO4J_USER="$NEO4J_USER" \
        KNOT_NEO4J_PASSWORD="$NEO4J_PASSWORD" \
        KNOT_SERVER_PORT="$1" \
        KNOT_WORKSPACE_DIR="$3" \
        RUST_LOG=info \
        "$KNOT_SERVER_BIN") > "$4" 2>&1 &
    SIDE_PID=$!
    WATCH_PID=$SIDE_PID
    BASE_URL="http://localhost:$1"
    SERVER_LOG="$4"
    local _
    for _ in $(seq 1 90); do
        curl -sf "$BASE_URL/api/health" >/dev/null 2>&1 && return 0
        kill -0 "$SIDE_PID" 2>/dev/null || break
        sleep 1
    done
    echo -e "${RED}the server on port $1 did not start${NC}"
    tail -30 "$4"
    return 1
}

# Wait until repository $1 has status $2.
wait_status() {
    local _
    for _ in $(seq 1 120); do
        [ "$(curl -sf "$BASE_URL/api/repos/$1" | jq -r '.status' 2>/dev/null)" = "$2" ] && return 0
        sleep 1
    done
    return 1
}

# Field $2 of repository $1.
repo_field() {
    curl -sf "$BASE_URL/api/repos/$1" | jq -r ".$2"
}

# seed_stale <repo>: an entity and a point named stale_ghost in repository
# $1, which no file of it declares, as an earlier version could leave.
seed_stale() {
    local dim
    neo4j_query_value "CREATE (e:Entity {uuid: '$1-stale-ghost', repo_name: '$1', name: 'stale_ghost',
        fqn: 'ghost.stale_ghost', file_path: 'ghost.py'}) RETURN count(e)" >/dev/null
    dim=$(curl -sf "$E2E_QDRANT_HTTP/collections/$QDRANT_COLLECTION" | jq '.result.config.params.vectors.size')
    curl -sf -X PUT -H 'Content-Type: application/json' \
        "$E2E_QDRANT_HTTP/collections/$QDRANT_COLLECTION/points?wait=true" \
        -d "$(jq -n --arg repo "$1" --argjson dim "$dim" '{points: [{id: "5a1e0000-0000-4000-8000-000000000044",
            vector: [range($dim) | 0.01], payload: {repo_name: $repo, name: "stale_ghost", file_path: "ghost.py"}}]}')" \
        >/dev/null
}

# expect_in_stores <repo> <name> <count> <what>: <count> entities named
# <name> in Neo4j and as many points in Qdrant.
expect_in_stores() {
    expect "$(neo4j_entity_count "$1" "$2")" = "$3" "$4 (Neo4j)"
    expect "$(qdrant_point_count "$1" "$2")" = "$3" "$4 (Qdrant)"
}

# Request a clean sync of $1; prints the http code.
clean_sync() {
    curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE_URL/api/repos/$1/sync?clean=true"
}

# The knot version the server at $BASE_URL is built with (/metrics).
knot_lib_version() {
    curl -sf "$BASE_URL/metrics" | sed -n 's/^knot_build_info{.*knot_version="\([^"]*\)".*/\1/p' | head -1
}

# set_rebuild_version <repo> <version> [workspace]: record <version> as the
# last full rebuild of <repo> in the registry of <workspace> ($CLEAN_WS by
# default), under the registry's lock.
set_rebuild_version() {
    local ws="${3:-$CLEAN_WS}"
    flock "$ws/repos.json.lock" sh -c 'jq --arg id "$1" --arg v "$2" \
        "(.repositories[] | select(.id == \$id)).last_full_rebuild_knot_version = \$v" \
        "$3/repos.json" > "$3/repos.json.e2e" && mv "$3/repos.json.e2e" "$3/repos.json"' \
        sh "$1" "$2" "$ws"
}

stop_side_server() {
    kill "$SIDE_PID" 2>/dev/null || true
    wait "$SIDE_PID" 2>/dev/null || true
    SIDE_PID=""
    WATCH_PID=$SERVER_PID
    BASE_URL="$MAIN_URL"
    SERVER_LOG="$MAIN_LOG"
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
rm -rf "$SUITE_DIR" "$FIXTURE_DIR"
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
WATCH_PID=$SERVER_PID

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

# ── Test J: a path or file:// URL ending in '/' (#31) ──
echo -e "\n${CYAN}Test J: a path or file:// URL ending in '/' registers under the directory's id${NC}"
# register_url <url>: "<http code> <id or error>" of the registration.
register_url() {
    register_json "$(jq -n --arg url "$1" '{url: $url, branch: "main"}')"
}
for URL in "$FIXTURE_DIR/worktree/" "file://$FIXTURE_DIR/worktree/"; do
    BEFORE=$(curl -sf "$BASE_URL/api/repos/$WT_ID" | jq -r '.last_indexed // ""')
    sleep 1 # last_indexed has a 1 s granularity
    REGISTERED=$(register_url "$URL")
    expect "$REGISTERED" = "202 $WT_ID" "registering $URL answers 202 with id '$WT_ID'"
    if [ "$REGISTERED" = "202 $WT_ID" ] && wait_indexed "$WT_ID" "$BEFORE"; then
        pass "the re-registration through $URL indexed the working tree"
    else
        fail "the re-registration through $URL indexed the working tree"
    fi
done
expect "$(neo4j_entity_count "$WT_ID" "$WT_EDIT")" -ge 1 "the working tree's entities are back"

# ── Test K: the default repository graph labels each neighbour (#29) ──
echo -e "\n${CYAN}Test K: /graph/repos with the default direction labels dependents and dependencies${NC}"
GRAPH_LIB=lifecycle-graph-lib
GRAPH_APP=lifecycle-graph-app
cargo_fixture "$GRAPH_LIB"
cargo_fixture "$GRAPH_APP" "$GRAPH_LIB"
make_bare "$GRAPH_LIB"
make_bare "$GRAPH_APP"
GL_ID=$(register_repo "$FIXTURE_DIR/$GRAPH_LIB.git")
wait_indexed "$GL_ID" || exit 1
GA_ID=$(register_repo "$FIXTURE_DIR/$GRAPH_APP.git")
wait_indexed "$GA_ID" || exit 1
echo "  registered '$GL_ID' and its consumer '$GA_ID'"
# relation <root> <neighbour> [direction]
relation() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/$1/graph/repos${3:+?direction=$3}" |
        jq -r --arg id "$2" '.nodes[] | select(.id == $id) | .relation'
}
expect "$(relation "$GL_ID" "$GA_ID")" = dependent "default direction: the library's consumer is 'dependent'"
expect "$(relation "$GA_ID" "$GL_ID")" = dependency "default direction: the consumer's library is 'dependency'"
expect "$(relation "$GL_ID" "$GA_ID" incoming)" = dependent "direction=incoming gives the same label"

# ── Test L: class overview lifts a call onto the callee's own class (#30) ──
echo -e "\n${CYAN}Test L: the class overview lifts a method call onto its own class only${NC}"
CG="$FIXTURE_DIR/classgraph-src"
mkdir -p "$CG/a" "$CG/b" "$CG/c" "$CG/d" "$CG/e" "$CG/src"
printf 'package a;\n\npublic class Helper {\n    public int help() {\n        return 1;\n    }\n}\n' > "$CG/a/Helper.java"
printf 'package b;\n\npublic class Helper {\n    public int assist() {\n        return 2;\n    }\n}\n' > "$CG/b/Helper.java"
# d.Shape is an interface, e.Shape an unrelated class with the same name.
printf 'package d;\n\npublic interface Shape {\n    static int unit() {\n        return 1;\n    }\n}\n' > "$CG/d/Shape.java"
printf 'package e;\n\npublic class Shape {\n    public int sides() {\n        return 4;\n    }\n}\n' > "$CG/e/Shape.java"
printf 'package c;\n\nimport a.Helper;\nimport d.Shape;\n\npublic class Caller {\n    public int run() {\n        return new Helper().help() + Shape.unit();\n    }\n}\n' > "$CG/c/Caller.java"
# A Rust impl in another file than its struct: knot links no CONTAINS
# parent to bump(), so its call is lifted by the struct's unique name.
printf '[package]\nname = "classgraph"\nversion = "0.1.0"\nedition = "2021"\n' > "$CG/Cargo.toml"
printf 'mod client;\nmod store;\nmod store_ops;\n' > "$CG/src/lib.rs"
printf 'pub struct Store {\n    pub n: u32,\n}\n' > "$CG/src/store.rs"
printf 'use crate::store::Store;\n\nimpl Store {\n    pub fn bump(&mut self) -> u32 {\n        self.n += 1;\n        self.n\n    }\n}\n' > "$CG/src/store_ops.rs"
printf 'use crate::store::Store;\n\npub struct Client {\n    pub s: Store,\n}\n\nimpl Client {\n    pub fn go(&mut self) -> u32 {\n        Store::bump(&mut self.s)\n    }\n}\n' > "$CG/src/client.rs"
make_bare classgraph
CG_ID=$(register_repo "$FIXTURE_DIR/classgraph.git")
echo "  registered as '$CG_ID'"
wait_indexed "$CG_ID" || exit 1
CLASSES=$(curl -sf --max-time 60 "$BASE_URL/api/repos/$CG_ID/graph?relationships=CALLS&kinds=classes")
TYPES=$(curl -sf --max-time 60 "$BASE_URL/api/repos/$CG_ID/graph?relationships=CALLS&kinds=classes,interfaces")
# class_edges <overview> <source file> <target file>: edges between their types.
class_edges() {
    jq --arg s "$2" --arg t "$3" '.nodes as $n | [.edges[] | . as $e
        | select(any($n[]; .id == $e.source and .file_path == $s))
        | select(any($n[]; .id == $e.target and .file_path == $t))] | length' <<<"$1" 2>/dev/null
}
expect "$(class_edges "$CLASSES" c/Caller.java a/Helper.java)" -eq 1 "Caller -> a.Helper, the class whose method is called"
expect "$(class_edges "$CLASSES" c/Caller.java b/Helper.java)" -eq 0 "no Caller -> b.Helper, a homonym nothing calls"
expect "$(class_edges "$CLASSES" src/client.rs src/store.rs)" -eq 1 "Client -> Store through an impl in another file"
expect "$(class_edges "$TYPES" c/Caller.java d/Shape.java)" -eq 1 "with interfaces shown: Caller -> the interface d.Shape"
expect "$(class_edges "$TYPES" c/Caller.java e/Shape.java)" -eq 0 "with interfaces shown: no Caller -> the class e.Shape"
expect "$(class_edges "$CLASSES" c/Caller.java e/Shape.java)" -eq 0 \
    "with interfaces hidden: the call to d.Shape does not land on the class e.Shape"

# Entities of repository $1 whose text holds $2, in Neo4j.
entities_holding() {
    neo4j_query_value "MATCH (e:Entity {repo_name: '$1'})
        WHERE (e.name + coalesce(e.fqn, '') + coalesce(e.signature, '') + coalesce(e.docstring, '')
               + coalesce(e.embed_text, '')) CONTAINS '$2' RETURN count(e)"
}

# ── Test N: gitignored and symlinked files of a cloned repository (knot#85, knot#86) ──
echo -e "\n${CYAN}Test N: route constants and config read through a symlink or left by .gitignore never reach the index${NC}"
RL_PKG="$FIXTURE_DIR/routeleak-src/src/main/java/com/qa/leak"
mkdir -p "$RL_PKG/web" "$FIXTURE_DIR/routeleak-outside"
printf 'src/main/java/com/qa/leak/Ignored.java\nsrc/main/resources/application-local.yml\n' \
    > "$FIXTURE_DIR/routeleak-src/.gitignore"
printf 'package com.qa.leak;\n\npublic final class Tracked {\n    public static final String BASE = "/tracked";\n}\n' \
    > "$RL_PKG/Tracked.java"
printf 'package com.qa.leak;\n\npublic final class Linked {\n    public static final String BASE = "/linked-marker";\n}\n' \
    > "$FIXTURE_DIR/routeleak-outside/Linked.java"
ln -s "$FIXTURE_DIR/routeleak-outside/Linked.java" "$RL_PKG/Linked.java"
# order_controller <path>: one route per constants class, all ending in <path>.
order_controller() {
    printf 'package com.qa.leak.web;\n\nimport com.qa.leak.Ignored;\nimport com.qa.leak.Linked;\nimport com.qa.leak.Tracked;\n\n@RestController\npublic class OrderController {\n    @GetMapping(Tracked.BASE + "/%s")\n    public String tracked() {\n        return "";\n    }\n\n    @GetMapping(Linked.BASE + "/%s")\n    public String linked() {\n        return "";\n    }\n\n    @GetMapping(Ignored.BASE + "/%s")\n    public String ignored() {\n        return "";\n    }\n}\n' \
        "$1" "$1" "$1" > "$RL_PKG/web/OrderController.java"
}
# billing_client <path>: a Feign client whose base URL only the ignored config sets.
billing_client() {
    # shellcheck disable=SC2016 # ${billing.url} is a Spring placeholder
    printf 'package com.qa.leak;\n\n@FeignClient(name = "billing", url = "${billing.url}")\npublic interface BillingClient {\n    @GetMapping("/%s")\n    String invoices();\n}\n' \
        "$1" > "$RL_PKG/BillingClient.java"
}
# Client calls of repository $1 ("GET /path", sorted, comma-separated).
client_call_names() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/$1/graph?relationships=ROUTES_TO&kinds=endpoints" |
        jq -r '[.nodes[] | select(.kind == "http_client_call") | .name] | sort | join(",")'
}
order_controller orders
billing_client invoices
make_bare routeleak
RL_ID=$(register_repo "$FIXTURE_DIR/routeleak.git")
echo "  registered as '$RL_ID'"
wait_indexed "$RL_ID" || exit 1
expect "$(endpoint_names "$RL_ID")" = "GET /<Ignored.BASE>/orders,GET /<Linked.BASE>/orders,GET /tracked/orders" \
    "clone: the symlinked constant keeps its placeholder, the tracked one resolves"
# The checkout keeps untracked files across syncs (git pull), so a file
# .gitignore keeps out of git can still sit next to the tracked ones.
mkdir -p "$WORKSPACE_DIR/$RL_ID/src/main/resources"
printf 'package com.qa.leak;\n\npublic final class Ignored {\n    public static final String BASE = "/ignored-marker";\n}\n' \
    > "$WORKSPACE_DIR/$RL_ID/src/main/java/com/qa/leak/Ignored.java"
printf 'billing:\n  url: https://config-marker.internal/v9\n' \
    > "$WORKSPACE_DIR/$RL_ID/src/main/resources/application-local.yml"
order_controller orders-v2
billing_client invoices-v2
push_change routeleak "edit the controller and the client only"
if sync_and_wait "$RL_ID"; then
    pass "sync re-parsing the controller and the client completed"
else
    fail "sync re-parsing the controller and the client completed"
fi
if [ -f "$WORKSPACE_DIR/$RL_ID/src/main/java/com/qa/leak/Ignored.java" ] &&
    [ -f "$WORKSPACE_DIR/$RL_ID/src/main/resources/application-local.yml" ]; then
    pass "the gitignored files stayed in the checkout through the sync"
else
    fail "the gitignored files stayed in the checkout through the sync"
fi
expect "$(endpoint_names "$RL_ID")" = "GET /<Ignored.BASE>/orders-v2,GET /<Linked.BASE>/orders-v2,GET /tracked/orders-v2" \
    "sync: the gitignored and symlinked constants keep their placeholders"
expect "$(client_call_names "$RL_ID")" = "GET /invoices-v2" "sync: the gitignored config gives the client no base URL"
expect "$(entities_holding "$RL_ID" "-marker")" -eq 0 "no entity holds text of the gitignored or symlinked files"

# ── Test O: this.m() bound to a grandparent's method, after a sync (knot#89) ──
echo -e "\n${CYAN}Test O: this.m() keeps its grandparent's method after a sync re-indexes only the subclass${NC}"
TG="$FIXTURE_DIR/tsgrand-src/src"
mkdir -p "$TG"
printf 'export class Page {\n  url(): string {\n    return "about:blank";\n  }\n}\n' > "$TG/Page.ts"
printf 'import { Page } from "./Page";\n\nexport class MidPage extends Page {\n}\n' > "$TG/MidPage.ts"
printf 'import { MidPage } from "./MidPage";\n\nexport class CdpPage extends MidPage {\n  run(): string {\n    return this.url();\n  }\n}\n' \
    > "$TG/CdpPage.ts"
printf 'export class Frame {\n  url(): string {\n    return "about:frame";\n  }\n}\n' > "$TG/Frame.ts"
make_bare tsgrand
TG_ID=$(register_repo "$FIXTURE_DIR/tsgrand.git")
echo "  registered as '$TG_ID'"
wait_indexed "$TG_ID" || exit 1
# "<callers of Page.url>|<callers of Frame.url>"
grandparent_callers() {
    local page frame
    page=$(curl -sf --max-time 60 "$BASE_URL/api/callers?entity=Page.url&repo=$TG_ID" | jq -r '[.calls[]?.name] | join(",")')
    frame=$(curl -sf --max-time 60 "$BASE_URL/api/callers?entity=Frame.url&repo=$TG_ID" | jq -r '[.calls[]?.name] | join(",")')
    echo "$page|$frame"
}
expect "$(grandparent_callers)" = "run|" "clone: CdpPage.run calls Page.url, not Frame.url"
printf '\n// touched\n' >> "$TG/CdpPage.ts"
push_change tsgrand "touch the subclass only"
if sync_and_wait "$TG_ID"; then
    pass "sync of the subclass completed"
else
    fail "sync of the subclass completed"
fi
expect "$(grandparent_callers)" = "run|" "sync: CdpPage.run still calls Page.url, not Frame.url"

# ── Test P: a .csproj follows its Directory.Packages.props (knot#94, knot#98, knot#99) ──
echo -e "\n${CYAN}Test P: a .csproj follows a push editing only Directory.Packages.props${NC}"
CS="$FIXTURE_DIR/csprops-src"
mkdir -p "$CS/src/App"
# write_props <file> <version>: a props file pinning Newtonsoft.Json.
write_props() {
    printf '<Project>\n  <ItemGroup>\n    <PackageVersion Include="Newtonsoft.Json" Version="%s" />\n  </ItemGroup>\n</Project>\n' \
        "$2" > "$1"
}
write_props "$CS/Directory.Packages.props" 1.0.0
printf '<Project Sdk="Microsoft.NET.Sdk">\n  <ItemGroup>\n    <PackageReference Include="Newtonsoft.Json" />\n  </ItemGroup>\n</Project>\n' \
    > "$CS/src/App/App.csproj"
printf 'class Program { static void Main() {} }\n' > "$CS/src/App/Program.cs"
printf 'src/App/Directory.Packages.props\n' > "$CS/.gitignore"
make_bare csprops
CS_ID=$(register_repo "$FIXTURE_DIR/csprops.git")
echo "  registered as '$CS_ID'"
wait_indexed "$CS_ID" || exit 1
nuget_dependencies() {
    neo4j_query_rows "MATCH (e:Entity {repo_name: '$CS_ID', kind: 'build_dependency'}) RETURN e.name ORDER BY e.name" |
        paste -sd, -
}
expect "$(nuget_dependencies)" = "nuget:Newtonsoft.Json:1.0.0" "clone: the version comes from the root props"
# A gitignored props file nearer the project, left in the checkout.
write_props "$WORKSPACE_DIR/$CS_ID/src/App/Directory.Packages.props" 9.9.9-ignored-marker
write_props "$CS/Directory.Packages.props" 2.0.0
push_change csprops "edit the root props only"
if sync_and_wait "$CS_ID"; then
    pass "sync of the props edit completed"
else
    fail "sync of the props edit completed"
fi
expect "$(nuget_dependencies)" = "nuget:Newtonsoft.Json:2.0.0" "sync: the version follows the pushed props"
expect "$(entities_holding "$CS_ID" "-marker")" -eq 0 "the gitignored props supplies no version"

# ── Test Q: an id that is not a directory of its own (#34) ──
echo -e "\n${CYAN}Test Q: a URL ending in '/.' or '/..', or named like a workspace entry, is rejected and deletes nothing${NC}"
for DIR in dotsrc .locks; do
    mkdir -p "$FIXTURE_DIR/$DIR/sub"
    printf 'def dot_fixture():\n    return 1\n' > "$FIXTURE_DIR/$DIR/a.py"
    (cd "$FIXTURE_DIR/$DIR" && git init -q -b main && git add -A && $GIT commit -qm init)
done
KEPT=("$SUITE_DIR/parent-sentinel.txt" "$WORKSPACE_DIR/workspace-sentinel.txt"
    "$WORKSPACE_DIR/$CS_ID/src/App/App.csproj" "$WORKSPACE_DIR/.locks/$CS_ID.lock")
echo keep > "$SUITE_DIR/parent-sentinel.txt"
echo keep > "$WORKSPACE_DIR/workspace-sentinel.txt"
for KEPT_FILE in "${KEPT[@]}"; do
    [ -e "$KEPT_FILE" ] || fail "fixture: $KEPT_FILE exists before the registrations"
done
for CASE in ".|$FIXTURE_DIR/dotsrc/." "..|file://$FIXTURE_DIR/dotsrc/sub/.." \
    "..|http://127.0.0.1:9/x/.." ".locks|$FIXTURE_DIR/.locks"; do
    DOT_ID=${CASE%%|*}
    URL=${CASE#*|}
    REGISTERED=$(register_url "$URL")
    case "$REGISTERED" in
        "400 "*"ID '$DOT_ID'"*) pass "registering $URL answers 400 naming the id '$DOT_ID'" ;;
        *) fail "registering $URL answers 400 naming the id '$DOT_ID' (got: $REGISTERED)" ;;
    esac
done
# A job of an accepted registration would run now: wait until none is left.
wait_idle
expect_kept "${KEPT[@]}"
expect "$(curl -sf "$BASE_URL/api/repos" | jq '[.repositories[] | select(.id | IN(".", "..", ".locks"))] | length')" \
    = 0 "no repository registered under '.', '..' or '.locks'"

# ── Test R: a count or period of 0 (#35), or over knot's maximum (knot#139, knot#145) ──
echo -e "\n${CYAN}Test R: a queue, batch, concurrency, Rayon pool or poll interval of 0, or a batch, concurrency or Rayon pool over knot's maximum, stops the server at startup${NC}"
for VAR in KNOT_SERVER_QUEUE_CAPACITY KNOT_SERVER_POLL_INTERVAL_SECS KNOT_SERVER_BATCH_SIZE \
    KNOT_SERVER_INGEST_CONCURRENCY KNOT_SERVER_RAYON_THREADS; do
    ZERO_LOG="$SUITE_DIR/zero-$VAR.log"
    ZERO_EXIT=0
    env KNOT_SERVER_QDRANT_URL="$QDRANT_URL" \
        KNOT_SERVER_QDRANT_COLLECTION="$QDRANT_COLLECTION" \
        KNOT_SERVER_NEO4J_URI="$NEO4J_URI" \
        KNOT_SERVER_NEO4J_USER="$NEO4J_USER" \
        KNOT_NEO4J_PASSWORD="$NEO4J_PASSWORD" \
        KNOT_SERVER_PORT=$((SERVER_PORT + 1)) \
        KNOT_WORKSPACE_DIR="$SUITE_DIR/zero-ws" \
        "$VAR=0" \
        timeout 20 "$KNOT_SERVER_BIN" > "$ZERO_LOG" 2>&1 || ZERO_EXIT=$?
    expect "$ZERO_EXIT" = 2 "$VAR=0: the server exits at startup with code 2"
    if grep -q "$VAR must be 1 or more" "$ZERO_LOG"; then
        pass "$VAR=0: the error names the variable and its minimum"
    else
        fail "$VAR=0: the error names the variable and its minimum (got: $(head -c 300 "$ZERO_LOG"))"
    fi
done
# knot 1.27.0 (knot#139) and 1.28.0 (knot#145): one above knot's maximum would
# fail every job. A Rayon pool runs at most 65535 threads on 64-bit targets.
# #75: a queue or log buffer too large to allocate panicked.
for OVER in KNOT_SERVER_BATCH_SIZE=576460752303423488 KNOT_SERVER_INGEST_CONCURRENCY=2305843009213693952 \
    KNOT_SERVER_RAYON_THREADS=65536 KNOT_SERVER_QUEUE_CAPACITY=2305843009213693952 \
    KNOT_SERVER_LOG_BUFFER_LINES=1000001; do
    VAR=${OVER%%=*}
    OVER_LOG="$SUITE_DIR/over-$VAR.log"
    OVER_EXIT=0
    env KNOT_SERVER_QDRANT_URL="$QDRANT_URL" \
        KNOT_SERVER_QDRANT_COLLECTION="$QDRANT_COLLECTION" \
        KNOT_SERVER_NEO4J_URI="$NEO4J_URI" \
        KNOT_SERVER_NEO4J_USER="$NEO4J_USER" \
        KNOT_NEO4J_PASSWORD="$NEO4J_PASSWORD" \
        KNOT_SERVER_PORT=$((SERVER_PORT + 1)) \
        KNOT_WORKSPACE_DIR="$SUITE_DIR/zero-ws" \
        "$OVER" \
        timeout 20 "$KNOT_SERVER_BIN" > "$OVER_LOG" 2>&1 || OVER_EXIT=$?
    expect "$OVER_EXIT" = 2 "$OVER: the server exits at startup with code 2"
    if grep -q "$VAR must be at most $((${OVER#*=} - 1))" "$OVER_LOG"; then
        pass "$OVER: the error names the variable and its maximum"
    else
        fail "$OVER: the error names the variable and its maximum (got: $(head -c 300 "$OVER_LOG"))"
    fi
done

# ── Test T: a local source the job's wipe would delete (#37) ──
echo -e "\n${CYAN}Test T: a local source at or inside <workspace>/<id> is rejected and left in place${NC}"
make_tree "$WORKSPACE_DIR/insrc" insrc_fixture
make_tree "$WORKSPACE_DIR/nestsrc/inner/nestsrc" nestsrc_fixture
git init -q --bare "$WORKSPACE_DIR/inbare"
git -C "$WORKSPACE_DIR/insrc" push -q "$WORKSPACE_DIR/inbare" main
for URL in "$WORKSPACE_DIR/insrc" "file://$WORKSPACE_DIR/inbare" "$WORKSPACE_DIR/nestsrc/inner/nestsrc"; do
    REGISTERED=$(register_url "$URL")
    case "$REGISTERED" in
        "400 "*"the local source"*) pass "registering $URL answers 400 naming the local source" ;;
        *) fail "registering $URL answers 400 naming the local source (got: $REGISTERED)" ;;
    esac
done
wait_idle
expect_kept "$WORKSPACE_DIR/insrc/a.py" "$WORKSPACE_DIR/insrc/.git/HEAD" "$WORKSPACE_DIR/inbare/HEAD" \
    "$WORKSPACE_DIR/nestsrc/inner/nestsrc/a.py"
expect "$(curl -sf "$BASE_URL/api/repos" | jq '[.repositories[] | select(.id | IN("insrc", "inbare", "nestsrc"))] | length')" \
    = 0 "no repository registered for them"

# ── Test U: a blank webhook secret (#38) ──
echo -e "\n${CYAN}Test U: an empty or whitespace-only webhook_secret is rejected${NC}"
make_tree "$FIXTURE_DIR/blanksecret" blanksecret_fixture
for SECRET in "" "  "; do
    REGISTERED=$(register_json "$(jq -n --arg url "$FIXTURE_DIR/blanksecret" --arg s "$SECRET" \
        '{url: $url, branch: "main", webhook_secret: $s}')")
    case "$REGISTERED" in
        "400 "*webhook_secret*) pass "webhook_secret '$SECRET' answers 400" ;;
        *) fail "webhook_secret '$SECRET' answers 400 (got: $REGISTERED)" ;;
    esac
done
wait_idle
expect "$(curl -s -o /dev/null -w '%{http_code}' "$BASE_URL/api/repos/blanksecret")" = 404 \
    "no repository registered with a blank secret"

# ── Test V: a webhook delivery over 2 MiB (#41) ──
echo -e "\n${CYAN}Test V: a signed 3 MiB push syncs, a push over 25 MiB answers 413${NC}"
make_tree "$FIXTURE_DIR/bighook" bighook_fixture
BIG_SECRET=lifecycle-big-secret
REGISTERED=$(register_json "$(jq -n --arg url "$FIXTURE_DIR/bighook" --arg s "$BIG_SECRET" \
    '{url: $url, branch: "main", webhook_secret: $s}')")
expect "$REGISTERED" = "202 bighook" "registered with a webhook secret"
wait_indexed bighook || exit 1
for PAD in 3145728 26214400; do
    { printf '{"ref":"refs/heads/main","pad":"'; head -c "$PAD" /dev/zero | tr '\0' x; printf '"}'; } \
        > "$FIXTURE_DIR/push-$PAD.json"
done
BEFORE=$(curl -sf "$BASE_URL/api/repos/bighook" | jq -r '.last_indexed // ""')
sleep 1 # last_indexed has a 1 s granularity
CODE=$(deliver_push bighook "$BIG_SECRET" "$FIXTURE_DIR/push-3145728.json")
expect "$CODE" = 202 "a signed 3 MiB push answers 202"
if [ "$CODE" = 202 ] && wait_indexed bighook "$BEFORE"; then
    pass "the 3 MiB push synced the repository"
else
    fail "the 3 MiB push synced the repository"
fi
expect "$(deliver_push bighook "$BIG_SECRET" "$FIXTURE_DIR/push-26214400.json")" = 413 \
    "a push over 25 MiB answers 413"

# ── Test Y: a sync whose repository lock is held elsewhere (#43) ──
echo -e "\n${CYAN}Test Y: a sync meeting a held repository lock runs once the lock is released${NC}"
make_tree "$FIXTURE_DIR/heldlock" heldlock_fixture
REGISTERED=$(register_url "$FIXTURE_DIR/heldlock")
if ! command -v flock >/dev/null; then
    fail "flock(1) is installed (util-linux)"
elif [ "$REGISTERED" = "202 heldlock" ] && wait_indexed heldlock; then
    BEFORE=$(repo_field heldlock last_indexed)
    # Another holder of the lock, as another node finishing its job is.
    flock "$WORKSPACE_DIR/.locks/heldlock.lock" sleep 4 &
    HOLDER_PID=$!
    sleep 1
    expect "$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE_URL/api/repos/heldlock/sync")" = 202 \
        "a sync while another process holds the lock answers 202"
    sleep 1
    expect "$(repo_field heldlock status)" = queued "the repository waits, queued, while the lock is held"
    wait "$HOLDER_PID" || true
    if wait_indexed heldlock "$BEFORE"; then
        pass "the sync runs once the lock is released"
    else
        fail "the sync runs once the lock is released"
    fi
    expect "$(repo_field heldlock resync_pending)" = false "no sync is left pending"
    if sync_and_wait heldlock; then
        pass "a later sync is enqueued and runs"
    else
        fail "a later sync is enqueued and runs"
    fi
else
    fail "the repository for the held lock is indexed (got: $REGISTERED)"
fi

# ── Test W: a relative workspace inside a local source (#39, #42, #38) ──
echo -e "\n${CYAN}Test W: a server whose relative workspace lies inside a local source${NC}"
HOLDER="$FIXTURE_DIR/holder"
make_tree "$HOLDER" holder_fixture
mkdir -p "$HOLDER/ws"
ln -s /tmp/fastembed_cache_shared "$HOLDER/ws/fastembed_cache"
# A repository registered with a blank secret by an earlier version.
make_tree "$FIXTURE_DIR/blankhook" blankhook_fixture
jq -n --arg url "$FIXTURE_DIR/blankhook" --arg lp "$HOLDER/ws/blankhook" \
    --arg now "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
    '{repositories: [{id: "blankhook", url: $url, auth_type: "ssh", local_path: $lp, branch: "main",
      webhook_secret: "", status: "indexed", last_indexed: $now}]}' > "$HOLDER/ws/repos.json"
if start_side_server $((SERVER_PORT + 2)) "$HOLDER" ws "$SUITE_DIR/side-holder.log"; then
    REGISTERED=$(register_url "$HOLDER")
    expect "$REGISTERED" = "202 holder" "registering the source that holds the workspace answers 202"
    if [ "$REGISTERED" = "202 holder" ] && wait_indexed holder; then
        pass "the source that holds the workspace is indexed"
    else
        fail "the source that holds the workspace is indexed"
    fi
    expect "$(find "$HOLDER/ws/holder" -name a.py | wc -l | tr -d ' ')" = 1 "#39: the mirror holds a.py once"
    if [ -e "$HOLDER/ws/holder/ws" ]; then
        fail "#39: the mirror holds no copy of the workspace (got: $(find "$HOLDER/ws/holder" -type d | wc -l) directories)"
    else
        pass "#39: the mirror holds no copy of the workspace"
    fi
    expect "$(neo4j_entity_count holder holder_fixture)" = 1 "#39: one entity for the source's function"
    expect "$(curl -sf "$BASE_URL/api/repos/holder" | jq '.local_path | startswith("/") and endswith("/ws/holder")')" \
        = true "#42: the registry stores an absolute local_path"
    expect "$(stored_file_path holder holder_fixture)" = a.py "#42: the stored file path is repo-relative"
    expect "$(explored holder a.py holder_fixture)" -ge 1 "#42: explore of a.py lists the function"
    expect "$(curl -sf "$BASE_URL/api/repos/blankhook" | jq '.has_webhook_secret')" = false \
        "#38: a blank stored secret counts as none"
    printf '{"ref":"refs/heads/main"}' > "$FIXTURE_DIR/push-small.json"
    expect "$(deliver_push blankhook "" "$FIXTURE_DIR/push-small.json")" = 401 \
        "#38: a push signed with the blank secret answers 401"
    expect "$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE_URL/api/webhook/blankhook" \
        -H 'Content-Type: application/json' -H 'X-Gitlab-Event: Push Hook' -H 'X-Gitlab-Token;' \
        --data-binary @"$FIXTURE_DIR/push-small.json")" = 401 "#38: an empty GitLab token answers 401"
else
    fail "the server with a relative workspace inside a local source starts"
fi
stop_side_server

# ── Test X: a workspace reached through a symlink (#42) ──
echo -e "\n${CYAN}Test X: a server whose workspace is reached through a symlink stores repo-relative paths${NC}"
mkdir -p "$FIXTURE_DIR/ws-real"
ln -s /tmp/fastembed_cache_shared "$FIXTURE_DIR/ws-real/fastembed_cache"
ln -s "$FIXTURE_DIR/ws-real" "$FIXTURE_DIR/ws-link"
make_tree "$FIXTURE_DIR/linkws" linkws_fixture
if start_side_server $((SERVER_PORT + 3)) "$FIXTURE_DIR" "$FIXTURE_DIR/ws-link" "$SUITE_DIR/side-link.log"; then
    REGISTERED=$(register_url "$FIXTURE_DIR/linkws")
    if [ "$REGISTERED" = "202 linkws" ] && wait_indexed linkws; then
        pass "the repository is indexed"
    else
        fail "the repository is indexed (got: $REGISTERED)"
    fi
    expect "$(stored_file_path linkws linkws_fixture)" = a.py "the stored file path is repo-relative"
    expect "$(explored linkws a.py linkws_fixture)" -ge 1 "explore of a.py lists the function"
else
    fail "the server with a symlinked workspace starts"
fi
stop_side_server

# ── Test Z: a file nested 20,000 levels deep (knot 1.23.0, knot#109) ──
# On a fresh server: one that has run other jobs may parse it on a thread
# with a larger stack, and knot 1.22.0 then survives it.
echo -e "\n${CYAN}Test Z: a C file nested 20,000 levels deep is skipped and the rest of the repository indexed${NC}"
DEEP="$FIXTURE_DIR/deepnest-src"
mkdir -p "$DEEP" "$FIXTURE_DIR/ws-deep"
ln -s /tmp/fastembed_cache_shared "$FIXTURE_DIR/ws-deep/fastembed_cache"
printf 'int deep(void) { return %s1%s; }\n' "$(printf '%20000s' '' | tr ' ' '(')" \
    "$(printf '%20000s' '' | tr ' ' ')')" > "$DEEP/deep.c"
printf 'int shallow_probe(void) {\n    return 1;\n}\n' > "$DEEP/ok.c"
make_bare deepnest
if start_side_server $((SERVER_PORT + 4)) "$FIXTURE_DIR" "$FIXTURE_DIR/ws-deep" "$SUITE_DIR/side-deep.log"; then
    DEEP_ID=$(register_repo "$FIXTURE_DIR/deepnest.git")
    echo "  registered as '$DEEP_ID'"
    if wait_indexed "$DEEP_ID"; then
        pass "the repository is indexed"
    else
        fail "the repository is indexed"
    fi
    expect "$(neo4j_entity_count "$DEEP_ID" shallow_probe)" = 1 "ok.c is indexed"
    if grep -q 'deep.c: syntax nested deeper than' "$SERVER_LOG"; then
        pass "deep.c is skipped with a warning"
    else
        fail "deep.c is skipped with a warning"
    fi
    if kill -0 "$SIDE_PID" 2>/dev/null; then
        pass "the server is still up"
    else
        fail "the server is still up ($(grep -m1 -o 'overflowed its stack' "$SERVER_LOG" || echo 'exited'))"
    fi
else
    fail "the server for the deeply nested file starts"
fi
stop_side_server

# ── Test AA: a clean sync on the existing checkout (#44) ──
echo -e "\n${CYAN}Test AA: a clean sync rebuilds a repository's index from every file of its checkout${NC}"
REFUSED=$(curl -s -w '\n%{http_code}' -X POST "$BASE_URL/api/repos/heldlock/sync?clean=true")
case "$REFUSED" in
    *KNOT_SERVER_ALLOW_CLEAN_SYNC*$'\n'403) pass "a clean sync answers 403 naming the flag where it is not allowed" ;;
    *) fail "a clean sync answers 403 naming the flag where it is not allowed (got: $REFUSED)" ;;
esac
CLEAN_WS="$FIXTURE_DIR/ws-clean"
mkdir -p "$CLEAN_WS"
ln -s /tmp/fastembed_cache_shared "$CLEAN_WS/fastembed_cache"
CS="$FIXTURE_DIR/cleanrepo-src"
mkdir -p "$CS"
printf 'def clean_probe():\n    return 1\n' > "$CS/a.py"
printf 'def clean_unchanged():\n    return 2\n' > "$CS/b.py"
# Enough files for the rebuild to outlast the kill below.
for i in $(seq 1 300); do
    printf 'def clean_filler_%s():\n    """Filler %s."""\n    return %s\n' "$i" "$i" "$i" > "$CS/f$i.py"
done
make_bare cleanrepo
CB="$FIXTURE_DIR/cleanbranch-src"
mkdir -p "$CB"
printf 'def branch_probe():\n    return 1\n' > "$CB/a.py"
make_bare cleanbranch
git -C "$CB" push -q origin main:feature
CLEAN_SECRET=lifecycle-clean-secret
CLEAN_PORT=$((SERVER_PORT + 5))
printf '{"ref":"refs/heads/main"}' > "$FIXTURE_DIR/push-clean.json"
if start_side_server "$CLEAN_PORT" "$FIXTURE_DIR" "$CLEAN_WS" "$SUITE_DIR/side-clean.log" \
    KNOT_SERVER_ALLOW_CLEAN_SYNC=true; then
    REGISTERED=$(register_json "$(jq -n --arg url "file://$FIXTURE_DIR/cleanrepo.git" --arg s "$CLEAN_SECRET" \
        '{url: $url, branch: "main", webhook_secret: $s}')")
    if [ "$REGISTERED" = "202 cleanrepo" ] && wait_indexed cleanrepo; then
        pass "the repository is indexed"
    else
        fail "the repository is indexed (got: $REGISTERED)"
    fi
    # #51: the knot version of the last rebuild from scratch.
    KNOT_LIB_VERSION=$(knot_lib_version)
    expect "$KNOT_LIB_VERSION" != "" "/metrics names the knot version"
    expect "$(repo_field cleanrepo last_full_rebuild_knot_version)" = "$KNOT_LIB_VERSION" \
        "the clone after registration records knot $KNOT_LIB_VERSION as the last full rebuild"
    set_rebuild_version cleanrepo 0.0.0-seeded
    seed_stale cleanrepo
    if sync_and_wait cleanrepo; then
        expect_in_stores cleanrepo stale_ghost 1 "a plain sync leaves a stale entity"
        expect "$(repo_field cleanrepo last_full_rebuild_knot_version)" = 0.0.0-seeded \
            "a plain sync keeps the version of the last full rebuild"
    else
        fail "a plain sync completes"
    fi
    touch "$CLEAN_WS/cleanrepo/.git/clean-marker"
    BEFORE=$(repo_field cleanrepo last_indexed)
    sleep 1 # last_indexed has a 1 s granularity
    expect "$(clean_sync cleanrepo)" = 202 "a clean sync answers 202"
    if wait_indexed cleanrepo "$BEFORE"; then
        pass "the clean sync completes"
    else
        fail "the clean sync completes"
    fi
    expect_in_stores cleanrepo stale_ghost 0 "the clean sync removed the stale entity"
    expect_in_stores cleanrepo clean_unchanged 1 "an unchanged file is rebuilt"
    expect_in_stores cleanrepo clean_filler_300 1 "every file is rebuilt"
    expect "$(repo_field cleanrepo clean_pending)" = false "no clean sync is left pending"
    expect "$(repo_field cleanrepo last_full_rebuild_knot_version)" = "$KNOT_LIB_VERSION" \
        "the clean sync records knot $KNOT_LIB_VERSION as the last full rebuild"
    expect_kept "$CLEAN_WS/cleanrepo/.git/clean-marker"
    expect "$(grep -c "clean pass for 'cleanrepo': saved state deleted" "$SERVER_LOG")" = 1 "the job ran a clean pass"
    BEFORE=$(repo_field cleanrepo last_indexed)
    sleep 1
    CODE=$(deliver_push cleanrepo "$CLEAN_SECRET" "$FIXTURE_DIR/push-clean.json")
    if [ "$CODE" = 202 ] && wait_indexed cleanrepo "$BEFORE"; then
        pass "a push signed with the original secret syncs"
    else
        fail "a push signed with the original secret syncs (got: $CODE)"
    fi

    # Killed once the clean pass has deleted the index: the restart resumes it.
    # knot deletes it before parsing (#54).
    BEFORE=$(repo_field cleanrepo last_indexed)
    sleep 1
    expect "$(clean_sync cleanrepo)" = 202 "a second clean sync answers 202"
    REBUILDING=no
    for _ in $(seq 1 600); do
        if curl -sf "$BASE_URL/api/repos/cleanrepo/progress" |
            jq -e '.stage | IN("parsing", "ingesting", "resolving_references")' >/dev/null 2>&1; then
            REBUILDING=yes
            break
        fi
        sleep 0.1
    done
    expect "$REBUILDING" = yes "the clean pass deleted the index and is rebuilding it"
    kill -9 "$SIDE_PID" 2>/dev/null || true
    wait "$SIDE_PID" 2>/dev/null || true
    SIDE_PID=""
    expect "$(jq -r '.repositories[] | select(.id == "cleanrepo")
        | "\(.status) \(.clean_generation != null) \(.last_full_rebuild_knot_version)"' \
        "$CLEAN_WS/repos.json")" = "indexing true null" \
        "the server was killed during the rebuild, which had forgotten the last full rebuild"
    if start_side_server "$CLEAN_PORT" "$FIXTURE_DIR" "$CLEAN_WS" "$SUITE_DIR/side-clean-2.log" \
        KNOT_SERVER_ALLOW_CLEAN_SYNC=true && wait_indexed cleanrepo "$BEFORE"; then
        pass "the restarted server completes the rebuild"
    else
        fail "the restarted server completes the rebuild"
    fi
    expect "$(grep -c "clean pass for 'cleanrepo': saved state deleted" "$SERVER_LOG")" = 1 "the restart ran the clean pass again"
    expect "$(repo_field cleanrepo clean_pending)" = false "no clean sync is left pending after the restart"
    expect "$(repo_field cleanrepo last_full_rebuild_knot_version)" = "$KNOT_LIB_VERSION" \
        "the resumed rebuild records the last full rebuild"
    expect_in_stores cleanrepo clean_unchanged 1 "the resumed rebuild indexed every file"
    expect_kept "$CLEAN_WS/cleanrepo/.git/clean-marker"

    # A clean sync whose fetch fails keeps what it has, as a failed pull does.
    REGISTERED=$(register_json "$(jq -n --arg url "file://$FIXTURE_DIR/cleanbranch.git" '{url: $url, branch: "feature"}')")
    if [ "$REGISTERED" = "202 cleanbranch" ] && wait_indexed cleanbranch; then
        git -C "$FIXTURE_DIR/cleanbranch.git" branch -q -D feature
        expect "$(clean_sync cleanbranch)" = 202 "a clean sync of a deleted branch answers 202"
        if wait_status cleanbranch error; then
            pass "the clean sync of a deleted branch fails"
        else
            fail "the clean sync of a deleted branch fails"
        fi
        expect "$(repo_field cleanbranch last_error)" != null "the failure is reported"
        expect "$(repo_field cleanbranch clean_pending)" = true "the clean sync stays pending"
        expect "$(repo_field cleanbranch last_indexed)" != null "the repository is still indexed"
        expect "$(repo_field cleanbranch last_full_rebuild_knot_version)" = "$KNOT_LIB_VERSION" \
            "a clean sync failing before its wipe keeps the last full rebuild"
        expect_in_stores cleanbranch branch_probe 1 "the index is kept"
        expect_kept "$CLEAN_WS/cleanbranch/a.py" "$CLEAN_WS/cleanbranch/.git/HEAD"
        mv "$CLEAN_WS/cleanbranch/.git" "$CLEAN_WS/cleanbranch/.git-away"
        REFUSED=$(curl -s -w '\n%{http_code}' -X POST "$BASE_URL/api/repos/cleanbranch/sync?clean=true")
        case "$REFUSED" in
            *"has none"*$'\n'409) pass "a clean sync without a checkout answers 409" ;;
            *) fail "a clean sync without a checkout answers 409 (got: $REFUSED)" ;;
        esac
        mv "$CLEAN_WS/cleanbranch/.git-away" "$CLEAN_WS/cleanbranch/.git"
    else
        fail "the repository on a branch is indexed (got: $REGISTERED)"
    fi

    # ── Test AC: a clean sync of a library keeps its consumers' calls (knot 1.25.0, knot#125, #54) ──
    echo -e "\n${CYAN}Test AC: a clean sync of a library keeps the calls other repositories make into it${NC}"
    KL_SRC="$FIXTURE_DIR/keeplib-src"
    KA_SRC="$FIXTURE_DIR/keepapp-src"
    mkdir -p "$KL_SRC/src/main/java/com/acme/lib" "$KA_SRC/src/main/java/com/acme/app"
    printf '<project>\n  <modelVersion>4.0.0</modelVersion>\n  <groupId>com.acme</groupId>\n  <artifactId>keep-lib</artifactId>\n  <version>1.0.0</version>\n</project>\n' \
        > "$KL_SRC/pom.xml"
    printf '<project>\n  <modelVersion>4.0.0</modelVersion>\n  <groupId>com.acme</groupId>\n  <artifactId>keep-app</artifactId>\n  <version>1.0.0</version>\n  <dependencies>\n    <dependency>\n      <groupId>com.acme</groupId>\n      <artifactId>keep-lib</artifactId>\n      <version>1.0.0</version>\n    </dependency>\n  </dependencies>\n</project>\n' \
        > "$KA_SRC/pom.xml"
    printf 'package com.acme.lib;\n\npublic class Util {\n    public static int run() { return 1; }\n\n    public static int stop() { return 0; }\n}\n' \
        > "$KL_SRC/src/main/java/com/acme/lib/Util.java"
    printf 'package com.acme.app;\n\nimport com.acme.lib.Util;\n\npublic class App {\n    public int go() { return Util.run(); }\n\n    public int halt() { return Util.stop(); }\n}\n' \
        > "$KA_SRC/src/main/java/com/acme/app/App.java"
    make_bare keeplib
    make_bare keepapp
    KL_ID=$(register_repo "$FIXTURE_DIR/keeplib.git")
    wait_indexed "$KL_ID" || exit 1
    KA_ID=$(register_repo "$FIXTURE_DIR/keepapp.git")
    wait_indexed "$KA_ID" || exit 1
    echo "  registered '$KL_ID' and its consumer '$KA_ID'"
    # The consumer's CALLS into the library, as "caller>callee".
    keep_calls() {
        neo4j_query_value "MATCH (s:Entity {repo_name: '$KA_ID'})-[:CALLS]->(t:Entity {repo_name: '$KL_ID'})
            WITH s.name + '>' + t.name AS e ORDER BY e RETURN collect(e)"
    }
    run_callers() {
        curl -sf --max-time 60 "$BASE_URL/api/callers?entity=com.acme.lib.Util.run" |
            jq -r '[.calls[]? | "\(.name)@\(.repo_name)"] | join(",")'
    }
    expect "$(keep_calls)" = '["go>run","halt>stop"]' "the consumer calls the library"
    BEFORE=$(repo_field "$KL_ID" last_indexed)
    sleep 1
    expect "$(clean_sync "$KL_ID")" = 202 "a clean sync of the library answers 202"
    if wait_indexed "$KL_ID" "$BEFORE"; then
        pass "the clean sync of the library completes"
    else
        fail "the clean sync of the library completes"
    fi
    expect "$(keep_calls)" = '["go>run","halt>stop"]' "the consumer's calls survive the library's clean sync"
    expect "$(run_callers)" = "go@$KA_ID" "callers of Util.run still list the consumer"
    printf 'package com.acme.lib;\n\npublic class Util {\n    public static int run() { return 1; }\n}\n' \
        > "$KL_SRC/src/main/java/com/acme/lib/Util.java"
    push_change keeplib "drop Util.stop"
    BEFORE=$(repo_field "$KL_ID" last_indexed)
    sleep 1
    expect "$(clean_sync "$KL_ID")" = 202 "a clean sync of the library without stop() answers 202"
    if wait_indexed "$KL_ID" "$BEFORE"; then
        expect "$(keep_calls)" = '["go>run"]' "a call into a method the library no longer declares is dropped"
    else
        fail "the clean sync of the library without stop() completes"
    fi
else
    fail "the server that allows clean syncs starts"
fi
stop_side_server

# ── Test AB: members of a nested Java class (knot 1.24.1, knot#115, #50) ──
echo -e "\n${CYAN}Test AB: a nested class's method is qualified by, contained in and dispatched from its own class${NC}"
NC_PKG="$FIXTURE_DIR/nested-src/qa/nest"
mkdir -p "$NC_PKG"
printf 'package qa.nest;\n\npublic class OuterBase {\n    public int run() {\n        return 1;\n    }\n}\n' > "$NC_PKG/OuterBase.java"
printf 'package qa.nest;\n\npublic class WorkerBase {\n    public int run() {\n        return 2;\n    }\n}\n' > "$NC_PKG/WorkerBase.java"
printf 'package qa.nest;\n\npublic class Outer extends OuterBase {\n    public static class Worker extends WorkerBase {\n        public int execute() {\n            return super.run();\n        }\n    }\n}\n' \
    > "$NC_PKG/Outer.java"
# knot 1.25.0 (knot#126, knot#127, #54): an Outer.Zeta receiver and
# `extends Outer.Zeta` go through the imported Outer, never the homonym of
# another package; Python's Outer.Worker(1) calls Outer.Worker.__init__.
# knot 1.25.1 (knot#132, #56): models.Outer.Mid.Leaf(3) calls
# Outer.Mid.Leaf.__init__, never that of the homonym Other.Mid.Leaf.
# knot 1.26.0 (knot#138, #55): new Outer.Zeta().ping() binds as through a
# variable of that type.
mkdir -p "$FIXTURE_DIR/nested-src/qa/alpha" "$FIXTURE_DIR/nested-src/qa/zed" "$FIXTURE_DIR/nested-src/py" \
    "$FIXTURE_DIR/nested-src/py132"
printf 'package qa.alpha;\n\npublic class Outer {\n    public static class Zeta {\n        public int ping() {\n            return 2;\n        }\n\n        public int pong() {\n            return 3;\n        }\n    }\n}\n' \
    > "$FIXTURE_DIR/nested-src/qa/alpha/Outer.java"
printf 'package qa.zed;\n\npublic class Outer {\n    public static class Zeta {\n        public int ping() {\n            return 1;\n        }\n    }\n}\n' \
    > "$FIXTURE_DIR/nested-src/qa/zed/Outer.java"
printf 'package qa.nest;\n\nimport qa.zed.Outer;\n\npublic class ZetaUser extends Outer.Zeta {\n    private Outer.Zeta zeta = new Outer.Zeta();\n\n    public int use() {\n        return zeta.ping();\n    }\n\n    public int miss() {\n        return zeta.pong();\n    }\n}\n' \
    > "$NC_PKG/ZetaUser.java"
# Not a subclass of Zeta, whose hierarchy would bind ping() without a receiver.
printf 'package qa.nest;\n\nimport qa.zed.Outer;\n\npublic class ZetaFresh {\n    public int fresh() {\n        return new Outer.Zeta().ping();\n    }\n}\n' \
    > "$NC_PKG/ZetaFresh.java"
printf 'class Other:\n    class Mid:\n        class Leaf:\n            def __init__(self):\n                pass\n\n\nclass Outer:\n    class Mid:\n        class Leaf:\n            def __init__(self, k):\n                self.k = k\n' \
    > "$FIXTURE_DIR/nested-src/py132/models.py"
printf 'import models\n\n\ndef via_module():\n    return models.Outer.Mid.Leaf(3)\n' > "$FIXTURE_DIR/nested-src/py132/app.py"
printf 'class Outer:\n    class Worker:\n        def __init__(self, n):\n            self.n = n\n\n\nclass Worker:\n    def __init__(self, n):\n        self.n = n\n\n\ndef build():\n    return Outer.Worker(1)\n' \
    > "$FIXTURE_DIR/nested-src/py/shapes.py"
make_bare nested
NC_ID=$(register_repo "$FIXTURE_DIR/nested.git")
echo "  registered as '$NC_ID'"
wait_indexed "$NC_ID" || exit 1
# "<FQNs of execute>|<their CONTAINS parents>|<their CALLS targets>|<callers of WorkerBase.run>|<callers of OuterBase.run>"
nested_members() {
    local fqn contains calls worker outer
    fqn=$(neo4j_query_value "MATCH (e:Entity {repo_name: '$NC_ID', name: 'execute'}) RETURN collect(e.fqn)")
    contains=$(neo4j_query_value "MATCH (c:Entity {repo_name: '$NC_ID'})-[:CONTAINS]->(:Entity {repo_name: '$NC_ID', name: 'execute'})
        RETURN collect(c.fqn)")
    calls=$(neo4j_query_value "MATCH (:Entity {repo_name: '$NC_ID', name: 'execute'})-[:CALLS]->(t:Entity) RETURN collect(t.fqn)")
    worker=$(curl -sf --max-time 60 "$BASE_URL/api/callers?entity=qa.nest.WorkerBase.run&repo=$NC_ID" |
        jq -r '[.calls[]? | "\(.name)@\(.file_path)"] | join(",")')
    outer=$(curl -sf --max-time 60 "$BASE_URL/api/callers?entity=qa.nest.OuterBase.run&repo=$NC_ID" |
        jq -r '[.calls[]?.name] | join(",")')
    echo "$fqn|$contains|$calls|$worker|$outer"
}
NC_EXPECTED='["qa.nest.Outer.Worker.execute"]|["qa.nest.Outer.Worker"]|["qa.nest.WorkerBase.run"]|execute@qa/nest/Outer.java|'
# "<ZetaUser EXTENDS>|<use CALLS>|<miss CALLS>|<build CALLS>|<via_module CALLS>|<fresh CALLS>"
member_types() {
    local edges=() name
    edges+=("$(neo4j_query_value "MATCH (:Entity {repo_name: '$NC_ID', name: 'ZetaUser'})-[:EXTENDS]->(t:Entity) RETURN collect(t.fqn)")")
    for name in use miss build via_module fresh; do
        edges+=("$(neo4j_query_value "MATCH (:Entity {repo_name: '$NC_ID', name: '$name'})-[:CALLS]->(t:Entity) RETURN collect(t.fqn)")")
    done
    (IFS='|'; echo "${edges[*]}")
}
MT_EXPECTED='["qa.zed.Outer.Zeta"]|["qa.zed.Outer.Zeta.ping"]|[]|["Outer.Worker.__init__"]|["Outer.Mid.Leaf.__init__"]|["qa.zed.Outer.Zeta.ping"]'
expect "$(nested_members)" = "$NC_EXPECTED" "clone: execute is Outer.Worker's, and super.run() calls WorkerBase.run"
expect "$(member_types)" = "$MT_EXPECTED" "clone: Outer.Zeta is the imported one's, nested classes' calls reach their own __init__"
expect "$(explored "$NC_ID" qa/nest/Outer.java execute)" -eq 1 "explore lists the nested method in its file"
printf '\n// touched\n' >> "$NC_PKG/Outer.java"
printf '\n# touched\n' >> "$FIXTURE_DIR/nested-src/py132/app.py"
push_change nested "touch the nested class's file and a caller only"
if sync_and_wait "$NC_ID"; then
    pass "sync of the nested class's file and a caller completed"
else
    fail "sync of the nested class's file and a caller completed"
fi
expect "$(nested_members)" = "$NC_EXPECTED" "sync: the re-indexed nested method keeps its class and its call"
expect "$(member_types)" = "$MT_EXPECTED" "sync: the member-type and __init__ edges are kept"

# ── Test AD: a repository deleted while its sync runs (#52) ──
echo -e "\n${CYAN}Test AD: a repository deleted while its sync ingests leaves nothing behind${NC}"
DEL_WS="$FIXTURE_DIR/ws-delete"
mkdir -p "$DEL_WS"
ln -s /tmp/fastembed_cache_shared "$DEL_WS/fastembed_cache"
DEL_SRC="$FIXTURE_DIR/delsync"
mkdir -p "$DEL_SRC"
for i in $(seq 1 200); do
    printf 'def del_probe_%s():\n    return del_helper_%s()\n\n\ndef del_helper_%s():\n    return %s\n' "$i" "$i" "$i" "$i" > "$DEL_SRC/m$i.py"
done
(cd "$DEL_SRC" && git init -q -b main && git add -A && $GIT commit -qm init)
# Batches of one entity, so that the sync is still ingesting when the DELETE arrives.
if start_side_server $((SERVER_PORT + 6)) "$FIXTURE_DIR" "$DEL_WS" "$SUITE_DIR/side-delete.log" \
    KNOT_SERVER_BATCH_SIZE=1 KNOT_SERVER_INGEST_CONCURRENCY=1; then
    DEL_ID=$(register_repo "$DEL_SRC")
    if wait_indexed "$DEL_ID"; then
        pass "the repository is indexed"
    else
        fail "the repository is indexed"
    fi
    # A local source syncs its working tree, uncommitted edits included (#24).
    for i in $(seq 1 200); do
        printf '\n\ndef del_extra_%s():\n    return 0\n' "$i" >> "$DEL_SRC/m$i.py"
    done
    curl -s -o /dev/null -X POST "$BASE_URL/api/repos/$DEL_ID/sync"
    INGESTING=no
    for _ in $(seq 1 600); do
        if curl -sf "$BASE_URL/api/repos/$DEL_ID/progress" | jq -e '.stage == "ingesting"' >/dev/null 2>&1; then
            INGESTING=yes
            break
        fi
        sleep 0.1
    done
    expect "$INGESTING" = yes "the sync is ingesting"
    expect "$(curl -s -o /dev/null -w '%{http_code}' -X DELETE "$BASE_URL/api/repos/$DEL_ID")" = 200 \
        "the DELETE answers 200 while the sync runs"
    # Logged once the job's cleanup is done.
    for _ in $(seq 1 300); do
        grep -q "'$DEL_ID' was deleted while its job ran: removed what it wrote" "$SERVER_LOG" && break
        sleep 0.5
    done
    expect "$(grep -c "'$DEL_ID' was deleted while its job ran: removed what it wrote" "$SERVER_LOG")" = 1 \
        "the job, once it ended, removed what it wrote"
    expect "$(curl -s -o /dev/null -w '%{http_code}' "$BASE_URL/api/repos/$DEL_ID")" = 404 "the repository is gone"
    expect "$(neo4j_query_value "MATCH (e:Entity {repo_name: '$DEL_ID'}) RETURN count(e)")" = 0 "no entity is left in Neo4j"
    expect "$(neo4j_query_value "MATCH (r:Repository {name: '$DEL_ID'}) RETURN count(r)")" = 0 "no :Repository node is left"
    expect "$(curl -sS -f --max-time 30 -X POST -H 'Content-Type: application/json' \
        -d "$(jq -n --arg repo "$DEL_ID" '{exact: true, filter: {must: [{key: "repo_name", match: {value: $repo}}]}}')" \
        "$E2E_QDRANT_HTTP/collections/$QDRANT_COLLECTION/points/count" | jq -r '.result.count')" = 0 \
        "no point is left in Qdrant"
    if [ -e "$DEL_WS/$DEL_ID" ] || [ -e "$DEL_WS/.locks/$DEL_ID.lock" ]; then
        fail "the local dir and the lock file are removed"
    else
        pass "the local dir and the lock file are removed"
    fi
    expect_kept "$DEL_SRC/m1.py"
else
    fail "the server with batches of one entity starts"
fi
stop_side_server

# ── Test AE: change-based scheduling, and the first scheduler pass (#57) ──
echo -e "\n${CYAN}Test AE: only a changed source is synced, and the first scheduler pass runs at startup${NC}"
CC_WS="$FIXTURE_DIR/ws-change"
mkdir -p "$CC_WS" "$FIXTURE_DIR/cclocal" "$FIXTURE_DIR/ccgit-src"
ln -s /tmp/fastembed_cache_shared "$CC_WS/fastembed_cache"
printf 'def cc_local_one():\n    return 1\n' > "$FIXTURE_DIR/cclocal/one.py"
printf 'def cc_git_one():\n    return 1\n' > "$FIXTURE_DIR/ccgit-src/one.py"
make_bare ccgit
# changes_seen <id>: how many times the change check enqueued a sync of <id>.
changes_seen() {
    grep -c "the source of '$1' changed since its last sync" "$SERVER_LOG" || true
}
# entity_count <repo> <name>
entity_count() {
    neo4j_query_value "MATCH (e:Entity {repo_name: '$1', name: '$2'}) RETURN count(e)"
}
if start_side_server $((SERVER_PORT + 7)) "$FIXTURE_DIR" "$CC_WS" "$SUITE_DIR/side-change.log" \
    KNOT_SERVER_CHANGE_CHECK_INTERVAL_SECS=2; then
    expect "$(grep -c 'Change check started (every 2s)' "$SERVER_LOG")" = 1 "the change check runs"
    CC_LOCAL_ID=$(register_repo "$FIXTURE_DIR/cclocal")
    CC_GIT_ID=$(register_repo "$FIXTURE_DIR/ccgit.git")
    if wait_indexed "$CC_LOCAL_ID" && wait_indexed "$CC_GIT_ID"; then
        pass "a local source and a git remote are indexed"
    else
        fail "a local source and a git remote are indexed"
    fi
    CC_LOCAL_AT=$(repo_field "$CC_LOCAL_ID" last_indexed)
    CC_GIT_AT=$(repo_field "$CC_GIT_ID" last_indexed)
    sleep 8
    expect "$(repo_field "$CC_LOCAL_ID" last_indexed)|$(repo_field "$CC_GIT_ID" last_indexed)" = \
        "$CC_LOCAL_AT|$CC_GIT_AT" "four change checks later, neither unchanged source was synced"
    expect "$(changes_seen "$CC_LOCAL_ID")|$(changes_seen "$CC_GIT_ID")" = "0|0" "no change was seen"

    printf '\n\ndef cc_local_two():\n    return 2\n' >> "$FIXTURE_DIR/cclocal/one.py"
    if wait_indexed "$CC_LOCAL_ID" "$CC_LOCAL_AT"; then
        pass "an uncommitted edit of the local source is synced"
    else
        fail "an uncommitted edit of the local source is synced"
    fi
    expect "$(entity_count "$CC_LOCAL_ID" cc_local_two)" -eq 1 "the edit is indexed"
    printf 'def cc_git_two():\n    return 2\n' > "$FIXTURE_DIR/ccgit-src/two.py"
    push_change ccgit "add two.py"
    if wait_indexed "$CC_GIT_ID" "$CC_GIT_AT"; then
        pass "a push to the git remote is synced"
    else
        fail "a push to the git remote is synced"
    fi
    expect "$(entity_count "$CC_GIT_ID" cc_git_two)" -eq 1 "the pushed file is indexed"
    sleep 6
    expect "$(changes_seen "$CC_LOCAL_ID")|$(changes_seen "$CC_GIT_ID")" = "1|1" \
        "each change was synced once: the job recorded the source it indexed"
    CC_GIT_AT=$(repo_field "$CC_GIT_ID" last_indexed)
    stop_side_server

    # A poll interval of a day used to delay the first pass by a day.
    sleep 1
    if start_side_server $((SERVER_PORT + 7)) "$FIXTURE_DIR" "$CC_WS" "$SUITE_DIR/side-change-2.log" \
        KNOT_SERVER_POLL_INTERVAL_SECS=86400 KNOT_SERVER_MAX_INDEX_AGE_SECS=1; then
        if wait_indexed "$CC_GIT_ID" "$CC_GIT_AT"; then
            pass "the first scheduler pass runs at startup and syncs an overdue repository"
        else
            fail "the first scheduler pass runs at startup and syncs an overdue repository"
        fi
    else
        fail "the server restarts with a poll interval of a day"
    fi
else
    fail "the server checking sources for changes starts"
fi
stop_side_server

# ── Test AF: a push to a tag named like the tracked branch (#58) ──
echo -e "\n${CYAN}Test AF: a push to the tag or branch the checkout does not track is ignored${NC}"
mkdir -p "$FIXTURE_DIR/hookref-src"
printf 'def hookref_fixture():\n    return 1\n' > "$FIXTURE_DIR/hookref-src/a.py"
make_bare hookref
(cd "$FIXTURE_DIR/hookref-src" && git tag v1 && git push -q origin v1)
git clone -q --bare "$FIXTURE_DIR/hookref.git" "$FIXTURE_DIR/hooktag.git"
HOOKREF_SECRET=lifecycle-ref-secret
for PUSHED in heads/main tags/main heads/v1 tags/v1; do
    printf '{"ref":"refs/%s"}' "$PUSHED" > "$FIXTURE_DIR/push-${PUSHED/\//-}.json"
done
# hook_registered <bare repo> <branch>
hook_registered() {
    register_json "$(jq -n --arg url "file://$FIXTURE_DIR/$1.git" --arg b "$2" --arg s "$HOOKREF_SECRET" \
        '{url: $url, branch: $b, webhook_secret: $s}')"
}
expect "$(hook_registered hookref main)|$(hook_registered hooktag v1)" = "202 hookref|202 hooktag" \
    "a repository on the branch main and one on the tag v1 are registered with a webhook secret"
if wait_indexed hookref && wait_indexed hooktag; then
    expect "$(deliver_push hookref "$HOOKREF_SECRET" "$FIXTURE_DIR/push-tags-main.json")" = 200 \
        "a push to refs/tags/main on the branch main answers 200"
    expect "$(deliver_push hooktag "$HOOKREF_SECRET" "$FIXTURE_DIR/push-heads-v1.json")" = 200 \
        "a push to refs/heads/v1 on the tag v1 answers 200"
    expect "$(repo_field hookref status)|$(repo_field hooktag status)" = "indexed|indexed" \
        "neither ignored push enqueued a sync"
    for HOOKED in "hookref heads-main" "hooktag tags-v1"; do
        read -r HOOK_ID HOOK_PUSH <<<"$HOOKED"
        BEFORE=$(repo_field "$HOOK_ID" last_indexed)
        sleep 1 # last_indexed has a 1 s granularity
        CODE=$(deliver_push "$HOOK_ID" "$HOOKREF_SECRET" "$FIXTURE_DIR/push-$HOOK_PUSH.json")
        if [ "$CODE" = 202 ] && wait_indexed "$HOOK_ID" "$BEFORE"; then
            pass "a push to the tracked ref of '$HOOK_ID' syncs it"
        else
            fail "a push to the tracked ref of '$HOOK_ID' syncs it (got $CODE)"
        fi
    done
else
    fail "the webhook repositories are indexed"
fi

# ── Test AG: a working tree's .git registered on a branch (#59) ──
echo -e "\n${CYAN}Test AG: a working tree's .git registered on master indexes master only${NC}"
BS="$FIXTURE_DIR/branchsrc"
mkdir -p "$BS"
printf 'def bs_master_one():\n    return 1\n' > "$BS/one.py"
(cd "$BS" && git init -q -b master && git add -A && $GIT commit -qm c1 && git switch -q -c feature)
printf 'def bs_feature_committed():\n    return 2\n' > "$BS/feature.py"
(cd "$BS" && git add -A && $GIT commit -qm c2)
printf 'def bs_uncommitted():\n    return 3\n' > "$BS/wip.py"
BS_ID=$(register_repo "$BS/.git" master)
expect "$BS_ID" = branchsrc "the .git of branchsrc gets the id branchsrc"
if wait_indexed branchsrc; then
    expect "$(neo4j_entity_count branchsrc bs_master_one)|$(neo4j_entity_count branchsrc bs_feature_committed)|$(neo4j_entity_count branchsrc bs_uncommitted)" \
        = "1|0|0" "the clone holds master's commit, not the checked-out branch or its edits"
    (cd "$BS" && git stash -q -u && git switch -q master &&
        printf 'def bs_master_two():\n    return 4\n' > two.py && git add -A && $GIT commit -qm c3 &&
        git switch -q feature && git stash pop -q >/dev/null)
    if sync_and_wait branchsrc; then
        expect "$(neo4j_entity_count branchsrc bs_master_two)|$(neo4j_entity_count branchsrc bs_feature_committed)" \
            = "1|0" "a sync follows master's new commit, still without the feature branch"
    else
        fail "a sync of branchsrc completed"
    fi
else
    fail "a working tree's .git is cloned and indexed"
fi

# ── Test AH: a working tree re-registered as its own .git keeps the index (#60) ──
echo -e "\n${CYAN}Test AH: switching a working tree's registration to its .git, and back, keeps the index${NC}"
SW="$FIXTURE_DIR/switchsrc"
mkdir -p "$SW"
printf 'def sw_kept():\n    return 1\n' > "$SW/kept.py"
(cd "$SW" && git init -q -b master && git add -A && $GIT commit -qm c1 && git switch -q -c feature)
printf 'def sw_feature():\n    return 2\n' > "$SW/feature.py"
(cd "$SW" && git add -A && $GIT commit -qm c2)
printf 'def sw_wip():\n    return 3\n' > "$SW/wip.py"
# sw_names: how many entities sw_kept, sw_feature and sw_wip have.
sw_names() {
    echo "$(neo4j_entity_count switchsrc sw_kept)|$(neo4j_entity_count switchsrc sw_feature)|$(neo4j_entity_count switchsrc sw_wip)"
}
# sw_marked: how many entities still carry the mark set on sw_kept's.
sw_marked() {
    neo4j_query_value "MATCH (e:Entity {repo_name: 'switchsrc', e2e_kept: true}) RETURN count(e)"
}
# sw_register <path>: register <path> on master and wait for its clone.
sw_register() {
    local before
    before=$(repo_field switchsrc last_indexed)
    sleep 1 # last_indexed has a 1 s granularity
    [ "$(register_repo "$1" master)" = switchsrc ] && wait_indexed switchsrc "$before"
}
expect "$(register_repo "$SW" master)" = switchsrc "the working tree switchsrc is registered"
if wait_indexed switchsrc; then
    expect "$(sw_names)" = "1|1|1" "the mirror holds the feature branch and the uncommitted file"
    neo4j_query_value "MATCH (e:Entity {repo_name: 'switchsrc', name: 'sw_kept'}) SET e.e2e_kept = true
        RETURN count(e)" >/dev/null
    set_rebuild_version switchsrc 0.0.0-e2e "$WORKSPACE_DIR"
    if sw_register "$SW/.git"; then
        expect "$(sw_names)" = "1|0|0" "re-registered as its .git, it indexes master only"
        expect "$(sw_marked)" = 1 "the entities of an unchanged file are kept: the index was not rebuilt"
        expect "$(repo_field switchsrc last_full_rebuild_knot_version)" = 0.0.0-e2e \
            "last_full_rebuild_knot_version is kept"
        if grep -q "'switchsrc' was re-registered as its working tree or that tree's .git: replacing the checkout, keeping the index" "$SERVER_LOG"; then
            pass "the server logged that the clone keeps the index"
        else
            fail "the server logged that the clone keeps the index"
        fi
    else
        fail "switchsrc re-registered as its .git is indexed"
    fi
    if sw_register "$SW"; then
        expect "$(sw_names)|$(sw_marked)" = "1|1|1|1" \
            "re-registered back as the working tree, it mirrors the tree again and keeps the index"
    else
        fail "switchsrc re-registered back as the working tree is indexed"
    fi
    if sw_register "$SW"; then
        expect "$(sw_names)|$(sw_marked)|$(repo_field switchsrc last_full_rebuild_knot_version)" \
            = "1|1|1|0|$(knot_lib_version)" "the same working tree registered again rebuilds the index"
    else
        fail "switchsrc registered again is indexed"
    fi
else
    fail "the working tree switchsrc is indexed"
fi

# ── Test AI: a local mirror follows the source (#64, #65, #66) ──
echo -e "\n${CYAN}Test AI: a local mirror drops deleted .knot* entries, honours a nested .gitignore and follows type changes${NC}"
MI="$FIXTURE_DIR/mirrorsync"
MI_WS="$WORKSPACE_DIR/mirrorsync"
mkdir -p "$MI/.knotes" "$MI/legacy" "$MI/src" "$MI/shared" "$MI/services/api/generated" "$MI/services/api/config"
printf 'def mi_notes_fn():\n    return 1\n' > "$MI/.knotes/notes.py"
printf 'def mi_legacy_fn():\n    return 1\n' > "$MI/legacy/old_mod.py"
printf 'notes\n' > "$MI/helpers"
printf 'def mi_config_fn():\n    return 1\n' > "$MI/src/config_values.py"
printf 'def mi_shared_fn():\n    return 1\n' > "$MI/shared/real_config.py"
printf '/generated/\nconfig/local_settings.py\n' > "$MI/services/api/.gitignore"
printf 'def mi_generated_fn():\n    return 1\n' > "$MI/services/api/generated/client.py"
printf 'def mi_local_fn():\n    return 1\n' > "$MI/services/api/config/local_settings.py"
printf 'def mi_settings_fn():\n    return 1\n' > "$MI/services/api/config/settings.py"
# mi_counts: entities of mi_notes_fn, mi_legacy_fn, mi_config_fn and mi_helpers_fn.
mi_counts() {
    local name out=""
    for name in mi_notes_fn mi_legacy_fn mi_config_fn mi_helpers_fn; do
        out="$out$(neo4j_entity_count mirrorsync "$name")"
    done
    echo "$out"
}
if [ "$(register_repo "$MI")" = mirrorsync ] && wait_indexed mirrorsync; then
    expect "$(mi_counts)" = 1110 "the .knotes/ directory, legacy/ and src/config_values.py are indexed"
    if [ -e "$MI_WS/services/api/generated/client.py" ] || [ -e "$MI_WS/services/api/config/local_settings.py" ]; then
        fail "the files a nested .gitignore ignores through an anchored pattern are not mirrored"
    else
        pass "the files a nested .gitignore ignores through an anchored pattern are not mirrored"
    fi
    expect_kept "$MI_WS/services/api/config/settings.py"
    rm -r "$MI/.knotes"
    rm -r "$MI/legacy" && printf 'notes\n' > "$MI/legacy"
    rm "$MI/helpers" && mkdir "$MI/helpers" && printf 'def mi_helpers_fn():\n    return 1\n' > "$MI/helpers/util.py"
    rm "$MI/src/config_values.py" && ln -s ../shared/real_config.py "$MI/src/config_values.py"
    if sync_and_wait mirrorsync; then
        expect "$(mi_counts)" = 0001 \
            "after a sync, the deleted .knotes/, the replaced legacy/ and the symlinked config are gone, and helpers/util.py is indexed"
        if [ -f "$MI_WS/legacy" ] && [ -f "$MI_WS/helpers/util.py" ] && [ ! -e "$MI_WS/src/config_values.py" ] \
            && [ ! -e "$MI_WS/.knotes" ] && [ -d "$MI_WS/.knot" ]; then
            pass "the mirror follows the type changes and keeps only the indexer's .knot/"
        else
            fail "the mirror follows the type changes and keeps only the indexer's .knot/ ($(ls -A "$MI_WS" | tr '\n' ' '))"
        fi
    else
        fail "the sync of mirrorsync completes"
    fi
else
    fail "the local repository mirrorsync is indexed"
fi

# ── Test AL: callers of a Java annotation (knot 1.30.0, knot#161, #70) ──
echo -e "\n${CYAN}Test AL: callers of an annotation list the methods it is written on${NC}"
AN="$FIXTURE_DIR/annotcallers"
mkdir -p "$AN/src/main/java/qa/ann"
printf 'package qa.ann;\n\npublic @interface CacheEvict {\n    String value() default "";\n}\n' \
    > "$AN/src/main/java/qa/ann/CacheEvict.java"
printf 'package qa.ann;\n\npublic class Store {\n    @CacheEvict("users")\n    public void annotatedEvict() { }\n\n    public void plainControl() { }\n}\n' \
    > "$AN/src/main/java/qa/ann/Store.java"
if [ "$(register_repo "$AN")" = annotcallers ] && wait_indexed annotcallers; then
    AN_METHODS=$(curl -sf --max-time 60 "$BASE_URL/api/repos/annotcallers/callers?entity=%40CacheEvict" |
        jq -r '[.references[]? | select(.kind == "method") | .name] | sort | join(",")')
    expect "$AN_METHODS" = annotatedEvict "callers of @CacheEvict list the annotated method, not the control"
    expect "$(repo_field annotcallers last_full_rebuild_knot_version)" = "$(knot_lib_version)" "the knot in Cargo.lock built the index"
else
    fail "the repository with an annotation is indexed"
fi

# ── Test AM: transitive deps chain app -> mid -> lib (REST & /mcp parity, knot 1.32.0, knot#173, #71) ──
echo -e "\n${CYAN}Test AM: transitive deps chain app -> mid -> lib (REST depth/via & MCP tree parity, reverse, empty diagnostics)${NC}"
make_local_cargo() {
    local dir="$FIXTURE_DIR/$1"
    mkdir -p "$dir/src"
    printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n' "$1" > "$dir/Cargo.toml"
    if [ -n "${2:-}" ]; then
        printf '\n[dependencies]\n%s = "0.1.0"\n' "$2" >> "$dir/Cargo.toml"
    fi
    printf 'pub fn marker() -> u32 {\n    1\n}\n' > "$dir/src/lib.rs"
}
mcp_list_deps_text() {
    local repo="$1"
    local depth="$2"
    local rev="$3"
    local body
    body=$(jq -n --arg repo "$repo" --argjson depth "$depth" --argjson rev "$rev" \
        '{"jsonrpc":"2.0","id":71,"method":"tools/call","params":{"name":"list_repo_dependencies","arguments":{"repo_name":$repo,"max_depth":$depth,"reverse":$rev}}}')
    curl -s --max-time 60 -X POST "$BASE_URL/mcp" \
        -H 'Content-Type: application/json' -H 'Accept: application/json' \
        -d "$body" | jq -r '.result.content[0].text // empty' 2>/dev/null || true
}

make_local_cargo depschain-lib
make_local_cargo depschain-mid depschain-lib
make_local_cargo depschain-app depschain-mid

if [ "$(register_repo "$FIXTURE_DIR/depschain-lib")" = depschain-lib ] && wait_indexed depschain-lib \
    && [ "$(register_repo "$FIXTURE_DIR/depschain-mid")" = depschain-mid ] && wait_indexed depschain-mid \
    && [ "$(register_repo "$FIXTURE_DIR/depschain-app")" = depschain-app ] && wait_indexed depschain-app; then

    # Forward chain at max_depth=2: app -> mid -> lib
    AM_FWD_REST=$(curl -sf --max-time 60 "$BASE_URL/api/repos/depschain-app/deps?max_depth=2")
    AM_FWD_SUMMARY=$(jq -c '[.dependencies[] | {repo_name, depth, via}] | sort_by(.depth, .repo_name)' <<< "$AM_FWD_REST")
    expect "$AM_FWD_SUMMARY" = '[{"repo_name":"depschain-mid","depth":1,"via":null},{"repo_name":"depschain-lib","depth":2,"via":"depschain-mid"}]' \
        "REST forward deps lists mid (depth 1, via null) and lib (depth 2, via mid)"
    expect "$(jq -r '.diagnostics == null' <<< "$AM_FWD_REST")" = true \
        "REST forward non-empty deps has null diagnostics"

    AM_FWD_MCP=$(mcp_list_deps_text depschain-app 2 false)
    case "$AM_FWD_MCP" in
        *$'+-- depschain-mid\n    +-- depschain-lib'*)
            pass "MCP forward deps nests depschain-lib under depschain-mid"
            ;;
        *)
            fail "MCP forward deps nests depschain-lib under depschain-mid (got: $AM_FWD_MCP)"
            ;;
    esac

    # Reverse chain at max_depth=2: lib <- mid <- app
    AM_REV_REST=$(curl -sf --max-time 60 "$BASE_URL/api/repos/depschain-lib/deps?max_depth=2&reverse=true")
    AM_REV_SUMMARY=$(jq -c '[.dependencies[] | {repo_name, depth, via}] | sort_by(.depth, .repo_name)' <<< "$AM_REV_REST")
    expect "$AM_REV_SUMMARY" = '[{"repo_name":"depschain-mid","depth":1,"via":null},{"repo_name":"depschain-app","depth":2,"via":"depschain-mid"}]' \
        "REST reverse deps lists mid (depth 1, via null) and app (depth 2, via mid)"
    expect "$(jq -r '.diagnostics == null' <<< "$AM_REV_REST")" = true \
        "REST reverse non-empty deps has null diagnostics"

    AM_REV_MCP=$(mcp_list_deps_text depschain-lib 2 true)
    case "$AM_REV_MCP" in
        *$'+-- depschain-mid\n    +-- depschain-app'*)
            pass "MCP reverse deps nests depschain-app under depschain-mid"
            ;;
        *)
            fail "MCP reverse deps nests depschain-app under depschain-mid (got: $AM_REV_MCP)"
            ;;
    esac

    # Truly empty results still carry diagnostics on both REST and MCP
    AM_EMPTY_FWD=$(curl -sf --max-time 60 "$BASE_URL/api/repos/depschain-lib/deps?max_depth=2")
    expect "$(jq -r '[(.dependencies | length), .diagnostics.direction, .diagnostics.reason] | join("|")' <<< "$AM_EMPTY_FWD")" \
        = "0|forward|no_declared_dependencies" \
        "REST forward empty deps carries no_declared_dependencies diagnostics"
    AM_EMPTY_FWD_MCP=$(mcp_list_deps_text depschain-lib 2 false)
    if grep -qF "declares no build dependencies" <<< "$AM_EMPTY_FWD_MCP"; then
        pass "MCP forward empty deps explains no declared dependencies"
    else
        fail "MCP forward empty deps explains no declared dependencies (got: $AM_EMPTY_FWD_MCP)"
    fi

    AM_EMPTY_REV=$(curl -sf --max-time 60 "$BASE_URL/api/repos/depschain-app/deps?max_depth=2&reverse=true")
    expect "$(jq -r '[(.dependencies | length), .diagnostics.direction, .diagnostics.reason] | join("|")' <<< "$AM_EMPTY_REV")" \
        = "0|reverse|no_declaring_consumers" \
        "REST reverse empty deps carries no_declaring_consumers diagnostics"
    AM_EMPTY_REV_MCP=$(mcp_list_deps_text depschain-app 2 true)
    if grep -qF "no indexed repository declares it" <<< "$AM_EMPTY_REV_MCP"; then
        pass "MCP reverse empty deps explains no declaring consumers"
    else
        fail "MCP reverse empty deps explains no declaring consumers (got: $AM_EMPTY_REV_MCP)"
    fi
else
    fail "the depschain-lib/mid/app repositories are indexed"
fi

# ── Test AN: a deleted file restored by a later sync (knot 1.33.0, knot#182) ──
echo -e "\n${CYAN}Test AN: a file deleted by one sync and restored by a later one gets its callers back${NC}"
LE="$FIXTURE_DIR/lostedge"
mkdir -p "$LE/src/main/java/qa/le"
printf 'package qa.le;\n\npublic class Util {\n    public static int leRun() { return 1; }\n}\n' \
    > "$LE/src/main/java/qa/le/Util.java"
printf 'package qa.le;\n\npublic class App {\n    public int leGo() { return Util.leRun(); }\n}\n' \
    > "$LE/src/main/java/qa/le/App.java"
le_calls() {
    neo4j_query_value "MATCH (:Entity {repo_name: 'lostedge', name: 'leGo'})-[:CALLS]->(:Entity {repo_name: 'lostedge', name: 'leRun'}) RETURN count(*)"
}
if [ "$(register_repo "$LE")" = lostedge ] && wait_indexed lostedge; then
    expect "$(le_calls)" = 1 "leGo calls leRun"
    mv "$LE/src/main/java/qa/le/Util.java" "$FIXTURE_DIR/Util.java.kept"
    sync_and_wait lostedge || fail "the sync after the deletion completes"
    expect "$(neo4j_entity_count lostedge leRun)" = 0 "the deleted file's method is gone"
    mv "$FIXTURE_DIR/Util.java.kept" "$LE/src/main/java/qa/le/Util.java"
    sync_and_wait lostedge || fail "the sync after the restoration completes"
    expect "$(le_calls)" = 1 "leGo calls leRun again once the file is back"
else
    fail "the repository of the deleted file is indexed"
fi

# ── Test AO: remotes that never answer or ask for credentials (#73, #74, #76, #77) ──
echo -e "\n${CYAN}Test AO: a silent remote holds up neither the queue nor SIGTERM, and one asking for credentials is an error${NC}"
SR_WS="$FIXTURE_DIR/ws-silent"
SR_PORT=$((SERVER_PORT + 20))
mkdir -p "$SR_WS"
ln -s /tmp/fastembed_cache_shared "$SR_WS/fastembed_cache"
make_tree "$FIXTURE_DIR/behindsilent" behind_silent_fn
# Accepts connections on SR_PORT and never answers; answers 401 on SR_PORT + 1.
cat > "$SUITE_DIR/remotes.py" <<'PY'
import http.server, socket, sys, threading

port = int(sys.argv[1])


class Private(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(401)
        self.send_header("WWW-Authenticate", "Basic realm=e2e")
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, *args):
        pass


private = http.server.ThreadingHTTPServer(("127.0.0.1", port + 1), Private)
threading.Thread(target=private.serve_forever, daemon=True).start()
silent = socket.create_server(("127.0.0.1", port))
held = []
while True:
    held.append(silent.accept()[0])
PY
python3 "$SUITE_DIR/remotes.py" "$SR_PORT" &
REMOTES_PID=$!
register_url() {
    register_json "$(jq -n --arg url "$1" '{url: $url, branch: "main"}')"
}
if start_side_server $((SERVER_PORT + 10)) "$FIXTURE_DIR" "$SR_WS" "$SUITE_DIR/side-silent.log"; then
    register_url "http://127.0.0.1:$SR_PORT/silentone.git" >/dev/null
    if [ "$(register_repo "$FIXTURE_DIR/behindsilent")" = behindsilent ] && wait_indexed behindsilent; then
        pass "the repository queued behind a silent remote is indexed"
    else
        fail "the repository queued behind a silent remote is indexed"
    fi
    expect "$(repo_field silentone status)" = error "the registration of the silent remote ends in error"
    case "$(repo_field silentone last_error)" in
        *"gave no answer within 30s"* | *"unreachable"*) pass "its last_error says the remote did not answer" ;;
        *) fail "its last_error says the remote did not answer (got: $(repo_field silentone last_error))" ;;
    esac
    register_url "http://127.0.0.1:$((SR_PORT + 1))/private.git" >/dev/null
    wait_status private error || true
    case "$(repo_field private last_error)" in
        *"could not read Username"*) pass "a remote asking for credentials ends in an error saying so" ;;
        *) fail "a remote asking for credentials ends in an error saying so (got: $(repo_field private last_error))" ;;
    esac
    register_url "http://127.0.0.1:$SR_PORT/silenttwo.git" >/dev/null
    for _ in $(seq 1 40); do
        pgrep -f "127.0.0.1:$SR_PORT/silenttwo" >/dev/null && break
        sleep 0.25
    done
    if pgrep -f "127.0.0.1:$SR_PORT/silenttwo" >/dev/null; then
        pass "a git waits on the silent remote"
    else
        fail "a git waits on the silent remote"
    fi
    kill -TERM "$SIDE_PID"
    STOPPED=no
    for _ in $(seq 1 40); do
        if ! kill -0 "$SIDE_PID" 2>/dev/null; then
            STOPPED=yes
            break
        fi
        sleep 0.25
    done
    expect "$STOPPED" = yes "the server exits within 10 s of SIGTERM meanwhile"
    if pgrep -f "127.0.0.1:$SR_PORT/silenttwo" >/dev/null; then
        fail "no git is left behind"
        pkill -9 -f "127.0.0.1:$SR_PORT/silenttwo" || true
    else
        pass "no git is left behind"
    fi
else
    fail "the server for the silent remote starts"
fi
kill "$REMOTES_PID" 2>/dev/null || true
stop_side_server

# ── Test AJ: a local library's sync left queued at a restart (#69) ──
echo -e "\n${CYAN}Test AJ: a local library's sync left queued at a restart keeps the calls other repositories make into it${NC}"
RQ_WS="$FIXTURE_DIR/ws-restart"
mkdir -p "$RQ_WS"
ln -s /tmp/fastembed_cache_shared "$RQ_WS/fastembed_cache"
RQ_LIB="$FIXTURE_DIR/rqlib"
RQ_APP="$FIXTURE_DIR/rqapp"
mkdir -p "$RQ_LIB/src/main/java/com/rq/lib" "$RQ_APP/src/main/java/com/rq/app"
printf '<project><modelVersion>4.0.0</modelVersion><groupId>com.rq</groupId><artifactId>rq-lib</artifactId><version>1.0.0</version></project>\n' \
    > "$RQ_LIB/pom.xml"
printf '<project><modelVersion>4.0.0</modelVersion><groupId>com.rq</groupId><artifactId>rq-app</artifactId><version>1.0.0</version><dependencies><dependency><groupId>com.rq</groupId><artifactId>rq-lib</artifactId><version>1.0.0</version></dependency></dependencies></project>\n' \
    > "$RQ_APP/pom.xml"
printf 'package com.rq.lib;\n\npublic class Util {\n    public static int run() { return 1; }\n}\n' \
    > "$RQ_LIB/src/main/java/com/rq/lib/Util.java"
printf 'package com.rq.app;\n\nimport com.rq.lib.Util;\n\npublic class App {\n    public int go() { return Util.run(); }\n}\n' \
    > "$RQ_APP/src/main/java/com/rq/app/App.java"
# rq_calls: the app's CALLS into the library.
rq_calls() {
    neo4j_query_value "MATCH (:Entity {repo_name: 'rqapp', name: 'go'})-[:CALLS]->(:Entity {repo_name: 'rqlib', name: 'run'}) RETURN count(*)"
}
if start_side_server $((SERVER_PORT + 8)) "$FIXTURE_DIR" "$RQ_WS" "$SUITE_DIR/side-restart.log"; then
    if [ "$(register_repo "$RQ_LIB")" = rqlib ] && wait_indexed rqlib \
        && [ "$(register_repo "$RQ_APP")" = rqapp ] && wait_indexed rqapp; then
        expect "$(rq_calls)" = 1 "the app calls the library"
        BEFORE=$(repo_field rqlib last_indexed)
        sleep 1 # last_indexed has a 1 s granularity
        stop_side_server
        # The registry as a server stopped with the library's sync queued leaves it.
        flock "$RQ_WS/repos.json.lock" sh -c 'jq "(.repositories[] | select(.id == \"rqlib\")) |= (.status = \"queued\" | .pending_job = \"pull\")" \
            "$1/repos.json" > "$1/repos.json.e2e" && mv "$1/repos.json.e2e" "$1/repos.json"' sh "$RQ_WS"
        if start_side_server $((SERVER_PORT + 8)) "$FIXTURE_DIR" "$RQ_WS" "$SUITE_DIR/side-restart-2.log" \
            && wait_indexed rqlib "$BEFORE"; then
            if grep -q "Recovering stuck repo 'rqlib' (was queued): local mirror exists, enqueuing Pull" "$SERVER_LOG"; then
                pass "the queued sync of the local library is resumed as a Pull"
            else
                fail "the queued sync of the local library is resumed as a Pull"
            fi
            expect "$(rq_calls)" = 1 "the app's call into the library survives the resumed sync"
        else
            fail "the library's queued sync completes after the restart"
        fi
    else
        fail "the local library and its consumer are indexed"
    fi
else
    fail "the server for the restart starts"
fi
stop_side_server

# ── Test AK: a registration over an emptied registry (#67) ──
echo -e "\n${CYAN}Test AK: a registration over an emptied registry is refused and another repository's running job keeps its index${NC}"
ER_WS="$FIXTURE_DIR/ws-emptied"
mkdir -p "$ER_WS"
ln -s /tmp/fastembed_cache_shared "$ER_WS/fastembed_cache"
ER_BIG="$FIXTURE_DIR/erbig"
ER_NEW="$FIXTURE_DIR/ernew"
mkdir -p "$ER_BIG" "$ER_NEW"
for i in $(seq 1 200); do
    printf 'def er_probe_%s():\n    return er_helper_%s()\n\n\ndef er_helper_%s():\n    return %s\n' "$i" "$i" "$i" "$i" > "$ER_BIG/m$i.py"
done
printf 'def er_new_fn():\n    return 1\n' > "$ER_NEW/n.py"
# Batches of one entity, so that the job still runs when the registry is emptied.
if start_side_server $((SERVER_PORT + 9)) "$FIXTURE_DIR" "$ER_WS" "$SUITE_DIR/side-emptied.log" \
    KNOT_SERVER_BATCH_SIZE=1 KNOT_SERVER_INGEST_CONCURRENCY=1; then
    expect "$(register_repo "$ER_BIG")" = erbig "erbig is registered"
    INGESTING=no
    for _ in $(seq 1 600); do
        if curl -sf "$BASE_URL/api/repos/erbig/progress" | jq -e '.stage == "ingesting"' >/dev/null 2>&1; then
            INGESTING=yes
            break
        fi
        sleep 0.1
    done
    expect "$INGESTING" = yes "erbig's job is ingesting"
    cp "$ER_WS/repos.json" "$ER_WS/repos.json.e2e-backup"
    : > "$ER_WS/repos.json"
    expect "$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE_URL/api/repos" -H 'Content-Type: application/json' \
        -d "$(jq -n --arg url "file://$ER_NEW" '{url: $url}')")" = 500 "a registration over the emptied registry answers 500"
    expect "$(wc -c < "$ER_WS/repos.json" | tr -d ' ')" = 0 "the emptied registry is left as it is"
    # The job holds the repository lock until it ends.
    for _ in $(seq 1 300); do
        flock -n "$ER_WS/.locks/erbig.lock" true 2>/dev/null && break
        sleep 1
    done
    expect "$(grep -c "'erbig' was deleted while its job ran" "$SERVER_LOG" || true)" = 0 \
        "the running job does not take erbig for deleted"
    expect "$(neo4j_query_value "MATCH (e:Entity {repo_name: 'erbig'}) RETURN count(e)")" -gt 0 "erbig keeps its entities"
    if [ -d "$ER_WS/erbig" ]; then
        pass "erbig keeps its local dir"
    else
        fail "erbig keeps its local dir"
    fi
    mv "$ER_WS/repos.json.e2e-backup" "$ER_WS/repos.json"
    expect "$(curl -s -o /dev/null -w '%{http_code}' -X DELETE "$BASE_URL/api/repos/erbig")" = 200 \
        "with the registry restored, erbig can be deleted"
else
    fail "the server with batches of one entity starts"
fi
stop_side_server

# ── Test AP: a sync links what unchanged files already use (knot 1.33.1, knot#192, knot#193, #85) ──
echo -e "\n${CYAN}Test AP: a plain sync links the unchanged files that use what it declares${NC}"
# edges <repo> <relationship> <from> <to>: how many there are.
edges() {
    neo4j_query_value "MATCH (:Entity {repo_name: '$1', name: '$3'})-[:$2]->(:Entity {repo_name: '$1', name: '$4'}) RETURN count(*)"
}
# java_file <repo> <class> <body>: src/<class>.java of a fixture.
java_file() {
    mkdir -p "$FIXTURE_DIR/$1/src"
    printf 'package qa.%s;\n\npublic class %b\n' "$1" "$3" > "$FIXTURE_DIR/$1/src/$2.java"
}
# rest_callers <repo> <entity>: the names of its callers, by REST.
rest_callers() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/$1/callers?entity=$2" |
        jq -r '[.calls[]?.name] | unique | join(",")'
}
java_file latecallee App 'App {\n    public int lcGo() { return Util.lcRun("x"); }\n}'
java_file latesuper Child 'Child extends Base { }'
java_file resigned App 'App {\n    public int rsGo() { return Util.rsRun("x"); }\n}'
java_file resigned Util 'Util {\n    static int rsRun(Object x) { return 1; }\n}'
for LINKED in latecallee latesuper resigned; do
    register_repo "$FIXTURE_DIR/$LINKED" >/dev/null
    wait_indexed "$LINKED" || fail "$LINKED is indexed"
done
expect "$(edges latecallee CALLS lcGo lcRun)" = 0 "lcGo calls nothing while lcRun is not declared"
expect "$(edges latesuper EXTENDS Child Base)" = 0 "Child extends nothing while Base is not declared"
expect "$(edges resigned CALLS rsGo rsRun)" = 1 "rsGo calls rsRun(Object)"
java_file latecallee Util 'Util {\n    static int lcRun(Object x) { return 1; }\n}'
java_file latesuper Base 'Base { }'
java_file resigned Util 'Util {\n    static int rsRun(String x) { return 1; }\n}'
for LINKED in latecallee latesuper resigned; do
    sync_and_wait "$LINKED" || fail "the sync of $LINKED completes"
done
expect "$(edges latecallee CALLS lcGo lcRun)" = 1 "a sync declaring lcRun links the unchanged lcGo to it"
expect "$(rest_callers latecallee lcRun)" = lcGo "/callers lists lcGo"
expect "$(edges latesuper EXTENDS Child Base)" = 1 "a sync declaring Base links the unchanged Child to it"
expect "$(edges resigned CALLS rsGo rsRun)" = 1 "rsGo still calls rsRun once its parameter type has changed"
expect "$(neo4j_query_value "MATCH (:Entity {repo_name: 'resigned', name: 'rsGo'})-[:CALLS]->(e:Entity {name: 'rsRun'}) RETURN e.signature CONTAINS 'String'")" \
    = true "the call goes to rsRun(String)"
expect "$(rest_callers resigned rsRun)" = rsGo "/callers lists rsGo"
expect "$(qdrant_point_count latecallee lcRun)" = 1 "lcRun has a vector"
curl -sf -o /dev/null -X POST -H 'Content-Type: application/json' \
    -d '{"filter": {"must": [{"key": "repo_name", "match": {"value": "latecallee"}}]}}' \
    "$E2E_QDRANT_HTTP/collections/$QDRANT_COLLECTION/points/delete?wait=true"
expect "$(qdrant_point_count latecallee lcRun)" = 0 "the vectors of latecallee are deleted"
sync_and_wait latecallee || fail "the sync of latecallee without vectors completes"
expect "$(qdrant_point_count latecallee lcRun)" = 1 "a sync brings its vectors back (knot#199)"

# A static ("dumb") git remote of the bare repositories in a directory. While
# the file <hold> exists, a clone gets the refs and waits for the objects.
cat > "$SUITE_DIR/static_remote.py" <<'PY'
import functools, http.server, os, sys, time

port, directory, hold = int(sys.argv[1]), sys.argv[2], sys.argv[3]


class Remote(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        while "/objects/" in self.path and os.path.exists(hold):
            time.sleep(0.1)
        try:
            super().do_GET()
        except OSError:
            pass

    def log_message(self, *args):
        pass


handler = functools.partial(Remote, directory=directory)
http.server.ThreadingHTTPServer(("127.0.0.1", port), handler).serve_forever()
PY
SW_PORT=$((SERVER_PORT + 22))
SW_ROOT="$FIXTURE_DIR/static"
SW_HOLD="$SUITE_DIR/static.hold"
start_static_remote() {
    python3 "$SUITE_DIR/static_remote.py" "$SW_PORT" "$SW_ROOT" "$SW_HOLD" &
    STATIC_PID=$!
    local _
    for _ in $(seq 1 50); do
        curl -s -o /dev/null "http://127.0.0.1:$SW_PORT/" && return 0
        sleep 0.1
    done
    return 1
}
# bare_of <dir> <name> <function>: the bare repository <dir>/<name>.git
# holding <function> in a.py, on main and on the tag v1, ready to be served.
bare_of() {
    make_tree "$1/$2-src" "$3"
    git -C "$1/$2-src" tag v1
    git clone -q --bare "$1/$2-src" "$1/$2.git"
    git -C "$1/$2.git" update-server-info
}

# ── Test AQ: a sync after a re-registration that failed (#80, #84) ──
echo -e "\n${CYAN}Test AQ: a re-registration that fails keeps the index, and a later sync reads the new URL${NC}"
bare_of "$FIXTURE_DIR/one" moved old_url_fn
bare_of "$SW_ROOT" moved new_url_fn
MV_NEW="http://127.0.0.1:$SW_PORT/moved.git"
# moved_registration <url> <branch>: re-registers it and waits for the job.
moved_registration() {
    register_json "$(jq -n --arg url "$1" --arg branch "$2" '{url: $url, branch: $branch}')" >/dev/null
    wait_status moved error || true
}
# expect_moved_kept <what>: the old URL's index and checkout are still there.
expect_moved_kept() {
    expect "$(explored moved a.py old_url_fn)" = 1 "$1 keeps the index"
    expect_kept "$WORKSPACE_DIR/moved/.git/HEAD"
}
if [ "$(register_repo "$FIXTURE_DIR/one/moved.git")" = moved ] && wait_indexed moved; then
    moved_registration "file://$FIXTURE_DIR/one/moved.git" 'mai*'
    case "$(repo_field moved last_error)" in
        *"branch 'mai*' not found"*) pass "a branch that only matches as a pattern is not found" ;;
        *) fail "a branch that only matches as a pattern is not found (got: $(repo_field moved last_error))" ;;
    esac
    expect_moved_kept "the registration on 'mai*'"
    moved_registration "$MV_NEW" main
    expect_moved_kept "the registration to a URL that does not answer"
    curl -s -o /dev/null -X POST "$BASE_URL/api/repos/moved/sync"
    wait_idle
    expect "$(repo_field moved status)" = error "a sync while the new URL does not answer ends in error"
    case "$(repo_field moved last_error)" in
        *"$MV_NEW is unreachable"*) pass "its last_error names the new URL" ;;
        *) fail "its last_error names the new URL (got: $(repo_field moved last_error))" ;;
    esac
    expect_moved_kept "that sync"
    if start_static_remote && sync_and_wait moved; then
        expect "$(explored moved a.py new_url_fn)" = 1 "once it answers, a sync indexes the new URL's content"
        expect "$(explored moved a.py old_url_fn)" = 0 "and drops the old one's"
        expect "$(git -C "$WORKSPACE_DIR/moved" config --get remote.origin.url)" = "$MV_NEW" "the checkout is a clone of the new URL"
        expect "$(repo_field moved last_full_rebuild_knot_version)" = "$(knot_lib_version)" "which rebuilt the index"
    else
        fail "the sync completes once the new URL answers"
    fi
else
    fail "the repository of the old URL is indexed"
fi

# ── Test AR: a server killed during a first clone (#81, #82, #83) ──
echo -e "\n${CYAN}Test AR: a server killed during a first clone recovers it, and the re-registration queued behind it${NC}"
KC_WS="$FIXTURE_DIR/ws-killed"
mkdir -p "$KC_WS"
ln -s /tmp/fastembed_cache_shared "$KC_WS/fastembed_cache"
bare_of "$FIXTURE_DIR/one" requeued before_restart_fn
bare_of "$FIXTURE_DIR/two" requeued after_restart_fn
bare_of "$SW_ROOT" killed killed_clone_fn
if start_side_server $((SERVER_PORT + 11)) "$FIXTURE_DIR" "$KC_WS" "$SUITE_DIR/side-killed.log" \
    && [ "$(register_repo "$FIXTURE_DIR/one/requeued.git")" = requeued ] && wait_indexed requeued; then
    touch "$SW_HOLD"
    register_json "$(jq -n --arg url "http://127.0.0.1:$SW_PORT/killed.git" '{url: $url, branch: "v1"}')" >/dev/null
    for _ in $(seq 1 60); do
        [ -e "$KC_WS/killed/.git/HEAD" ] && break
        sleep 0.5
    done
    register_repo "$FIXTURE_DIR/two/requeued.git" >/dev/null
    expect "$(repo_field killed status)/$(repo_field requeued status)" = cloning/queued \
        "a clone waits for its objects, with a re-registration queued behind it"
    # As a container's kill does: the server and its git die at once.
    kill -9 "$SIDE_PID"
    pkill -9 -f "127.0.0.1:$SW_PORT/killed.git" || true
    stop_side_server
    rm -f "$SW_HOLD"
    if start_side_server $((SERVER_PORT + 11)) "$FIXTURE_DIR" "$KC_WS" "$SUITE_DIR/side-killed-2.log" \
        && wait_indexed killed && wait_status requeued indexed; then
        expect "$(explored killed a.py killed_clone_fn)" = 1 "the interrupted clone of a tag is indexed after the restart"
        expect "$(git -C "$KC_WS/killed" rev-parse HEAD)" = "$(git -C "$SW_ROOT/killed.git" rev-parse 'v1^{commit}')" \
            "its checkout is at the tag's commit"
        expect "$(explored requeued a.py after_restart_fn)" = 1 "the queued re-registration indexes the new URL's content"
        expect "$(explored requeued a.py before_restart_fn)" = 0 "and not the old one's"
        if grep -q "Recovering stuck repo 'requeued' (was queued): a Clone was requested" "$SERVER_LOG"; then
            pass "it is recovered as the Clone it was"
        else
            fail "it is recovered as the Clone it was"
        fi
        touch "$KC_WS/requeued/.git/index.lock"
        make_tree "$FIXTURE_DIR/two/requeued-src" locked_out_fn
        git -C "$FIXTURE_DIR/two/requeued-src" push -q "$FIXTURE_DIR/two/requeued.git" main
        if sync_and_wait requeued; then
            expect "$(explored requeued a.py locked_out_fn)" = 1 "a sync gets past the index.lock of a killed git"
        else
            fail "a sync gets past the index.lock of a killed git"
        fi
        if [ -e "$KC_WS/requeued/.git/index.lock" ]; then
            fail "the leftover index.lock is gone"
        else
            pass "the leftover index.lock is gone"
        fi
    else
        fail "both repositories are indexed after the restart"
    fi
else
    fail "the server to be killed starts and indexes a repository"
fi
kill "$STATIC_PID" 2>/dev/null || true
stop_side_server

# ── Test AS: vectors gone from Qdrant (#89) ──
echo -e "\n${CYAN}Test AS: a restart indexes again the repositories whose vectors are gone, and no other${NC}"
VC_WS="$FIXTURE_DIR/ws-vectors"
mkdir -p "$VC_WS" "$FIXTURE_DIR/vcempty"
ln -s /tmp/fastembed_cache_shared "$VC_WS/fastembed_cache"
make_tree "$FIXTURE_DIR/vclost" vc_lost_fn
make_tree "$FIXTURE_DIR/vckept" vc_kept_fn
printf 'nothing to index\n' > "$FIXTURE_DIR/vcempty/data.bin"
MAIN_COLLECTION=$QDRANT_COLLECTION
VC_COLLECTION="${MAIN_COLLECTION}_vectors"
# vc_server <collection> <log>: the server on that collection, with the age
# rule out of reach.
vc_server() {
    QDRANT_COLLECTION=$1
    start_side_server $((SERVER_PORT + 12)) "$FIXTURE_DIR" "$VC_WS" "$SUITE_DIR/$2.log" \
        KNOT_SERVER_MAX_INDEX_AGE_SECS=864000
}
# vc_indexed_at: when each repository was last indexed.
vc_indexed_at() {
    echo "$(repo_field vclost last_indexed)|$(repo_field vckept last_indexed)|$(repo_field vcempty last_indexed)"
}
# vc_recorded: the collection the registry names for each.
vc_recorded() {
    jq -r '[("vclost", "vckept", "vcempty") as $id | .repositories[] | select(.id == $id) |
        .vectors_seen_in.collection // "none"] | join("|")' "$VC_WS/repos.json"
}
# vc_logged <text>: how many lines of the server's log hold it.
vc_logged() {
    grep -cF "$1" "$SERVER_LOG" || true
}
if vc_server "$VC_COLLECTION" side-vectors; then
    for VC_ID in vclost vckept vcempty; do
        register_repo "$FIXTURE_DIR/$VC_ID" >/dev/null
        wait_indexed "$VC_ID" || fail "$VC_ID is indexed"
    done
    expect "$(vc_recorded)" = "$VC_COLLECTION|$VC_COLLECTION|none" "each job records where its vectors are, if it has any"
    VC_AT=$(vc_indexed_at)
    stop_side_server
    curl -sf -o /dev/null -X POST -H 'Content-Type: application/json' \
        -d '{"filter": {"must": [{"key": "repo_name", "match": {"value": "vclost"}}]}}' \
        "$E2E_QDRANT_HTTP/collections/$VC_COLLECTION/points/delete?wait=true"
    expect "$(qdrant_point_count vclost vc_lost_fn)|$(qdrant_point_count vckept vc_kept_fn)" = "0|1" \
        "the vectors of vclost are deleted"
    # As an entry of an earlier version, or one an older node rewrote.
    jq '(.repositories[] | select(.id == "vckept")) |= del(.vectors_seen_in)' "$VC_WS/repos.json" > "$SUITE_DIR/repos.json"
    cp "$SUITE_DIR/repos.json" "$VC_WS/repos.json"
    sleep 1 # last_indexed has a 1 s granularity

    if vc_server "$VC_COLLECTION" side-vectors-2 && wait_indexed vclost "${VC_AT%%|*}"; then
        expect "$(qdrant_point_count vclost vc_lost_fn)" = 1 "a restart brings the vectors of vclost back"
        expect "$(vc_logged "the vectors of 'vclost' are gone from the Qdrant collection '$VC_COLLECTION'")" = 1 \
            "the log names the repository and the collection"
        expect "$(vc_indexed_at | cut -d '|' -f 2-)" = "${VC_AT#*|}" "neither vckept nor vcempty is synced"
        expect "$(vc_logged "are gone from")|$(vc_logged "enqueuing Pull")" = "1|1" "nor do they wait for a sync"
        expect "$(vc_recorded)" = "$VC_COLLECTION|$VC_COLLECTION|none" "the vectors seen of vckept are recorded again"
    else
        fail "a restart syncs vclost"
    fi
    VC_AT=$(vc_indexed_at)
    stop_side_server

    if vc_server "${VC_COLLECTION}_other" side-vectors-3; then
        for _ in $(seq 1 60); do
            [ "$(vc_logged "but had some in '$VC_COLLECTION'")" = 2 ] && break
            sleep 0.5
        done
        expect "$(vc_logged "but had some in '$VC_COLLECTION'")" = 2 "on another collection, a warning names each repository with vectors elsewhere"
        sleep 3
        expect "$(vc_logged "enqueuing Pull")|$(vc_indexed_at)" = "0|$VC_AT" "and no sync is enqueued"
        expect "$(vc_recorded)" = "$VC_COLLECTION|$VC_COLLECTION|none" "the collection recorded stays"
    else
        fail "the server starts on another collection"
    fi
    stop_side_server

    # As a Qdrant whose volume was recreated: the server creates it empty.
    curl -sf -o /dev/null -X DELETE "$E2E_QDRANT_HTTP/collections/$VC_COLLECTION"
    if vc_server "$VC_COLLECTION" side-vectors-4 && wait_indexed vclost "${VC_AT%%|*}" \
        && wait_indexed vckept "$(cut -d '|' -f 2 <<<"$VC_AT")"; then
        expect "$(qdrant_point_count vclost vc_lost_fn)|$(qdrant_point_count vckept vc_kept_fn)" = "1|1" \
            "once the whole collection is gone, a restart brings the vectors of both back"
        expect "$(grep -F "enqueuing Pull" "$SERVER_LOG" | grep -oE "[0-9]+ more" | tr '\n' ' ')" = "1 more 0 more " \
            "the second waits for the first"
    else
        fail "a restart on an emptied Qdrant syncs both"
    fi
else
    fail "the server for the vector check starts"
fi
stop_side_server
QDRANT_COLLECTION=$MAIN_COLLECTION

# ── Test S: a Rust crate linking to itself twice (knot#87) ──
echo -e "\n${CYAN}Test S: a cloned Rust crate with two directory links to itself is indexed${NC}"
RS="$FIXTURE_DIR/rustloop-src"
mkdir -p "$RS/src"
printf '[package]\nname = "loopy"\nversion = "0.1.0"\nedition = "2021"\n' > "$RS/Cargo.toml"
printf 'pub fn probe() -> u32 {\n    1\n}\n' > "$RS/src/lib.rs"
ln -s . "$RS/linka"
ln -s . "$RS/linkb"
make_bare rustloop
RS_ID=$(register_repo "$FIXTURE_DIR/rustloop.git")
echo "  registered as '$RS_ID'"
if wait_indexed "$RS_ID"; then
    pass "the crate is indexed"
else
    fail "the crate is indexed"
fi
if [ -L "$WORKSPACE_DIR/$RS_ID/linka" ] && [ -L "$WORKSPACE_DIR/$RS_ID/linkb" ]; then
    pass "the checkout holds both links"
else
    fail "the checkout holds both links"
fi
expect "$(neo4j_query_value "MATCH (e:Entity {repo_name: '$RS_ID', fqn: 'loopy::probe'}) RETURN count(e)")" -eq 1 \
    "src/lib.rs indexed as loopy::probe"

# ── Test M: SIGTERM with an open log stream (#28); stops the server, keep last ──
echo -e "\n${CYAN}Test M: SIGTERM stops the server while a /api/logs/stream client is connected${NC}"
STREAM_HEADERS="$FIXTURE_DIR/stream-headers.txt"
curl -sN --max-time 120 -D "$STREAM_HEADERS" -o /dev/null "$BASE_URL/api/logs/stream" &
STREAM_PID=$!
for _ in $(seq 1 20); do
    grep -qi 'text/event-stream' "$STREAM_HEADERS" 2>/dev/null && break
    sleep 0.5
done
if grep -qi 'text/event-stream' "$STREAM_HEADERS" 2>/dev/null; then
    pass "log stream open"
else
    fail "log stream open"
fi
kill -TERM "$SERVER_PID"
STOPPED_AFTER=none
for i in $(seq 1 20); do
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
        STOPPED_AFTER=$((i / 2))
        break
    fi
    sleep 0.5
done
expect "$STOPPED_AFTER" != none "server exited within 10 s of SIGTERM (after ${STOPPED_AFTER} s)"
kill "$STREAM_PID" 2>/dev/null || true
wait "$STREAM_PID" 2>/dev/null || true
if [ "$STOPPED_AFTER" = none ]; then
    kill -9 "$SERVER_PID" 2>/dev/null || true
fi
SERVER_EXIT=0
wait "$SERVER_PID" 2>/dev/null || SERVER_EXIT=$?
SERVER_PID=""
expect "$SERVER_EXIT" = 0 "server exit code"
if grep -q 'knot-server shut down gracefully' "$SERVER_LOG"; then
    pass "server logged a graceful shutdown"
else
    fail "server logged a graceful shutdown"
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
echo "  - A path or file:// URL ending in '/' registers under the directory's id"
echo "  - /graph/repos with the default direction labels dependents and dependencies"
echo "  - The class overview lifts a method call onto the callee's own class"
echo "  - Gitignored and symlinked files feed no route, client call or entity"
echo "  - this.m() keeps its grandparent's method after a subclass-only sync"
echo "  - A .csproj follows a push editing only Directory.Packages.props"
echo "  - A URL ending in '/.' or '/..' is rejected and deletes nothing"
echo "  - A queue, batch, concurrency, Rayon pool or poll interval of 0, or over knot's maximum, stops the server at startup"
echo "  - A local source at or inside <workspace>/<id> is rejected and kept"
echo "  - A blank webhook secret is rejected, and one stored earlier counts as none"
echo "  - A signed 3 MiB push syncs; one over 25 MiB answers 413"
echo "  - A sync meeting a held repository lock runs once it is released"
echo "  - A source that holds the workspace is mirrored once, without it"
echo "  - A relative or symlinked workspace stores repo-relative file paths"
echo "  - A Rust crate linking to itself twice is indexed"
echo "  - A file nested 20,000 levels deep is skipped and the server stays up"
echo "  - A clean sync rebuilds the index on the checkout, and resumes after a restart"
echo "  - A clean sync of a library keeps its consumers' calls into it"
echo "  - Nested classes and member types bind through their own and imported classes"
echo "  - A repository deleted while its sync runs leaves nothing behind"
echo "  - A webhook push to the tag or branch the checkout does not track is ignored"
echo "  - A working tree's .git registered on a branch indexes that branch only"
echo "  - A working tree re-registered as its own .git, and back, keeps the index"
echo "  - A local mirror follows .knot* deletions, nested .gitignore files and type changes"
echo "  - Callers of a Java annotation list the methods it is written on"
echo "  - Transitive deps chain reports depth/via on REST, nests in MCP, and keeps empty diagnostics"
echo "  - A file restored by a later sync gets its unchanged callers back"
echo "  - A silent remote, or one asking for credentials, ends in error and stops neither the queue nor SIGTERM"
echo "  - A sync links the unchanged files using what it declares, and re-indexes lost vectors"
echo "  - A failed re-registration keeps the index, and a later sync reads the registered URL"
echo "  - A clone, a re-registration and a sync cut short by a kill are recovered"
echo "  - Vectors gone from Qdrant are indexed again after a restart, one repository at a time"
echo "  - A local library's sync left queued at a restart keeps its consumers' calls"
echo "  - A registration over an emptied registry is refused and deletes nothing"
echo "  - SIGTERM stops the server while a log stream client is connected"

if [ "$FAILED" -gt 0 ]; then
    echo -e "\n${RED}Some tests FAILED${NC}"
    exit 1
else
    echo -e "\n${GREEN}All index lifecycle tests PASSED${NC}"
    exit 0
fi
