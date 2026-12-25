#!/usr/bin/env bash
# E2E tests of the index: what is synced without a request, and the shutdown.
#
# Needs tests/lib/index_suite.sh. The other suites of the index are
# run_index_lifecycle_e2e.sh, run_index_updates_e2e.sh, run_index_recovery_e2e.sh.
#
# Scenario:
#  AE. On a seventh server checking sources for changes every 2 s: unchanged
#      sources are not synced, and an uncommitted edit of a local source and
#      a push to a git remote are synced once. Restarted with a poll interval
#      of a day and a maximum age of 1 s, its first scheduler pass runs at
#      startup (#57).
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

# shellcheck source=lib/index_suite.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib/index_suite.sh"

index_suite_start "Index Schedule"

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

index_suite_summary "Index Schedule" <<'VALIDATED'
  - Only a changed source is synced, and the first scheduler pass runs at startup
  - A Rust crate linking to itself twice is indexed
  - Vectors gone from Qdrant are indexed again after a restart, one repository at a time
  - SIGTERM stops the server while a log stream client is connected
VALIDATED
