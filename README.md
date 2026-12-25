# knot-server

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-2024-brightgreen.svg)](https://www.rust-lang.org)

**knot-server** is a distributed REST API and background task scheduler for managing and indexing Git repositories across a cluster. It sits on top of the core [knot](https://github.com/raultov/knot) indexing engine, transforming it from a single-machine CLI tool into a highly available, cluster-aware enterprise service.

See [CHANGELOG.md](CHANGELOG.md) for the full version history.

**knot-server** and the [knot](https://github.com/raultov/knot) indexing engine are in **beta**. Expect rough edges, occasional breaking changes, and indexing quirks as we approach a stable 1.0 release.

> ⚠️ **Upgrading to knot 1.22.0 — rebuild the affected repos.** A sync
> re-indexes only the files that changed, so until their files change, Rust
> repositories keep the old FQNs of methods in `impl` blocks of child modules,
> and Java/Kotlin repositories keep routes and HTTP client links read from
> gitignored or symlinked files. Rebuild each one from scratch with a
> [clean sync](#-clean-sync) (`POST /api/repos/{id}/sync?clean=true`). See the
> [CHANGELOG](CHANGELOG.md).
>
> ⚠️ **Upgrading to v0.16.0 (knot 1.23.0) — rebuild the affected repos.** Two
> kinds of repositories need a rebuild, with a [clean sync](#-clean-sync):
> - every repository indexed under a relative `KNOT_WORKSPACE_DIR`, or one reached
>   through a symlink, which stored its file paths with the workspace in front;
> - Rust and C++ repositories, which get corrected FQNs.
>
> A repository registered with an empty `webhook_secret` no longer accepts webhooks
> until it is registered again with a real secret.
>
> ⚠️ **Upgrading to knot 1.24.2 — rebuild Java, Kotlin, Groovy and Python repos.**
> - Java, Kotlin and Python: a member of a nested class now carries every class
>   around it in its FQN (`Outer.method` becomes `Outer.Inner.method`), and a nested
>   Python class is `Outer.Inner` (was `Inner`). Query those members by their new name.
> - Java and Groovy: an inherited call binds to the base class of the caller's own
>   package, not to a same-named base class elsewhere.
>
> Upgrade every node of a cluster first, then rebuild each such repository with a
> [clean sync](#-clean-sync) (`POST /api/repos/{id}/sync?clean=true`, which needs
> `KNOT_SERVER_ALLOW_CLEAN_SYNC=true`). `GET /api/repos` shows each repository's
> `last_full_rebuild_knot_version`, so you can see which ones are done. Until then, a sync re-indexes only the files
> that changed, so the index mixes old and new names. Search and callers return
> partial results for a repository while its rebuild runs.
> The `[Progress]` log lines change format, so update anything that parses them
> (see [Indexing progress](#-indexing--webhooks)).
>
> ⚠️ **Upgrading to v0.18.0 (knot 1.25.0) — clean-sync consumers, Java and Python repos.**
> - A [clean sync](#-clean-sync) of a library now keeps the calls other repositories
>   make into it. Calls an earlier clean sync or re-registration of a library dropped
>   come back only with a clean sync of each consumer. The library's
>   `last_full_rebuild_knot_version` does not show whether its consumers got theirs.
> - Java: a receiver typed `Outer.Inner` (a field, `new Outer.Inner()`) and
>   `extends Outer.Inner` bind through the `Outer` the file imports, never a
>   same-named class of another package. Python: `Outer.Worker(1)` calls
>   `Outer.Worker.__init__`. A clean sync fixes the wrong calls, as does the next sync
>   that re-indexes the calling file.
> - `GET /api/health` answers `503` with `"status": "degraded"` when Neo4j or Qdrant
>   does not answer. Use it as a readiness check: as a liveness check, it would
>   restart the node during a database outage.
>
> Upgrade every node of a cluster first: a node still on 0.17.0 runs clean syncs that
> drop the consumers' calls.
>
> ⚠️ **Upgrading to v0.19.0 (knot 1.26.0) — scheduler timing, Java and Python calls.**
> - `KNOT_SERVER_POLL_INTERVAL_SECS` defaults to `3600` (was `86400`), and the
>   scheduler's first pass runs at startup. A pass syncs a repository whose index
>   reaches `KNOT_SERVER_MAX_INDEX_AGE_SECS` within half a poll interval, so with the
>   defaults a restart syncs at once every repository indexed more than 23.5 h ago.
>   With a poll interval set equal to the maximum age, repositories are now synced
>   every interval, not every other one, and a restart syncs every repository
>   indexed more than half the interval ago.
> - A registration whose URL starts with `-` is rejected with `400`: git would read
>   it as an option.
> - Java: `new Outer.Zeta().ping()` binds like a call through a variable of that type
>   (it bound to nothing beside a homonym `Outer.Zeta` of another package). Python:
>   `models.Outer.Mid.Leaf(3)` calls `Outer.Mid.Leaf.__init__`, never that of a
>   homonym nested in another class. A clean sync fixes the calls already indexed, as
>   does the next sync that re-indexes the calling file.
> - The entities of a file whose path holds `:` get new UUIDs as the file is
>   re-indexed (knot#133); nothing else changes UUID.
> - `/mcp`'s `tools/list` declares `repo_name` as a name, an array of names or `null`.
>
> ⚠️ **Upgrading to v0.20.0 (knot 1.27.0) — webhook refs, JavaScript and HTML edges, run limits.**
> - A webhook push to `refs/tags/<branch>` on a branch clone, or to `refs/heads/<tag>`
>   on a tag clone, answers `200` and syncs nothing (it answered `202`).
> - JavaScript: a call to an imported function binds to the function of the module it
>   is imported from, not to a same-named one elsewhere. HTML: `<script src>` and
>   `<link rel="stylesheet">` link the page to the imported files. A clean sync adds
>   these edges to what is already indexed, as does the next sync that re-indexes the
>   calling file or the page.
> - A sync with no file changed relinks a repository's HTTP calls when its service
>   names or context paths changed, e.g. after editing only `application.yml`.
> - `KNOT_SERVER_BATCH_SIZE` and `KNOT_SERVER_INGEST_CONCURRENCY` above knot's maximum
>   stop the server at startup; they made every job fail.
>
> ⚠️ **Upgrading to v0.21.0 (knot 1.28.0) — re-registrations, Rust and JavaScript edges, Rayon threads.**
> - Re-registering a local working tree as its own `.git`, or back, keeps the index
>   and indexes only the files that differ. Until that switch's job succeeds,
>   registering the same URL again keeps the index too; delete the repository and
>   register it again to rebuild it.
> - Rust: a type named through a `use` or a path references the type of that module,
>   and a call through a module path (`coreb::util::helper()`) the function of that
>   FQN, not a homonym. JavaScript: a call through a renamed import
>   (`import { helper as h }`, `const { helper: hh } = require(...)`) binds to the
>   imported function. A clean sync adds these edges to what is already indexed, as
>   does the next sync that re-indexes the referencing file.
> - Renaming a crate's `[package].name` moves its entities to the new FQNs on the next
>   sync. A Rust file indexed by an earlier version records its crate the next time it
>   is parsed: until then, or a clean sync, a rename is not followed for it.
> - `KNOT_SERVER_RAYON_THREADS=0`, which hung every job, or above `65535`, stops the
>   server at startup.
>
> ⚠️ **Upgrading to v0.22.0 (knot 1.29.0) — C#, C++ and Rust fixes, fastembed 8.**
> - C#: a call through `?.` (`_repo?.Find()`) gets its `CALLS` edge, and an explicit
>   interface implementation (`void IStore.Save(int x)`) overrides only the interface
>   it names. C++: calls with explicit template arguments (`make<int>()`) get their
>   `CALLS` edge, and destructors (`~Pump`) are indexed. A clean sync adds these to
>   what is already indexed, as does the next sync that re-indexes the file; until
>   then a C# explicit implementation keeps its extra `OVERRIDES` edges.
> - fastembed 8.0 produces the same vectors as before: existing indexes need no
>   re-index.
>
> ⚠️ **Upgrading to v0.23.0 (knot 1.30.0) — annotation callers, C# homonym interfaces, `.markdown`.**
> - `callers` of `@CacheEvict` or of a TypeScript decorator lists the methods it is
>   written on, a Java `@interface` is indexed as an interface, a C# class implementing
>   two same-named interfaces gets `IMPLEMENTS`/`OVERRIDES` edges for both, and
>   `*.markdown` files are indexed. A clean sync adds these to what is already indexed,
>   as does the next sync that re-indexes the file; until then callers of an annotation
>   stay empty for unchanged files.
> - Per-repo `search` and `callers` of an id that is not registered answer `404`.
> - A `repos.json` that reads empty or does not parse is no longer written over: the
>   registry's changes fail until it is restored, or deleted.
>
> ⚠️ **Upgrading to v0.24.0 (knot 1.32.0) — C# interface calls, `deps` `depth`/`via`, repository language.**
> - C#: a call through an interface-typed parameter or local (`void UseArchive(IArchive a) { a.Save(2); }`)
>   binds to that interface, and a `var` local takes the type of its `new T(...)`. TypeScript/JavaScript:
>   a lowercase decorator (`@logged`) is referenced by what it decorates. A [clean sync](#-clean-sync) adds these edges
>   to what is already indexed, once every node is upgraded, as does the next sync that re-indexes the
>   file. Do not re-register instead: it drops the edges other repositories hold into the repository.
> - `GET /api/repos/:id/deps` keeps its flat `dependencies` array; each row gains `depth` and `via`
>   (`null` when direct). MCP `list_repo_dependencies` nests a transitive dependency under the
>   repository it comes through.
> - MCP `list_repositories` reports the most common source-code language of the build system's family,
>   so a repository's language can change on the next sync without any edit. A single-repository
>   `list_files` or `list_endpoints` answer names the repository once above its table. These need no
>   re-index.
>
> ⚠️ **Upgrading to v0.25.0 (knot 1.33.0) — callers kept across moves, Gradle and Maven `deps`, stalled remotes.**
> - A declaration moved to another file keeps its callers, and a file deleted by one sync and restored
>   by a later one gets them back. Edges lost before the upgrade were not recorded: a
>   [clean sync](#-clean-sync) brings them back.
> - `deps`: a root `build.gradle` gives its project's name, more Gradle dependency notations are read,
>   and a dependency only links within its own ecosystem. A repository whose `pom.xml` is gone loses
>   its identity, and its consumers their edges, on its next sync.
> - C# variables are typed by scope, Python metaclasses and type arguments are no longer base classes,
>   and HTTP client paths resolve constants of other files. A clean sync, once every node is upgraded,
>   adds this to what is already indexed, as does the next sync that re-indexes the file.
> - `git` never prompts on the server's terminal: register an SSH host's key in `known_hosts` first. A
>   remote that does not answer within 30 s, or a transfer without progress for 10 minutes, ends the
>   job in `error`.
> - `KNOT_SERVER_LOG_BUFFER_LINES` above `1000000` stops the server at startup.
>
> ⚠️ **Upgrading to v0.26.0 (knot 1.34.0) — callers in unchanged files, NFSv4 and EFS locks, checkouts of another URL.**
> - A sync links the unchanged files that use a declaration it adds, and keeps the callers of a
>   method whose signature it changes. An edge already missing comes back when a sync changes the
>   declaration it leads to, or with a [clean sync](#-clean-sync).
> - Rust `impl` blocks written in another file than their type get their `IMPLEMENTS` edge, and calls
>   such as `Widget::make::<u8>()` their `CALLS` edge. A clean sync adds these to what is already
>   indexed, as does the next sync that re-indexes the file. A C or C++ repository with a file that
>   includes a source file (`#include "impl.c"`) needs the clean sync: until then, calls to the
>   `static` functions of the included file can be lost.
> - A sync of a repository whose vectors are gone from Qdrant indexes every file again.
> - On NFSv4, Amazon EFS included, a repository that a restart or a crash left unfinished is picked
>   up again: its free lock no longer reads as held.
> - The next sync clones a repository again when its checkout is of another URL than the registered
>   one, or was left by a clone cut short, and rebuilds its index. This repairs a repository that
>   shows its old URL's content under the new one. The edges other repositories hold into it come
>   back with a clean sync of each of them.
>
> Upgrade every node of a cluster first: a node on an earlier version drops what the new ones record
> of a queued job.
>
> ⚠️ **Upgrading to v0.26.1 — vectors gone from Qdrant, `down.sh --clean`.**
> - At startup and on every poll, the server syncs the `indexed` repositories whose vectors are gone
>   from Qdrant (see [Vector check](#-indexing--webhooks)). It has to have seen the vectors first: a
>   repository that lost them before the upgrade is only named in a `Vector check` warning, and
>   `POST /api/repos/{id}/sync` brings them back.
> - `down.sh --clean` deletes the volumes of its own stack, no longer those of the one called
>   `knot-server` whichever stack it is run for.
>
> ⚠️ **Upgrading to v0.27.0 (knot 1.35.1) — Rust, C, C++, JavaScript and TypeScript repos, callers in dependencies.**
> - A Rust method call follows the written type of its variable (`v.len()` with `v: &Vec<u8>` is no
>   longer a call to the only `len` of the repository), a call is no longer bound to a homonym in
>   another language, and a JavaScript or TypeScript file re-indexed alone keeps its edges to renamed
>   imports. Once every node is upgraded, give the repositories holding Rust, C, C++, JavaScript or
>   TypeScript a [clean sync](#-clean-sync) (`POST /api/repos/{id}/sync?clean=true`, which needs
>   `KNOT_SERVER_ALLOW_CLEAN_SYNC=true`): until then their wrong edges stay, and a plain sync can
>   miss calls to the methods of a trait. `last_full_rebuild_knot_version` in `GET /api/repos` shows
>   which are done. The points below apply at once.
> - `callers` looks a name the scope does not declare up in the registered repositories it depends
>   on, which `resolution.in_dependencies_of` tells. An answer can now have targets in a repository
>   other than the one asked for.
> - The callers and search routes no longer show references made from repositories that left the
>   registry and are still in the databases, so their counts can go down.
> - `/mcp` answers with an error to an argument of a type its tool does not allow, such as
>   `repo_name: 5`, `[]` or `[42]`, which used to search every repository. Leave `repo_name` out, or
>   send `null` or `"all"`, for that.

With `knot-server`, you can register Git repositories via a REST API, trigger automatic codebase indexing through webhooks (GitHub, GitLab, Bitbucket), and query the vector (Qdrant) and graph (Neo4j) databases—all while coordinating work safely across multiple server instances via NFS/EFS workspace locks.

<p align="center">
  <img src="docs/demo-graph.webp" alt="knot-server 3D codebase graph visualizer" width="49%">
  <img src="docs/demo-swagger.webp" alt="knot-server Interactive Swagger UI" width="49%">
</p>

---

## 🧮 Token Efficiency — Measured, Not Claimed

An LLM agent exploring an unfamiliar codebase pays for every byte it reads. Without an index it greps and then reads whole files; with `knot-server`'s MCP endpoint (`POST /mcp`), it receives the same targeted answers as the core `knot` engine, in multi-node enterprise environments. The difference was measured on **real indexed repositories** across fourteen realistic tasks, covering six of the seven tools (`list_files` is left out; see the caveats below):

| Repo | Lang | Task | knot-server/knot tokens | Read-the-code tokens | Reduction |
|------|------|------|------------:|---------------------:|----------:|
| spring-ai | Java | discovery — *how does the chat client run the advisor chain?* | 675 | 12 582 | **94.6%** |
| spring-ai | Java | callers — *who uses `ToolCallingManager`?* | 3 877 | 46 324 | **91.6%** |
| spring-ai | Java | explore — *structure of `DefaultChatClient.java`* | 4 226 | 10 206 | **58.6%** |
| puppeteer | TypeScript | discovery — *how is a CDP session created?* | 352 | 4 462 | **92.1%** |
| puppeteer | TypeScript | callers — *who calls `createCDPSession`?* | 704 | 46 060 | **98.5%** |
| puppeteer | TypeScript | explore — *structure of the `Page` API* | 5 558 | 28 856 | **80.7%** |
| knot | Rust | discovery — *how are call intents resolved?* | 747 | 52 577 | **98.6%** |
| knot | Rust | callers — *who calls `format_references_result`?* | 111 | 18 929 | **99.4%** |
| knot | Rust | explore — *structure of the graph query module* | 4 911 | 28 855 | **83.0%** |
| spring-petclinic | Java | endpoints — *every endpoint and its handler* | 725 | 1 277 | **43.2%** |
| spring-petclinic | Java | endpoints — *who serves `GET /owners/42/pets/7/edit`?* | 78 | 1 277 | **93.9%** |
| knot | Rust | deps — *which repositories depend on knot?* | 20 | 2 021 | **99.0%** |
| browser-control-mcp | Rust | deps — *what does it depend on, transitively?* | 33 | 3 065 | **98.9%** |
| (all) | — | repos — *which repositories are indexed, and what is each?* | 303 | 835 | **63.7%** |
| **TOTAL** | — | **14 tasks** | **22 320** | **257 326** | **91.3%** |

**≈ 11.5× fewer tokens** for the fourteen questions — 235 000 tokens saved, enough to keep a long refactoring session inside a single context window. The saving comes from the questions that otherwise mean reading code (`discovery`, `callers`, `explore`: 91.5%, ≈ 12×) and from the cross-repository and route questions (`deps`, an endpoint lookup: 94–99%); the full endpoint catalogue of a small application saves 43%. Measured on 2026-12-20 with the knot CLI built from master (1.31.0 plus the compact `endpoints` answer), against indexes built by knot-server 0.22.0 (knot 1.29.0): spring-ai, puppeteer and spring-petclinic indexed from scratch, the other repositories kept up to date by incremental syncs.

<details>
<summary><b>Methodology (and how to reproduce it)</b></summary>

Both sides are measured on the **exact bytes an LLM would receive as tool output**, counted with OpenAI's `cl100k_base` tokenizer (tiktoken). The knot side is the Markdown answer of the knot tools, which `POST /mcp` serves unchanged; the REST routes return the same results as structured JSON for programs, which is larger:

| Task | knot-server/knot side (MCP tool, `knot` CLI) | Read-the-code side |
|------|-----------|--------------------|
| `discovery` | `search_hybrid_context` (`knot search "<question>" --repo <r> --output markdown`) | `rg -l <keyword>` (candidate list) **+ full read of the files that actually answer the question** |
| `callers` | `find_callers` (`knot callers "<symbol>" --repo <r> --output markdown`) | `rg -n "\b<symbol>\b"` **+ full read of the first 5 distinct files with hits** |
| `explore` | `explore_file` (`knot explore "<file>" --repo <r> --output markdown`) | full read of the file |
| `endpoints` | `list_endpoints` (`knot endpoints [--method M] [--path P] --repo <r> --output markdown`) | `rg -n -A1` over the Spring MVC / JAX-RS mapping annotations (the line after each one names its handler) |
| `deps` | `list_repo_dependencies` (`knot deps <r> [--reverse] --output markdown`) | reverse: `rg -l <name>` over the build manifests of every checkout; forward: `ls -1` of the checkouts; **+ full read of the manifests that declare the dependencies** |
| `repos` | `list_repositories` (`knot repos --output markdown`) | `ls -1 <checkout>` and `rg --files <checkout> \| wc -l` for every checkout |

The baseline is deliberately **generous**, so the measured saving is a lower bound:

- greps are restricted to the source files of the language (`-t java`, `-t ts`, `-t rust`) — no changelogs, no generated docs, no `node_modules` — and run from the repository root, so they print paths relative to it;
- for `discovery` the baseline is given *oracle file selection*: it reads only the files that answer the question, with zero wasted reads, and so does `deps`, which reads only the manifests that declare the dependencies;
- for `callers` it reads at most 5 files, while a rigorous impact analysis would need every file with a textual hit;
- `endpoints` reads no file at all: on spring-petclinic the grep alone answers, the class-level `@RequestMapping` prefix included;
- the workspace of `deps` and `repos` holds the 14 public checkouts of the 16 repositories indexed, while knot's `repos` answer lists all 16.

Honest caveats: knot's cost scales with the **number of results**, not with repo size. `callers` answers list the references made from production code and **count** those made from test code (`+N in tests`, knot 1.15.0). Listing them too (`include_tests: true`, CLI `--include-tests`) costs 18 615 / 868 / 1 154 tokens for the three `callers` rows and brings the total saving to **85.1%**: `ToolCallingManager` has 444 references, 358 of them in tests, and `format_references_result` is called mostly by unit tests. The `explore` rows for large files are the least favourable among the code questions, because signatures plus docstrings are a large fraction of a well-documented file.

`list_files` is not in the table because it saves no tokens: a list of files costs about the same however it is printed, and on three directories (a glob of spring-ai's chat-client tests, puppeteer's CDP layer, knot's resolver) its answer cost 14–23% more than `rg --files <dir> | xargs wc -l`. It is a navigation tool: use it for what a grep cannot give, exactly the files that are indexed, the scope for `search_hybrid_context`'s `path`, and entity counts rather than line counts. The endpoint catalogue saves 43% on spring-petclinic, whose 17 routes are literal strings that a grep shows in full. Matching a concrete URL against the route templates is where the grep stops being enough (93.9%), and a service whose paths come from constants or other files would need reads that this baseline does without. `deps` and `repos` answers cost a few tokens per repository.

How the answers shrank on the same snapshots (knot tokens, 9 tasks): 59 579 with knot 1.12.4, 53 806 with 1.14.1 (compact search and explore answers) and 28 373 with 1.15.0 (compact callers answers), all on an incrementally built index that still held the stale entities fixed in knot 1.15.1; 20 266 with 1.15.1 after a clean re-index. The `callers` rows alone went from 29 772 to 4 194 tokens. The 2026-12-19 measurement (21 161 tokens) runs on newer snapshots of the three repositories, which grew (entities: spring-ai +33%, knot +13%, puppeteer +5%): both sides rose (the read-the-code side by 13%, knot's answers by 4%), so it is not a like-for-like comparison with the earlier figures. On 2026-12-20 the greps of the baseline moved to paths relative to the repository root: absolute paths had added 6 082 tokens to the read-the-code side of those nine tasks (254 933 → 248 851), while knot's side stayed at 21 161.

Repositories measured (as indexed): `spring-ai` 3 071 files / 37 014 entities (commit `2d24f3c`), `puppeteer` 1 333 files / 12 354 entities (`8b83d9f`), `knot` 432 files / 6 731 entities (`1674e3f`), `spring-petclinic` 64 files / 5 278 entities (`3be767b`); the `deps` rows read `knot-lite` (`73204a3`), `knot-server` (`7f3d76d`), `browser-control-mcp` (`10b3e34`), `cdp-browser-lite` (`1a3e7b0`) and `bidi-browser-lite` (`d152619`). Raw measurements: [`.perf_metrics/token_savings.json`](https://github.com/raultov/knot/blob/master/.perf_metrics/token_savings.json) in the knot repository. To measure your own codebase, point the harness ([`scripts/token_savings_benchmark.py`](https://github.com/raultov/knot/blob/master/scripts/token_savings_benchmark.py)) and its task definitions ([`scripts/token_savings_tasks.json`](https://github.com/raultov/knot/blob/master/scripts/token_savings_tasks.json)) at any repository you have indexed.

</details>

---

## ✨ Key Features & API Endpoints

**knot-server** provides a comprehensive REST API to manage the lifecycle of your codebases.

### 📦 Repository Management
- **`POST /api/repos`**: Register a new Git repository. Accepts a JSON body with a URL, an optional branch, authentication method and webhook secret. This endpoint is **idempotent**: if a repository with the same derived ID already exists, the server treats the call as a re-registration — the existing database entries and local files are cleaned up and the repository is cloned from scratch. The cleanup only runs once the source is known to be reachable: a local path that does not exist is rejected with `400`, and for a remote URL the worker runs `git ls-remote` (checking that the branch exists, for at most 30 s and never prompting for credentials) before wiping anything. A clone or fetch that makes no progress for 10 minutes ends in `error` too, so a stalled remote does not hold up the queue. If that check fails, the job ends in `error` and a previously indexed repository keeps its index and local checkout (`last_indexed` is kept across the re-registration). The response message indicates whether the call was a fresh registration or a re-registration. A re-registration while a job is running for the repository does not interrupt it: the new clone runs once that job ends. A re-registration that only swaps a local working tree for its own `.git`, or back, keeps the index (see the local paths note below).
  ```json
  {
    "url": "https://github.com/raultov/knot.git",
    "branch": "master",
    "webhook_secret": "your-secret-token"
  }
  ```
  | Field | Required | Description |
  |-------|----------|-------------|
  | `url` | Yes | Git repository URL (HTTPS, SSH, or local path). The repository id is derived from it (`knot` here): the last path component, ignoring a trailing `/` (or `\` in a Windows path), and the one before it when the last is `.git` (`/src/app/.git` is `app`). The id names the repository's directory in the workspace, so a URL whose id is `.` or `..` (ending in `/.` or `/..`), ends in `.`, or is the name of one of the server's own workspace entries (`.locks`, `progress`, `fastembed_cache`, `repos.json`, `repos.json.lock`, `repos.json.tmp`, in any letter case, or with a letter macOS or Windows may read as one of theirs, such as `ſ` for `s`) is rejected with `400`. |
  | `branch` | No | Branch to clone (defaults to `"main"`). A tag works too, as with `git clone --branch`: each sync follows the tag, even when it is moved. A name that is both a branch and a tag tracks the branch. A local working tree is mirrored as it is on disk, whatever its branch: there `branch` only filters webhook pushes (see below). |
  | `webhook_secret` | No | Shared secret for validating webhook signatures (HMAC-SHA256 or token). **Required to use the `/api/webhook` endpoint.** Never returned by the API. An empty or whitespace-only value is rejected with `400`: omit the field to register without webhooks. |
  | `auth_type` | No | `"ssh"` or `"https"`. Inferred from the URL when omitted: `https` for `https://` / `http://`, `ssh` for `git@host:path` / `ssh://`. git picks the transport from the URL, so an explicit value that contradicts it is rejected with `400` (e.g. `ssh` with an `https://` URL). Local paths and `file://` skip the check. |

  > A private repository needs an SSH URL (`git@github.com:owner/repo.git`) and the SSH key
  > mounted into the server (see [SSH credentials for private repositories](#ssh-credentials-for-private-repositories)):
  > an `https://` URL fails with `could not read Username`, since the server has no HTTPS credentials.

  > **Local filesystem paths in `url`:** When `url` is an absolute path to a directory
  > on the local filesystem (e.g. `/home/raul/workspace/my-app`, or the same
  > directory as `file:///home/raul/workspace/my-app`), the server bypasses
  > `git clone` / `git fetch` and instead mirrors the source's working tree into the
  > workspace. This means **uncommitted working-tree changes in the source are
  > picked up by the next sync** — useful when indexing a repository you are
  > actively developing. A regular `git fetch` only transfers committed objects, so
  > it would miss in-flight edits. See the `Indexing local repositories` section
  > below for the recommended Docker setup. A bare repository (path or `file://`)
  > has no working tree, so it is cloned and fetched like a remote one.
  >
  > The mirror holds whatever the working tree has checked out: `branch` plays no
  > part in what is mirrored (it only filters webhook pushes), so switching the
  > source to another branch and syncing indexes that branch. To index a branch of a local repository instead of its working tree,
  > register the repository's `.git` (e.g. `/home/raul/workspace/my-app/.git`,
  > which gets the id `my-app`) with that `branch`. It is cloned and fetched like a
  > bare repository: the branch's commits are indexed, and branch switches, other
  > branches and uncommitted edits are not; the [change check](#-indexing--webhooks)
  > syncs it when the branch moves. It has the id of the working tree, so it
  > replaces a registration of the working tree itself, and the other way round.
  > That switch keeps the index: the new clone (or mirror) replaces the old
  > checkout, and only the files whose content differs are indexed again, as in a
  > sync, so the edges other repositories hold into it are kept too. It needs the
  > repository indexed, no clean sync pending and its saved index state readable;
  > otherwise the index is rebuilt from scratch, as on any other re-registration.
  > Until the switch's job succeeds, registering the same URL again (to retry it
  > with another `branch`, say) or a sync keeps the index too; to rebuild it
  > meanwhile, delete the repository and register it again.
  > git refuses to read a repository that another user owns (`detected dubious
  > ownership`): the Docker image allows it, but a server run natively under a
  > service account needs `git config --global --add safe.directory <path>` for
  > that account.
  >
  > The mirror (or clone) lives at `<workspace>/<id>`, which a re-registration
  > wipes, so the source must lie outside it: a source that is that directory or
  > lies inside it, or that is the workspace itself, is rejected with `400`.
  > Keep local sources out of the workspace altogether: its other directories
  > belong to other repositories, whose jobs wipe and rewrite them. A source that
  > holds the workspace (`KNOT_WORKSPACE_DIR` inside the source) is mirrored
  > without it.
  >
  > **Ignored artifact directories:** The local sync never copies the following
  > build / dependency / IDE directories (matched by base name anywhere in the
  > tree), and removes any that may have accumulated in the mirror from a
  > previous unfiltered sync:
  >
  > `target/`, `node_modules/`, `build/`, `dist/`, `out/`, `.gradle/`, `.next/`,
  > `.nuxt/`, `.svelte-kit/`, `.cache/`, `__pycache__/`, `.pytest_cache/`,
  > `.mypy_cache/`, `.ruff_cache/`, `.tox/`, `.idea/`, `.vscode/`
  >
   > This keeps the workspace small and keeps sync time bounded (a Rust project's
   > `target/` is routinely 10s of GB and would otherwise be mirrored on every
   > sync). The `.knot/` indexer-state directory and `.knot.lock` are never
   > copied from the source — the mirror's own incremental state, at the
   > mirror's root, is always preserved. Any other entry, `.knotes/` or
   > `.knot-env.py` included, is mirrored and pruned like the rest.
   >
   > `.gitignore` files apply as git reads them: a pattern with a slash in a
   > nested `.gitignore` (`/generated/`, `config/local.py`) is anchored to that
   > file's directory. An entry whose type changes in the source (a directory
   > replaced by a file, or the reverse) takes its new type in the mirror, and
   > a file replaced by a symlink leaves it, since symlinks are not mirrored.
- **`GET /api/repos`**: List all registered repositories, along with their current status (`pending`, `queued`, `cloning`, `pulling`, `indexing`, `indexed`, `error`) and last indexed timestamp.
- **`GET /api/repos/:id`**: Retrieve detailed information about a specific repository. Both endpoints return, for each repository:
  - `has_webhook_secret`: whether a webhook secret is configured (the secret itself is never returned);
  - `last_error`: why the last job failed (e.g. the `git ls-remote` output for an unreachable source), until a later job succeeds;
  - `resync_pending`: a sync was requested while a job was running, and runs once it ends;
  - `clean_pending`: a [clean sync](#-clean-sync) was requested and has not completed yet. It stays `true` after a failed clean pass, which the next job retries.
  - `last_full_rebuild_knot_version`: the knot version that last rebuilt the repository's index from scratch, by a clean sync or by the clone (or local mirror) of a registration, e.g. `"1.28.0"`. It is `null` when unknown: no rebuild has completed since knot-server recorded it, or one has begun deleting the index and has not completed (it is running, failed or was interrupted). A rebuild that fails before deleting anything, such as a fetch of a deleted branch, keeps it. Use it to track which repositories still need the clean sync an upgrade note asks for. It records where the index came from, not that it is current: a later sync, or a node on another version, may have indexed files since, and a rebuild the server needs for reasons of its own is not reflected. A node on 0.16.1 or earlier drops the field when it rewrites the registry, so rely on it only once every node runs a version that has it.
- **`DELETE /api/repos/:id`**: Remove a repository from the registry and delete its index (Neo4j, Qdrant) and its local workspace. (No request body required). When a job of the repository is running, on this node or another, it cannot be stopped: the node running it removes what the job wrote, its lock file included, once the job ends. Until then the job may write entities again, which queries skip since the repository is no longer registered. What the job wrote stays behind when its node stops before the job ends, when that node runs 0.17.0 or earlier, or when the repository is registered again under the same id before the job ends: the new registration's clone then replaces the index, unless the old job's completion marks the new entry `indexed` first. Wait for the job to end before registering a deleted repository again.

### 🔄 Indexing & Webhooks
- **`POST /api/repos/:id/sync`**: Manually trigger an asynchronous sync and re-indexing job for a repository. (No request body required). A sync requested while a job is running is never dropped: the status keeps showing the running job (`cloning` / `pulling` / `indexing`), `resync_pending` becomes `true`, and one extra sync runs when the job ends (several requests collapse into one). A sync requested while one is already queued is covered by it; when that one is in another node's queue, which may be gone with its node, a job is queued on this node too, and the first to start runs. A remote repository whose checkout is missing, incomplete (a clone cut short) or a clone of another URL than the registered one is cloned again, after the same check of the source as a registration's: if it fails, the index and the checkout are kept. A checkout that cannot be read for any other reason ends the job in `error`, as a failed fetch does; if that lasts, register the repository again. With `?clean=true`, the job rebuilds the index from every file of the existing checkout: see [Clean sync](#-clean-sync).

  A sync updates the edges of the unchanged files that use a declaration it adds, removes or changes, but only within the repository. A consumer indexed before its library declares what it calls gets the edge once the calling file is indexed again, or with a clean sync of the consumer: a sync of the library, or of a consumer whose calling file has not changed, does not add it. Index libraries first.
- **`GET /api/repos/:id/progress`**: Get live indexing progress. Note that progress reflects the latest pipeline run and resets when a new sync starts. If the server is restarted during indexing, progress may show as `idle` until the next scheduled sync auto-heals it.

  | Field | Meaning |
  |-------|---------|
  | `stage` | `idle`, `discovering`, `classifying`, `cleaning_stale_data`, `parsing`, `ingesting`, `resolving_references`, `completed` or `failed` |
  | `stage_percent` | The current stage, 0–100: files parsed while `parsing`, entities written while `ingesting`, relationships created while `resolving_references`; `100` once `completed`; the stage it stopped in once `failed`; `0` before parsing. `null` when the job runs on a node with knot-server 0.16.1 or earlier |
  | `percent_complete` | The whole run, 0–100, never decreasing: parsing fills 0–10%, ingestion 10–90%, relationship creation holds 95% |
  | `parsed_files` / `total_files` | Files parsed, of the files to parse |
  | `entities_ingested` / `total_entities` | Entities written to Neo4j and Qdrant, of the entities parsed (`0` until parsing ends) |
  | `relationships_created` / `total_relationships` | Relationships created, of the relationships to create (`0` until they are counted) |
  | `batches_ingested` | Batches of entities written |

  The worker's log reports the same stages in `[Progress]` lines, under the tracing target `knot::pipeline::progress` (service `pipeline`):

  ```
  [Progress] [my-repo] parsing ██████████ 100.0% — files 168/168, 1573 entities extracted
  [Progress] [my-repo] entities █████████░ 97.6% — 1536/1573 (batch #24)
  [Progress] [my-repo] relationships ██████░░░░ 68.1% — 1540/2261 (REFERENCES)
  [Progress] [my-repo] complete ██████████ 100.0% — files 168/168, entities 1573/1573, relationships 2261/2261
  ```

  The per-batch write lines (`Upserted N vectors into Qdrant`, `Upserted N entity nodes into Neo4j`, `Ingesting batch of N entities…`, …) are logged at DEBUG: `RUST_LOG=info,knot=debug` brings them back.
- **`GET /api/progress`**: Batch progress for every registered repository in a single call, with the fields above. For a repository in `error`, `error` carries the failure reason (`last_error`). Each entry resolves via the in-process `ProgressTracker` first, then falls back to the on-disk snapshot at `<workspace>/progress/<id>.json` (written by whichever node is currently indexing that repo), so a request served by node B reports the real progress of a job running on node A. A job run by a node on knot-server 0.16.1 or earlier reports `stage_percent` as `null`, and `0` for `total_entities` and the relationship counters. Ideal for refreshing a UI dropdown with one HTTP request.
- **Change check** (off by default): with `KNOT_SERVER_CHANGE_CHECK_INTERVAL_SECS` set, a node checks at that interval the source of every `indexed` repository with no job queued, pending or running, and enqueues a sync only for those whose source changed since their last successful job. It suits local sources, which have no webhook, and remotes that cannot reach the server. It only looks at sources: an index whose vectors are gone is the vector check's, below.
  - **Git remote**: the commit of the tracked branch, or tag, as `git ls-remote` reads it, against the commit the last job checked out. One `ls-remote` per repository per check, four at a time, at most 30 s each, never prompting for credentials.
  - **Local source**: the paths, sizes and modification times of the files a sync mirrors (`.gitignore` and the skipped directories apply), against those read before the last job's mirror. Only file metadata is read, so an edit, a new or deleted file, or a branch switch shows; an edit that keeps a file's size and modification time does not. A file the mirror copies that changes all the time, such as a log or a local database, triggers a sync on every check: add it to `.gitignore`.
  - A source that cannot be read is logged once, under the `scheduler` service, and left to the age rule (`KNOT_SERVER_MAX_INDEX_AGE_SECS`), which still applies to every repository; so is a repository in `error`. A local source whose last successful job ran on 0.18.0 or earlier has no fingerprint recorded, so the first check syncs it; a git repository is compared with its checkout's commit instead.
  - In a cluster, enable it only once every node runs 0.19.0 or later: an older node rewriting the registry drops the recorded sources, and each local source is synced again. Every node with the setting checks every repository: set it on one node to keep one `ls-remote` per repository per check.
- **Vector check**: at startup and every `KNOT_SERVER_POLL_INTERVAL_SECS`, a node looks up in Qdrant every `indexed` repository with no job queued, pending or running. One whose vectors are gone, because Qdrant lost its volume or went back to an older snapshot, is named in the log and synced, and that sync indexes every file again. Until then search finds nothing in it, although it is still `indexed`.
  - **One at a time**: a node requests the next of these syncs up to 30 s after the last one has ended, and only while two slots of the job queue are free, so that a manual sync or a webhook still finds one. With `KNOT_SERVER_QUEUE_CAPACITY=1` it only warns. After a full loss of Qdrant every repository is indexed again, which can keep the CPU busy for hours.
  - **Only a warning**, once per run of the server and under the `scheduler` service, for a repository last seen with vectors in another collection, which its next sync fills, or of another model, which takes a [clean sync](#-clean-sync) or a new registration. The same for one without vectors on record: it has nothing to index, or lost them under 0.26.0 or earlier, which kept no record, and a sync brings them back.
  - A Qdrant that does not answer, or whose collection is missing, proves no loss: nothing is synced, and the next check looks again. Vectors lost in part, and a Neo4j that lost its data, are not noticed.
  - After each job and each check, the registry records the collection and model in which the repository has vectors. A node on 0.26.0 or earlier drops the record when it rewrites the registry, and the next check that sees the vectors writes it again.
- **`POST /api/webhook/:id`**: Endpoint for Git provider webhooks (GitHub, GitLab, Bitbucket). Securely validates payload signatures (HMAC-SHA256) or tokens, triggering a fast, incremental background re-index on a push to the tracked branch. Other signed events (GitHub `ping`, issues, pull requests, pushes to other branches...) answer `200` with a message such as `{"message": "event 'ping' ignored"}` and enqueue nothing. The request body should be the standard JSON webhook payload sent by the Git provider.

### 🧹 Clean sync

`POST /api/repos/:id/sync?clean=true` rebuilds a repository's index from scratch on
its existing checkout. Use it after a knot upgrade whose fixes only reach the files
that are re-indexed, or to remove entities a plain sync leaves behind. The job
fetches the checkout (or mirrors a local source) as a sync does. Once the fetch has
succeeded, it deletes the repository's entities from Neo4j and Qdrant, and indexes
every file. It keeps the checkout, if a sync can use it, and the registration,
webhook secret included.

The calls, references and other edges that other repositories hold into the
repository are kept (knot 1.25.0): they are read before the delete and re-pointed
once every file is indexed again, at the entity with the same FQN, kind and
signature, even if it moved to another file. An edge into an entity the repository
no longer declares is dropped. A re-registration (other than a switch between a local
working tree and its own `.git`), or a sync that has to clone again, does not keep
them yet: they come back with a clean sync of each consumer.

The route is unauthenticated, so clean syncs are refused with `403` unless the
server runs with `KNOT_SERVER_ALLOW_CLEAN_SYNC=true`. Expose the route only to
operators, for example through a reverse proxy.

- A remote repository without a checkout, or whose checkout is not in this server's
  workspace, answers `409`. Register it again instead
  (`POST /api/repos` with its **original** `url`, `branch`, `auth_type` and
  `webhook_secret`): its clone wipes the index and the checkout before rebuilding
  them. A checkout that disappears after the request, or that a sync clones again (an
  incomplete one, or one of another URL), is cloned again, which rebuilds the index
  from scratch too.
- A clean sync requested while a job is queued or running is applied by the next
  job, as a sync is. `clean_pending` shows it until a clean pass succeeds.
- Until the clean pass completes, search and callers return partial results for the
  repository.
- A clean pass that fails before its fetch completes, for instance because the
  tracked branch was deleted, leaves the index and the checkout as a failed sync
  does: a repository indexed before keeps both. One that fails later keeps the index
  if it fails before knot deletes it, and otherwise may leave the repository in
  `error` with an empty index, the other repositories' edges into it lost until
  each of them is clean-synced. Either way, `clean_pending` stays `true` and the
  next job, a webhook push or the scheduler's included, runs the clean pass again.
  A server restarted during a clean pass resumes it.
- It does not help after switching to an embedding model of another dimension: the
  [startup guard](#startup-embed-guard) stops the server before it serves anything.

In a cluster, enable the flag only once every node sharing the workspace runs a
version with clean syncs. An older node drops the pending clean sync when it
rewrites the registry, and the job then runs as a plain sync. Let pending clean
syncs complete before rolling back.

### 🔍 Code Intelligence Search
- **`GET /api/repos/:id/search?q=...&kinds=...&path=...&max_results=...`**: Semantic + structural search. Find code by meaning, class name, method signature, or docstrings. The optional `kinds` filter accepts comma-separated exact wire-format kinds (e.g. `rust_function`) or aliases like `definition`, `class`, `function` (knot's kind filter, forwarded verbatim). The optional `path` filter accepts a repo-relative directory prefix (`src/api`, matched on a path boundary) or a glob (`src/**/*_test.rs`). `max_results` is **enforced** at 1..=100 (default 5): requests above 100 are clamped to 100 — there is no pagination or cursor, so to look past the bound narrow the search with `kinds` / `path` or refine the query.
- **`GET /api/repos/:id/callers?entity=...&max_targets=...`**: Reverse dependency lookup. A query starting with `@` (`@CacheEvict`) resolves the name after it, and the methods an annotation or a TypeScript/JavaScript decorator is written on are listed in `references` (knot 1.30.0). Identify callers, dead code, and perform impact analysis. Rows carry `repo_name` / `target_repo_name` (knot 1.8.1), so callers are self-labeling. The response always reports the true pre-truncation target count in `resolution.total_targets` and whether the relationship buckets are only a sample in `resolution.truncated`; `max_targets` (default 25, max 500) is the opt-in path to the full impact set. Since knot 1.11.5 the response also carries a `dispatched_calls` bucket: callers whose `CALLS` edge is statically bound to an override of the target (or to a supertype method it overrides), each row naming the method it is bound to. Since knot 1.12.0 a `routes_to` bucket lists the HTTP endpoints (JAX-RS / Spring MVC, Java and Kotlin) served by the target handler, so a handler reached only over HTTP is not reported as unused. An `http_calls` bucket lists the HTTP client calls (Feign, RestTemplate, WebClient, …; heuristic) that hit those endpoints. An entity the repository does not declare, such as a method of a library, is looked up in the **registered** repositories it depends on, up to three levels away and never through one that is not registered. `resolution.targets[]` then belongs to them, only the references made from `:id` are listed, and `resolution.in_dependencies_of` names it.
- **`GET /api/repos/:id/explore?path=...`**: File anatomy inspection. Quickly see all classes, interfaces, methods, and functions in a specific file.
- **`GET /api/repos/:id/deps?max_depth=...&reverse=...`**: View repository dependencies (transitive and reverse) across the indexed ecosystem. Returns an object `{"dependencies": [{"repo_name": "lib", "depth": 2, "via": "mid"}, {"repo_name": "mid", "depth": 1, "via": null}], "diagnostics": {...} | null, "depth": {...}}`. The `dependencies` field is a flat array listing each reachable repository once on its shortest path, with `depth` (hops from the queried repository, starting at 1) and `via` (`null` for direct dependencies, or the parent repository on the shortest path for transitive ones; knot 1.32.0). In MCP `list_repo_dependencies`, transitive dependencies render nested under the repository they come through. When dependencies are empty, `diagnostics` explains why (e.g. declared dependencies that resolve to no indexed repo, stale graph, or unindexed repo), achieving parity with `list_repo_dependencies`. Depth clamping is surfaced explicitly in `depth`.

These per-repo routes, `deps` aside, answer `404` for an id that is not registered, even
when entities of it are still in the databases (a job that ran on after a `DELETE`).

The per-repo routes above remain **single-repo by design**. For queries spanning several
(or all) registered repositories, use the cross-repo routes below.

#### Cross-repo search & callers

- **`GET /api/search?q=...&repo=...&max_results=...&kinds=...&path=...`**: Semantic + structural search across
  one, several, or all registered repositories. Every result entity carries `repo_name`, so
  multi-repo results are self-labeling. The optional `kinds` filter (same syntax as the per-repo
  search) applies globally across the scope, and the optional `path` filter (same syntax as the
  per-repo search) applies within every repository of the scope.
- **`GET /api/callers?entity=...&repo=...&max_targets=...`**: Reverse dependency lookup across
  repositories. Every row identifies the repository of the caller (`repo_name`) and of the
  referenced entity (`target_repo_name`) — a genuine cross-repo reference is the row where the
  two differ. `resolution.targets[]` is labeled too, and `resolution.total_targets` /
  `resolution.truncated` make the completeness of the answer explicit.
  An entity no repository of the scope declares is looked up in the registered ones they depend on,
  as in the per-repo route; `resolution.in_dependencies_of` then names the repositories of the scope.

Both routes share the same `repo` scope syntax:

| `repo` value | Meaning |
|--------------|---------|
| *(omitted)* | All **registered** repositories |
| `all` or `*` (case-insensitive) | All registered repositories (sentinel) |
| `repo-a` | Exactly one repository |
| `repo-a,repo-b` | Union of the listed repositories |
| *(any, empty registry)* | Empty result, `200` — the databases are not queried |

Caveats:

- `max_results` (search only, default 5, clamped to 1..=100 on both search routes, mirroring
  knot's MCP contract) is a **global** cap across the whole scope: with `repo=all` one dominant
  repository can crowd out the others. There is **no pagination or cursor** — when the bound is
  not enough, narrow the scope with `repo` / `kinds` / `path` or refine the query instead of
  raising the limit.
- `max_targets` (callers only, default 25, clamped to 1..=500) caps how many target entities
  the queried name is resolved against. Truncation is always explicit: `resolution.total_targets`
  is the true pre-truncation count and `resolution.truncated` is the flag; when it is `true`, the
  relationship buckets cover only `resolution.targets[]` (a sample), never the full impact set.
  Raise `max_targets` (up to 500) or pass a qualified name (`Namespace.Type.Member`) / narrow the
  scope for the complete set. Under `repo=all` a common name resolves against every registered
  repository, so the cap fills faster.
- A repository literally named `all` (or `*`) is not addressable through these routes (the
  token is the sentinel); use `/api/repos/all/search` and `/api/repos/all/callers`, which
  build a single-repo scope directly.
- Unknown repository ids are rejected with `400 Unknown repository ids: ...`. A registered
  but not-yet-indexed repo is a valid scope member that simply contributes no rows.
- `repo=all` — and an omitted `repo` — are confined to the registry: the sentinel expands
  to the registered repository ids, so rows from repositories that were deleted from the
  registry are never returned (previously the query ran unfiltered against the databases).
  The callers and search routes, the per-repo ones included, leave out the references made
  from them too.
  With an empty registry both spellings return an empty result with `200` without querying.

### 🧬 Graph Visualization (Web UI)
- **`GET /graph`**: Interactive 3D codebase graph viewer. Open in your browser to visually explore entity relationships.
  - **Dynamic Filtering**: Real-time toggles for relationship types (`Calls`, `Extends`, `Implements`, `Overrides`, `Contains`, etc.) and entity kinds (`Classes`, `Interfaces`, `Functions`, `Endpoints`, `Other`). Turning on `Routes` (`ROUTES_TO`) also turns on `Endpoints` and `Functions`, so the HTTP endpoints of Java/Kotlin controllers show up linked to their handler methods.
  - **Node Interaction**: 
    - **Click**: Automatically discover and expand neighbors.
    - **Focus on Entity**: Isolate a specific entity and its deep relationship subgraph.
    - **Back to Overview**: Return to the view of the whole repository.
  - **High-Contrast Selection**: The currently selected node is highlighted in white for maximum visibility.
  - **Performance Optimized**: Default overview mode excludes noisy child relationships (`CONTAINS`), while focused mode uses physical hierarchy edges to maintain connectivity. Nested declarations (inner classes, C# nested records/enums) are included in the default overview.
  - **Smart Tooltips**: Hover over nodes to see Fully Qualified Names (FQN), kind, file path, and line numbers.
  - **Contextual Search**: Find entities by FQN or name; results include package/module context.
  - **Cross-Repository Search**: An "All repos" checkbox next to the search box switches it
    from the selected repository to every registered repository at once. Results are grouped
    and badged by repository, and clicking a result from another repository switches the
    active repository before focusing the entity. The 3D graph itself remains single-repo.
  - **Server Logs Panel**: A **Logs** toggle in the footer opens a resizable panel with the
    server's own log lines. It is closed on the first visit; afterwards it opens or stays
    closed as it was left, remembered in the browser's `localStorage`. It shows the recent
    lines, then new ones live,
    and follows the newest line unless you scroll up. A **Service** dropdown narrows it to one
    component (`All` by default). Each line shows the date and time (`MM/DD/YYYY HH:MM:SS.mmm`,
    in the browser's time zone), level, service, `repo_id` (when the
    event has one) and message. `[Progress]` lines stand out in bold with a blue border, and
    the panel's header repeats the latest one. The panel reconnects by itself after a server restart.
  - **Indexing progress in the repository dropdown**: a repository being indexed shows its
    stage and that stage's percentage, e.g. `my-repo (entities 97%)` or
    `my-repo (relationships 68%)`.
- **`GET /api/repos/:id/graph?entity=...`**: Query the entity subgraph for a given repository root entity. Returns nodes and edges in JSON format for programmatic consumption.

  | Parameter | Type | Default | Description |
  |-----------|------|---------|-------------|
  | `entity` | String | *optional* | Name or FQN of the root entity. If omitted, returns a repository overview (including nested declarations like inner classes, C# nested records/enums). |
  | `depth` | u32 | `2` | Traversal depth (1–5). No effect on the overview. |
  | `relationships` | CSV | `CALLS,EXTENDS,IMPLEMENTS` without `entity` (overview); `CALLS,REFERENCES,CONTAINS` with one | Edge types to follow. |
  | `direction` | String | `both` | `outgoing`, `incoming`, or `both` |
  | `kinds` | CSV | `classes,interfaces` | Entity categories to include: `classes`, `interfaces`, `functions`, `endpoints` (HTTP endpoints, `http_endpoint`, and HTTP client calls, `http_client_call`), `other` (turns the kind filter off). Use `relationships=ROUTES_TO&kinds=endpoints,functions` for the endpoint → handler map, and `relationships=HTTP_CALLS,ROUTES_TO&kinds=endpoints,functions` to follow HTTP client calls to the handlers they reach. |

- **`GET /api/repos/:id/graph/repos`**: Query repository-level dependency graph (DEPENDS_ON relations). Returns nodes and edges in JSON format for repository-level cross-dependency tracking.

  | Parameter | Type | Default | Description |
  |-----------|------|---------|-------------|
  | `depth` | u32 | `3` | Traversal depth (1–5) |
  | `direction` | String | `both` | `outgoing`, `incoming`, or `both` |

  Each neighbour's `relation` is `dependency` (the root depends on it) or `dependent` (it depends on the root), whatever the `direction`.

  **Note on Repo-Deps View:** Enables 3D codebase visual tracking of dependencies/dependents across the indexed ecosystem in the web UI. Requires repositories with build manifests (such as Cargo.toml or package.json) to be indexed.

  **Response** (`200 OK`):
  ```json
  {
    "root_id": "app",
    "nodes": [
      { "id": "app", "name": "app", "build_system": "cargo", "group_id": "", "artifact_id": "app", "version": "1.0.0", "is_root": true, "registered": true, "relation": "root" }
    ],
    "edges": [
      { "source": "app", "target": "lib", "type": "DEPENDS_ON" }
    ],
    "total_nodes_found": 2
  }
  ```

  **Note on Overview Mode:** When no `entity` is provided, the server returns every entity of the repository that `kinds` selects, and the edges of the selected relationship types between them. Entities of other repositories are never included. Disconnected nodes are automatically pruned in focused views. With a kind filter, a call between two hidden members (e.g. methods with `kinds=classes`) is shown between their classes. A member's class is the one knot links to it with `CONTAINS`, and the call is not shown when that one is hidden by `kinds`; without that link, the one class of the repository with the member's enclosing class name. When several classes share that name, the call is not shown rather than drawn to each of them.

  **Response** (`200 OK`):
  ```json
  {
    "root_id": "abc123...",
    "nodes": [
      { "id": "...", "name": "handleRequest", "kind": "rust_function", "language": "rust", "file_path": "src/handler.rs", "start_line": 42, "signature": "fn handleRequest(req: Request) -> Response" }
    ],
    "edges": [
      { "source": "...", "target": "...", "type": "CALLS" }
    ],
    "truncated": false,
    "total_nodes_found": 15
  }
  ```

- **`GET /api/repos/:id/graph/expand?entity=...&exclude=...`**: The subgraph of `/graph` around an entity (`entity` or `entity_id` is required), with the same parameters and defaults (`depth` `2`, `relationships` `CALLS,REFERENCES,CONTAINS`), plus an `exclude` parameter (CSV of UUIDs) to skip nodes the frontend already has. Used by the graph viewer when clicking on unexpanded nodes; the viewer passes its own `depth` and `relationships`.

### 📖 Interactive API Documentation (Swagger UI)

- **`GET /docs`**: Interactive Swagger UI page where you can browse every endpoint, inspect request/response schemas, and execute live "Try it out" requests — no external tools needed. The header shows the `knot-server` version, the linked `knot` library version, and the OpenAPI 3.1 stamp side by side, so you always know which versions produced the spec.
- **`GET /api-docs/openapi.json`**: Raw OpenAPI 3.1 JSON spec for importing into Postman, Insomnia, or generating client SDKs.
- **Postman Collection**: We also include a `knot-server.postman_collection.json` file in the repository root to help you quickly test the API with Postman.

The spec is auto-generated at compile time via [`utoipa`](https://crates.io/crates/utoipa) and embedded directly in the binary — no external CDN or internet access required.

### ⚙️ Cluster & Health
- **`GET /api/health`**: Check the health of the server, including connections to Qdrant and Neo4j, and view repository statistics. Each request runs a query on the server's own Neo4j connection pool and checks that Qdrant holds the server's collection, each within 3 seconds. `neo4j` and `qdrant` are `"ok"` or `"error"`, with the reason in `neo4j_error` / `qdrant_error`. With both answering, `status` is `"ok"` (`200`); otherwise `"degraded"` with `503`, the repository statistics still included. Use it as a readiness check, not a liveness one, which would restart the node during a database outage.
- **`GET /api/logs?service=<name>&limit=<n>`**: Recent server log lines kept in memory (`KNOT_SERVER_LOG_BUFFER_LINES`, default 2000), oldest first, as `{ "lines": [...] }`. Only the lines the `RUST_LOG` filter lets through are kept. Unknown `service` → `400`.
- **`GET /api/logs/stream?service=<name>`**: New log lines as Server-Sent Events, one JSON line per `data` field. A client that falls too far behind skips the lines it missed. Fetch `/api/logs` after the stream opens and use `seq` to drop the lines present in both. The server ends every stream when it shuts down (`SIGTERM`, `Ctrl+C`), so an open stream does not hold up the shutdown.

  | Parameter | Type | Default | Description |
  |-----------|------|---------|-------------|
  | `service` | String | *all* | Only this service's lines (see the table below). |
  | `limit` | usize | *whole buffer* | `/api/logs` only: keep the newest `n` matching lines. |

  | Service | Tracing targets |
  |---------|-----------------|
  | `api` | `knot_server::handlers::*` (except webhooks and MCP) |
  | `webhook` | `knot_server::handlers::webhooks` |
  | `mcp` | `knot_server::handlers::mcp` |
  | `worker` | `knot_server::worker*`, `knot_server::git`, `knot_server::locking` |
  | `scheduler` | `knot_server::scheduler`, `knot_server::change_check`, `knot_server::vector_check` |
  | `pipeline` | `knot::pipeline::*` |
  | `db` | `knot::db::*` |
  | `other` | anything else |

  Each line: `{ "seq": 42, "timestamp": "2026-11-28T10:15:30.123Z", "level": "INFO", "target": "knot_server::worker", "service": "worker", "repo_id": "my-repo", "message": "..." }` (`repo_id` comes from the event or its innermost span that records one, and is omitted when there is none; other event fields are appended to `message` as `key=value`). `seq` restarts from 1 when the server restarts.

  > **Security:** logs include repository URLs, local paths and git error output, and `/api/logs*` has no authentication, like the rest of the API. Do not expose them publicly; keep the API on an internal network or behind an authenticating reverse proxy.
- **Distributed Locking**: File-based locking (`<workspace>/.locks/<repo_id>.lock`) allows multiple `knot-server` instances to share a single NFS/EFS workspace, ensuring only one instance indexes a given repository at a time. Lock files live outside the repository directories, so wiping a repository's local dir (fresh clone, failure cleanup) never lets a second node acquire a lock that is still held.
- **Background Scheduler**: Automatically detects and cleans up stale locks, and periodically re-indexes repositories that haven't been synced recently. With the change check on, it also syncs, within minutes, only the repositories whose source changed. The [vector check](#-indexing--webhooks) syncs, at startup and on every poll, those whose vectors are gone from Qdrant.

### 🛠️ Development & Quality Gates

```bash
make check                                  # Run all local quality gates (fmt, clippy, test, dupes, e2e-lint)

# Or run gates individually:
cargo clippy --all-targets --all-features -- -D warnings  # Must pass
cargo fmt -- --check                        # Must pass
cargo test --all-targets --all-features    # Run unit tests
cargo dupes check                           # Code duplication check
./tests/lint_e2e_scripts.sh                 # E2E scripts: syntax, no fixed port, container or /tmp file
```

#### E2E suites

`./tests/run_all_e2e.sh` (or `make e2e`) runs the thirteen suites in `tests/`. By
default it builds `target/debug/knot-server`, starts Neo4j, Qdrant and Jaeger
with `tests/docker-compose.e2e.yml` and removes them at the end. Each
suite also runs alone (`./tests/run_e2e.sh`, …). Graph checks query Neo4j over
its HTTP API with `curl` and `jq`; no suite needs `cypher-shell`, `docker exec`
or `nc`.

**Several suites at a time.** They run in lanes, each with databases, ports and a
share of the CPUs of its own. One line per suite is printed; the output of each is
in `tests/.e2e_logs/`. The number of lanes is half that of the CPUs, at most 6 and
no more than fit in the free memory (3 GB each); `KNOT_E2E_JOBS=2` sets another
one, and `KNOT_E2E_JOBS=1` runs the suites one after another.

**Several runs on one machine.** Each checkout has its own databases: a Compose
project named after its path, on free ports picked for each run, as are those of
the servers under test (`tests/lib/e2e_db.sh`). Runs of several checkouts, knot's
suites and your own databases do not touch each other. Within one checkout, a
second run stops with an error while the first is in progress, where `flock` is
installed (macOS does not ship it).

`./tests/e2e_db.sh up` starts the databases by hand and prints their ports as
`export` lines; `./tests/e2e_db.sh down` removes them, and any that a killed run
left up. A plain `docker compose -f tests/docker-compose.e2e.yml up` stops with an
error: the project name and the ports come from these scripts.
`docker ps --filter name=knot-server-e2e` lists the databases of every checkout.

**Pre-built binary.** `KNOT_SKIP_BUILD=1` tests `target/release/knot-server`
(under `CARGO_TARGET_DIR` when set) and no suite invokes `cargo`;
`KNOT_SERVER_BIN=/path/to/knot-server` tests that binary (a published one, or
a build with `--features ort-load-dynamic`). CI builds the release binary once
and runs the suites with `KNOT_SKIP_BUILD=1`.

**Databases that are already up.** With `KNOT_E2E_EXTERNAL_DB=1` the suites
run no Docker command, one after another, and use the databases on the e2e ports
(CI service containers, a sandbox, another host forwarded to them):

| Service | Address | Variable for another port | Credentials |
|---------|---------|---------------------------|-------------|
| Neo4j Bolt | `bolt://localhost:17687` | `KNOT_E2E_NEO4J_BOLT_PORT` | `neo4j` / `e2e_test_password` |
| Neo4j HTTP | `http://localhost:17474` | `KNOT_E2E_NEO4J_HTTP_PORT` | same |
| Qdrant REST | `http://localhost:16333` | `KNOT_E2E_QDRANT_REST_PORT` | none |
| Qdrant gRPC | `http://localhost:16334` | `KNOT_E2E_QDRANT_GRPC_PORT` | none |
| Jaeger OTLP (tracing suite only) | `localhost:24317` | `KNOT_E2E_JAEGER_OTLP_PORT` | none |
| Jaeger query (tracing suite only) | `http://localhost:26686` | `KNOT_E2E_JAEGER_QUERY_PORT` | none |

```bash
KNOT_E2E_EXTERNAL_DB=1 KNOT_SKIP_BUILD=1 ./tests/run_all_e2e.sh
KNOT_E2E_EXTERNAL_DB=1 ./tests/run_reindex_recovery_e2e.sh   # one suite

# One suite several times, on databases started once
eval "$(./tests/e2e_db.sh up)"
KNOT_E2E_EXTERNAL_DB=1 ./tests/run_mcp_e2e.sh
./tests/e2e_db.sh down
```

Each suite **empties** these databases when it starts (every Neo4j node,
constraint and index but the built-in LOOKUP ones, every Qdrant collection)
and leaves them running, so do not point it at data you want to keep, nor share
them with a run of knot's suites, which have the same default addresses. Without
a Jaeger on those ports the tracing suite reports itself skipped, which
`run_all_e2e.sh` lists apart from the passed and failed suites.

Releases are cut by `cargo-dist` from `.github/workflows/release.yml` on every `vX.Y.Z` tag.
After `announce` publishes the GitHub Release, the hand-written `notify-site` job sends a
`repository_dispatch` (`upstream-release`) to `raultov/knot-site`, which then refreshes the
release feed of <https://www.knot.kz> on its own. It needs the `KNOT_SITE_DISPATCH_TOKEN`
secret: a fine-grained PAT scoped to `raultov/knot-site` with `Contents: Read and write`.
Prereleases are skipped. `allow-dirty = ["ci"]` in `dist-workspace.toml` keeps `dist init`
from overwriting that job.

---

## 🔌 MCP Endpoint (`/mcp`)

knot-server is also an **MCP server**. The `/mcp` endpoint speaks the
[Model Context Protocol](https://modelcontextprotocol.io) over stateless
JSON-RPC HTTP (`POST /mcp`), so MCP clients (Claude Code, opencode, Cursor, …)
can connect directly to knot-server — including a load-balanced cluster.

The endpoint serves the **exact same seven tools** as the `knot-mcp` stdio
binary, backed by the same Neo4j and Qdrant connections the REST API uses:

| Tool | Purpose |
|------|---------|
| `search_hybrid_context` | Semantic + structural code search with dependencies |
| `find_callers` | Reverse dependency lookup (impact analysis) |
| `explore_file` | File structure and entity declarations |
| `list_files` | File layout discovery (repo-relative listing, optional prefix/glob matcher) |
| `list_endpoints` | HTTP endpoint catalogue (JAX-RS / Spring MVC handlers, filter by method or path) |
| `list_repo_dependencies` | Cross-repository dependency graph traversal |
| `list_repositories` | List all indexed repositories with optional name filtering |

`search_hybrid_context` carries knot's result-bound contract verbatim: `max_results`
is 1..=100 (default 5) and is **enforced** — a larger request is clamped to 100 and
the reply says so. There is no pagination: when the bound is not enough, narrow the
search with `kinds` / `path` / `repo_name` or refine the query. The REST search routes
enforce the same default and ceiling (the bounds are derived from knot's constants, so
they cannot drift).

`find_callers` carries knot's truncation contract verbatim: `resolution.total_targets`
is the true pre-truncation target count, `resolution.truncated` flags when the buckets
are only a sample, and the `max_targets` argument (default 25, max 500) is the opt-in
path to the full impact set. Because `/mcp` is a faithful passthrough of knot, REST and
MCP report the **same total** for the same entity.

### What `/mcp` exposes vs. the REST API

The MCP tools are the **read** surface. They mirror the REST read endpoints
almost 1:1, with these differences:

| Capability | MCP tool | REST equivalent |
|------------|----------|-----------------|
| Semantic code search | `search_hybrid_context` | `GET /api/repos/{id}/search`, `GET /api/search` |
| Caller / impact analysis | `find_callers` | `GET /api/repos/{id}/callers`, `GET /api/callers` |
| File anatomy | `explore_file` | `GET /api/repos/{id}/explore` |
| File layout discovery | `list_files` | — **MCP only** (by design: it is an agent-oriented "what files exist here?" aid used to pick `path` filters; REST clients have `GET /api/repos/{id}/explore` and the search routes' `path` filter instead) |
| HTTP endpoint catalogue | `list_endpoints` | — **MCP only** (the graph API reaches endpoints through `ROUTES_TO` edges, and `find_callers` / the callers routes report them in the `routes_to` bucket) |
| Cross-repo dependencies | `list_repo_dependencies` | `GET /api/repos/{id}/deps`, `GET /api/repos/{id}/graph/repos` |
| List indexed repositories | `list_repositories` | `GET /api/repos` |
| Register / sync / delete a repository | — **REST only** | `POST /api/repos`, `POST /api/repos/{id}/sync`, `DELETE /api/repos/{id}` |
| Server health, indexing progress | — **REST only** | `GET /api/health`, `GET /api/repos/{id}/progress` |
| Raw entity subgraph | — **REST only** | `GET /api/repos/{id}/graph` |

`/mcp` is read-only: if a repository is not indexed yet, register it through
the REST API (or ask the operator) before calling the tools. The `initialize`
response repeats this in its `instructions`, so a well-behaved client learns it
during the handshake.

### Client configuration

Point your MCP client at the server (or the cluster's load balancer). The
configuration syntax differs per tool — use the block that matches yours.

**opencode** (`opencode.json`):

```json
{
  "mcp": {
    "knot": {
      "type": "remote",
      "url": "http://localhost:3000/mcp",
      "enabled": true
    }
  }
}
```

**Claude Code** (CLI, or a project-scoped `.mcp.json`):

```bash
claude mcp add --transport http knot http://localhost:3000/mcp        # user scope
claude mcp add --transport http --scope project knot http://localhost:3000/mcp
```

The manual `.mcp.json` form is `{"mcpServers":{"knot":{"type":"http","url":"http://localhost:3000/mcp"}}}`.

**Codex CLI** (`~/.codex/config.toml`):

```toml
[mcp_servers.knot]
url = "http://localhost:3000/mcp"
```

Some Codex versions require the experimental Rust MCP client for remote HTTP;
add `[features]` / `experimental_use_rmcp_client = true` if the server does not
appear. Verify from inside a session with `/mcp`.

**Cursor** (`.cursor/mcp.json`):

```json
{ "mcpServers": { "knot": { "url": "http://localhost:3000/mcp" } } }
```

**VS Code / GitHub Copilot** (`.vscode/mcp.json` — note the `servers` key):

```json
{ "servers": { "knot": { "type": "http", "url": "http://localhost:3000/mcp" } } }
```

**Gemini CLI** (`~/.gemini/settings.json` — note `httpUrl`, not `url`):

```json
{ "mcpServers": { "knot": { "httpUrl": "http://localhost:3000/mcp" } } }
```

To smoke-test the endpoint without any client, `tools/list` works before any
`initialize` — that is what stateless means:

```bash
curl -s -X POST http://localhost:3000/mcp \
  -H 'Content-Type: application/json' -H 'Accept: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' \
  | jq '.result.tools[].name'
```

### Troubleshooting

The endpoint also appears in Swagger UI (`/docs` → **MCP**) with a ready-to-run
`tools/list` example, which is the fastest way to check connectivity, the
`KNOT_SERVER_MCP_ENABLED` flag and the tool surface.

| Symptom | Meaning |
|---------|---------|
| `GET /mcp` → `405` + `Allow: POST, DELETE` | **Correct.** A stateless server opens no SSE stream, so there is nothing to attach to. Compliant clients tolerate this. |
| `406 Not Acceptable` | The `Accept` header excludes `application/json` (and `*/*` / `type/*`). Use a JSON-capable client or set `Accept: application/json`. |
| `415 Unsupported Media Type` | `Content-Type` is not `application/json`. |
| `403 Forbidden` | The request's `Origin` is neither a loopback origin nor listed in `KNOT_SERVER_MCP_ALLOWED_ORIGINS`. Only browser pages send `Origin`, Swagger UI's "Try it out" included: to use it on `/mcp` through another address than `localhost`, list that address's origin (e.g. `http://knot.internal:3000`). |
| `400` + `code -32600` | The body is a JSON-RPC **batch** (removed from the protocol in 2025-06-18: send one message per request), or JSON that is not a JSON-RPC message: no `method`, a null or non-integer `id`, `jsonrpc` other than `"2.0"`. |
| `400` + `code -32700` | The body is not valid JSON. |
| `400` + `code -32000` | The `MCP-Protocol-Version` header names a revision the server does not support; the message lists the supported ones. `initialize` is exempt: it negotiates the revision in its body. |
| `200` + `error.code -32601` | Unknown method (e.g. `resources/list`). The seven tools live under `tools/*`. |
| `200` + `error.code -32602` | A supported method with params that do not fit it, e.g. `tools/call` without `params.name`. |
| `200` + `result.isError: true`, `Invalid 'repo_name': expected …` | An argument whose type the tool's `inputSchema` does not allow, e.g. a number or `[]` for `repo_name`, or `"ten"` for `max_results`. The tool did not run. |
| `404` on `/mcp` | `KNOT_SERVER_MCP_ENABLED=false` (the route is not mounted). |

### Statelessness — no sticky sessions required

`/mcp` is **stateless by design**: the server never issues a
`Mcp-Session-Id` header, keeps no handshake state, and every request is
self-contained. A load balancer can distribute requests by load with **no
session affinity**, and rolling deployments need no session draining — any
node can answer any request, including `tools/list` and `tools/call` from a
node that never saw the client's `initialize`.

### Scope semantics (`repo_name`)

Over `/mcp`, `repo_name: "all"` means **everything indexed in Neo4j** — a
faithful passthrough to the knot engine, exactly as `knot-mcp` behaves. By
contrast, `repo=all` on the REST endpoints (`/api/search`, `/api/callers`)
expands to the **registered** repositories and rejects unknown names. If the
graph and the registry ever diverge (e.g. a repository was deleted from the
registry but not from Neo4j), the two surfaces report different corpora. This
is intentional — `/mcp` must be a faithful copy of `knot-mcp` — but it is
worth knowing when mixing transports.

### Configuration & security

- `KNOT_SERVER_MCP_ENABLED` (default `true`): set to `false` to unmount `/mcp`
  entirely (requests then hit the 404 fallback).
- `/mcp` is **unauthenticated**, like the rest of the API. Anyone who can
  reach it can read the whole index. Protect it at the network layer — or, if
  you build your own gateway, every client above supports a `headers` field
  so a bearer token can be attached at the edge.
- Against DNS rebinding, which turns a web page into a client on your network,
  `/mcp` answers `403` to a request whose `Origin` header is not a loopback
  origin or listed in `KNOT_SERVER_MCP_ALLOWED_ORIGINS`. The clients above send
  no `Origin` and are unaffected; a browser-based client on another host needs
  its origin listed. The REST API has no such check and serves the same index,
  so this narrows the exposure without replacing network-level protection.

---

## 🛠️ Installation

<details open>
<summary><b>For Humans</b></summary>

**Option A: Let an LLM do it**

Paste this into any LLM agent (Claude Code, OpenCode, Cursor, etc.):

```
Install knot-server via Docker Compose and then install the knot-server admin skills by following: https://raw.githubusercontent.com/raultov/knot-server/master/README.md
```

</details>

<details>
<summary><b>For LLM Agents</b></summary>

### Step-by-Step Instructions

Follow these two phases in order. Ask the user for input where indicated.

#### Phase 1: Docker Compose Installation

1. **Check prerequisites**: Verify Docker and Docker Compose are installed:
   ```bash
   docker --version && docker compose version
   ```
   If either is missing, stop and tell the user to install Docker first.

2. **Choose an install directory**: Ask the user where to install the Docker Compose files.
   Default: `~/knot-server`.
   ```bash
   mkdir -p ~/knot-server && cd ~/knot-server
   ```

3. **Download the required files**:
   ```bash
   curl -O https://raw.githubusercontent.com/raultov/knot-server/master/docker-compose.yml
   curl -O https://raw.githubusercontent.com/raultov/knot-server/master/.env.example
   curl -O https://raw.githubusercontent.com/raultov/knot-server/master/up.sh
   curl -O https://raw.githubusercontent.com/raultov/knot-server/master/down.sh
   chmod +x up.sh down.sh
   cp .env.example .env
   ```

4. **Configure `.env`**: Ask the user if they want to index local repositories.
   - If **yes**, ask for the parent directory path (e.g. `/home/user/workspace`) and set
     `KNOT_LOCAL_REPOS_DIR` in `.env`.
   - If **no**, leave the default.

5. **Create the placeholder directory** (required on first run):
   ```bash
   mkdir -p ~/.knot/empty
   ```

6. **Start the stack**:
   ```bash
   ./up.sh -d
   ```

7. **Verify the server is healthy** (wait up to 30 seconds for services to start):
   ```bash
   sleep 15 && curl -fsS http://localhost:3000/api/health | jq
   ```
   Expected: `"status": "ok"`. If it fails, retry after another 15 seconds.
   If it still fails, check `docker compose logs` for errors.

#### Phase 2: MCP and Admin Skills

8. **Connect your agent to `/mcp`** for code exploration (see "Client configuration"
   in the MCP Endpoint section), then **install the admin skills** for cluster management:
   ```bash
   curl -fsSL https://raw.githubusercontent.com/raultov/knot-server/master/scripts/install-admin-skills.sh | bash
   ```
   This installs `knot-server-repos`, `knot-server-ops` and `knot-server-index` into
   `~/.agents/skills` and `~/.claude/skills`. No prompts.

### Verification

After both phases, confirm everything works:

```bash
# Server health
curl -fsS http://localhost:3000/api/health | jq

# Open the Swagger UI (optional)
# http://localhost:3000/docs

# Open the graph viewer (optional)
# http://localhost:3000/graph
```

</details>

### Prerequisites

| Component    | Version | Notes                              |
|--------------|---------|-----------------------------------|
| Docker       | 20.10+  | For running Qdrant and Neo4j      |
| qdrant       | 1.x     | Vector database (docker)          |
| neo4j        | 5.x     | Graph database (docker)           |

### 🐳 Official Docker Image

The official Docker image is available on Docker Hub:
**[`raultov/knot-server:latest`](https://hub.docker.com/r/raultov/knot-server)**

This image is lightweight (`debian:trixie-slim` based) and comes pre-packaged
with the `knot-server` binary, `git`, and SSH clients — everything needed to
clone and index repositories. It is the recommended way to deploy `knot-server`
in containerized environments (Docker, Docker Compose, or Kubernetes).

> **CPU requirement:** the image needs a CPU with AVX2. On older or low-power
> CPUs (Intel Atom / Celeron / Pentium J and N series, pre-Haswell Intel) it
> exits with code 132 and no logs — see
> [Running on CPUs without AVX2](#running-on-cpus-without-avx2-exit-code-132--illegal-instruction).

### Option A: Quick Install (curl)

A single command that auto-detects your OS and architecture — no `sudo` or
manual platform selection needed:

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/raultov/knot-server/releases/latest/download/knot-server-installer.sh | sh
```

For a specific version, use the release tag in the URL (e.g. `v0.27.0`):
```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/raultov/knot-server/releases/download/v0.27.0/knot-server-installer.sh | sh
```

### Option B: Docker Compose (Pre-built Image)

The easiest way to run `knot-server` with its dependencies. Just download the
`docker-compose.yml` file and run:

```bash
curl -O https://raw.githubusercontent.com/raultov/knot-server/master/docker-compose.yml
curl -O https://raw.githubusercontent.com/raultov/knot-server/master/.env.example
curl -O https://raw.githubusercontent.com/raultov/knot-server/master/up.sh
curl -O https://raw.githubusercontent.com/raultov/knot-server/master/down.sh
chmod +x up.sh down.sh
cp .env.example .env          # edit .env to set KNOT_LOCAL_REPOS_DIR etc.
# Create the required empty placeholder directory (only needed once)
mkdir -p ~/.knot/empty
./up.sh -d
```

This pulls the pre-built [`raultov/knot-server`](https://hub.docker.com/r/raultov/knot-server)
image from Docker Hub along with Qdrant and Neo4j — no compilation needed.

The `up.sh` and `down.sh` scripts are convenience wrappers around `docker compose`.
See the [Convenience Scripts](#-convenience-scripts) section below for usage details.

#### SSH credentials for private repositories

The container copies your SSH keys at startup and fixes permissions automatically
(avoiding the `Bad owner or permissions` error that occurs with a direct bind-mount
into `/root/.ssh`).

By default it uses `~/.ssh`. Override with `KNOT_SSH_KEYS_DIR`:

```bash
# Use a specific key directory (e.g. corporate Bitbucket keys)
KNOT_SSH_KEYS_DIR=/path/to/your/ssh/keys docker compose up
```

##### Passphrase-protected keys (corporate / enterprise environments)

Copying SSH key files alone is not enough when keys are protected by a
passphrase — the `ssh-agent` running on the host must be forwarded into the
container. The `docker-compose.yml` does this automatically by mounting the
host socket:

```yaml
environment:
  - SSH_AUTH_SOCK=/ssh-agent
volumes:
  - ${SSH_AUTH_SOCK}:/ssh-agent:ro
```

Make sure your host `ssh-agent` is running and the key is loaded before
starting the stack (`ssh-add ~/.ssh/id_rsa`).

> **Headless servers (no `ssh-agent`):** when `SSH_AUTH_SOCK` is unset,
> `docker compose` refuses to start with
> `invalid spec: :/ssh-agent:ro: empty section between colons`. Remove the
> `SSH_AUTH_SOCK=/ssh-agent` environment line and the
> `${SSH_AUTH_SOCK}:/ssh-agent:ro` volume line from `docker-compose.yml`;
> passphrase-less key files in `KNOT_SSH_KEYS_DIR` keep working without them.

##### GitHub deploy keys and several private repositories

A GitHub deploy key grants access to **one** repository and cannot be added to
a second one. Several deploy keys in the key directory do not solve this: SSH
authenticates with the first key GitHub accepts, and GitHub then denies the
repositories that key does not cover (`ERROR: Repository not found`). To index
more than one private repository of the same host, use a key added to a user
(or machine-user) account, or give each deploy key a host alias of its own in a
`config` file in the key directory:

```
Host github-repo-a
  HostName github.com
  IdentityFile ~/.ssh/deploy_key_repo_a
  IdentitiesOnly yes
```

and register the repository with that alias as its host
(`"url": "git@github-repo-a:owner/repo-a.git"`). The server has no HTTPS
credentials, so an `https://` URL does not work for a private repository.

Put `known_hosts` in the key directory as well (for example
`ssh-keyscan github.com > known_hosts`): the container starts with an empty
`/root/.ssh`, so without it SSH clones fail with `Host key verification failed`.

#### Indexing local repositories

To index a repository that lives on your host machine instead of a remote URL,
mount the parent directory into the container **at the same absolute path** so
that paths you pass to the API resolve transparently.

The easiest way is to set `KNOT_LOCAL_REPOS_DIR` in the `.env` file (copy
`.env.example` as a starting point):

```bash
# .env
KNOT_LOCAL_REPOS_DIR=/home/raultov/workspace
```

Then just run `docker compose up`. Alternatively, prefix the variable on the
command line:

```bash
KNOT_LOCAL_REPOS_DIR=/home/raultov/workspace docker compose up
```

Then register the repo with its local path:

```bash
curl -X POST http://localhost:3000/api/repos \
  -H "Content-Type: application/json" \
  -d '{
    "url": "/home/raultov/workspace/github/ui"
  }'
```

> **Note:** `KNOT_LOCAL_REPOS_DIR` is mounted **read-only**. The server only
> reads the repository at that path: instead of `git clone`, each sync mirrors
> its working tree into the workspace (`<workspace>/ui`, the `local_path` that
> `GET /api/repos/ui` shows) and indexes the mirror, whatever branch it has
> checked out. See [Local filesystem paths in `url`](#-repository-management).

To index one branch of that repository rather than its working tree, register
its `.git` with the branch (`"url": "/home/raultov/workspace/github/ui/.git",
"branch": "master"`, id `ui`). The server runs git on it as root while the
files belong to your user; the image's entrypoint allows that
(`safe.directory '*'`), so nothing more is needed.

If you already have Neo4j and Qdrant running on your host machine (not in containers),
use `--network host` so the container can reach them via `localhost`:

```bash
docker run --network host \
  -v ${HOME}/.ssh:/tmp/ssh_keys:ro \
  raultov/knot-server:latest
```

> **Note:** The `raultov/knot-server` image does **not** include Neo4j or Qdrant.
> Running `docker run` without `--network host` and without pointing to external
> databases will fail — the container defaults to `localhost` which refers to
> itself, not your host.

### Option C: Build from Source

Clone the repository and build the binary:

```bash
git clone https://github.com/raultov/knot-server
cd knot-server
cargo build --release
```

#### Running with Docker Compose from source

The repo includes `docker-compose.dev.yml`, a development overlay that adds
`build: .` on top of `docker-compose.yml`. Use it when you want docker compose
to build the image locally instead of pulling from DockerHub:

```bash
# Build the image from source
docker compose -f docker-compose.yml -f docker-compose.dev.yml build

# Start the full stack using the locally built image
docker compose -f docker-compose.yml -f docker-compose.dev.yml up

# Rebuild and start in one step
docker compose -f docker-compose.yml -f docker-compose.dev.yml up --build

# With local repos exposed (see "Indexing local repositories" above)
KNOT_LOCAL_REPOS_DIR=/home/user/workspace \
  docker compose -f docker-compose.yml -f docker-compose.dev.yml up
```

> **Tip:** You can add a shell alias to avoid repeating the `-f` flags:
> ```bash
> alias dc-dev='docker compose -f docker-compose.yml -f docker-compose.dev.yml'
> dc-dev up --build
> ```

#### Running on CPUs without AVX2 (exit code 132 / `Illegal instruction`)

**Symptom:** the container restarts in a loop with exit code `132` and **empty
logs**; even `knot-server --help` prints `Illegal instruction (core dumped)`.

**Cause:** the default build statically links the prebuilt ONNX Runtime that the
`ort` crate downloads, and that binary uses CPU instructions (AVX/AVX2) the host
lacks. Check with `grep -c avx2 /proc/cpuinfo` (`0` means affected). This
applies to the Docker Hub image and to any default build; rebuilding from
source unchanged does not help, because the same prebuilt runtime is linked
again. The same prebuilt runtime also needs glibc 2.38 to link
(`undefined symbol: __isoc23_strtol` on Debian 12 / Ubuntu 22.04).

**Fix:** build with the `ort-load-dynamic` feature and ship Microsoft's official
ONNX Runtime shared library, which selects its kernels at runtime. Nothing is
downloaded or linked statically. Changes to the `Dockerfile`:

```dockerfile
# Builder stage: build with the feature instead of the default.
RUN cargo build --release --features ort-load-dynamic && strip target/release/knot-server

# Builder stage: fetch Microsoft's official build from its NuGet package (a zip).
RUN apt-get update && apt-get install -y --no-install-recommends unzip \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /opt/onnxruntime/lib \
    && curl -fsSL -o /tmp/onnxruntime.nupkg \
       https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/1.31.0/microsoft.ml.onnxruntime.1.31.0.nupkg \
    && unzip -j /tmp/onnxruntime.nupkg 'runtimes/linux-x64/native/*' -d /opt/onnxruntime/lib \
    && rm /tmp/onnxruntime.nupkg

# Runtime stage: ship the library and tell `ort` where it is.
RUN apt-get update && apt-get install -y --no-install-recommends libstdc++6 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /opt/onnxruntime/ /opt/onnxruntime/
ENV ORT_DYLIB_PATH=/opt/onnxruntime/lib/libonnxruntime.so
```

Without a usable library, `knot-server` exits at startup with an error that
names `ORT_DYLIB_PATH` and the minimum version, before any model download.

Choosing the ONNX Runtime version: `1.31` or newer (knot 1.18.0 uses `ort`'s
`api-31` level; an older library, such as the `1.28` earlier versions of this
recipe used, is rejected at startup). The safest choice is `1.31.0`, the
version `ort` 2.0.0-rc.15 targets. Use `runtimes/linux-arm64/native/*` on arm64.
Microsoft's GitHub release archives (`onnxruntime-linux-x64-<version>.tgz`) are
no longer downloadable at the URLs earlier versions of this recipe used.

Verified with ONNX Runtime 1.28.0 on an Intel Celeron J3455 (SSE4.2, no AVX):
knot 1.16.0's `ort-load-dynamic` builds on Debian 12 (glibc 2.36) and indexes,
searches and resolves callers (through knot-lite 0.7.0). knot-server 0.9.8 ran
on the same host with the equivalent hand-made `ort` change this feature
replaces. With knot 1.18.0, a `--features ort-load-dynamic` release build
loading ONNX Runtime 1.31.0 from the NuGet package passes
`tests/run_index_lifecycle_e2e.sh` (indexing, search, explore, incremental
sync) on x86-64 Linux; it has not been re-run on a CPU without AVX.

###  Convenience Scripts

The repo includes `up.sh` and `down.sh` wrappers around `docker compose`.

**Start the stack:**
```bash
# Default (port 3000)
./up.sh

# Detached mode
./up.sh -d

# With custom port
KNOT_SERVER_PORT=6060 ./up.sh -d

# Rebuild from source (dev overlay)
KNOT_SERVER_PORT=6060 docker compose -f docker-compose.yml -f docker-compose.dev.yml up --build -d
```

**Stop the stack:**
```bash
# Stop containers, keep all data
./down.sh

# Stop and delete DB volumes (Qdrant, Neo4j, workspace)
./down.sh --clean

# Stop and delete only repos.json (keep DB volumes)
./down.sh --json

# Stop and delete the cloned repositories and repos.json (keep DB volumes)
./down.sh --repos

# Stop and delete EVERYTHING (volumes + repos.json + cloned repositories)
./down.sh --all
```

| Flag | Effect |
|------|--------|
| *(none)* | Stop containers, preserve all data |
| `--clean` / `-c` | Also delete this stack's Docker volumes (Qdrant, Neo4j, workspace, fastembed cache) |
| `--json` / `-j` | Also delete `~/.knot/repos/repos.json` (repository registry) |
| `--repos` / `-r` | Also delete everything else in `~/.knot/repos/`: the cloned repositories and `repos.json`. Only `.knot/` and `fastembed_cache/` are kept |
| `--all` / `-a` | All of the above (`-c -j -r`): volumes, `repos.json` and the cloned repositories |

---

## 🤖 Using with AI Assistants (Claude Code, OpenCode, Codex, Cursor, Copilot, Gemini)

AI agents use knot-server in two ways:

| Need | How | Covers |
|------|-----|--------|
| **Explore code** | The [MCP endpoint](#-mcp-endpoint-mcp) (`POST /mcp`) | Semantic search, callers / impact analysis, file outlines, file and endpoint listings, cross-repo dependencies, indexed repositories |
| **Run the cluster** | The **admin skills** below (REST via `curl`) | Register / sync / delete repositories, webhooks, failure reasons, health, progress, logs, metrics, stuck repositories, `/index` |

Connect your agent to `/mcp` first (see [Client configuration](#client-configuration)):
it gets the code tools natively, with no prompt plumbing. The skills only cover what
`/mcp` does not, because `/mcp` is read-only.

### Admin skills

Three [Agent Skills](https://agentskills.io) (`skills/<name>/SKILL.md`). Agents only
read each skill's `name` and `description` up front and load the rest when a task
needs it.

| Skill | Use it to |
|-------|-----------|
| `knot-server-repos` | Register, re-register, sync and delete repositories; read `status`, `last_error` and `resync_pending`; diagnose a repository in `error`; set up and test webhooks |
| `knot-server-ops` | Check a node or cluster: health, indexing progress, logs by service, Prometheus metrics, stuck repositories and locks, multi-node checks, embedding model mismatches, whether `/mcp` answers |
| `knot-server-index` | Register the current directory, or re-index it, and wait until it is indexed (`/knot-server-index` in Claude Code) |

### Install the admin skills

```bash
curl -fsSL https://raw.githubusercontent.com/raultov/knot-server/master/scripts/install-admin-skills.sh | bash
```

Run the same command to **install, update or migrate**. Without options it upgrades
every installation it finds, including those of the old `.knot-server-agent-skills.sh`
(OpenCode, Claude Code, Gemini CLI or `~/.agents/skills`), in place:

- it writes the new skills where the old ones lived (e.g. `~/.config/opencode/skills`);
- it deletes the old code-exploration skills (`knot-server-search`, `-callers`, `-explore`,
  `-deps`, `-graph`, `-workflows`, `-preflight`, `-list-repos`), which `/mcp` replaces;
- it deletes the old `/index` command files, the flat `.md` copies in `~/.agents/skills`
  and the `.knot-server-agent-skills/` extraction directory, but only when their content
  shows that the knot-server installer created them;
- it removes the `knot-server-*` entries the old installer added under `"skills"` in
  `opencode.json` (global and project). A stale
  entry would otherwise override the new skill of the same name;
- if an OpenCode permission rule denies the `knot-server-*` skills (OpenCode would then
  neither show nor load them), it asks whether to allow them (adapting the rule, or
  adding an allow rule after a broader one), to remove the knot-server rule, or to keep
  it. Without a terminal it keeps the rule and says so. Both the `permissions` rules
  and the older `permission.skill` format are understood.

`opencode.json` is only rewritten when it is strict JSON, always after saving a
timestamped `.bak-*` copy. A file with comments is reported for a manual edit, since
rewriting it would drop them.

With nothing to upgrade, it installs into `~/.agents/skills` (read by Codex, Cursor,
Gemini CLI, GitHub Copilot and OpenCode) and `~/.claude/skills` (Claude Code).
Preview the changes first with `--dry-run`. Options (after `bash -s --` when piping):

| Option | Effect |
|--------|--------|
| `--dry-run` | Print what would change and change nothing |
| `--global` | Install into `~/.agents/skills` and `~/.claude/skills`, whatever is already installed |
| `--project` | Install into `./.agents/skills` and `./.claude/skills` of the current project |
| `--dir DIR` | Install only into `DIR` |
| `--no-claude` | Skip the `.claude/skills` copy (`--global`, `--project`, first install) |
| `--ref REF` | Download the skills of a tag or branch, e.g. `--ref v0.11.0` to match your server |
| `--permissions allow\|remove\|keep` | Answer the OpenCode permission question without asking |
| `--uninstall` | Remove the skills, current and old, from every location found |

From a checkout, `./scripts/install-admin-skills.sh` installs the local `skills/`.
Restart the agent afterwards so it discovers them. The old one-liner
(`.knot-server-agent-skills.sh`) now only prints these instructions.

---

## ⚙️ Configuration

`knot-server` is configured entirely via environment variables or CLI flags.

| Environment Variable | Default Value | Description |
|----------------------|---------------|-------------|
| `KNOT_SERVER_PORT` | `3000` | Port the REST API binds to |
| `KNOT_SERVER_BIND_ADDR` | `0.0.0.0` | Address the server binds to |
| `KNOT_WORKSPACE_DIR` | `/var/lib/knot/repos` | Directory where Git repos are cloned & locks are managed. Ensure the user running the server has write access (e.g., `export KNOT_WORKSPACE_DIR=$HOME/.knot/repos`). A relative path is resolved against the server's working directory at startup. |
| `KNOT_SERVER_QDRANT_URL` | `http://localhost:6334` | URL to the Qdrant instance |
| `KNOT_SERVER_QDRANT_COLLECTION`| `knot_entities` | Explicit Qdrant collection override. By default the collection is **derived**: the model's suffix is appended to `knot_entities` (`knot_entities_bge768` for BGE-base). An explicitly supplied value always wins. |
| `KNOT_SERVER_NEO4J_URI` | `bolt://localhost:7687` | URI to the Neo4j instance |
| `KNOT_SERVER_NEO4J_USER` | `neo4j` | Neo4j username |
| `KNOT_NEO4J_PASSWORD` | *(required)* | Neo4j password |
| `KNOT_EMBED_MODEL` | `AllMiniLML6V2` | Embedding model used for **both** indexing and query embedding, owned by `knot`. The supported set is closed to exactly two models: `AllMiniLML6V2` (384, default) and `BGEBaseENV15` (768). The vector **dimension** and the default collection are derived from the model; changing the model requires a full re-index. |
| `KNOT_SERVER_EMBED_DIM` | *(deprecated)* | **Deprecated.** The dimension is derived from `KNOT_EMBED_MODEL`. An agreeing value still parses and warns; a contradicting one aborts. Removed in the next major. |
| `KNOT_SERVER_RAYON_THREADS`| *(all cores)* | Number of threads for parallel source code parsing. Reduces CPU usage when set to a low value (e.g. `2`). Must be at least `1` and at most what a Rayon pool runs (`65535` on 64-bit targets). |
| `KNOT_SERVER_BATCH_SIZE` | `128` | Number of code entities buffered in memory per indexing batch. Lower values reduce RAM usage. Must be at least `1` and at most `576460752303423487` (knot's maximum). |
| `KNOT_SERVER_INGEST_CONCURRENCY` | `4` | Number of concurrent async tasks for embedding computation and database ingestion. Lower values reduce RAM and CPU usage. Must be at least `1` and at most `2305843009213693951` (knot's maximum). |
| `KNOT_SERVER_POLL_INTERVAL_SECS` | `3600` (1h) | How often the background scheduler and the [vector check](#-indexing--webhooks) run. The first pass runs at startup, and the interval is wall-clock time, so a suspended host does not push the next pass back. Must be at least `1`. |
| `KNOT_SERVER_MAX_INDEX_AGE_SECS` | `86400` (24h) | Age before a repository is automatically re-indexed. A pass syncs a repository whose index reaches this age within half a poll interval, so each repository is synced on the pass nearest that age. |
| `KNOT_SERVER_CHANGE_CHECK_INTERVAL_SECS` | `0` (off) | Seconds between the end of one change check and the start of the next: the source of each idle `indexed` repository is checked, a sync being enqueued only when it changed (see [Change check](#-indexing--webhooks)). `60` or more suits most setups. |
| `KNOT_SERVER_STALE_LOCK_TIMEOUT_SECS` | `3600` (1h) | Timeout before a repository lock file (`<workspace>/.locks/<repo_id>.lock`) is considered orphaned and removed. Only a repository still in `cloning` / `pulling` / `indexing` can have an orphaned lock: its lock file is removed and the repository re-queued. A lock file that a live worker still holds is never removed, however old, and the file every finished job leaves on an idle repository is left alone. |
| `KNOT_SERVER_STUCK_CHECK_INTERVAL_SECS` | `60` | How often the server looks for repositories stuck in `cloning` / `pulling` / `indexing` with no worker holding their lock (left by a crashed node). A repository seen stuck on two consecutive checks is re-enqueued. Must be at least `1`. |
| `KNOT_SERVER_QUEUE_CAPACITY` | `16` | Maximum number of jobs in the background indexing queue. Returns `429 Too Many Requests` when full. Must be at least `1`, with which the [vector check](#-indexing--webhooks) syncs nothing by itself; a value too large to allocate is refused at startup. |
| `RUST_LOG` | `info` | Log level (`debug`, `info`, `warn`, `error`) |
| `KNOT_SERVER_METRICS_ENABLED` | `true` | Enable Prometheus metrics endpoint at `/metrics` |
| `KNOT_SERVER_MCP_ENABLED` | `true` | Enable the stateless MCP endpoint at `/mcp` |
| `KNOT_SERVER_MCP_ALLOWED_ORIGINS` | *(none)* | Origins, comma-separated, whose browser pages may call `/mcp` besides the loopback ones (`http(s)://localhost`, `127.0.0.1`, `[::1]`, any port), e.g. `https://tools.example.com`; `*` allows any. Write each as the browser sends it, `scheme://host[:port]` without a path; the startup log warns about an entry that can never match. A request with another `Origin` gets `403`; one without `Origin` (every non-browser client) is served. |
| `KNOT_SERVER_ALLOW_CLEAN_SYNC` | `false` | Accept `POST /api/repos/{id}/sync?clean=true`, which deletes a repository's index and rebuilds it from every file (see [Clean sync](#-clean-sync)). Otherwise a clean sync answers `403`. In a cluster, enable it only once every node runs a version that has it. |
| `KNOT_SERVER_LOG_BUFFER_LINES` | `2000` | Number of recent log lines kept in memory for `GET /api/logs` and the `/graph` logs panel. Must be between `1` and `1000000`. |

> **Note:** When using Docker Compose, export `KNOT_SERVER_PORT` _before_ `docker compose up`
> so the port mapping in `docker-compose.yml` also changes (defaults to `3000:3000`).
> Example: `KNOT_SERVER_PORT=8080 docker compose up`

### Embedding Model Selection

`KNOT_EMBED_MODEL` is the single lever. The supported set is closed to exactly
two models — the vector dimension **and** the default Qdrant collection are
both derived from it:

| Model (`KNOT_EMBED_MODEL`) | Dimension | Default collection |
|---|---|---|
| `AllMiniLML6V2` *(default)* | 384 | `knot_entities` (unchanged, byte-for-byte) |
| `BGEBaseENV15` *(opt-in)* | 768 | `knot_entities_bge768` (derived) |

A Qdrant collection's vector size is fixed at creation, so a
different-dimension model cannot share the default collection — deriving a
suffixed one prevents the collision. An explicitly supplied
`KNOT_SERVER_QDRANT_COLLECTION` always wins.

Indexing and search must use the **same** embedding model: vectors built with one
model are not comparable with queries embedded by another, and because the
dimensions often match (e.g. two different 384-dim models) the mismatch would
not error — it would only silently degrade recall.

`KNOT_SERVER_EMBED_DIM` / `--embed-dim` are **deprecated**: the dimension is
derived from the model. An agreeing value still parses (with a deprecation
warning naming the next removal); a contradicting one aborts, because it means
the operator believes a different model is active:

```
KNOT_EMBED_MODEL=BGEBaseENV15 KNOT_SERVER_EMBED_DIM=384 knot-server
# Error: KNOT_SERVER_EMBED_DIM (384) does not match the selected embedding model
#        'BGEBaseENV15' (native dimension 768). Unset KNOT_SERVER_EMBED_DIM / --embed-dim: ...
```

### Startup Embed Guard

At startup — before any collection is created or touched — `knot-server` runs
knot's guard ladder with three possible outcomes:

1. **Proceed silently** — fresh deployment (collection absent), or everything
   agrees (dimension + every persisted per-repository embed marker).
2. **Abort** — the configured model cannot write valid vectors into the
   existing collection (dimension mismatch), or every marked repository was
   indexed with another model:
   ```
   Qdrant collection 'knot_entities' holds 384-dimensional vectors but the
   configured embedding model 'BGEBaseENV15' produces 768-dimensional ones. ...
   ```
   The message names the collection, both dimensions, the model and the fix.
3. **Warn** — a partial mixed estate: repositories indexed with the other
   model exist in the graph (Neo4j is model-agnostic) but are **invisible to
   semantic search** from this collection; they are named in the warning so
   they can be re-indexed. `find_callers` / `explore_file` / `deps` still
   return them.

A Qdrant that lost its data looks like a fresh deployment to this guard. Once the
server has started, the [vector check](#-indexing--webhooks) finds the repositories
that had vectors in it and indexes them again.

The default-model upgrade path from `v0.7.0` needs **zero re-index and zero
configuration change**: the default stays `AllMiniLML6V2`/384 on
`knot_entities`, and the index state is accepted unchanged. Adopting
`BGEBaseENV15` is a deliberate opt-in whose only cost is a clean re-index of
every repository; per-repository markers are written at index time so future
mismatches are always explicit.

> **⚠️ Embedding default flip — rebuild and re-index together.**
> When upgrading `knot` *or* `knot-server` across a **default model flip**
> (e.g. an older binary whose default was `BGEBaseENV15`, now `AllMiniLML6V2`):
> if the on-disk state/collection was built by the other model, the startup
> guard aborts with an actionable message naming the collection, both
> dimensions and the model. Wipe the collection (or unset
> `KNOT_EMBED_MODEL`/opt into the model already in use) and re-index, then
> restart. Note the inverse hazard: switching between two models of the
> **same dimension** produces no dimension error, only silent recall loss —
> the persisted markers make that class explicit too. Always rebuild and
> re-index together.

### Docker Compose Host Variables

These variables are consumed by `docker compose` itself (not by the server binary) to configure volume mounts and published ports.
Copy `.env.example` to `.env` and set the values there so you do not have to prefix them on every `docker compose up`.

| Variable | Default | Description |
|----------|---------|-------------|
| `KNOT_SSH_KEYS_DIR` | `~/.ssh` | Directory of SSH key *files* to make available inside the container. Keys are copied to `/root/.ssh` with correct ownership and permissions at startup. |
| `SSH_AUTH_SOCK` | *(host socket)* | Path to the host SSH agent socket. Forwarded into the container at `/ssh-agent` so passphrase-protected keys work without re-entering the passphrase. Requires the host `ssh-agent` to be running with the key already loaded (`ssh-add`). |
| `KNOT_LOCAL_REPOS_DIR` | `~/.knot/empty` | Host directory to mount at the same absolute path inside the container (read-only). Set this to the parent directory of any local repos you want to index by path. |
| `KNOT_NEO4J_HTTP_PORT` / `KNOT_NEO4J_BOLT_PORT` | `7474` / `7687` | Host ports Neo4j is published on. |
| `KNOT_QDRANT_REST_PORT` / `KNOT_QDRANT_GRPC_PORT` | `6333` / `6334` | Host ports Qdrant is published on. |

knot's own stack, or that of a second checkout, publishes the same database ports. To
run both on one machine, give this one its own in `.env`, with a project name too when
both are in directories of the same name:

```bash
COMPOSE_PROJECT_NAME=knot-server-2
KNOT_SERVER_PORT=3001
KNOT_NEO4J_HTTP_PORT=8474
KNOT_NEO4J_BOLT_PORT=8687
KNOT_QDRANT_REST_PORT=8333
KNOT_QDRANT_GRPC_PORT=8334
```

`knot-server` reaches its databases inside the stack, so it needs no other change.

---

## 🎛️ Performance Tuning

`knot-server` is highly parallel by default, which can cause high CPU and memory
usage during indexing. Three environment variables control resource consumption:

| Variable | Controls | Default | Effect of lowering |
|----------|----------|---------|-------------------|
| `KNOT_SERVER_RAYON_THREADS` | CPU (parsing only) | all cores | Fewer parallel parsers → lower CPU while parsing, slightly slower |
| `KNOT_SERVER_BATCH_SIZE` | RAM | `128` | Fewer entities buffered in memory → lower RAM |
| `KNOT_SERVER_INGEST_CONCURRENCY` | RAM + CPU | `4` | Fewer concurrent embedding + DB writes → lower RAM and CPU |

> **Embedding threads follow the CPU limit, not `KNOT_SERVER_RAYON_THREADS`.**
> The embedding stage, where most of the indexing time goes, runs on ONNX
> Runtime, which starts one thread per CPU the process may use
> (`std::thread::available_parallelism()`). That count honours a container CPU
> limit (`cpus:` / `--cpus`) but not `KNOT_SERVER_RAYON_THREADS`, and the
> threads busy-wait briefly between operations (`allow_spinning: 1` in the
> `ort::logging` session log). To bound the CPU used by indexing, limit the
> container's CPUs.

### Preconfigured Profiles

| Profile | RAYON_THREADS | BATCH_SIZE | INGEST_CONCURRENCY | Expected RAM | Expected CPU |
|---------|---------------|------------|--------------------|--------------|--------------|
| **Kubernetes / Low memory** | `2` | `16` | `1` | < 1 GiB | ~200% |
| **Balanced** | `4` | `32` | `2` | ~2 GiB | ~400% |
| **Maximum throughput** (default) | all cores | `128` | `4` | ~5 GiB | all cores |

### Measured on a small shared host

knot-server 0.9.8 with `AllMiniLML6V2` on a 4-core Intel Celeron J3455 with
7.6 GiB of RAM shared with other services (`cpus: 3`,
`KNOT_SERVER_RAYON_THREADS=3`, `KNOT_SERVER_INGEST_CONCURRENCY=4`):

| `KNOT_SERVER_BATCH_SIZE` | knot-server memory while indexing | Throughput |
|--------------------------|-----------------------------------|------------|
| `128` (default) | ~2.3 GiB | ~4.9 entities/s |
| `32` | ~0.85–0.93 GiB | ~3 entities/s |

- `KNOT_SERVER_BATCH_SIZE` is the main memory lever: it is also the embedding
  batch size, and the memory of the embedding model grows with it. Memory
  depends little on the size of the repository (840 MiB for 80 files, 930 MiB
  for 405 files at batch size 32), so size the container limit for the batch.
- Indexing runs one repository at a time, so registering many repositories at
  once queues them instead of multiplying the load. The queue survives a
  restart: unfinished repositories are re-enqueued on startup, a registration
  that was still queued as the clone it was, and any other job as an
  incremental sync when the checkout (a complete clone of the registered URL,
  or a local source's mirror) is there, and from scratch otherwise.
- Cap Neo4j explicitly; by default it sizes its heap from the host's RAM. With
  the settings below it stayed under 700 MiB.
- Give the stack less CPU than its neighbours. With `cpus: 3`, embedding
  (3 threads) plus Neo4j (1–1.3 cores while writing) took all 4 cores, and a
  low-priority neighbour (`cpu_shares: 256`) missed a 5-second startup timeout.
  With `cpus: 2` and Neo4j at `cpus: 1`, the stack can no longer take the whole
  host (Neo4j only uses its core while writing): a CPU-bound test
  in a `cpu_shares: 256` container took 5.9–6.5 s while indexing, against
  5.7 s with knot-server idle. Indexing slowed to ~2 entities/s.
- `cpus` is a hard cap; `cpu_shares` only matters when the host is
  oversubscribed. Docker's default is `1024`; a lower value, such as `32`,
  makes the stack yield to the other containers instead of taking most of the
  CPU.

```yaml
  knot-server:
    mem_limit: 2560m
    cpus: 2
    cpu_shares: 32
    environment:
      - KNOT_SERVER_RAYON_THREADS=2
      - KNOT_SERVER_BATCH_SIZE=32
  neo4j:
    mem_limit: 1536m
    cpus: 1
    cpu_shares: 32
    environment:
      - NEO4J_server_memory_heap_initial__size=256m
      - NEO4J_server_memory_heap_max__size=640m
      - NEO4J_server_memory_pagecache_size=256m
  qdrant:
    mem_limit: 1g
    cpus: 0.5
    cpu_shares: 32
```

Qdrant (`6333`/`6334`) and Neo4j (`7474`/`7687`) only need to be reachable by
`knot-server`: on a server, drop their `ports:` entries from
`docker-compose.yml` to avoid clashes with other services and to keep the
databases off the network.

### Docker run with tuning

```bash
docker run --network host \
  -v ${HOME}/.ssh:/tmp/ssh_keys:ro \
  -e KNOT_SERVER_RAYON_THREADS=2 \
  -e KNOT_SERVER_BATCH_SIZE=16 \
  -e KNOT_SERVER_INGEST_CONCURRENCY=1 \
  raultov/knot-server:latest \
  --neo4j-password <your-password> \
  --workspace-dir /var/lib/knot/repos
```

### Docker Compose with tuning

```yaml
services:
  knot-server:
    image: raultov/knot-server:latest
    ports:
      - "3000:3000"
    environment:
      - KNOT_WORKSPACE_DIR=/var/lib/knot/repos
      - KNOT_SERVER_QDRANT_URL=http://qdrant:6334
      - KNOT_SERVER_NEO4J_URI=bolt://neo4j:7687
      - KNOT_SERVER_NEO4J_USER=neo4j
      - KNOT_NEO4J_PASSWORD=knotsecret
      - KNOT_SERVER_RAYON_THREADS=2
      - KNOT_SERVER_BATCH_SIZE=16
      - KNOT_SERVER_INGEST_CONCURRENCY=1
    volumes:
      - knot_workspace:/var/lib/knot/repos
    depends_on:
      qdrant:
        condition: service_started
      neo4j:
        condition: service_started
```

---

## 📊 Metrics

`knot-server` exposes Prometheus metrics at `GET /metrics` on the same port (default 3000). The endpoint requires no authentication and is served outside the OpenAPI spec (not visible in Swagger UI).

### Configuration

| Variable | Default | Description |
|----------|---------|-------------|
| `KNOT_SERVER_METRICS_ENABLED` | `true` | Enable/disable the Prometheus metrics endpoint |

### Prometheus Scrape Config

```yaml
scrape_configs:
  - job_name: 'knot-server'
    scrape_interval: 15s
    metrics_path: '/metrics'
    static_configs:
      - targets: ['knot-server:3000']
```

### Metric Reference

#### HTTP

| Metric | Type | Labels |
|--------|------|--------|
| `knot_http_requests_total` | counter | `route`, `method`, `status` |
| `knot_http_request_duration_seconds` | histogram | `route`, `method` |
| `knot_http_requests_in_flight` | gauge | — |

#### Indexing Pipeline

| Metric | Type | Labels |
|--------|------|--------|
| `knot_indexing_jobs_total` | counter | `repo_id`, `kind` (clone\|pull), `result` (ok\|err) |
| `knot_indexing_duration_seconds` | histogram | `kind`, `result` |
| `knot_indexing_percent_complete` | gauge | `repo_id`, `stage` |
| `knot_indexing_stage_percent` | gauge | `repo_id`, `stage` |
| `knot_indexing_parsed_files` | gauge | `repo_id` |
| `knot_indexing_total_files` | gauge | `repo_id` |
| `knot_indexing_entities_ingested` | gauge | `repo_id` |
| `knot_indexing_total_entities` | gauge | `repo_id` |
| `knot_indexing_relationships_created` | gauge | `repo_id` |
| `knot_indexing_total_relationships` | gauge | `repo_id` |
| `knot_indexing_last_success_timestamp_seconds` | gauge | `repo_id` |

`knot_indexing_percent_complete` covers the whole run; `knot_indexing_stage_percent` covers
the stage in its `stage` label (`parsing`, `ingesting`, `resolving_references`, …), from 0 to 100.
Both keep one series per stage, and the series of a stage already passed keeps its last value:
select the current stage (the series updated last) rather than summing or averaging them.

#### Registry & Queue

| Metric | Type | Labels |
|--------|------|--------|
| `knot_repositories_total` | gauge | — |
| `knot_repositories_by_status` | gauge | `status` (pending, queued, indexed, cloning, pulling, indexing, error) |
| `knot_queue_available_capacity` | gauge | — |

#### Process

| Metric | Type | Labels |
|--------|------|--------|
| `knot_process_uptime_seconds` | gauge | — |
| `knot_build_info` | gauge (=1) | `version`, `knot_version` |

### Example Grafana Queries

| Panel | PromQL |
|-------|--------|
| Request rate per route | `sum by (route) (rate(knot_http_requests_total[1m]))` |
| 5xx error rate | `sum(rate(knot_http_requests_total{status=~"5.."}[5m]))` |
| Latency P95 | `histogram_quantile(0.95, sum by (le, route) (rate(knot_http_request_duration_seconds_bucket[5m])))` |
| Requests in flight | `knot_http_requests_in_flight` |
| Repos by status | `knot_repositories_by_status` |
| Queue capacity | `knot_queue_available_capacity` |
| Indexing duration P95 | `histogram_quantile(0.95, sum by (le, kind) (rate(knot_indexing_duration_seconds_bucket[15m])))` |
| Failed jobs per hour | `sum(increase(knot_indexing_jobs_total{result="err"}[1h]))` |
| Progress by repo | `knot_indexing_percent_complete` |
| Age of last index | `time() - knot_indexing_last_success_timestamp_seconds` |
| Uptime | `knot_process_uptime_seconds` |

### Security Note

`/metrics` has no authentication — it assumes deployment on an internal network. If port 3000 is exposed publicly, protect the endpoint via a reverse proxy (nginx, Traefik) rather than modifying the server.

---

## 🔭 Tracing (OpenTelemetry)

`knot-server` supports distributed tracing via OpenTelemetry, exporting spans to any OTLP gRPC compatible collector (Jaeger, Tempo, OpenTelemetry Collector, etc.).

### Configuration

| Variable | Default | Description |
|----------|---------|-------------|
| `KNOT_SERVER_TRACING_ENABLED` | `false` | Enable/disable OpenTelemetry tracing |
| `KNOT_SERVER_OTLP_ENDPOINT` | `http://localhost:4317` | OTLP gRPC endpoint URL |
| `KNOT_SERVER_TRACE_SAMPLE_RATIO` | `1.0` | Sampling ratio (0.0 to 1.0) |

When enabled, `knot-server` automatically instruments:
- All incoming HTTP requests (with `http.route` and status codes)
- Background worker jobs (git clone/pull, index pipeline)
- Scheduler poll loops
- W3C `traceparent` context propagation across service boundaries

---

## 🚦 Walkthrough with `curl`

Here is an end-to-end example of managing a repository with `knot-server` using `curl`:

**1. Start the server**
```bash
export KNOT_WORKSPACE_DIR=$HOME/.knot/repos
export KNOT_NEO4J_PASSWORD=mysecret
export KNOT_SERVER_QDRANT_URL=http://localhost:6334
export KNOT_SERVER_NEO4J_URI=bolt://localhost:7687
knot-server
```

**2. Register a repository**
```bash
curl -X POST http://localhost:3000/api/repos \
  -H "Content-Type: application/json" \
  -d '{
    "url": "https://github.com/raultov/knot.git",
    "branch": "master",
    "webhook_secret": "my-webhook-secret"
  }'
```
*The server will instantly clone the repository and queue it for indexing. Its id, `knot`, is derived from the URL.*

**3. Check indexing status**
```bash
curl http://localhost:3000/api/repos/knot
```
*Wait until `"status": "indexed"`.*

**4. Perform a semantic search**
```bash
curl "http://localhost:3000/api/repos/knot/search?q=webhook+validation"
```

**5. Trigger manual re-index (Sync)**
```bash
curl -X POST http://localhost:3000/api/repos/knot/sync
```

**6. Setup Git Webhooks**
In your GitHub/GitLab repository settings, add a webhook pointing to:
`http://your-server.com/api/webhook/knot`

Set the **secret/token** to the same value as `webhook_secret` you used when registering
the repository. Whenever a push occurs, `knot-server` will validate the signature and
automatically perform a fast incremental update.

The Git provider must be able to reach that URL. A server that is only on a
private network needs a reverse proxy or a tunnel; publish only `/api/webhook/`,
because the rest of the API is unauthenticated. Pushes that never arrive are
still picked up by the scheduler, which re-indexes any repository older than
`KNOT_SERVER_MAX_INDEX_AGE_SECS` (24 h by default), or sooner by the
[change check](#-indexing--webhooks) when `KNOT_SERVER_CHANGE_CHECK_INTERVAL_SECS` is set.

After the signature is validated, only a push to the tracked ref
(`refs/heads/<branch>`, or `refs/tags/<branch>` when the checkout tracks a tag)
enqueues a sync. Until the repository is first cloned, for a local source's
mirror, which has no checkout to read, and when the checkout cannot be read,
either one does:

| Provider | Event header | Sync when |
|----------|--------------|-----------|
| GitHub | `X-GitHub-Event` | `push`, and the payload `ref` is the tracked ref |
| GitLab | `X-Gitlab-Event` | `Push Hook` or `Tag Push Hook`, and the payload `ref` is the tracked ref |
| Bitbucket | `X-Event-Key` | `repo:push`, and an entry in `push.changes[]` has `new.name` equal to the branch and, when given, the tracked `new.type` (`branch` or `tag`) |

Any other event (including GitHub's `ping`) answers `200` and enqueues nothing.
A delivery without the event header still triggers a sync, as before, and so
does a push whose payload is not JSON (configure the webhook with the
`application/json` content type).

Deliveries of up to 25 MiB are accepted, which covers GitHub's 25 MB cap on
payloads; a larger body answers `413 Payload Too Large`. A reverse proxy in
front of the server needs a body limit at least as large (nginx's default
`client_max_body_size` is 1 MB). Some deliveries are answered before their
body is read:
- an unknown repository answers `404`;
- a repository without a webhook secret, a delivery without a signature
  header, or one with a wrong GitLab token answers `401`.

A body is unauthenticated until its HMAC is checked, so the others are read 4 at
a time:
- a delivery that waits 5 s for its turn answers `503 Service Unavailable`;
- a body that has not arrived within 10 s answers `408 Request Timeout`.

Anyone who knows a repository id can hold those turns by stalling, without the
secret. When the route is reachable from the internet, put a reverse proxy that
buffers request bodies in front of it (nginx does by default,
`proxy_request_buffering on`): it absorbs slow clients, and the server then reads
each body at once.

A push that arrives while the repository is being indexed is not lost: it is
recorded and one extra sync runs when the current job ends. A push while a sync
is already queued is covered by that sync. A full queue answers
`429 Too Many Requests`, which GitHub reports as a failed delivery and does not
retry. If you serve many repositories, raise `KNOT_SERVER_QUEUE_CAPACITY`
(the queue lives in memory, so `128` costs next to nothing).

To test a webhook without pushing, sign a payload the way GitHub does:

```bash
BODY='{"ref":"refs/heads/master"}'
SIG=$(printf '%s' "$BODY" | openssl dgst -sha256 -hmac "$WEBHOOK_SECRET" | sed 's/^.* //')
curl -X POST http://localhost:3000/api/webhook/knot \
  -H "Content-Type: application/json" \
  -H "X-Hub-Signature-256: sha256=$SIG" \
  -H "X-GitHub-Event: push" \
  -d "$BODY"
# 202: sync enqueued · 200: not a push to the tracked branch · 401: wrong secret or missing signature header
```

**7. Browse the interactive API documentation**
Open `http://localhost:3000/docs` in your browser to explore all endpoints with Swagger UI. Use "Try it out" to test requests directly, or import `http://localhost:3000/api-docs/openapi.json` into Postman.

**8. Explore the codebase visually**
Open `http://localhost:3000/graph` in your browser. Select a repository from the
dropdown, search for an entity, and click nodes to expand their call/relationship graph
in 3D. The footer shows the running `knot-server` version and, next to it, the resolved
embedding model and its native dimension (e.g. `BGEBaseENV15 · 768 dims`).

---

## 🚀 Cluster & High-Availability Deployment

`knot-server` is designed to run in horizontal scale-out clusters. Multiple instances
share a common workspace directory (NFS, EFS, or Kubernetes RWX PVC) and coordinate
via file-based locks — no distributed consensus protocol required. Mount it at the same
path and set the same `KNOT_WORKSPACE_DIR` on every node: the registry stores each
repository's directory as `<workspace>/<id>`, and a node refuses to run a job for a
directory that is not in its own workspace, since the job wipes it.

A worker holds a repository's lock for the whole job, so the lock tells live work apart
from an interrupted job: on startup a node only re-enqueues the unfinished repositories
nobody holds the lock of, and every node re-enqueues a repository left in `cloning` /
`pulling` / `indexing` with no lock holder (see `KNOT_SERVER_STUCK_CHECK_INTERVAL_SECS`).
A job that finds its repository's lock held by another node or process goes back to
`queued` and runs once the lock is released; so does a queued repository whose lock is
held when a node starts. A node binds its port before touching the registry, so an
instance started by mistake on a port that is already in use exits without claiming any job.

Each node keeps its own job queue, in memory. A repository that was `queued` on a node
that died stays so until a node starts, or until any node is asked for it again: a sync, a
webhook push or a registration then queues a job there.

### Docker Compose (Multi-Instance)

```yaml
services:
  knot-server:
    image: raultov/knot-server:latest
    environment:
      - KNOT_WORKSPACE_DIR=/var/lib/knot/repos
      - KNOT_SERVER_QDRANT_URL=http://qdrant:6334
      - KNOT_SERVER_NEO4J_URI=bolt://neo4j:7687
      - KNOT_SERVER_NEO4J_USER=neo4j
      - KNOT_NEO4J_PASSWORD=your-secure-password
      # Performance tuning (see Performance Tuning section)
      # - KNOT_SERVER_RAYON_THREADS=2
      # - KNOT_SERVER_BATCH_SIZE=16
      # - KNOT_SERVER_INGEST_CONCURRENCY=1
    volumes:
      - knot_shared_workspace:/var/lib/knot/repos
      - ~/.ssh:/tmp/ssh_keys:ro
    deploy:
      replicas: 3
    depends_on:
      - qdrant
      - neo4j

  qdrant:
    image: qdrant/qdrant:latest
    volumes:
      - qdrant_data:/qdrant/storage

  neo4j:
    image: neo4j:5
    environment:
      - NEO4J_AUTH=neo4j/your-secure-password
    volumes:
      - neo4j_data:/data

volumes:
  knot_shared_workspace:
    driver: local
  qdrant_data:
  neo4j_data:
```

### Kubernetes

You can deploy the official `raultov/knot-server:latest` image to Kubernetes
with a standard `Deployment`.

> **Reference:** The included [`docker-compose.yml`](docker-compose.yml) file is
> the canonical reference for configuring `knot-server`. It documents the exact
> environment variables, service dependencies (Qdrant + Neo4j), and volume
> mounts you need to translate into Kubernetes Deployments, Services, and
> ConfigMaps.

In Kubernetes, the key requirement for horizontal scaling is a
`PersistentVolumeClaim` with **`accessModes: [ReadWriteMany]`** (RWX). This
allows all knot-server Pods to share the workspace and coordinate safely.

```yaml
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: knot-shared-workspace
spec:
  accessModes:
    - ReadWriteMany
  resources:
    requests:
      storage: 50Gi
  # storageClassName: nfs-client  # or efs-sc, cephfs, etc.
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: knot-server
spec:
  replicas: 3
  selector:
    matchLabels:
      app: knot-server
  template:
    metadata:
      labels:
        app: knot-server
    spec:
      containers:
        - name: knot-server
          image: raultov/knot-server:latest
          ports:
            - containerPort: 3000
          env:
            - name: KNOT_WORKSPACE_DIR
              value: /var/lib/knot/repos
            - name: KNOT_SERVER_QDRANT_URL
              value: http://qdrant.default.svc.cluster.local:6334
            - name: KNOT_SERVER_NEO4J_URI
              value: bolt://neo4j.default.svc.cluster.local:7687
            - name: KNOT_SERVER_NEO4J_USER
              value: neo4j
            - name: KNOT_NEO4J_PASSWORD
              valueFrom:
                secretKeyRef:
                  name: knot-secrets
                  key: neo4j-password
            - name: KNOT_SERVER_RAYON_THREADS
              value: "2"
            - name: KNOT_SERVER_BATCH_SIZE
              value: "16"
            - name: KNOT_SERVER_INGEST_CONCURRENCY
              value: "1"
          resources:
            requests:
              memory: "512Mi"
              cpu: "500m"
            limits:
              memory: "1Gi"
              cpu: "2000m"
          volumeMounts:
            - name: shared-workspace
              mountPath: /var/lib/knot/repos
      volumes:
        - name: shared-workspace
          persistentVolumeClaim:
            claimName: knot-shared-workspace
```

Any Pod can receive webhook events or sync requests; the shared workspace
(`repos.json`, `.locks/<repo_id>.lock` files) ensures exactly-once processing per repository.
Pods take turns writing `repos.json`: a write waits up to 10 s for another Pod's, which takes
milliseconds. A `repos.json` that reads empty or does not parse is never written over: every
change to the registry (a registration, a delete, a job's status) fails with an error naming
the file until it is restored, or deleted, and no job deletes an index on its account.

---

## 🗺️ Roadmap

- Language support in the knot library: Java, Kotlin, JavaScript, TypeScript, Rust, Python, Groovy, C#, C/C++ and Varnish are indexed, with call resolution refined release by release (see knot's [CHANGELOG](https://github.com/raultov/knot/blob/master/CHANGELOG.md)). Go and Ruby are on knot's roadmap.
- Implement language-based color coding in the `/graph` view to distinguish nodes by programming language.
- Bind JavaScript and TypeScript calls through a package import or a path alias (`@/utils`) to the imported definition: since knot 1.27.0–1.28.0 calls through relative and renamed imports do, the rest still bind by name.
- Add a dedicated `TypeScriptModule` entity kind for synthetic `<module>` entities generated by re-export-only files, with its own color and filter toggle in `/graph`.
- Add a HELP section in the `/graph` viewer to assist users in understanding the graph visualization.

---

## 📜 License

This project is licensed under the **MIT License**. See [LICENSE](LICENSE) for details.
