#!/usr/bin/env bash
# E2E tests of the index: clean syncs, deletions, webhook refs, working trees and
# mirrors, and the edges that must follow a sync.
#
# Needs tests/lib/index_suite.sh. The other suites of the index are
# run_index_lifecycle_e2e.sh, run_index_recovery_e2e.sh
# run_index_schedule_e2e.sh.
#
# Scenario:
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
#  AF. A signed push to refs/tags/main on a repository cloned on the branch
#      main, and to refs/heads/v1 on one cloned on the tag v1, answer 200 and
#      enqueue nothing; a push to each one's tracked ref syncs it (#58).
#  AG. A working tree's .git, registered on master while the tree is on a
#      feature branch with an uncommitted file, gets the tree's id and indexes
#      master's commits only; a sync follows a new commit on master (#59).
#  AH. A working tree re-registered as its own .git, and back, keeps the
#      index and its rebuild version (#60).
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
#  AN. A file deleted by one sync and restored by a later one gets back the
#      CALLS of the unchanged file that uses it (knot 1.33.0, knot#182).

set -e
set -u

# shellcheck source=lib/index_suite.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib/index_suite.sh"

index_suite_start "Index Updates"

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

index_suite_summary "Index Updates" <<'VALIDATED'
  - A clean sync rebuilds the index on the checkout, and resumes after a restart
  - A clean sync of a library keeps its consumers' calls into it
  - Nested classes and member types bind through their own and imported classes
  - A repository deleted while its sync runs leaves nothing behind
  - A webhook push to the tag or branch the checkout does not track is ignored
  - A working tree's .git registered on a branch indexes that branch only
  - A working tree re-registered as its own .git, and back, keeps the index
  - A local mirror follows .knot* deletions, nested .gitignore files and type changes
  - Callers of a Java annotation list the methods it is written on
  - Transitive deps chain reports depth/via on REST, nests in MCP, and keeps empty diagnostics
  - A file restored by a later sync gets its unchanged callers back
VALIDATED
