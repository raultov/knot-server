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
#      clean pass deleted the index resumes the rebuild on restart, and the
#      graph still knows the repository meanwhile (#102). A clean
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
#  BN. On a server whose Neo4j takes its time to delete, a repository
#      registered again while its DELETE runs waits queued for it to end, and
#      is then indexed (#130).
#  AF. A signed push to refs/tags/main on a repository cloned on the branch
#      main, and to refs/heads/v1 on one cloned on the tag v1, answer 200 and
#      enqueue nothing; a push to each one's tracked ref syncs it (#58).
#  BC. Once the remote of the repository on the tag v1 has replaced it with a
#      branch v1, a sync indexes the branch, and pushes to it sync it (#110).
#  AG. A working tree's .git, registered on master while the tree is on a
#      feature branch with an uncommitted file, gets the tree's id and indexes
#      master's commits only; a sync follows a new commit on master (#59).
#  AH. A working tree re-registered as its own .git, and back, keeps the
#      index and its rebuild version (#60).
#  AI. A local source's mirror drops a deleted .knotes/ directory, leaves out
#      what a nested .gitignore ignores through an anchored pattern, and
#      follows a directory replaced by a file, a file replaced by a directory
#      and a file replaced by a symlink; the index follows it (#64-#66). A
#      file that the root .gitignore ignores stays out of it, also in a
#      directory that a nested one un-ignores (#131).
#  BS. While another process indexes the mirror of a local source, as a
#      knot-indexer would, a sync of it waits, which the log says, a second
#      repository stays queued and the server answers. Once it ends, both are
#      indexed (knot 1.40.0, knot#290, #132).
#  AL. Callers of a Java annotation (@CacheEvict) list the method it is
#      written on, not an unannotated one, and the index is built by knot
#      1.34.0 (knot#161, #70, #71).
#  AM. Transitive Cargo chain app -> mid -> lib at max_depth=2: REST /deps
#      returns flat rows carrying depth and via, MCP list_repo_dependencies
#      nests transitive deps under their parent, reverse traversal matches on
#      both surfaces, and truly empty results still carry diagnostics
#      (knot#173, #71).
#  BD. A consumer is linked, over REST and /mcp, to a Maven project that takes
#      its groupId from its parent, and to the crate and the npm package it
#      renames, not to the repositories called like the alias, nor to a Gradle
#      dependency in a comment. A function of that npm package has its caller,
#      `workspace = true` has the version of the workspace, and a commented
#      stage of a Jenkinsfile is no entity (knot 1.39.1, #120).
#  BH. A consumer is linked, over REST and /mcp, to the Maven project it names
#      with ${project.groupId}, to a crate of [target.'cfg(unix)'.dependencies],
#      to an optional npm dependency, and to a Gradle project with a task that
#      has a group of its own. A Maven plugin without a groupId is one of
#      org.apache.maven.plugins (knot 1.39.2, #125).
#  BT. A consumer is linked, over REST and /mcp, through its version catalog to
#      a Gradle build in Kotlin whose group is in gradle.properties, with its
#      call, and to a module of a Maven library. A plain sync after an edit of
#      gradle.properties alone moves the link to the consumer of the new group
#      (knot 1.41.0 and 1.41.1, knot#296, knot#309, knot#310, #135).
#  BU. A dependency that only a test fixture declares is in no /deps and in no
#      /graph/repos, also through another repository, and /deps does not advise
#      to index again. /mcp names it in a line of its own, the call of the
#      fixture has its edge, and a repository of examples alone keeps their
#      dependencies (knot 1.41.1, knot#311, #135).
#  AN. A file deleted by one sync and restored by a later one gets back the
#      CALLS of the unchanged file that uses it (knot 1.33.0, knot#182).
#  AV. A TypeScript function exported as default and imported under another
#      name gets its caller, and items.push(x) on an array is not a call to
#      the repository's own push (knot 1.36.0, #99).
#  AW. On a server that allows clean syncs, app -> mid -> lib were built by an
#      older knot, and the signatures of the methods called between them have
#      changed: one request rebuilds the library, then each consumer, and the
#      callers of the changed methods are listed (#100). A library the graph
#      no longer knows goes before the others (#102).
#  AX. A C# type is not the TypeScript class of its name, a method an imported
#      object lacks is not its sibling's, and an object in a class field has
#      its callers in the file of the class (knot 1.38.0, #103).
#  AZ. The caller of a method that a JavaScript constructor function inherits
#      from a parent of another file is a caller of the parent's, not of a
#      homonym in its own file (knot 1.39.0, knot#253, #112).
#  BA. Two methods of a file with the same name keep their callers when a sync
#      finds that they have changed places (knot 1.39.0, #112).
#  BQ. When two modules declare a class of the same package and name, a call
#      goes to that of its own module, also once a sync indexes one caller
#      alone (knot 1.40.0, knot#289, #132).
#  BR. A C# using inside a namespace is read from there, and the method of a
#      subclass of a partial class still overrides that of the superclass,
#      which another part than the first names, once a sync indexes the
#      subclass alone (knot 1.40.0, #132).
#  BV. A Rust call on a value whose type comes to implement another trait goes
#      to that one's method after a plain sync, and a call of main.rs to its
#      own function is not one to that of lib.rs (knot 1.41.0 and 1.41.1,
#      knot#297, knot#308, #135).
#  BW. A C# constant named in a pattern has its reference, a repository with an
#      alias of a type that nothing declares is indexed, and a using static
#      inside a namespace is read from there (knot 1.41.0 and 1.41.1,
#      knot#298, knot#307, #135).
#  BE. In Python, a decorator read from an object is not a call to a function
#      of that name, calls on the `as` name of a `with` and on what a method
#      annotated Self returns have their caller, a function keeps its imports
#      to itself, and an attribute of a function is not a method of a class
#      (knot 1.39.1, #120).
#  BF. On the server of AW, a run that rebuilds a consumer before a library it
#      is newly linked to names both, and the consumer's missing call is back
#      after a clean sync of it (#121). The run of AW names none.
#  BX. On the server of AW, a dry run gives a library before the repository
#      whose fixture alone depends on it, which /deps leaves out (#135).
#  AY. On the server of AW, a dry run gives the file extensions of each
#      repository, a file without declarations included, and starts nothing
#      (#104).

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
    expect "$(neo4j_query_value "MATCH (r:Repository {name: 'cleanrepo'}) RETURN count(r)")" = 1 \
        "the graph still knows the repository whose rebuild was cut short"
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
# variable of that type. Since knot 1.36.0, `new` calls the class it creates
# when it declares no constructor: the imported one here too.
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
        edges+=("$(neo4j_query_value "MATCH (:Entity {repo_name: '$NC_ID', name: '$name'})-[:CALLS]->(t:Entity)
            WITH t.fqn AS fqn ORDER BY fqn RETURN collect(fqn)")")
    done
    (IFS='|'; echo "${edges[*]}")
}
MT_EXPECTED='["qa.zed.Outer.Zeta"]|["qa.zed.Outer.Zeta.ping"]|[]|["Outer.Worker.__init__"]|["Outer.Mid.Leaf.__init__"]|["qa.zed.Outer.Zeta","qa.zed.Outer.Zeta.ping"]'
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

# ── Test BN: a repository registered again while its DELETE runs (#130) ──
echo -e "\n${CYAN}Test BN: a repository registered again while its DELETE runs is indexed after it${NC}"
RE_WS="$FIXTURE_DIR/ws-again"
RE_PORT=$((SERVER_PORT + 21))
RE_GATE="$SUITE_DIR/gate"
mkdir -p "$RE_WS"
ln -s /tmp/fastembed_cache_shared "$RE_WS/fastembed_cache"
make_tree "$FIXTURE_DIR/again" again_fixture
# Passes what RE_PORT receives on to Neo4j. The first query that deletes while
# the gate exists waits until it is gone, and <gate>.held tells that it does.
cat > "$SUITE_DIR/slow_neo4j.py" <<'PY'
import os, socket, sys, threading, time

