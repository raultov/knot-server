---
name: knot-server-repos
description: Register, re-register, sync and delete repositories in a knot-server cluster, check their indexing status and failure reason, and set up Git provider webhooks. Use when the user wants to add a repository to knot-server, re-index or remove one, find out why a repository is in `error`, or configure GitHub/GitLab/Bitbucket webhooks. Not for searching code (use the knot-server MCP tools for that).
---

# knot-server repositories

Repository lifecycle over the knot-server REST API. These operations mutate the
cluster and have **no MCP tool** (`/mcp` is read-only), so they go through `curl`.

All examples use `"${KNOT_SERVER_URL:-http://localhost:3000}"`. If a call fails
with connection refused or a timeout, ask the user for the host and port (default
`3000`, env `KNOT_SERVER_PORT`) and export `KNOT_SERVER_URL` before retrying.

## List and inspect

```bash
curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos" \
  | jq '.repositories[] | {id, status, branch, last_indexed, last_error, resync_pending}'

curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/REPO_ID" | jq
```

Each repository carries:

| Field | Meaning |
|---|---|
| `status` | `pending`, `queued`, `cloning`, `pulling`, `indexing`, `indexed` or `error` |
| `last_indexed` | Time of the last successful index (kept across re-registrations) |
| `last_error` | Why the last job failed, until a later job succeeds |
| `resync_pending` | A sync was requested while a job was running; it runs when the job ends |
| `clean_pending` | A clean sync has not completed yet; the next job rebuilds the index from every file |
| `last_full_rebuild_knot_version` | knot version of the last rebuild from scratch (clean sync, or the clone of a registration); `null` when unknown, or once a rebuild has begun deleting the index and has not completed |
| `has_webhook_secret` | Whether a webhook secret is set (the secret itself is never returned) |

Only `indexed` repositories return complete results from the MCP tools.

## Register (or re-register)

```bash
curl -fsS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos" \
  -H "Content-Type: application/json" \
  -d '{"url": "git@github.com:owner/repo.git", "branch": "main"}' | jq
```

| Field | Required | Notes |
|---|---|---|
| `url` | yes | SSH URL, `https://` URL, or an absolute local path. The id is derived from the last path segment (`repo` above); for a path ending in `/.git`, from the directory holding it. There is no `name` field. |
| `branch` | no | Default `main`. Must exist on the remote. For a local working tree it only filters webhook pushes. |
| `auth_type` | no | `ssh` or `https`. Inferred from the URL when omitted; a value that contradicts the URL returns `400`. Ignored for local paths. |
| `webhook_secret` | no | Needed for `POST /api/webhook/{id}`. |

- Expect `202`. The message says whether it was a new registration or a re-registration.
- **Private repositories need an SSH URL** and the server's SSH key: an `https://`
  URL fails with `could not read Username`, because the server has no HTTPS credentials.
- **Local paths** are mirrored without git, so uncommitted changes are indexed. With
  Docker, the path must exist inside the container (see `KNOT_LOCAL_REPOS_DIR`). A
  path that does not exist returns `400`. In a `file://` URL, `%20` is a space
  (knot-server 0.28.6).
- **The mirror follows whatever branch the working tree has checked out.** To index
  one branch of a local repository instead, register its `.git` path with that
  `branch`: it is cloned like a bare repository, so only that branch's commits are
  indexed. It shares the working tree's id, so it replaces a registration of the
  working tree. Since knot-server 0.21.0 that switch, and the one back, keeps the
  index: only the files whose content differs are indexed again. Until its job
  succeeds, re-registering the same URL (e.g. with a corrected `branch`) or a sync
  keeps it too; to force a rebuild meanwhile, delete and register again. When git
  answers `detected dubious ownership` on a native server run by a service account
  that does not own the files, the operator must add a `safe.directory` exception for
  that account; the Docker image already allows it.
- **Re-registering** an existing id re-clones from scratch (except the switch between a
  working tree and its `.git` above), but only after the worker has checked the source
  is reachable (`git ls-remote`). If it is not, the job ends in `error` and the
  previous index is kept. A re-registration while a job is running does not interrupt
  it; the new clone runs afterwards.
- `429` means the indexing queue is full (`KNOT_SERVER_QUEUE_CAPACITY`): retry later.

## Wait for indexing

Poll every 5 seconds until the status is `indexed` or `error`:

