#!/usr/bin/env bash
# The databases of the E2E suites, shared by every suite (issue #20), and the
# ports of a run. Each checkout has databases of its own, on ports nobody else
# listens on, so runs of several checkouts, knot's suites and the developer's
# databases can all be up on one machine.
#
# Docker mode (default): e2e_db_up recreates the stack of
# tests/docker-compose.e2e.yml (down -v, up -d) and e2e_db_down removes it.
#
# KNOT_E2E_EXTERNAL_DB=1: no Docker command at all. The suites use the Neo4j
# and Qdrant already up on the e2e ports (a CI service container, a sandbox,
# another host forwarded to them), empty them before testing and leave them
# running. run_all_e2e.sh runs every suite in this mode, against the stack it
# starts once (Docker mode) or checks once.
#
# Sourcing this file exports:
#   COMPOSE_PROJECT_NAME        knot-server-e2e-<checksum of the checkout's
#                               path>: the only project `docker compose`
#                               touches from here
#   KNOT_E2E_NEO4J_HTTP_PORT    the ports of the databases on localhost. One
#   KNOT_E2E_NEO4J_BOLT_PORT    already set is kept. The others are free ports
#   KNOT_E2E_QDRANT_REST_PORT   or, with KNOT_E2E_EXTERNAL_DB=1, 17474, 17687,
#   KNOT_E2E_QDRANT_GRPC_PORT   16333, 16334, 24317 and 26686
#   KNOT_E2E_JAEGER_OTLP_PORT
#   KNOT_E2E_JAEGER_QUERY_PORT
#   KNOT_E2E_SERVER_PORT        the first of 32 free ports for the servers and
#                               the git remotes a suite starts, kept if set
# and sets:
#   E2E_NEO4J_URI  E2E_QDRANT_URL (gRPC)  E2E_QDRANT_HTTP (REST)
#   E2E_JAEGER_OTLP  E2E_JAEGER_QUERY
#
# In Docker mode it exits when another run is using the databases of this
# checkout: starting them again would remove them under it. The servers a run
# starts hold the lock too, so one that a killed run left behind counts. (Not
# checked without `flock`, which macOS does not ship.)
#
# Ports are probed with bash's /dev/tcp (no nc); Neo4j must also answer
# `RETURN 1` over HTTP and Qdrant must list its collections.
#
# Functions:
#   e2e_db_external      true with KNOT_E2E_EXTERNAL_DB=1
#   e2e_port_open <port> true when something accepts connections on localhost:<port>
#   e2e_wait_port <port> <label> [max_wait_secs]
#   e2e_db_up            Docker mode: down -v + up -d; external: nothing
#   e2e_db_wait          wait until Neo4j and Qdrant answer (E2E_DB_TIMEOUT, default 180 s)
#   e2e_db_empty         delete every Neo4j node, index (but LOOKUP) and
#                        constraint, and every Qdrant collection
#   e2e_db_ready         e2e_db_wait, then e2e_db_empty in external mode
#   e2e_db_start         e2e_db_up + e2e_db_ready
#   e2e_db_down          Docker mode: down -v; external: nothing
#   e2e_jaeger_ready     true when Jaeger answers on its two ports
#   e2e_db_lane <n>      switch to another set of databases, for lane <n> of
#                        run_all_e2e.sh: the project gets the suffix -<n>, and
#                        the databases and servers free ports
#   e2e_db_down_all      Docker mode: remove the databases of this checkout,
#                        every lane's too
#
# A suite that cannot run its checks here (run_tracing_e2e.sh without a
# Jaeger) exits with E2E_SKIPPED (77); run_all_e2e.sh lists it as skipped.
#
# Needs tests/lib/neo4j_query.sh, sourced below.

# shellcheck disable=SC2034 # E2E_* are read by the suites that source this file

_E2E_TESTS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"

# shellcheck source=SCRIPTDIR/neo4j_query.sh
source "$_E2E_TESTS_DIR/lib/neo4j_query.sh"