port, neo4j, gate = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
holding = threading.Lock()


def pump(source, target, to_neo4j):
    try:
        while data := source.recv(65536):
            if to_neo4j and b"DELETE" in data and os.path.exists(gate) and holding.acquire(blocking=False):
                open(gate + ".held", "w").close()
                while os.path.exists(gate):
                    time.sleep(0.05)
            target.sendall(data)
        target.shutdown(socket.SHUT_WR)
    except OSError:
        pass


listener = socket.create_server(("127.0.0.1", port))
while True:
    client = listener.accept()[0]
    server = socket.create_connection(("localhost", neo4j))
    threading.Thread(target=pump, args=(client, server, True), daemon=True).start()
    threading.Thread(target=pump, args=(server, client, False), daemon=True).start()
PY
python3 "$SUITE_DIR/slow_neo4j.py" "$RE_PORT" "$KNOT_E2E_NEO4J_BOLT_PORT" "$RE_GATE" &
PROXY_PID=$!
if NEO4J_URI="bolt://127.0.0.1:$RE_PORT" start_side_server $((SERVER_PORT + 16)) "$FIXTURE_DIR" "$RE_WS" \
    "$SUITE_DIR/side-again.log" && [ "$(register_repo "$FIXTURE_DIR/again")" = again ] && wait_indexed again; then
    touch "$RE_GATE"
    curl -s -o /dev/null -w '%{http_code}' -X DELETE "$BASE_URL/api/repos/again" > "$SUITE_DIR/delete-code" &
    DELETE_PID=$!
    for _ in $(seq 1 100); do
        [ -e "$RE_GATE.held" ] && break
        sleep 0.1
    done
    expect "$(register_repo "$FIXTURE_DIR/again")" = again "the repository is registered again while its DELETE runs"
    sleep 3 # enough to index one file
    expect "$(repo_field again status)" = queued "its job waits for the DELETE to end"
    rm "$RE_GATE"
    wait "$DELETE_PID" || true
    expect "$(cat "$SUITE_DIR/delete-code")" = 200 "the DELETE answers 200"
    if wait_indexed again; then
        pass "the new registration is indexed"
    else
        fail "the new registration is indexed"
    fi
    expect_in_stores again again_fixture 1 "with its function"
    expect_kept "$RE_WS/again/a.py"
else
    fail "the repository behind the slow Neo4j is indexed"
fi
stop_side_server
kill "$PROXY_PID" 2>/dev/null || true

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

# ── Test BC: a tag replaced with a branch of its name (#110) ──
echo -e "\n${CYAN}Test BC: a sync follows the registered name once the remote has made a branch of the tag${NC}"
printf 'def hooktag_on_branch():\n    return 2\n' > "$FIXTURE_DIR/hookref-src/b.py"
(cd "$FIXTURE_DIR/hookref-src" && git add -A && $GIT commit -qm "on the branch" &&
    git push -q "$FIXTURE_DIR/hooktag.git" :refs/tags/v1 HEAD:refs/heads/v1)
if sync_and_wait hooktag; then
    expect "$(neo4j_entity_count hooktag hooktag_on_branch)" = 1 "the commit of the branch is indexed"
    expect "$(deliver_push hooktag "$HOOKREF_SECRET" "$FIXTURE_DIR/push-tags-v1.json")" = 200 \
        "a push to the tag is now ignored"
    expect "$(deliver_push hooktag "$HOOKREF_SECRET" "$FIXTURE_DIR/push-heads-v1.json")" = 202 \
        "and one to the branch syncs the repository"
else
    fail "the sync completes once the tag is a branch"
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

# ── Test AI: a local mirror follows the source (#64, #65, #66, #131) ──
echo -e "\n${CYAN}Test AI: a local mirror drops deleted .knot* entries, honours a nested .gitignore and follows type changes${NC}"
MI="$FIXTURE_DIR/mirrorsync"
MI_WS="$WORKSPACE_DIR/mirrorsync"
mkdir -p "$MI/.knotes" "$MI/legacy" "$MI/src" "$MI/shared" "$MI/services/api/generated" "$MI/services/api/config" "$MI/tools/local"
printf 'def mi_notes_fn():\n    return 1\n' > "$MI/.knotes/notes.py"
printf 'def mi_legacy_fn():\n    return 1\n' > "$MI/legacy/old_mod.py"
printf 'notes\n' > "$MI/helpers"
printf 'def mi_config_fn():\n    return 1\n' > "$MI/src/config_values.py"
printf 'def mi_shared_fn():\n    return 1\n' > "$MI/shared/real_config.py"
printf '/generated/\nconfig/local_settings.py\n' > "$MI/services/api/.gitignore"
printf 'def mi_generated_fn():\n    return 1\n' > "$MI/services/api/generated/client.py"
printf 'def mi_local_fn():\n    return 1\n' > "$MI/services/api/config/local_settings.py"
printf 'def mi_settings_fn():\n    return 1\n' > "$MI/services/api/config/settings.py"
printf 'local/\nsecrets_*.py\n' > "$MI/.gitignore"
printf '!local/\n' > "$MI/tools/.gitignore"
printf 'def mi_run_fn():\n    return 1\n' > "$MI/tools/local/run.py"
printf 'def mi_secrets_fn():\n    return 1\n' > "$MI/tools/local/secrets_dev.py"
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
    expect_kept "$MI_WS/services/api/config/settings.py" "$MI_WS/tools/local/run.py"
    if [ -e "$MI_WS/tools/local/secrets_dev.py" ]; then
        fail "a file the root .gitignore ignores is not mirrored from a directory that a nested one un-ignores"
    else
        pass "a file the root .gitignore ignores is not mirrored from a directory that a nested one un-ignores"
    fi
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

# ── Test BS: another process indexing the checkout (knot 1.40.0, knot#290, #132) ──
echo -e "\n${CYAN}Test BS: a sync waits for the run of another process in the mirror, and holds up no request${NC}"
make_tree "$FIXTURE_DIR/otherrun" otherrun_fixture
make_tree "$FIXTURE_DIR/behindrun" behindrun_fixture
if ! command -v flock >/dev/null; then
    fail "flock(1) is installed (util-linux)"
elif [ "$(register_repo "$FIXTURE_DIR/otherrun")" = otherrun ] && wait_indexed otherrun; then
    BEFORE=$(repo_field otherrun last_indexed)
    printf '\n\ndef otherrun_edit():\n    return 2\n' >> "$FIXTURE_DIR/otherrun/a.py"
    # The lock of a knot-indexer run, held until the gate is gone.
    RUN_GATE="$SUITE_DIR/other-run"
    touch "$RUN_GATE"
    flock "$WORKSPACE_DIR/otherrun/.knot/index.lock" \
        sh -c 'touch "$1.held"; while [ -e "$1" ]; do sleep 0.1; done' sh "$RUN_GATE" &
    HOLDER_PID=$!
    for _ in $(seq 1 100); do
        [ -e "$RUN_GATE.held" ] && break
        sleep 0.1
    done
    expect "$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE_URL/api/repos/otherrun/sync")" = 202 "the sync is accepted"
    expect "$(register_repo "$FIXTURE_DIR/behindrun")" = behindrun "another repository is registered"
    for _ in $(seq 1 40); do
        grep -q 'Another run is indexing .*/otherrun: waiting for it to end' "$SERVER_LOG" && break
        sleep 0.25
    done
    expect "$(grep -c 'Another run is indexing .*/otherrun: waiting for it to end' "$SERVER_LOG")" = 1 "the log says that the sync waits"
    expect "$(repo_field otherrun status),$(repo_field behindrun status)" = indexing,queued "one is indexing meanwhile, the other queued"
    expect "$(curl -s -o /dev/null -w '%{http_code}' --max-time 10 "$BASE_URL/api/health")" = 200 "the server answers"
    rm "$RUN_GATE"
    wait "$HOLDER_PID" || true
    if wait_indexed otherrun "$BEFORE" && wait_indexed behindrun; then
        pass "both are indexed once the other run ends"
    else
        fail "both are indexed once the other run ends"
    fi
    expect "$(search_hits otherrun otherrun_edit)" -ge 1 "a search finds the edit"
