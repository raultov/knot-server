---
name: knot-server-ops
description: Check the health of a knot-server node or cluster and troubleshoot it - reachability, indexing queue and progress, server logs filtered by service, Prometheus metrics, repositories stuck in cloning/pulling/indexing, stale locks, multi-node deployments, embedding model mismatches, and whether the /mcp endpoint answers. Use when the user asks whether knot-server is up, why indexing is slow or stuck, what the server is doing, or why the MCP tools return nothing.
---

# knot-server operations

Health checks and troubleshooting over the REST API. None of this is exposed
through `/mcp`. To change repositories (register, sync, delete), use the
`knot-server-repos` skill.

All examples use `"${KNOT_SERVER_URL:-http://localhost:3000}"`. If a call fails
with connection refused or a timeout, ask the user for the host and port (default
`3000`, env `KNOT_SERVER_PORT`) and export `KNOT_SERVER_URL` before retrying.
Never expose these endpoints publicly: the API has no authentication and the logs
contain repository URLs, paths and git output.

## 1. Is the node up?

```bash
curl -sS -w '\nHTTP %{http_code}\n' "${KNOT_SERVER_URL:-http://localhost:3000}/api/health"
```

Returns `status`, `neo4j` and `qdrant` (`ok` or `error`), `uptime_seconds`,
`queue_capacity` (free slots in the indexing queue), `repositories_total`,
`repositories_cloning`/`_pulling`/`_indexing`, `workspace_dir`, and the embedding
setup: `embed_model`, `embed_dim`, `qdrant_collection`. Each request checks that
Neo4j answers a query and that Qdrant holds the collection, within 3 s each
(knot-server 0.18.0 and later; earlier versions always say `ok`).

| Symptom | Meaning |
|---|---|
| connection refused / timeout | Server down or wrong host/port. |
| HTTP 503, `status` is `degraded` | Neo4j or Qdrant does not answer: `neo4j_error` / `qdrant_error` say why. Jobs and queries fail until it is back. |
| other HTTP 5xx | A proxy in front of the node, or the node itself, failed: read the logs. |
| `queue_capacity` is `0` | Queue full: new jobs get `429`. Wait, or raise `KNOT_SERVER_QUEUE_CAPACITY`. |

## 2. What is being indexed?

```bash
curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/progress" \
  | jq '.repos[] | {repo_id, status, stage, stage_percent, percent_complete, error}'
```

One entry per repository: live progress for running jobs, and the failure reason
in `error` for repositories in `error`. Progress is shared through the workspace,
so any node reports jobs running on another node.

## 3. Server logs

The server keeps the most recent log lines in memory (`KNOT_SERVER_LOG_BUFFER_LINES`,
default 2000). The `/graph` page shows them in its footer **Logs** panel.

```bash
# Last 100 lines from the indexing worker
curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/logs?service=worker&limit=100" \
  | jq -r '.lines[] | "\(.timestamp) \(.level) [\(.service)] \(.repo_id // "-") \(.message)"'

# Follow live (Server-Sent Events)
curl -fsSN "${KNOT_SERVER_URL:-http://localhost:3000}/api/logs/stream?service=worker"
```

Services: `api`, `webhook`, `mcp`, `worker` (clone, pull, locks), `scheduler`,
`pipeline` (knot indexing), `db` (Neo4j/Qdrant), `other`. Omit `service` for all
lines. Filter one repository with `jq '.lines | map(select(.repo_id == "REPO_ID"))'`.
The buffer is per node and is lost on restart; for older history use the
container logs (`docker logs`, `kubectl logs`).

## 4. Metrics

```bash
curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/metrics" \
  | grep -E '^knot_(repositories_by_status|queue_available_capacity|indexing_jobs_total|indexing_last_success_timestamp_seconds|build_info)'
```

`404` means `KNOT_SERVER_METRICS_ENABLED=false`.

## 5. Is /mcp working?

```bash
curl -fsS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/mcp" \
  -H 'Content-Type: application/json' -H 'Accept: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' \
  | jq -r '.result.tools[].name'
```

Expect the read tools (`search_hybrid_context`, `find_callers`, `explore_file`,
`list_files`, `list_endpoints`, `list_repo_dependencies`, `list_repositories`).
`404` means `KNOT_SERVER_MCP_ENABLED=false`. `GET /mcp` answering `405` is
correct (the endpoint is stateless). If the tools work but return nothing for a
repository, check that its status is `indexed` (step 2) and that no `Vector check`
warning names it (step 6).

## 6. Stuck or slow repositories

The server heals itself; check before intervening:

- A repository in `cloning`/`pulling`/`indexing` whose lock no live worker holds
  (its node crashed) is re-queued after two consecutive checks
  (`KNOT_SERVER_STUCK_CHECK_INTERVAL_SECS`, default 60 s).
- A repository still `queued` on a node that died is not re-queued by itself. Sync it on
  a live node (knot-server 0.26.0; an earlier one answers `already queued` and runs
  nothing), or start a node.
- A lock file older than `KNOT_SERVER_STALE_LOCK_TIMEOUT_SECS` (default 1 h) that
  nobody holds, on a repository still in `cloning`/`pulling`/`indexing`, is removed
  and the repository re-queued. Every finished job leaves its lock file behind; on
  an idle repository that file is harmless and left alone. Locks live in
  `<workspace>/.locks/<repo_id>.lock`; a lock still held by a running job is never
  removed, whatever its age. Do not delete lock files by hand while a node runs.
- Repositories not indexed for `KNOT_SERVER_MAX_INDEX_AGE_SECS` (default 24 h) are
  re-synced by the scheduler, whose first pass runs at startup. With
  `KNOT_SERVER_CHANGE_CHECK_INTERVAL_SECS` set (knot-server 0.19.0), an `indexed`
  repository is also synced when its source changed: look for `changed since its
  last sync` and `cannot read the source` in the `scheduler` service's logs.
- An `indexed` repository whose vectors are gone from Qdrant (its data was lost) is
  synced at startup or on the next poll (`KNOT_SERVER_POLL_INTERVAL_SECS`, default
  1 h), one repository at a time per node; versions up to 0.26.0 leave it to the
  24 h rule. `Vector check` warnings in the `scheduler` service's logs name each
  repository without vectors and say what brings them back.

If a repository stays in progress: compare `stage_percent` and its counters
(`entities_ingested`/`total_entities`, `relationships_created`/`total_relationships`)
across a few minutes (step 2) and read `service=worker` and `service=pipeline` logs for it
(step 3). A large first index can take a long time. A sync requested meanwhile is
not lost: it runs when the job ends (`resync_pending: true` on the repository).

## 7. Multi-node clusters

All nodes share one workspace (NFS/EFS) and the same Neo4j and Qdrant. Any node
can serve any request; the file lock ensures one node indexes a repository at a
time. Each node has its own queue, log buffer and metrics, so check
`/api/health`, `/api/logs` and `/metrics` per node (through each node's address,
not the load balancer). Registry and progress are shared, so any node answers
those.

## 8. Embedding model mismatches

`embed_model`, `embed_dim` and `qdrant_collection` in `/api/health` show what the
node uses. Every node must use the same model. At startup the server refuses to
run if the configured model cannot write into the existing collection (the error
names the collection, both dimensions and the fix), and warns about repositories
indexed with another model: those are invisible to semantic search until
re-indexed (`knot-server-repos`). Switching models means re-indexing every
repository.