e2e_db_external() {
    [ -n "${KNOT_E2E_EXTERNAL_DB:-}" ] && [ "$KNOT_E2E_EXTERNAL_DB" != "0" ]
}

e2e_port_open() {
    (exec 3<>"/dev/tcp/localhost/$1") 2>/dev/null
}

# The first of 40 free ports in a row: below those knot's suites pick (20000
# and up) and those the kernel gives to outgoing connections. Lane <n> looks at
# the ports that are its own in each range of 640, so that no two pick the same
# ones.
_e2e_free_ports() {
    local lane="${1:-1}" first port
    while :; do
        first=$((10000 + RANDOM % 15 * 640 + lane % 16 * 40))
        for ((port = first; port < first + 40; port++)); do
            e2e_port_open "$port" && continue 2
        done
        echo "$first"
        return
    done
}

COMPOSE_PROJECT_NAME="knot-server-e2e-$(printf '%s' "$_E2E_TESTS_DIR" | cksum | cut -d ' ' -f 1)"
export COMPOSE_PROJECT_NAME
E2E_COMPOSE_FILE="$_E2E_TESTS_DIR/docker-compose.e2e.yml"

_e2e_first=$(_e2e_free_ports)
if e2e_db_external; then
    : "${KNOT_E2E_NEO4J_HTTP_PORT:=17474}" "${KNOT_E2E_NEO4J_BOLT_PORT:=17687}"
    : "${KNOT_E2E_QDRANT_REST_PORT:=16333}" "${KNOT_E2E_QDRANT_GRPC_PORT:=16334}"
    : "${KNOT_E2E_JAEGER_OTLP_PORT:=24317}" "${KNOT_E2E_JAEGER_QUERY_PORT:=26686}"
else
    if command -v flock >/dev/null 2>&1; then
        exec 9>"$_E2E_TESTS_DIR/.e2e.lock"
        if ! flock -n 9; then
            echo "ERROR: another E2E run is using the databases of this checkout ($_E2E_TESTS_DIR)" >&2
            echo "       (a run or a server left behind: \`fuser -v $_E2E_TESTS_DIR/.e2e.lock\` lists it)" >&2
            exit 1
        fi
    fi
    : "${KNOT_E2E_NEO4J_HTTP_PORT:=$_e2e_first}" "${KNOT_E2E_NEO4J_BOLT_PORT:=$((_e2e_first + 1))}"
    : "${KNOT_E2E_QDRANT_REST_PORT:=$((_e2e_first + 2))}" "${KNOT_E2E_QDRANT_GRPC_PORT:=$((_e2e_first + 3))}"
    : "${KNOT_E2E_JAEGER_OTLP_PORT:=$((_e2e_first + 4))}" "${KNOT_E2E_JAEGER_QUERY_PORT:=$((_e2e_first + 5))}"
fi
: "${KNOT_E2E_SERVER_PORT:=$((_e2e_first + 8))}"
export KNOT_E2E_NEO4J_HTTP_PORT KNOT_E2E_NEO4J_BOLT_PORT
export KNOT_E2E_QDRANT_REST_PORT KNOT_E2E_QDRANT_GRPC_PORT
export KNOT_E2E_JAEGER_OTLP_PORT KNOT_E2E_JAEGER_QUERY_PORT
export KNOT_E2E_SERVER_PORT

# The addresses, from the ports.
_e2e_set_addresses() {
    E2E_DB_PORTS=(
        "$KNOT_E2E_NEO4J_BOLT_PORT" "$KNOT_E2E_NEO4J_HTTP_PORT"
        "$KNOT_E2E_QDRANT_REST_PORT" "$KNOT_E2E_QDRANT_GRPC_PORT"
    )
    E2E_NEO4J_URI="bolt://localhost:$KNOT_E2E_NEO4J_BOLT_PORT"
    E2E_QDRANT_URL="http://localhost:$KNOT_E2E_QDRANT_GRPC_PORT"
    E2E_QDRANT_HTTP="http://localhost:$KNOT_E2E_QDRANT_REST_PORT"
    E2E_JAEGER_OTLP="http://localhost:$KNOT_E2E_JAEGER_OTLP_PORT"
    E2E_JAEGER_QUERY="http://localhost:$KNOT_E2E_JAEGER_QUERY_PORT"
}
_e2e_set_addresses
E2E_SKIPPED=77