else
    fail "the repository of the other run is indexed"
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
    if grep -qF "no indexed repository declares a build dependency on it or on a module of it" <<< "$AM_EMPTY_REV_MCP"; then
        pass "MCP reverse empty deps explains no declaring consumers"
    else
        fail "MCP reverse empty deps explains no declaring consumers (got: $AM_EMPTY_REV_MCP)"
    fi
else
    fail "the depschain-lib/mid/app repositories are indexed"
fi

# ── Test BD: dependencies that manifests rename, inherit or comment out (knot 1.39.1, #120) ──
echo -e "\n${CYAN}Test BD: a consumer is linked to what its manifests really depend on${NC}"
# bd_file <path under the fixtures> <line>...
bd_file() {
    mkdir -p "$(dirname "$FIXTURE_DIR/$1")"
    printf '%s\n' "${@:2}" > "$FIXTURE_DIR/$1"
}
# bd_deps <repo> [more of the query]: its direct dependencies.
bd_deps() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/$1/deps?max_depth=1${2:-}" |
        jq -r '[.dependencies[].repo_name] | sort | join(",")'
}
# The libraries, and the homonyms of the aliases.
bd_file bdparent/pom.xml '<project><modelVersion>4.0.0</modelVersion><parent><groupId>com.bd</groupId>' \
    '<artifactId>base</artifactId><version>4.2</version></parent><artifactId>bd-parent</artifactId></project>'
bd_file bdnet/Cargo.toml '[package]' 'name = "acme-net"' 'version = "1.0.0"' 'edition = "2021"'
bd_file bdwire/Cargo.toml '[package]' 'name = "wire"' 'version = "1.0.0"' 'edition = "2021"'
bd_file bduikit/package.json '{ "name": "@acme/ui-kit", "version": "1.0.0" }'
bd_file bduikit/index.ts 'export function drawPanel() {}'
bd_file bdkit/package.json '{ "name": "kit", "version": "1.0.0" }'
bd_file bdkit/index.ts 'export function drawPanel() {}'
for BD_REPO in bdlive bddead; do
    bd_file $BD_REPO/build.gradle "group = 'com.bd'"
    bd_file $BD_REPO/settings.gradle "rootProject.name = '$BD_REPO'"
done
# The consumer.
bd_file bdshop/jvm/pom.xml '<project><modelVersion>4.0.0</modelVersion><groupId>com.shop</groupId><artifactId>shop</artifactId>' \
    '<version>1.0.0</version><dependencies><dependency><groupId>com.bd</groupId><artifactId>bd-parent</artifactId>' \
    '<version>4.2</version></dependency></dependencies></project>'
bd_file bdshop/rust/Cargo.toml '[workspace]' 'members = ["till"]' '' '[workspace.dependencies]' 'serde = "1.0"'
bd_file bdshop/rust/till/Cargo.toml '[package]' 'name = "till"' 'version = "0.1.0"' 'edition = "2021"' '' \
    '[dependencies]' 'serde = { workspace = true }' 'wire = { package = "acme-net", version = "1" }'
bd_file bdshop/web/package.json '{ "name": "shop-web", "version": "1.0.0", "dependencies": { "kit": "npm:@acme/ui-kit@^1.0.0" } }'
bd_file bdshop/web/main.ts 'import { drawPanel } from "kit";' 'export function renderPage() { drawPanel(); }'
bd_file bdshop/gradle/build.gradle 'dependencies {' "    implementation 'com.bd:bdlive:1.0'" '    /*' \
    "    implementation 'com.bd:bddead:1.0'" '    */' '}'
bd_file bdshop/Jenkinsfile 'pipeline {' '  stages {' "    stage('Build') { steps { sh 'make' } }" '    /*' \
    "    stage('Retired') { steps { sh 'make old' } }" '    */' '  }' '}'
BD_INDEXED=true
for BD_REPO in bdparent bdnet bdwire bduikit bdkit bdlive bddead bdshop; do
    register_repo "$FIXTURE_DIR/$BD_REPO" > /dev/null && wait_indexed "$BD_REPO" || BD_INDEXED=false
done
if [ "$BD_INDEXED" = true ]; then
    expect "$(bd_deps bdshop)" = bdlive,bdnet,bdparent,bduikit "the consumer depends on these four, and on no homonym"
    expect "$(bd_deps bdparent '&reverse=true')" = bdshop "the project without a groupId of its own has its consumer"
    expect "$(mcp_list_deps_text bdshop 1 false | grep -o 'bd[a-z]*' | grep -v bdshop | sort -u | paste -sd,)" \
        = bdlive,bdnet,bdparent,bduikit "/mcp lists the same ones"
    expect "$(curl -sf --max-time 60 "$BASE_URL/api/callers?entity=drawPanel" |
        jq -r '[.calls[]? | "\(.name)@\(.repo_name)>\(.target_repo_name)"] | join(",")')" = "renderPage@bdshop>bduikit" \
        "the function of the renamed npm package has the caller, and its homonym none"
    expect "$(neo4j_query_rows "MATCH (e:Entity {repo_name: 'bdshop', kind: 'build_dependency'}) WHERE e.name CONTAINS 'serde' RETURN e.name")" \
        = serde:1.0 "a dependency with workspace = true has the version of the workspace"
    expect "$(neo4j_query_value "MATCH (e:Entity {repo_name: 'bdshop'}) WHERE e.file_path = 'Jenkinsfile' AND e.name CONTAINS 'Build' RETURN count(e) > 0")" \
        = true "a stage of the Jenkinsfile is an entity"
    expect "$(neo4j_query_value "MATCH (e:Entity {repo_name: 'bdshop'}) WHERE e.name CONTAINS 'Retired' RETURN count(e)")" = 0 \
        "and one in a comment is none"
else
    fail "the libraries, their homonyms and the consumer are indexed"
fi

# ── Test BH: dependencies that manifests write in other ways (knot 1.39.2, #125) ──
echo -e "\n${CYAN}Test BH: a consumer is linked through an expression, a target table, an optional dependency and to its Gradle library${NC}"
# The libraries.
bd_file bhcore/pom.xml '<project><modelVersion>4.0.0</modelVersion><groupId>com.bh</groupId><artifactId>core</artifactId>' \
    '<version>1.0</version></project>'
bd_file bhunix/Cargo.toml '[package]' 'name = "bhunix"' 'version = "1.0.0"' 'edition = "2021"'
bd_file bhfast/package.json '{ "name": "bhfast", "version": "1.0.0" }'
bd_file bhtask/settings.gradle "rootProject.name = 'bhtask'"
bd_file bhtask/build.gradle 'task manual {' "    group = 'documentation'" '}' "group = 'com.bh'"
# The consumer.
# shellcheck disable=SC2016 # ${project.groupId} is Maven's
bd_file bhshop/jvm/pom.xml '<project><modelVersion>4.0.0</modelVersion><groupId>com.bh</groupId><artifactId>shop</artifactId>' \
    '<version>1.0</version><dependencies><dependency><groupId>${project.groupId}</groupId><artifactId>core</artifactId>' \
    '<version>1.0</version></dependency></dependencies><build><plugins><plugin>' \
    '<artifactId>maven-surefire-plugin</artifactId><version>3.2.5</version></plugin></plugins></build></project>'