```bash
curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/REPO_ID" \
  | jq '{status, last_indexed, last_error, resync_pending}'
curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/REPO_ID/progress" | jq
```

`progress` shows the stage (`discovering`, `parsing`, `ingesting`, `resolving_references`, …),
the stage's own `stage_percent`, the whole run's `percent_complete`, and the file, entity and
relationship counters while the job runs.

## Sync (incremental re-index)

```bash
curl -fsS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/REPO_ID/sync" | jq
```

Always `202`; read the message:

- `Sync job enqueued`: it will run shortly.
- `... already queued`: a queued job covers it. Since knot-server 0.26.0 that job is on
  the node you asked; one queued on another node, which may be dead, does not stop
  yours from being enqueued.
- `... deferred`: a job is running; the status keeps showing it, `resync_pending`
  is `true`, and one extra sync runs when it ends (several requests collapse into one).

A sync on a repository whose checkout is missing falls back to a fresh clone. Since
knot-server 0.26.0 so does one whose checkout is incomplete, or a clone of another URL
than the registered one (a re-registration to a new URL that failed): the sync reads
the registered `url`, never the old one.
To detect completion, compare `last_indexed` before and after: right after the
`202` the status may still read `indexed` from the previous run.

Register and sync libraries before the repositories that use them. A declaration added
to a library after a consumer was indexed gets that consumer's callers only once the
calling file is indexed again, or with a clean sync of the consumer: a sync of the
library, or of the unchanged consumer, does not link them.

## Clean sync (rebuild the index from scratch)

```bash
curl -fsS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/REPO_ID/sync?clean=true" | jq
```

Fetches the existing checkout, then deletes the repository's index and re-indexes
every file, keeping the registration and webhook secret. Use it after a knot upgrade
whose fixes only reach re-indexed files, or to drop stale entities a sync leaves.
Other repositories' calls into it are kept (knot-server 0.18.0); a re-registration
(other than the switch between a working tree and its `.git`) drops them until each
consumer is clean-synced. Search and callers are partial for the repository until it
completes: confirm with the user first.

- `403`: the server does not allow it; it needs `KNOT_SERVER_ALLOW_CLEAN_SYNC=true`.
- `409`: no checkout to rebuild from (or not in the workspace): re-register instead.
- `clean_pending` stays `true` until a clean pass succeeds. A failed one is retried by
  the next job; fix the cause in `last_error` and sync again.
- After an upgrade note asks for clean syncs, the repositories whose
  `last_full_rebuild_knot_version` is not the new knot version still need one:

  ```bash
  curl -fsS "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos" \
    | jq -r '.repositories[] | "\(.id) \(.last_full_rebuild_knot_version // "unknown")"'
  ```

### Clean-sync every outdated repository

When an upgrade note asks for many clean syncs, one request does them in the right
order, each library before its consumers. Show the user the plan first:

```bash
curl -sS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/api/sync/outdated?repo=all&dry_run=true" \
  | jq '{knot_version, repositories, cycles}'
```

`repo` takes ids (`repo=a,b`) or `all`. When the upgrade note names some languages only,
pick the ids from the plan (knot-server 0.28.1): `extensions` counts the files of each
repository's last index (`{"java": 120, "ts": 34}`), and is `null` when unknown, so keep
those too. `last_full_rebuild_knot_version` shows which ones also missed an earlier rebuild.

```bash
curl -sS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/api/sync/outdated?repo=all&dry_run=true" \
  | jq -r '[.repositories[] | select(.state != "skipped")
      | select(.extensions == null or any(.extensions | keys[]; IN("ts", "tsx"))) | .id] | join(",")'
```

Once the user confirms, send it without
`dry_run` (`202`), then poll the **same node** until `finished_at` is set:

```bash
curl -sS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/api/sync/outdated?repo=all" | jq .run_id
curl -sS "${KNOT_SERVER_URL:-http://localhost:3000}/api/sync/outdated" \
  | jq '{finished_at, repositories: [.repositories[] | select(.state != "done")], possible_follow_ups}'
```

- `failed` gives the `reason`; `blocked` names the library to fix first (`blocked_by`).
  Fix the cause and send the request again: what is done is skipped.
- `possible_follow_ups` (knot-server 0.28.3, `null` until the run has ended) lists the
  consumers rebuilt before a library newly linked to them, which may miss calls into it:
  clean-sync each `consumer`. The same bulk request does not, since it skips them.
