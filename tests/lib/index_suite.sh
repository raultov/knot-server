#!/usr/bin/env bash
# What the index suites share (run_index_*_e2e.sh): a server on the databases
# of the run, side servers next to it, and the steps and checks of their tests.
# Each test has a letter, one series for all of them.
#
# A suite sources this file, calls index_suite_start <name>, runs its tests and
# ends with index_suite_summary <name>, which exits.

# shellcheck disable=SC2034 # some variables are read by the suites

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
CYAN='\033[0;36m'
NC='\033[0m'

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)" # tests/
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
# shellcheck source=SCRIPTDIR/knot_server_bin.sh
source "$SCRIPT_DIR/lib/knot_server_bin.sh"
# shellcheck source=SCRIPTDIR/e2e_db.sh
source "$SCRIPT_DIR/lib/e2e_db.sh"
# The workspace's parent belongs to the suite: Test Q checks that nothing
# deletes it.
SUITE_DIR="/tmp/knot-lifecycle-e2e-$$"
WORKSPACE_DIR="$SUITE_DIR/ws"
FIXTURE_DIR="/tmp/knot-lifecycle-e2e-fixtures-$$"
SERVER_PORT=$((KNOT_E2E_SERVER_PORT + 8))
SERVER_PID=""
SERVER_LOG="/tmp/knot-lifecycle-e2e-$$.log"
# The side server of a test (start_side_server).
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

# index_suite_start <name>: start the databases and the server.
index_suite_start() {
    echo -e "${GREEN}========================================${NC}"
    echo -e "${GREEN}knot-server $1 E2E${NC}"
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

    echo -e "${YELLOW}[3/3] Running the tests...${NC}"
}

# index_suite_summary <name>: the counts; exits with 1 if a test failed. What
# the suite validates is read from stdin.
index_suite_summary() {
    echo ""
    echo -e "${GREEN}========================================${NC}"
    echo -e "${GREEN}$1 E2E: Results${NC}"
    echo -e "${GREEN}========================================${NC}"
    echo -e "  Passed: ${GREEN}$PASSED${NC}"
    echo -e "  Failed: ${RED}$FAILED${NC}"
    echo ""
    echo "Validated:"
    cat
    if [ "$FAILED" -gt 0 ]; then
        echo -e "\n${RED}Some tests FAILED${NC}"
        exit 1
    fi
    echo -e "\n${GREEN}All $1 tests PASSED${NC}"
    exit 0
}