bd_file bhshop/rust/Cargo.toml '[package]' 'name = "shop-rust"' 'version = "1.0.0"' 'edition = "2021"' '' \
    "[target.'cfg(unix)'.dependencies]" 'bhunix = "1"'
bd_file bhshop/web/package.json '{ "name": "shop-web", "version": "1.0.0", "optionalDependencies": { "bhfast": "^1.0.0" } }'
bd_file bhshop/gradle/build.gradle 'dependencies {' "    implementation 'com.bh:bhtask:1.0'" '}'
BH_INDEXED=true
for BH_REPO in bhcore bhunix bhfast bhtask bhshop; do
    register_repo "$FIXTURE_DIR/$BH_REPO" > /dev/null && wait_indexed "$BH_REPO" || BH_INDEXED=false
done
if [ "$BH_INDEXED" = true ]; then
    expect "$(bd_deps bhshop)" = bhcore,bhfast,bhtask,bhunix "the consumer depends on the four libraries"
    for BH_REPO in bhcore bhunix bhfast bhtask; do
        expect "$(bd_deps "$BH_REPO" '&reverse=true')" = bhshop "$BH_REPO has its consumer"
    done
    expect "$(mcp_list_deps_text bhshop 1 false | grep -o 'bh[a-z]*' | grep -v bhshop | sort -u | paste -sd,)" \
        = bhcore,bhfast,bhtask,bhunix "/mcp lists the same ones"
    expect "$(neo4j_query_rows "MATCH (e:Entity {repo_name: 'bhshop', kind: 'build_plugin'}) RETURN e.name")" \
        = org.apache.maven.plugins:maven-surefire-plugin:3.2.5 "the plugin without a groupId is one of Maven's own"
else
    fail "the libraries and the consumer are indexed"
fi

# ── Test BT: Gradle builds in Kotlin, and a module of a library (knot 1.41.0 and 1.41.1, knot#296, knot#309, knot#310, #135) ──
echo -e "\n${CYAN}Test BT: a consumer is linked through a version catalog to a Gradle build in Kotlin and to a module of a library${NC}"
# The libraries. The first has its group in gradle.properties alone.
bd_file btlib/settings.gradle.kts 'rootProject.name = "btlib"'
bd_file btlib/build.gradle.kts 'plugins { `java-library` }'
bd_file btlib/gradle.properties 'group=com.bt' 'version=1.0'
bd_file btlib/src/main/java/bt/Greeter.java 'package bt; public class Greeter { public static int greet() { return 1; } }'
bd_file btmods/pom.xml '<project><modelVersion>4.0.0</modelVersion><groupId>com.bt</groupId><artifactId>btmods</artifactId>' \
    '<version>1.0</version><packaging>pom</packaging><modules><module>client</module></modules></project>'
bd_file btmods/client/pom.xml '<project><modelVersion>4.0.0</modelVersion><parent><groupId>com.bt</groupId>' \
    '<artifactId>btmods</artifactId><version>1.0</version></parent><artifactId>client</artifactId></project>'
# The consumer, and that of the group the library gets below.
bd_file btshop/gradle/libs.versions.toml '[versions]' 'bt = "1.0"' '' '[libraries]' \
    'bt-lib = { module = "com.bt:btlib", version.ref = "bt" }' 'bt-client = "com.bt:client:1.0"'
bd_file btshop/build.gradle.kts 'group = "com.btshop"' '' 'dependencies {' '    implementation(libs.bt.lib)' \
    '    implementation(libs.bt.client)' '}'
bd_file btshop/src/main/java/shop/Main.java 'package shop; import bt.Greeter; public class Main { int run() { return Greeter.greet(); } }'
bd_file btnext/build.gradle.kts 'dependencies {' '    implementation("com.bt.next:btlib:1.0")' '}'
BT_INDEXED=true
for BT_REPO in btlib btmods btshop btnext; do
    register_repo "$FIXTURE_DIR/$BT_REPO" > /dev/null && wait_indexed "$BT_REPO" || BT_INDEXED=false
done
if [ "$BT_INDEXED" = true ]; then
    expect "$(bd_deps btshop)" = btlib,btmods "the consumer depends on both libraries of its catalog"
    for BT_REPO in btlib btmods; do
        expect "$(bd_deps "$BT_REPO" '&reverse=true')" = btshop "$BT_REPO has its consumer"
    done
    expect "$(mcp_list_deps_text btshop 1 false | grep -o 'bt[a-z]*' | grep -v btshop | sort -u | paste -sd,)" \
        = btlib,btmods "/mcp lists the same ones"
    expect "$(curl -sf --max-time 60 "$BASE_URL/api/callers?entity=bt.Greeter.greet" |
        jq -r '[.calls[]? | "\(.name)@\(.repo_name)"] | join(",")')" = run@btshop "the library has the consumer's call"
    bd_file btlib/gradle.properties 'group=com.bt.next' 'version=1.0'
    sync_and_wait btlib || fail "the sync of the library's gradle.properties completes"
    expect "$(bd_deps btlib '&reverse=true')" = btnext "an edit of gradle.properties alone links the consumer of its new group"
    expect "$(bd_deps btshop)" = btmods "and no longer that of the old one"
else
    fail "the Gradle and Maven libraries and their consumers are indexed"
fi

# ── Test BU: what only fixtures and examples depend on (knot 1.41.1, knot#311, #135) ──
echo -e "\n${CYAN}Test BU: a dependency that only a test fixture declares is not the repository's${NC}"
bd_file bulib/package.json '{ "name": "bu-lib", "version": "1.0.0" }'
bd_file bulib/index.ts 'export function drawChart() {}'
bd_file bushop/package.json '{ "name": "bu-shop", "version": "1.0.0" }'
bd_file bushop/index.ts 'export function openShop() {}'
bd_file bushop/tests/fixtures/site/package.json \
    '{ "name": "site", "version": "1.0.0", "dependencies": { "bu-lib": "^1.0.0" } }'
bd_file bushop/tests/fixtures/site/main.ts 'import { drawChart } from "bu-lib";' 'export function renderSite() { drawChart(); }'
bd_file buapp/package.json '{ "name": "bu-app", "version": "1.0.0", "dependencies": { "bu-shop": "^1.0.0" } }'
bd_file budemos/examples/basic/package.json \
    '{ "name": "basic", "version": "1.0.0", "dependencies": { "bu-lib": "^1.0.0" } }'
# bu_graph <repo>: the repositories and the edges of its /graph/repos at depth 2.
bu_graph() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/$1/graph/repos?depth=2" |
        jq -r '[([.nodes[].name] | sort | join(",")), ([.edges[] | "\(.source)>\(.target)"] | sort | join(","))] | join("|")'
}
# bu_empty <repo> <reverse>: why its /deps is empty, and whether it advises to index again.
bu_empty() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/$1/deps?reverse=$2" |
        jq -r '"\(.dependencies | length) \(.diagnostics.reason) \(.diagnostics.remedy | test("re-index"; "i"))"'
}
BU_INDEXED=true
for BU_REPO in bulib bushop buapp; do
    register_repo "$FIXTURE_DIR/$BU_REPO" > /dev/null && wait_indexed "$BU_REPO" || BU_INDEXED=false