- `403`: as for a clean sync. `409`: a run is active on some node, or the job queue
  holds a single job. `503`: Neo4j does not answer. `404` on the GET: this node has no run.
- A run ends with its node: after a restart, send the request again.

## Delete

```bash
curl -fsS -X DELETE "${KNOT_SERVER_URL:-http://localhost:3000}/api/repos/REPO_ID" | jq
```

Removes the registry entry, the local checkout, the progress snapshot and its
Qdrant and Neo4j data. Irreversible: confirm with the user first. A job already
running for it is not stopped: the node running it removes what it wrote once it
ends. Wait for that before registering the same repository again.

`503` means Neo4j or Qdrant is down, or failed halfway: the repository is still
registered. Repeat the DELETE once `GET /api/health` answers `200`. Up to 0.27.0 it
answered `200` and left the data of the store that was down.

## Diagnose a repository in `error`

Read `last_error` first. Common causes:

| `last_error` contains | Fix |
|---|---|
| `could not read Username` | Private repo registered with `https://`: re-register with the SSH URL. |
| `Permission denied (publickey)` / `Host key verification failed` | The server's SSH key or `known_hosts` is missing or not authorised for that repo. |
| `branch 'X' not found` | Re-register with the right `branch`. |
| `is unreachable` / `gave no answer within 30s` | Network, DNS, a wrong URL or a host that never replies. A previously indexed repo keeps its index. |
| `cannot read the checkout` | The workspace's storage failed, or the checkout is damaged. A previously indexed repo keeps its index. Sync again, and if that fails too, re-register the repository to clone it again. |
| `cannot lock` | The server cannot write `<workspace>/.locks/` (permissions, storage), or the name of the lock file is too long: then delete the repository and register it from a directory with a shorter name. |
| `local source path ... does not exist` | The local path was moved or is not mounted in the container. |
| `panicked` | A bug, in knot as a rule, with the source of this repository; the jobs of the others go on. The server's stderr (`docker logs`) tells where: report it in https://github.com/raultov/knot/issues, and sync again with a version that fixes it. |
| an embedding model / dimension mismatch | The index was built with another model; see the `knot-server-ops` skill. |

After fixing the cause, run a sync (same configuration) or re-register (new URL,
branch or auth). For more context, read the worker logs (`knot-server-ops` skill).

## Webhooks

Point the provider at `POST ${KNOT_SERVER_URL}/api/webhook/REPO_ID`, with the
`webhook_secret` given at registration and the `application/json` content type.
Only `/api/webhook/` should be reachable from the internet; the rest of the API has
no authentication.

Only a push to the tracked ref syncs: `refs/heads/<branch>` when the checkout
tracks a branch, `refs/tags/<branch>` when it tracks a tag. Before the first clone,
for a local source's mirror, or when the checkout cannot be read, either one does:

| Provider | Event header | Syncs on |
|---|---|---|
| GitHub | `X-GitHub-Event` | `push` |
| GitLab | `X-Gitlab-Event` | `Push Hook`, `Tag Push Hook` |
| Bitbucket | `X-Event-Key` | `repo:push` (a `push.changes[].new.name` equal to the branch, of the tracked `new.type` when given) |

Responses: `202` sync requested (same outcomes as a manual sync), `200` event
ignored (e.g. `ping`, another branch) with the reason in `message`, `401` wrong or
missing signature, or no secret configured.

Test without pushing (GitHub signature):

```bash
BODY='{"ref":"refs/heads/main"}'
SIG=$(printf '%s' "$BODY" | openssl dgst -sha256 -hmac "$WEBHOOK_SECRET" | sed 's/^.* //')
curl -sS -X POST "${KNOT_SERVER_URL:-http://localhost:3000}/api/webhook/REPO_ID" \
  -H "Content-Type: application/json" -H "X-GitHub-Event: push" \
  -H "X-Hub-Signature-256: sha256=$SIG" -d "$BODY"
```

Pushes that never arrive are still picked up by the scheduler, which re-indexes
repositories older than `KNOT_SERVER_MAX_INDEX_AGE_SECS` (24 h by default), and
by the change check when `KNOT_SERVER_CHANGE_CHECK_INTERVAL_SECS` is set (knot-server
0.19.0), which syncs a repository soon after its source changes.
