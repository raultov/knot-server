#!/usr/bin/env bash
# E2E tests of the index: how registrations and syncs
# reach the index.
#
# Needs tests/lib/index_suite.sh. The other suites of the index are
# run_index_updates_e2e.sh, run_index_recovery_e2e.sh
# run_index_schedule_e2e.sh.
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

set -e
set -u

# shellcheck source=lib/index_suite.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib/index_suite.sh"

index_suite_start "Index Lifecycle"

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

index_suite_summary "Index Lifecycle" <<'VALIDATED'
  - A file symlink to outside a cloned repository is never indexed
  - Deleting a repository's last supported file removes its entities
  - A working tree registered by file:// URL is indexed and synced
  - A repository registered on a tag syncs and follows the moved tag
  - explore (REST, /mcp) handles a filename with an apostrophe
  - Java static-import and Kotlin route constants follow a push
  - A dependency removed from a manifest leaves DEPENDS_ON and /deps
  - A cloned repository with a corrupt index state re-indexes in full
  - A path or file:// URL ending in '/' registers under the directory's id
  - /graph/repos with the default direction labels dependents and dependencies
  - The class overview lifts a method call onto the callee's own class
  - Gitignored and symlinked files feed no route, client call or entity
  - this.m() keeps its grandparent's method after a subclass-only sync
  - A .csproj follows a push editing only Directory.Packages.props
  - A URL ending in '/.' or '/..' is rejected and deletes nothing
  - A queue, batch, concurrency, Rayon pool or poll interval of 0, or over knot's maximum, stops the server at startup
  - A local source at or inside <workspace>/<id> is rejected and kept
  - A blank webhook secret is rejected, and one stored earlier counts as none
  - A signed 3 MiB push syncs; one over 25 MiB answers 413
  - A sync meeting a held repository lock runs once it is released
  - A source that holds the workspace is mirrored once, without it
  - A relative or symlinked workspace stores repo-relative file paths
  - A file nested 20,000 levels deep is skipped and the server stays up
VALIDATED