done
if [ "$BU_INDEXED" = true ]; then
    expect "$(bu_empty bushop false)" = "0 no_declared_dependencies false" "the repository of the fixture depends on nothing"
    expect "$(bu_empty bulib true)" = "0 no_declaring_consumers false" "nothing depends on the library"
    expect "$(curl -sf --max-time 60 "$BASE_URL/api/repos/buapp/deps?max_depth=2" |
        jq -c '[.dependencies[] | [.repo_name, .depth]]')" = '[["bushop",1]]' \
        "a repository that depends on that of the fixture does not get the library from it"
    expect "$(bu_graph buapp)" = "buapp,bushop|buapp>bushop" "nor does /graph/repos show it"
    expect "$(bu_graph bulib)" = "bulib|" "which shows nothing around the library either"
    # shellcheck disable=SC2016 # the backquotes are knot's
    expect "$(mcp_list_deps_text bushop 1 false | grep '^Only')" \
        = 'Only its tests, fixtures and examples declare a build dependency on: `bulib`' "/mcp tells it in a line of its own"
    # shellcheck disable=SC2016
    expect "$(mcp_list_deps_text bulib 1 true | grep '^Only')" \
        = 'Only the tests, fixtures and examples of these declare a build dependency on it: `bushop`' "in reverse too"
    expect "$(curl -sf --max-time 60 "$BASE_URL/api/callers?entity=drawChart" |
        jq -r '[.calls[]? | "\(.name)@\(.repo_name)"] | join(",")')" = renderSite@bushop "the library has the call of the fixture"
    if register_repo "$FIXTURE_DIR/budemos" > /dev/null && wait_indexed budemos; then
        expect "$(bd_deps budemos)" = bulib "a repository of examples alone depends on what they do"
        expect "$(bu_graph bulib)" = "budemos,bulib|budemos>bulib" "and /graph/repos shows it"
    else
        fail "the repository of examples is indexed"
    fi
else
    fail "the repository of the fixture, its library and its consumer are indexed"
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

# ── Test AV: a call goes to the method of the value it is made on (knot 1.36.0, #99) ──
echo -e "\n${CYAN}Test AV: a default import gets its caller, and an array's push is not the repository's own${NC}"
AV="$FIXTURE_DIR/tscalls"
mkdir -p "$AV"
printf 'export default function formatPrice(cents: number): string {\n  return String(cents);\n}\n' > "$AV/format.ts"
printf 'export class JobStack {\n  push(job: number): number {\n    return job;\n  }\n}\n' > "$AV/stack.ts"
printf 'import asPrice from "./format";\nimport { JobStack } from "./stack";\n\nexport function priceTotal(items: number[]): string {\n  items.push(1);\n  return asPrice(items.length);\n}\n\nexport function pushJob(stack: JobStack): number {\n  return stack.push(2);\n}\n' \
    > "$AV/cart.ts"
av_callers() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/tscalls/callers?entity=$1" | jq -r '[.calls[]?.name] | sort | join(",")'
}
if [ "$(register_repo "$AV")" = tscalls ] && wait_indexed tscalls; then
    expect "$(av_callers formatPrice)" = priceTotal "the default import under another name is a call to it"
    expect "$(av_callers JobStack.push)" = pushJob "only the call on a JobStack is a call to its push"
else
    fail "the TypeScript repository is indexed"
fi

# ── Test AX: what a call and a type are bound to (knot 1.38.0, #103) ──
echo -e "\n${CYAN}Test AX: homonyms of another language or object get no call, and an object in a class field gets its own${NC}"
AX="$FIXTURE_DIR/homonyms"
mkdir -p "$AX"
printf 'namespace Qa;\npublic class Usage { }\n' > "$AX/Usage.cs"
printf 'using Qa;\nnamespace App;\nclass Use { void Make() { new Usage(); } }\n' > "$AX/Use.cs"
printf 'export class Usage {}\n' > "$AX/usage.ts"
printf 'export const lid = { close() {} };\nexport const door = { swing() {} };\n' > "$AX/parts.js"
printf 'import { lid, door } from "./parts";\nfunction bad() { lid.swing(); }\nfunction good() { door.swing(); }\n' > "$AX/doors.js"
printf 'class Page { store = { open() {} }; }\nfunction hit(p: Page) { p.store.open(); }\n' > "$AX/page.ts"
ax_callers() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/homonyms/callers?entity=$1" |
        jq -r '[.calls[]? | "\(.name)>\(.target_file_path)"] | sort | join(",")'
}
if [ "$(register_repo "$AX")" = homonyms ] && wait_indexed homonyms; then
    expect "$(ax_callers Usage)" = "Make>Usage.cs" "a C# type is not the TypeScript class of the same name (knot#245)"
    expect "$(ax_callers swing)" = "good>parts.js" "a method an object lacks is not that of its sibling (knot#246)"
    expect "$(ax_callers Page.store.open)" = "hit>page.ts" \
        "an object in a class field has its caller in the file of the class (knot#247)"
else
    fail "the repository of the homonyms is indexed"
fi

# calls_to <repo> <entity>: "<caller>><file>:<line>" of each call to it.
calls_to() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/$1/callers?entity=$2" |
        jq -r '[.calls[]? | "\(.name)>\(.target_file_path):\(.target_start_line)"] | sort | join(",")'
}

# ── Test AZ: an inherited JavaScript method (knot 1.39.0, knot#253, #112) ──
echo -e "\n${CYAN}Test AZ: a call to an inherited method goes to that of the parent, not to a homonym of its file${NC}"
AZ="$FIXTURE_DIR/inherited"
mkdir -p "$AZ"
printf 'function Base() {}\nBase.prototype.run = function () { return 1; };\nmodule.exports = Base;\n' > "$AZ/base.js"
printf 'const util = require("util");\nconst Base = require("./base");\nfunction Gate() {}\nutil.inherits(Gate, Base);\nfunction Sibling() {}\nSibling.prototype.run = function () { return 2; };\nfunction useGate() { return new Gate().run(); }\n' \
    > "$AZ/gates.js"
if [ "$(register_repo "$AZ")" = inherited ] && wait_indexed inherited; then
    expect "$(calls_to inherited run)" = "useGate>base.js:2" "the inherited method has the caller, and its homonym none"
else
    fail "the repository of the inherited method is indexed"
fi

# ── Test BA: two methods with one name that change places (knot 1.39.0, #112) ──
echo -e "\n${CYAN}Test BA: methods of a file with the same name keep their callers when they change places${NC}"
BA="$FIXTURE_DIR/twins"
BA_LEFT='export const left = { spin() { return 1; } };'
BA_RIGHT='export const right = { spin() { return 2; } };'
mkdir -p "$BA"
printf '%s\n' "$BA_LEFT" "$BA_RIGHT" > "$BA/parts.js"
printf 'import { left } from "./parts";\nexport function callLeft() { return left.spin(); }\n' > "$BA/left.js"
printf 'import { right } from "./parts";\nexport function callRight() { return right.spin(); }\n' > "$BA/right.js"
if [ "$(register_repo "$BA")" = twins ] && wait_indexed twins; then
    # knot names both methods spin: their lines tell them apart.
    expect "$(calls_to twins spin)" = "callLeft>parts.js:1,callRight>parts.js:2" "each method has its own caller"
    printf '%s\n' "$BA_RIGHT" "$BA_LEFT" > "$BA/parts.js"
    sync_and_wait twins || fail "the sync after they change places completes"
    expect "$(calls_to twins spin)" = "callLeft>parts.js:2,callRight>parts.js:1" "and still has it once they have changed places"
else
    fail "the repository of the methods with one name is indexed"
fi

# ── Test BQ: a class that two modules declare (knot 1.40.0, knot#289, #132) ──
echo -e "\n${CYAN}Test BQ: a call goes to the class of its own module, not to that of another with its name${NC}"
BQ="$FIXTURE_DIR/modules"
BQ_CALLS=""
for MODULE in billing orders; do
    BQ_SRC="$MODULE/src/main/java/com/qa/md"
    mkdir -p "$BQ/$BQ_SRC"
    printf '<project>\n  <modelVersion>4.0.0</modelVersion>\n  <groupId>com.qa</groupId>\n  <artifactId>%s</artifactId>\n  <version>1.0</version>\n</project>\n' \
        "$MODULE" > "$BQ/$MODULE/pom.xml"
    printf 'package com.qa.md;\n\npublic class Service {\n    public void save() { }\n}\n' > "$BQ/$BQ_SRC/Service.java"
    printf 'package com.qa.md;\n\npublic class Page {\n    private Service service;\n\n    void %s() { service.save(); }\n}\n' \
        "$MODULE" > "$BQ/$BQ_SRC/Page.java"
    BQ_CALLS="$BQ_CALLS,$MODULE>$BQ_SRC/Service.java:4"
