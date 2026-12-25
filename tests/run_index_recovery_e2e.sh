#!/usr/bin/env bash
# E2E tests of the index: silent remotes, restarts, killed servers, failed
# re-registrations and syncs over unchanged files.
#
# Needs tests/lib/index_suite.sh. The other suites of the index are
# run_index_lifecycle_e2e.sh, run_index_updates_e2e.sh
# run_index_schedule_e2e.sh.
#
# Scenario:
#  AO. On a tenth server, a registration whose remote never answers ends in
#      error within a minute and the repository queued behind it is indexed
#      (#73); one whose remote asks for credentials ends in error naming the
#      cause (#76); and SIGTERM stops the server within 10 s while a git
#      waits on the silent remote, leaving no git behind (#74, #77).
#  AJ. On an eighth server, a local library's sync left queued when the
#      server stopped is resumed as a Pull: the consumer's CALLS into it are
#      kept (#69).
#  AK. On a ninth server ingesting one entity per batch, a registration over
#      an emptied repos.json answers 500 and leaves it as it is; the running
#      job of another repository keeps its entities and local dir (#67).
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

set -e
set -u

# shellcheck source=lib/index_suite.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib/index_suite.sh"

index_suite_start "Index Recovery"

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

index_suite_summary "Index Recovery" <<'VALIDATED'
  - A silent remote, or one asking for credentials, ends in error and stops neither the queue nor SIGTERM
  - A sync links the unchanged files using what it declares, and re-indexes lost vectors
  - A failed re-registration keeps the index, and a later sync reads the registered URL
  - A clone, a re-registration and a sync cut short by a kill are recovered
  - A local library's sync left queued at a restart keeps its consumers' calls
  - A registration over an emptied registry is refused and deletes nothing
VALIDATED
