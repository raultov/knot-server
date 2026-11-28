# Knot-Server Repos: Repository Lifecycle Management

**Endpoints:** `GET/POST/DELETE /api/repos`, `GET /api/repos/{id}`, `POST /api/repos/{id}/sync`, `POST /api/webhook/{id}`

> **MCP note:** `list_repositories` is equivalent to `GET /api/repos`. The
> mutating operations here — register (`POST /api/repos`), sync
> (`POST /api/repos/{id}/sync`) and delete (`DELETE /api/repos/{id}`) — have
> **no MCP tool**; `/mcp` exposes read tools only.

## Step 0: Preflight

You can run `GET /api/repos` as part of the `[[preflight]]` check to see what
is indexed. To use the other endpoints here, the server must be reachable.

## Purpose

List registered repositories, check their indexing status, register new ones,
trigger manual syncs, or remove them. 

## 1. List Repositories

```bash
curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos" | jq
```

Returns a list of `RepoEntry` objects:
```json
{
  "repositories": [
    {
      "id": "knot-server",
      "url": "https://github.com/raultov/knot-server.git",
      "branch": "master",
      "status": "indexed",
      "last_indexed": "2026-06-14T08:31:22Z"
    }
  ]
}
```

### Status Values
- `indexed`: Ready for queries (search, callers, etc).
- `pending`: Registered, waiting to clone.
- `cloning`: Git clone in progress.
- `pulling`: Git fetch in progress.
- `indexing`: Qdrant/Neo4j ingestion in progress.
- `error`: Last run failed.

## 2. Get Single Repository

```bash
curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/my-app" | jq
```

Returns detailed information about the repo, including its local workspace path,
`last_error` (why the last job failed, while `status == "error"`) and
`resync_pending` (a sync will run once the current job ends). The webhook secret
is never returned; `has_webhook_secret` says whether one is set.

## 3. Register a New Repository

```bash
curl -fsS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos" \
  -H "Content-Type: application/json" \
  -d '{
    "url": "git@github.com:user/my-app.git",
    "branch": "main"
  }' | jq
```

The server queues a clone + index job. **The endpoint is idempotent** — if
the repo already exists, it is re-registered (cleaned up and cloned from
scratch).

### Parameters
- `url` (required): Git URL or **local absolute path** (e.g. `/home/user/code`).
  Local paths are mirrored without git, picking up uncommitted changes.
- `branch` (optional, default "main"): Branch to clone.
- `auth_type` (optional): `"ssh"` or `"https"` (plain strings — no nested object).
  Inferred from the URL when omitted. A value that contradicts the URL
  (`"ssh"` with `https://`, `"https"` with `git@host:path`) is rejected with 400.
  Private repositories need an SSH URL.

The repository id is derived from the URL (`my-app` here); there is no `name` field.
- `webhook_secret` (optional): Secret for the webhook endpoint.

## 4. Trigger Manual Sync

```bash
curl -fsS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/my-app/sync" | jq
```

Queues a `git fetch` (or local mirror update) + incremental re-index. Returns
HTTP 202 Accepted. If a job is already running, the sync runs once it ends (the
status keeps showing the running job and `resync_pending` is `true`).

## 5. Delete a Repository

```bash
curl -fsS -X DELETE "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/my-app" | jq
```

Removes the repo from the registry, deletes its local workspace, and fires a
background job to wipe its data from Qdrant and Neo4j.

## 6. Webhooks (Git Providers)

`POST /api/webhook/{id}`

Used by GitHub, GitLab, and Bitbucket to trigger syncs on a `push` to the
tracked branch; other events (e.g. GitHub's `ping`) answer 200 and sync nothing.
Requires the `webhook_secret` to be set during registration. You generally
don't call this directly, but you can configure the Git provider to hit this URL.

## Connection-Error Footnote

⚠️ **If the call returns connection refused / timeout / network error, stop
and ask the user:**
> *"knot-server is not responding at `${KNOT_SERVER_URL:-http://localhost:3000}`.
> What port is it running on? (default 3000, env `KNOT_SERVER_PORT`,
> CLI flag `--port`)."*

Then re-export `KNOT_SERVER_URL` and retry.