done
if [ "$(register_repo "$BQ")" = modules ] && wait_indexed modules; then
    expect "$(calls_to modules save)" = "${BQ_CALLS#,}" "each Service has the caller of its module, and no other"
    printf '// edited\n' >> "$BQ/orders/src/main/java/com/qa/md/Page.java"
    sync_and_wait modules || fail "the sync of the caller in orders completes"
    expect "$(calls_to modules save)" = "${BQ_CALLS#,}" "and still has it once the caller in orders is indexed alone"
else
    fail "the repository of two modules is indexed"
fi

# ── Test BR: a using in a namespace, and the parts of a partial class (knot 1.40.0, #132) ──
echo -e "\n${CYAN}Test BR: a C# using is read from its namespace, and a subclass overrides what any part of a class inherits${NC}"
BR="$FIXTURE_DIR/csparts"
mkdir -p "$BR"
for PART in One Two; do
    printf 'namespace Qa.%s.Topology;\n\npublic class Builder { public void Make() { } }\n' "$PART" > "$BR/$PART.cs"
done
printf 'namespace Qa.Two.Setup\n{\n    using Topology;\n\n    public class Use\n    {\n        public void Apply(Builder builder) { builder.Make(); }\n    }\n}\n' > "$BR/Setup.cs"
printf 'namespace Qa;\n\npublic class Basket\n{\n    public virtual void Add() { }\n}\n' > "$BR/Basket.cs"
printf 'namespace Qa;\n\npublic partial class Cart\n{\n    public void Load() { }\n}\n' > "$BR/Cart.A.cs"
printf 'namespace Qa;\n\npublic partial class Cart : Basket\n{\n}\n' > "$BR/Cart.B.cs"
printf 'namespace Qa;\n\npublic class BigCart : Cart\n{\n    public override void Add() { }\n}\n' > "$BR/BigCart.cs"
br_overrides() {
    neo4j_query_rows "MATCH (a:Entity {repo_name: 'csparts'})-[:OVERRIDES]->(b) RETURN a.file_path + '>' + b.file_path"
}
if [ "$(register_repo "$BR")" = csparts ] && wait_indexed csparts; then
    expect "$(calls_to csparts Make)" = "Apply>Two.cs:3" "the call goes to the Builder of the namespace that the using names"
    expect "$(br_overrides)" = "BigCart.cs>Basket.cs" "the method of the subclass overrides that of the superclass"
    printf '// edited\n' >> "$BR/BigCart.cs"
    sync_and_wait csparts || fail "the sync of the subclass completes"
    expect "$(br_overrides)" = "BigCart.cs>Basket.cs" "and still does once the subclass is indexed alone"
else
    fail "the C# repository is indexed"
fi

# ── Test BV: a Rust type that changes its trait, and a binary beside its library (knot 1.41.0 and 1.41.1, knot#297, knot#308, #135) ──
echo -e "\n${CYAN}Test BV: Rust calls follow the trait their type implements, and those of a binary stay in it${NC}"
BV="$FIXTURE_DIR/rstraits"
mkdir -p "$BV/src"
printf '[package]\nname = "rstraits"\nversion = "0.1.0"\nedition = "2021"\n' > "$BV/Cargo.toml"
printf 'pub mod ops;\npub mod run;\npub mod store;\n\npub fn setup() {}\n' > "$BV/src/lib.rs"
printf 'fn setup() {}\n\nfn main() {\n    setup();\n}\n' > "$BV/src/main.rs"
printf 'pub trait Load {\n    fn fetch(&self) {}\n}\n\npub trait Save {\n    fn fetch(&self) {}\n}\n' > "$BV/src/ops.rs"
# It names neither the type of its value nor the trait.
printf 'use crate::ops::*;\n\npub fn run() {\n    let disk = crate::store::open();\n    disk.fetch();\n}\n' > "$BV/src/run.rs"
bv_disk() {
    printf 'pub struct Disk;\n\npub fn open() -> Disk {\n    Disk\n}\n\nimpl crate::ops::%s for Disk {}\n' "$1" > "$BV/src/store.rs"
}
bv_disk Load
if [ "$(register_repo "$BV")" = rstraits ] && wait_indexed rstraits; then
    expect "$(calls_to rstraits fetch)" = "run>src/ops.rs:2" "the call goes to Load::fetch"
    expect "$(calls_to rstraits setup)" = "main>src/main.rs:1" "that of the binary goes to its own function, not to the library's"
    bv_disk Save
    sync_and_wait rstraits || fail "the sync of the impl block completes"
    expect "$(calls_to rstraits fetch)" = "run>src/ops.rs:6" "a plain sync takes the call to Save::fetch once the type implements Save"
else
    fail "the Rust repository is indexed"
fi

# ── Test BW: C# constants in patterns, an alias of a type that is not there, a using static in a namespace (knot 1.41.0 and 1.41.1, knot#298, knot#307, #135) ──
echo -e "\n${CYAN}Test BW: a C# constant in a pattern has its reference, and an alias of an undeclared type stops nothing${NC}"
BW="$FIXTURE_DIR/cspatterns"
mkdir -p "$BW"
printf 'namespace Qa.Shared;\npublic static class Limits { public const int Limit = 5; }\n' > "$BW/Limits.cs"
printf 'namespace Qa.Billing;\npublic class Limit { }\n' > "$BW/Billing.cs"
printf 'using static Qa.Shared.Limits;\nnamespace Qa.App;\npublic class Gate { public bool Full(int n) { return n is Limit; } }\n' > "$BW/Gate.cs"
printf 'namespace Qa;\npublic partial class Outer { }\n' > "$BW/Outer.cs"
printf 'using Deep = Qa.Outer.Missing.Deep;\nnamespace Qa.App;\npublic class Diver { public void Dive() { Deep.Make().Go(); } }\n' > "$BW/Diver.cs"
for PART in Other Qa.Orders; do
    printf 'namespace %s.Topology;\npublic static class Helpers { public static void Link() { } }\n' "$PART" > "$BW/$PART.cs"
done
printf 'namespace Qa.Orders.Setup;\n\nusing static Topology.Helpers;\n\npublic class Wiring { public void Wire() { Link(); } }\n' > "$BW/Wiring.cs"
bw_references() {
    curl -sf --max-time 60 "$BASE_URL/api/repos/cspatterns/callers?entity=$1" | jq -r '"[" + ([.references[]?.name] | sort | join(",")) + "]"'
}
if [ "$(register_repo "$BW")" = cspatterns ] && wait_indexed cspatterns; then
    pass "the repository with the alias is indexed"
    expect "$(bw_references Qa.Shared.Limits.Limit)" = "[Full,Gate]" "the constant has the references of the pattern's method and class"
    expect "$(bw_references Qa.Billing.Limit)" = "[]" "and the class of its name has none"
    expect "$(calls_to cspatterns Link)" = "Wire>Qa.Orders.cs:2" "a using static is read from its namespace"
else
    fail "the repository with the alias is indexed"
fi

# ── Test BE: what a Python call is made on (knot 1.39.1, knot#262, knot#267 to knot#269, #120) ──
echo -e "\n${CYAN}Test BE: Python decorators, context managers, Self and imports are bound to what they name${NC}"
BE="$FIXTURE_DIR/pycalls"
mkdir -p "$BE"
cat > "$BE/store.py" <<'PY'
from contextlib import contextmanager
from typing import Iterator, Self

class Repo:
    def persist(self): return 1

class Query:
    def narrow(self, key) -> Self: return self
    def fetch(self): return 2