_E2E_RED='\033[0;31m'
_E2E_GREEN='\033[0;32m'
_E2E_NC='\033[0m'

e2e_wait_port() {
    local port="$1" label="$2" max_wait="${3:-60}" _
    echo -n "  Waiting for $label (port $port)..."
    for _ in $(seq 1 "$max_wait"); do
        if e2e_port_open "$port"; then
            echo -e " ${_E2E_GREEN}ready${_E2E_NC}"
            return 0
        fi
        sleep 1
    done
    echo -e " ${_E2E_RED}timeout${_E2E_NC}"
    return 1
}

e2e_db_up() {
    if e2e_db_external; then
        echo "  KNOT_E2E_EXTERNAL_DB=1 — using the Neo4j and Qdrant already up on the e2e ports"
        return 0
    fi
    docker compose -f "$E2E_COMPOSE_FILE" down -v 2>/dev/null || true
    docker compose -f "$E2E_COMPOSE_FILE" up -d
}

e2e_db_lane() {
    local first
    first=$(_e2e_free_ports "$1")
    export COMPOSE_PROJECT_NAME="$COMPOSE_PROJECT_NAME-$1"
    export KNOT_E2E_NEO4J_HTTP_PORT=$first KNOT_E2E_NEO4J_BOLT_PORT=$((first + 1))
    export KNOT_E2E_QDRANT_REST_PORT=$((first + 2)) KNOT_E2E_QDRANT_GRPC_PORT=$((first + 3))
    export KNOT_E2E_JAEGER_OTLP_PORT=$((first + 4)) KNOT_E2E_JAEGER_QUERY_PORT=$((first + 5))
    export KNOT_E2E_SERVER_PORT=$((first + 8))
    _e2e_set_addresses
}

e2e_db_down_all() {
    local project
    e2e_db_external && return 0
    for project in $(docker compose ls -aq --filter "name=^$COMPOSE_PROJECT_NAME(-[0-9]+)?\$"); do
        # Without a grace period (-t 0): their data goes with them.
        COMPOSE_PROJECT_NAME="$project" docker compose -f "$E2E_COMPOSE_FILE" \
            down -v --remove-orphans -t 0 &
    done
    wait
}

e2e_db_down() {
    e2e_db_external && return 0
    docker compose -f "$E2E_COMPOSE_FILE" down -v >/dev/null 2>&1 || true
}

_e2e_db_answers() {
    local port
    for port in "${E2E_DB_PORTS[@]}"; do
        e2e_port_open "$port" || return 1
    done
    [ "$(neo4j_query_value 'RETURN 1' 2>/dev/null)" = "1" ] || return 1
    curl -sf --max-time 10 "$E2E_QDRANT_HTTP/collections" >/dev/null 2>&1
}

e2e_db_wait() {
    local timeout="${E2E_DB_TIMEOUT:-180}" elapsed=0 port
    echo -n "  Waiting for Neo4j ($KNOT_E2E_NEO4J_BOLT_PORT, $KNOT_E2E_NEO4J_HTTP_PORT) and Qdrant ($KNOT_E2E_QDRANT_REST_PORT, $KNOT_E2E_QDRANT_GRPC_PORT)..."
    while ! _e2e_db_answers; do
        if [ "$elapsed" -ge "$timeout" ]; then
            echo -e " ${_E2E_RED}timeout after ${timeout}s${_E2E_NC}"
            for port in "${E2E_DB_PORTS[@]}"; do
                e2e_port_open "$port" || echo "  ERROR: nothing listens on localhost:$port" >&2
            done
            neo4j_query_value 'RETURN 1' >/dev/null || true
            curl -sS --max-time 10 -o /dev/null "$E2E_QDRANT_HTTP/collections" ||
                echo "  ERROR: Qdrant does not answer on $E2E_QDRANT_HTTP" >&2
            return 1
        fi
        sleep 2
        elapsed=$((elapsed + 2))
        echo -n "."
    done
    echo -e " ${_E2E_GREEN}ready${_E2E_NC}"
}

