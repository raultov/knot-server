---
name: knot-server-index
description: Register the current working directory in knot-server, or re-index it if it is already registered, then wait until it is indexed. Use when the user asks to index, re-index, sync or add the current repository or project to knot-server (or runs /knot-server-index).
---

# Index the current repository in knot-server

Registers the current directory as a local repository (the server mirrors its
working tree, so uncommitted changes are indexed too) or syncs it if it is
already registered. For any other repository operation, use the
`knot-server-repos` skill.

All calls use `"${KNOT_SERVER_URL:-http://localhost:3000}"`. If one fails with
connection refused or a timeout, stop and ask the user which host and port
knot-server runs on (default `3000`), export `KNOT_SERVER_URL` and retry.

## 1. Check the server

```bash
curl -sS "${KNOT_SERVER_URL:-http://localhost:3000}/api/health" | jq '{status, neo4j, qdrant, workspace_dir}'
```

If `status` is `degraded`, Neo4j or Qdrant does not answer (`neo4j_error` /
`qdrant_error` say why) and indexing would fail: stop and tell the user.

## 2. Find out whether this directory is registered

```bash
REPO_PATH="$(pwd)"
curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos" \
  | jq -r --arg url "$REPO_PATH" '.repositories[] | select(.url == $url) | "\(.id) \(.status)"'
```

- No output: not registered, go to step 3.
- One line: note the id (`REPO_ID`) and go to step 4, whatever the status.

## 3. Register

```bash
curl -fsS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos" \
  -H "Content-Type: application/json" \
  -d "$(jq -n --arg url "$REPO_PATH" '{url: $url}')" | jq
```

Expect `202`; take `REPO_ID` from the `id` field. Do not send `auth_type` for a
local path. A `400` saying the path does not exist usually means knot-server runs
in Docker and cannot see this directory: it must be mounted in the container at
the same path (see `KNOT_LOCAL_REPOS_DIR` in the knot-server README). Tell the
user instead of retrying. Go to step 5.

## 4. Re-index (already registered)

```bash
curl -fsS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/$REPO_ID/sync" | jq -r .message
```

If a job is already running, the sync is deferred and runs right after it, so it
is never lost. Note `last_indexed` before syncing to recognise the new run.

## 5. Wait until indexed

```bash
for i in $(seq 1 360); do
  R=$(curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/$REPO_ID")
  STATUS=$(printf '%s' "$R" | jq -r .status)
  case "$STATUS" in
    indexed) printf '%s\n' "$R" | jq '{id, status, last_indexed}'; break ;;
    error)   printf '%s\n' "$R" | jq '{id, status, last_error}'; break ;;
    *)       curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/$REPO_ID/progress" \
               | jq -r '"\(.status) \(.stage) \(.stage_percent // .percent_complete)%"'; sleep 5 ;;
  esac
done
```

`stage_percent` is the current stage's own percentage: files parsed while
`parsing`, entities written while `ingesting`, relationships created while
`resolving_references`. knot-server 0.16.1 and earlier lack it, and the loop
prints the whole run's `percent_complete` instead.

A first index of a large repository can take several minutes. When re-indexing,
wait until `last_indexed` changes and `resync_pending` is `false`: the status may
still read `indexed` from the previous run right after the sync.

On `error`, show the user `last_error`; the `knot-server-repos` skill lists the
usual causes.

## 6. Report

Tell the user the repository id and that it is indexed. If the knot-server MCP
tools are available, confirm with `list_repositories` (or a quick
`search_hybrid_context` on `REPO_ID`); otherwise the REST equivalent is:

```bash
curl -fsS -G --data-urlencode "q=main entry point" --data-urlencode "max_results=3" \
  "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/$REPO_ID/search" \
  | jq '.[] | {name, file_path, start_line}'
```