class Homonym:
    def persist(self): return 3
    def fetch(self): return 4

@contextmanager
def opened() -> Iterator[Repo]:
    yield Repo()
PY
cat > "$BE/use.py" <<'PY'
from store import Query, opened

def save_all():
    with opened() as h:
        h.persist()

def fetch_all():
    Query().narrow(1).fetch()
PY
cat > "$BE/api.py" <<'PY'
from fastapi import APIRouter

router = APIRouter()

def delete(key): return key

@router.delete("/items")
def drop_items(): return None

def purge(): return delete(1)

class Meter:
    def reset(self): return 0

def wrapper(): return 1

def read_reset(): return wrapper.reset
PY
printf 'def main(): return 1\n' > "$BE/alpha.py"
printf 'def main(): return 2\n' > "$BE/gamma.py"
cat > "$BE/cli.py" <<'PY'
def run_alpha():
    from alpha import main
    return main()

def run_gamma():
    from gamma import main
    return main()
PY
if [ "$(register_repo "$BE")" = pycalls ] && wait_indexed pycalls; then
    expect "$(calls_to pycalls delete)" = "purge>api.py:5" "@router.delete(...) is not a call to the file's own delete"
    expect "$(calls_to pycalls persist)" = "save_all>store.py:5" "a call on the 'as' name of a with goes to what it yields"
    expect "$(calls_to pycalls fetch)" = "fetch_all>store.py:9" "a call on what a Self method returns goes to its class"
    expect "$(calls_to pycalls main)" = "run_alpha>alpha.py:1,run_gamma>gamma.py:1" "each function calls what it imports"
    expect "$(curl -sf --max-time 60 "$BASE_URL/api/repos/pycalls/callers?entity=reset" |
        jq '[.calls[]?, .references[]?] | length')" = 0 "an attribute of a function is not the method of a class"
else
    fail "the Python repository is indexed"
fi

# ── Test AW: one request rebuilds what an older knot built, in order (#100) ──
echo -e "\n${CYAN}Test AW: the outdated repositories are clean-synced libraries first${NC}"
expect "$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE_URL/api/sync/outdated?repo=all")" = 403 \
    "a server that does not allow clean syncs answers 403"