# Backticks in a Neo4j name are escaped by doubling them.
_e2e_neo4j_name() {
    printf "\`%s\`" "${1//\`/\`\`}"
}

e2e_db_empty() {
    local name names body left

    echo -n "  Emptying Neo4j and Qdrant..."
    neo4j_query_value 'MATCH (n) DETACH DELETE n' >/dev/null || return 1
    names=$(neo4j_query_rows 'SHOW CONSTRAINTS YIELD name RETURN name') || return 1
    while IFS= read -r name; do
        [ -n "$name" ] || continue
        neo4j_query_value "DROP CONSTRAINT $(_e2e_neo4j_name "$name") IF EXISTS" >/dev/null || return 1
    done <<<"$names"
    # LOOKUP indexes are Neo4j's own token indexes; every other index (the
    # server's entity_repo_fqn included) must be recreated by the server.
    names=$(neo4j_query_rows "SHOW INDEXES YIELD name, type WHERE type <> 'LOOKUP' RETURN name") || return 1
    while IFS= read -r name; do
        [ -n "$name" ] || continue
        neo4j_query_value "DROP INDEX $(_e2e_neo4j_name "$name") IF EXISTS" >/dev/null || return 1
    done <<<"$names"

    if ! body=$(curl -sS -f --max-time 30 "$E2E_QDRANT_HTTP/collections" 2>&1); then
        echo -e " ${_E2E_RED}failed${_E2E_NC}" >&2
        echo "  ERROR: cannot list the Qdrant collections: $body" >&2
        return 1
    fi
    names=$(jq -r '.result.collections[].name' <<<"$body") || return 1
    while IFS= read -r name; do
        [ -n "$name" ] || continue
        if ! body=$(curl -sS -f --max-time 60 -X DELETE \
            "$E2E_QDRANT_HTTP/collections/$(jq -rn --arg n "$name" '$n | @uri')" 2>&1); then
            echo -e " ${_E2E_RED}failed${_E2E_NC}" >&2
            echo "  ERROR: cannot delete the Qdrant collection '$name': $body" >&2
            return 1
        fi
    done <<<"$names"

    left=$(neo4j_query_value 'MATCH (n) RETURN count(n)') || return 1
    left="$left nodes, $(neo4j_query_value "SHOW INDEXES YIELD type WHERE type <> 'LOOKUP' RETURN count(*)") indexes"
    left="$left, $(neo4j_query_value 'SHOW CONSTRAINTS YIELD name RETURN count(*)') constraints"
    body=$(curl -sS -f --max-time 30 "$E2E_QDRANT_HTTP/collections" 2>&1) || body=""
    left="$left, $(jq -r '.result.collections | length' <<<"$body" 2>/dev/null) collections"
    if [ "$left" != "0 nodes, 0 indexes, 0 constraints, 0 collections" ]; then
        echo -e " ${_E2E_RED}failed${_E2E_NC}" >&2
        echo "  ERROR: the databases are not empty: $left" >&2
        return 1
    fi
    echo -e " ${_E2E_GREEN}done${_E2E_NC}"
}

e2e_db_ready() {
    e2e_db_wait || return 1
    if e2e_db_external; then
        e2e_db_empty || return 1
    fi
}

e2e_db_start() {
    e2e_db_up || return 1
    e2e_db_ready
}

e2e_jaeger_ready() {
    e2e_port_open "$KNOT_E2E_JAEGER_OTLP_PORT" &&
        e2e_port_open "$KNOT_E2E_JAEGER_QUERY_PORT" &&
        curl -sf --max-time 10 "$E2E_JAEGER_QUERY/api/services" >/dev/null 2>&1
}
