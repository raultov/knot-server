#!/usr/bin/env bash
# The databases of the E2E suites, shared by every suite (issue #20).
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
# Ports, as published by tests/docker-compose.e2e.yml: Neo4j bolt 17687 and
# HTTP 17474, Qdrant REST 16333 and gRPC 16334, Jaeger OTLP 24317 and query
# 26686. Ports are probed with bash's /dev/tcp (no nc); Neo4j must also answer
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
#   e2e_jaeger_ready     true when Jaeger answers on 24317 and 26686
#
# A suite that cannot run its checks here (run_tracing_e2e.sh without a
# Jaeger) exits with E2E_SKIPPED (77); run_all_e2e.sh lists it as skipped.
#
# Needs tests/lib/neo4j_query.sh, sourced below.

# shellcheck source=SCRIPTDIR/neo4j_query.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/neo4j_query.sh"

E2E_COMPOSE_FILE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/docker-compose.e2e.yml"
E2E_DB_PORTS=(17687 17474 16333 16334)
E2E_QDRANT_HTTP="http://localhost:16333"
E2E_JAEGER_OTLP_PORT=24317
E2E_JAEGER_QUERY_PORT=26686
E2E_JAEGER_QUERY="http://localhost:$E2E_JAEGER_QUERY_PORT"
# shellcheck disable=SC2034 # read by the suites that source this file
E2E_SKIPPED=77

_E2E_RED='\033[0;31m'
_E2E_GREEN='\033[0;32m'
_E2E_NC='\033[0m'

e2e_db_external() {
    [ -n "${KNOT_E2E_EXTERNAL_DB:-}" ] && [ "$KNOT_E2E_EXTERNAL_DB" != "0" ]
}

e2e_port_open() {
    (exec 3<>"/dev/tcp/localhost/$1") 2>/dev/null
}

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
    echo -n "  Waiting for Neo4j (17687, 17474) and Qdrant (16333, 16334)..."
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
    e2e_port_open "$E2E_JAEGER_OTLP_PORT" &&
        e2e_port_open "$E2E_JAEGER_QUERY_PORT" &&
        curl -sf --max-time 10 "$E2E_JAEGER_QUERY/api/services" >/dev/null 2>&1
}