AW_WS="$FIXTURE_DIR/ws-outdated"
mkdir -p "$AW_WS"
ln -s /tmp/fastembed_cache_shared "$AW_WS/fastembed_cache"
# aw_tree <repo> <repo it depends on or ''> <Java source of its class>
aw_tree() {
    local class
    class=$(sed -n 's/.*public class \([A-Za-z]*\).*/\1/p' <<<"$3")
    mkdir -p "$FIXTURE_DIR/$1"
    printf '<project><modelVersion>4.0.0</modelVersion><groupId>com.aw</groupId><artifactId>%s</artifactId><version>1.0.0</version>%s</project>\n' \
        "$1" "${2:+<dependencies><dependency><groupId>com.aw</groupId><artifactId>$2</artifactId><version>1.0.0</version></dependency></dependencies>}" \
        > "$FIXTURE_DIR/$1/pom.xml"
    printf '%s\n' "$3" > "$FIXTURE_DIR/$1/$class.java"
}
aw_tree awlib '' 'package aw.lib; public class Lib { public static int libRun() { return 1; } }'
aw_tree awmid awlib 'package aw.mid; import aw.lib.Lib; public class Mid { public static int midRun() { return Lib.libRun(); } }'
aw_tree awapp awmid 'package aw.app; import aw.mid.Mid; public class App { public int appRun() { return Mid.midRun(); } }'
if start_side_server $((SERVER_PORT + 15)) "$FIXTURE_DIR" "$AW_WS" "$SUITE_DIR/side-outdated.log" KNOT_SERVER_ALLOW_CLEAN_SYNC=true; then
    # The registry has them in the order that would lose the calls.
    for AW_REPO in awapp awmid awlib; do
        register_repo "$FIXTURE_DIR/$AW_REPO" > /dev/null
        wait_indexed "$AW_REPO" || fail "$AW_REPO is indexed"
        set_rebuild_version "$AW_REPO" 1.0.0 "$AW_WS"
    done
    aw_tree awlib '' 'package aw.lib; public class Lib { public static int libRun(int n) { return n; } }'
    aw_tree awmid awlib 'package aw.mid; import aw.lib.Lib; public class Mid { public static int midRun(int n) { return Lib.libRun(n); } }'
    aw_tree awapp awmid 'package aw.app; import aw.mid.Mid; public class App { public int appRun() { return Mid.midRun(2); } }'
    aw_states() {
        jq -r '[.repositories[] | "\(.id):\(.state)"] | join(" ")'
    }
    AW_ASK="$BASE_URL/api/sync/outdated?repo=awapp,awlib,awmid"
    expect "$(curl -s -X POST "$AW_ASK&dry_run=true" | aw_states)" = "awlib:waiting awmid:waiting awapp:waiting" \
        "a dry run gives the libraries first"
    expect "$(curl -s -o /dev/null -w '%{http_code}' "$BASE_URL/api/sync/outdated")" = 404 "and starts nothing"
    expect "$(curl -s -o /dev/null -w '%{http_code}' -X POST "$AW_ASK")" = 202 "the run is accepted"
    for _ in $(seq 1 120); do
        [ "$(curl -s "$BASE_URL/api/sync/outdated" | jq '.finished_at != null')" = true ] && break
        sleep 1
    done
    expect "$(curl -s "$BASE_URL/api/sync/outdated" | aw_states)" = "awlib:done awmid:done awapp:done" "every rebuild is done"
    expect "$(curl -s "$BASE_URL/api/sync/outdated" | jq -c .possible_follow_ups)" = '[]' "and none needs another one"
    expect "$(sed -n "s/.*'\(aw[a-z]*\)' is rebuilt with knot.*/\1/p" "$SERVER_LOG" | paste -sd ' ')" = "awlib awmid awapp" \
        "in the order of their dependencies"
    expect "$(curl -sf "$BASE_URL/api/repos" | jq -r '[.repositories[].last_full_rebuild_knot_version] | unique | join(" ")')" \
        = "$(knot_lib_version)" "each records this knot version"
    aw_callers() {
        curl -sf --max-time 60 "$BASE_URL/api/callers?entity=$1" | jq -r '[.calls[]? | "\(.name)@\(.repo_name)"] | join(",")'
    }
    expect "$(aw_callers Lib.libRun)" = midRun@awmid "the changed method of the library has its caller"
    expect "$(aw_callers Mid.midRun)" = appRun@awapp "so has that of the repository in between"
    expect "$(curl -s -X POST "$AW_ASK" | aw_states)" = "awlib:skipped awmid:skipped awapp:skipped" \
        "the same request again has nothing to rebuild"

    # What a job that wiped the library and did not end leaves (#102).
    for AW_REPO in awapp awmid awlib; do
        set_rebuild_version "$AW_REPO" 1.0.0 "$AW_WS"
    done
    neo4j_query_value "MATCH (r:Repository {name: 'awlib'}) DETACH DELETE r RETURN count(*)" > /dev/null
    expect "$(curl -s -X POST "$AW_ASK&dry_run=true" | aw_states)" = "awlib:waiting awmid:waiting awapp:waiting" \
        "a library the graph does not know still goes first"

    # ── Test BF: a dependency that appears during a run (#121) ──
    echo -e "\n${CYAN}Test BF: a run names the consumer it rebuilt before a library newly linked to it${NC}"
    aw_tree bfapp '' 'package bf.app; public class NewApp { public int appRun() { return 1; } }'
    aw_tree bflib '' 'package bf.lib; public class NewLib { public static int libOld() { return 1; } }'
    for BF_REPO in bfapp bflib; do
        register_repo "$FIXTURE_DIR/$BF_REPO" > /dev/null
        wait_indexed "$BF_REPO" || fail "$BF_REPO is indexed"
        set_rebuild_version "$BF_REPO" 1.0.0 "$AW_WS"
    done
    aw_tree bfapp bflib 'package bf.app; import bf.lib.NewLib; public class NewApp { public int appRun() { return NewLib.libNew(2); } }'
    aw_tree bflib '' 'package bf.lib; public class NewLib { public static int libNew(int n) { return n; } }'
    BF_ASK="$BASE_URL/api/sync/outdated?repo=bfapp,bflib"
    expect "$(curl -s -X POST "$BF_ASK&dry_run=true" | jq -c '[[.repositories[].id], .possible_follow_ups]')" \
        = '[["bfapp","bflib"],null]' "nothing tells the plan of the dependency"
    curl -s -o /dev/null -X POST "$BF_ASK"
    for _ in $(seq 1 120); do
        [ "$(curl -s "$BASE_URL/api/sync/outdated" | jq '.finished_at != null')" = true ] && break
        sleep 1
    done
    BF_RUN=$(curl -s "$BASE_URL/api/sync/outdated")
    expect "$(aw_states <<<"$BF_RUN")" = "bfapp:done bflib:done" "both are rebuilt, the consumer first"
    expect "$(jq -c '[.possible_follow_ups, .possible_follow_ups_error]' <<<"$BF_RUN")" \
        = '[[{"consumer":"bfapp","library":"bflib"}],null]' "the run names the consumer and its library"
    expect "[$(aw_callers NewLib.libNew)]" = "[]" "the consumer's call is missing"
    BEFORE=$(repo_field bfapp last_indexed)
    sleep 1 # last_indexed has a 1 s granularity
    clean_sync bfapp > /dev/null
    wait_indexed bfapp "$BEFORE" || fail "the clean sync of the consumer completes"
    expect "$(aw_callers NewLib.libNew)" = appRun@bfapp "a clean sync of the consumer brings it back"

    # ── Test BX: a library that only fixtures depend on (#135) ──
    echo -e "\n${CYAN}Test BX: a dry run gives a library before the repository whose fixture calls it${NC}"
    aw_tree bxapp '' 'package bx.app; public class Plain { public int plainRun() { return 1; } }'
    bd_file bxapp/tests/fixtures/site/pom.xml '<project><modelVersion>4.0.0</modelVersion><groupId>com.aw</groupId>' \
        '<artifactId>site</artifactId><version>1.0.0</version><dependencies><dependency><groupId>com.aw</groupId>' \
        '<artifactId>bxlib</artifactId><version>1.0.0</version></dependency></dependencies></project>'
    aw_tree bxlib '' 'package bx.lib; public class Kit { public static int kitRun() { return 1; } }'
    for BX_REPO in bxapp bxlib; do
        register_repo "$FIXTURE_DIR/$BX_REPO" > /dev/null
        wait_indexed "$BX_REPO" || fail "$BX_REPO is indexed"
        set_rebuild_version "$BX_REPO" 1.0.0 "$AW_WS"
    done
    expect "$(bd_deps bxlib '&reverse=true')." = . "/deps gives the library no consumer"
    expect "$(curl -s -X POST "$BASE_URL/api/sync/outdated?repo=bxapp,bxlib&dry_run=true" | aw_states)" \
        = "bxlib:waiting bxapp:waiting" "the plan puts the library first"

    # ── Test AY: the file extensions of each repository in a dry run (#104) ──
    echo -e "\n${CYAN}Test AY: a dry run gives the file extensions of each repository${NC}"
    mkdir -p "$FIXTURE_DIR/aymixed/web" "$FIXTURE_DIR/ayjava"
    printf 'public class Mixed { public int mixedRun() { return 1; } }\n' > "$FIXTURE_DIR/aymixed/Mixed.java"
    printf '// Declares nothing.\n' > "$FIXTURE_DIR/aymixed/web/empty.ts"
    printf 'public class Plain { public int plainRun() { return 1; } }\n' > "$FIXTURE_DIR/ayjava/Plain.java"
    for AY_REPO in aymixed ayjava; do
        register_repo "$FIXTURE_DIR/$AY_REPO" > /dev/null
        wait_indexed "$AY_REPO" || fail "$AY_REPO is indexed"
        set_rebuild_version "$AY_REPO" 1.0.0 "$AW_WS"
    done
    AY_RUN=$(curl -s "$BASE_URL/api/sync/outdated" | jq -r .run_id)
    AY_PLAN=$(curl -s -X POST "$BASE_URL/api/sync/outdated?repo=aymixed,ayjava&dry_run=true")
    expect "$(jq -r '[.repositories[] | "\(.id):\(.state):\(.last_full_rebuild_knot_version):\(.extensions | tojson)"] | sort | join(" ")' <<<"$AY_PLAN")" \
        = 'ayjava:waiting:1.0.0:{"java":1} aymixed:waiting:1.0.0:{"java":1,"ts":1}' \
        "both are waiting, and only one holds TypeScript"
    # The example of the README.
    expect "$(jq -r '[.repositories[] | select(.state != "skipped")
        | select(.extensions == null or any(.extensions | keys[]; IN("ts", "js"))) | .id] | join(",")' <<<"$AY_PLAN")" \
        = aymixed "the ids holding an extension can be picked from the plan"
    expect "$(curl -s "$BASE_URL/api/sync/outdated" | jq -r "[.run_id == \"$AY_RUN\", any(.repositories[]; has(\"extensions\"))] | tojson")" \
        = "[true,false]" "the dry run started nothing, and a run has no extensions"
    expect "$(repo_field aymixed status) $(repo_field ayjava status)" = "indexed indexed" "nor did it request a job"
else
    fail "the server for the outdated repositories starts"
fi
stop_side_server

index_suite_summary "Index Updates" <<'VALIDATED'
  - A clean sync rebuilds the index on the checkout, and resumes after a restart
  - A clean sync of a library keeps its consumers' calls into it
  - Nested classes and member types bind through their own and imported classes
  - A repository deleted while its sync runs leaves nothing behind
  - A repository registered again while its DELETE runs is indexed after it
  - A webhook push to the tag or branch the checkout does not track is ignored
  - A sync follows the registered name when the remote replaces a tag with a branch
  - A working tree's .git registered on a branch indexes that branch only
  - A working tree re-registered as its own .git, and back, keeps the index
  - A local mirror follows .knot* deletions, nested .gitignore files and type changes
  - A sync waits for the run of another process in the mirror, and holds up no request
  - Callers of a Java annotation list the methods it is written on
  - Transitive deps chain reports depth/via on REST, nests in MCP, and keeps empty diagnostics
  - A renamed, inherited or commented dependency links a consumer to the right repository, or to none
  - So does one written with an expression, for some targets or as optional, or on a Gradle project with a task
  - So does one from a version catalog, on a Gradle build in Kotlin or on a module, and it follows gradle.properties
  - A dependency that only fixtures declare is left out, and that of a repository of examples is not
  - A file restored by a later sync gets its unchanged callers back
  - A TypeScript call goes to the method of the value it is made on
  - A call or a type is not bound to a homonym of another language or object
  - A call to an inherited JavaScript method goes to that of the parent
  - Methods of a file with the same name keep their callers when they change places
  - A call goes to the class of its own module, not to that of another with its name
  - A C# using is read from its namespace, and every part of a partial class counts
  - Rust calls follow the trait a type implements, and a binary calls its own functions
  - A C# constant in a pattern has its reference, and an alias of an undeclared type stops no run
  - Python calls go to what a decorator, a with, a Self method or a local import names
  - One request clean-syncs the outdated repositories, libraries before their consumers
  - A run names the consumers it rebuilt before a library newly linked to them
  - A dry run gives a library before a repository whose fixtures alone call it
  - A dry run gives the file extensions of each repository
VALIDATED
