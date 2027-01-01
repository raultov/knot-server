# Changelog
 
All notable changes to `knot-server` will be documented in this file.
 
The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
 
---

## [0.29.0] - 2027-01-01

### Changed
- **knot 1.41.1**, from 1.40.0 ([#135](https://github.com/raultov/knot-server/issues/135); release notes of [1.41.0](https://github.com/raultov/knot/releases/tag/v1.41.0) and [1.41.1](https://github.com/raultov/knot/releases/tag/v1.41.1)):
  - With the default settings, indexing takes 0.3 of the time, and 1.3 to 1.4 GiB of memory instead of 8 to 10. The embedding model runs at most 16 entities at a time, those of like length together (knot#306), and gives the same vectors. Medians of five clean syncs on 4 cores: 85 s → 26 s for the `src/` of this repository, 144 s → 42 s for moshi and 139 s → 44 s for FluentValidation. With the settings that the README gave for little memory (`2`/`16`/`1`), memory and time stay as they were, but for moshi, which takes 10% longer with 3% more entities.
  - More consumers are linked to their libraries: to a Gradle build in Kotlin (`build.gradle.kts`, knot#309), to one whose `group` is in `gradle.properties` alone (knot#310), through the version catalog `gradle/libs.versions.toml`, and to a module of a Maven, Gradle, npm, Cargo or NuGet repository (knot#296), such as `nacos-client` of Nacos.
  - A dependency that only a test fixture or an example declares is no longer one of the repository (knot#311): `/deps` and `/graph/repos` leave it out, and `list_repo_dependencies` names it in a line of its own. A repository of examples alone keeps theirs. The calls of the fixture into the library are still linked, so `POST /api/sync/outdated` still rebuilds the library first.
  - Rust: a plain sync follows the edit of an `impl` block (knot#308) or of a `pub use` (knot#303) in the files that use it. A call of `main.rs` to its own function no longer goes to the one of `lib.rs` with its name (knot#297).
  - C#: a constant named in a pattern (`x is Limit`) has its reference (knot#307), and a `using static` inside a namespace is read from there (knot#298).
  - Search finds an identifier as the query writes it, beside other words: `HTTPServer2`, `refund_order` (knot#299). It looks for the fifth word by name too (knot#300).

  Upgrade every node, then clean-sync the outdated repositories, as the upgrade note in the README tells.
- The `remedy` of an empty `/deps` says that the dependencies of tests, fixtures and examples do not count, and names `build.gradle.kts` among the manifests.

### Fixed
- **A panic of knot on one repository stopped the indexing of all of them.** It ended the worker of the node: the other repositories stayed `pending` or `queued`, also after a restart, which met the same source again. It ends the job of its repository alone now: it goes to `error`, with the message in `last_error`, and the jobs of the others go on. One C# file was enough, with an alias of a type that its outer type does not declare, as when a generator writes the rest of it, and a call on it (`using Deep = Qa.Outer.Missing.Deep;`, `Deep.Make().Go()`). knot 1.41.1 indexes that file.
- **A sync that found the lock of its repository held was counted and timed as an ok job before it had run** ([#134](https://github.com/raultov/knot-server/issues/134)), and again once it ran. `knot_indexing_jobs_total` and `knot_indexing_duration_seconds` get it once, when it has run: the extra samples, of a tenth of a second, lowered the P95 of the durations. In the traces, the span of a job that waits has `result="deferred"`. Fixed by [@Pybsama](https://github.com/Pybsama) in [#136](https://github.com/raultov/knot-server/pull/136).
- **The settings that the README gave for little memory took more than the 1 GiB it promised.** With `KNOT_SERVER_BATCH_SIZE=16` the server takes 1.3 GiB while it indexes, in 0.28.6 too, so a Pod of the Kubernetes example, limited to 1 GiB, was killed. They have `4` now, which takes 0.7 GiB at most in the repositories measured. A batch of 16 to 64 no longer saves memory against the default of 128, and is slower: the README has the figures.
- **An `.ignore` file above the workspace, such as `~/.ignore`, left files of the repositories out of the index** (knot 1.41.0, knot#295). The next sync brings them back.

### Tests
- Unit: a file that an exception brings back inside a re-included directory of a local source ([#133](https://github.com/raultov/knot-server/pull/133), by [@Pybsama](https://github.com/Pybsama)).
- E2e: metrics Test F covers the job of #134. Index updates Test BT covers the Gradle builds and the modules, BU the dependencies of fixtures and examples, BX their place in the plan of a rebuild, BV the Rust calls, and BW the C# patterns and the alias. Lifecycle Test W has an `.ignore` above the workspace.

## [0.28.6] - 2026-12-31

### Changed
- **knot 1.40.0**, from 1.39.3 ([#132](https://github.com/raultov/knot-server/issues/132); release notes of [1.39.4](https://github.com/raultov/knot/releases/tag/v1.39.4) and [1.40.0](https://github.com/raultov/knot/releases/tag/v1.40.0)):
  - When several modules of a repository, or several C# projects, declare a class of the same package and name, a call, a superclass or a reference goes to the class of its own module, else to that of the nearest one (knot#289). All went to the first by path: the calls that `orders` makes to its own `Service` were listed under that of `billing`. A method that only the class of another module has gets no edge.
  - C#: a `using` written inside a namespace is read from there, and a subclass of a `partial` class keeps its `OVERRIDES` when a sync indexes it alone.
  - Spring and JAX-RS: a constant in a route or in an HTTP client may be built from those of a third file (knot#286), is that of its own module when several declare it (knot#287), and may hold a regular expression with a `<` (knot#288, knot#294).
  - A name of more than 8 KB, such as a paragraph written as a Markdown heading, no longer ends the job in `error`. It is indexed under its beginning and a hash, and a warning in the log names the file (knot#291).
  - The runs of knot on a directory wait for one another (knot#290). While a `knot-indexer` runs on a checkout of the workspace, the job of that repository stays `indexing` and those behind it `queued`. It is still no safe thing to do: the job writes the checkout, and reads its saved state, before it waits.

  Upgrade every node, then clean-sync the outdated repositories, as the upgrade note in the README tells.

### Fixed
- **A repository whose id has more than 250 bytes stayed `queued` for ever** ([#127](https://github.com/raultov/knot-server/issues/127)), with nothing in the API to say why: the name of its lock file is too long to be created, which was taken for a lock that another node holds. A registration whose id has more than 245 bytes answers `400`, and a repository that is stuck so ends in `error` once the server starts: delete it. Any job that cannot take its lock, though nobody holds it, ends in `error` with the reason in `last_error`, such as a `.locks/` the server may not write to.
- **A local source lost files from its index when the workspace is inside a git repository whose `.gitignore` matches them** ([#128](https://github.com/raultov/knot-server/issues/128)). A sync brings them back.
- **A `file://` URL with percent escapes was refused** ([#129](https://github.com/raultov/knot-server/issues/129)): `file:///srv/my%20app` names the directory `/srv/my app` now, as it does for git. A directory whose own name has such an escape, `/srv/my%20app`, is registered by its path, or as `file:///srv/my%2520app`: one registered as `file:///srv/my%20app` has to be registered again.
- **A repository registered again while its DELETE was running could end `indexed` without an index or a checkout** ([#130](https://github.com/raultov/knot-server/issues/130)), which the DELETE took from the new registration when it was the slower one. The new job waits for the DELETE to end.
- **The mirror of a local source kept files that git ignores** ([#131](https://github.com/raultov/knot-server/issues/131)), when a nested `.gitignore` un-ignores the directory they are in (`!local/`). The next sync removes them.
- The `knot-server-index` skill finds a directory registered by a `file://` URL with percent escapes.

### Tests
- E2e: lifecycle Test BL covers the ids and the locks of #127, BM the escapes, BO the constants and BP the long names of knot 1.39.4 and 1.40.0, and W a workspace inside a repository. Index updates Test BN covers a registration during a DELETE, BQ and BR the modules and the C# of knot 1.40.0, BS the wait for another run, and AI the un-ignored directory.

### Chore
- tokio 1.55.1, tracing 0.1.45 and rustix 1.1.7 ([#126](https://github.com/raultov/knot-server/pull/126)).

## [0.28.5] - 2026-12-30

### Security
- **The token of a repository URL could be part of the repository's id** ([#122](https://github.com/raultov/knot-server/issues/122)), which every route, log line and metric shows without authentication. A repository at the root of its host, registered as `https://<token>@host/`, got the id `<token>-host`: it is `host` now. The API and the logs also hide the credentials of a URL with three slashes, `http:///<token>@host/repo.git`, which git reads as if it had two.

  A repository that has such an id keeps it: delete it, register it again and revoke the token.

### Changed
- **knot 1.39.3**, from 1.39.1 ([#125](https://github.com/raultov/knot-server/issues/125); release notes of [1.39.2](https://github.com/raultov/knot/releases/tag/v1.39.2) and [1.39.3](https://github.com/raultov/knot/releases/tag/v1.39.3)):
  - More consumers are linked to their libraries: through `${project.groupId}` and the other properties of a `pom.xml` (knot#270), the `[target.'cfg(unix)'.dependencies]` of a `Cargo.toml` (knot#276) and the `optionalDependencies` of a `package.json` (knot#277). The `group` or the `version` that a Gradle task sets is no longer the project's (knot#273).
  - A Maven plugin without a `groupId` is indexed, as one of `org.apache.maven.plugins` (knot#271), and the `<Version>` nested in a `<PackageReference>` is the package's, not the project's (knot#278). A `VersionOverride` comes before the central version of the package (knot#280).
  - Spring and JAX-RS: a comment in a mapping annotation neither hides the endpoint nor enters its path (knot#272), and `/$metadata` is no longer `/<metadata>` (knot#275).
  - A constant in a route or in an HTTP client is that of the type naming it: `Api.BASE` is not the `BASE` of its own file (knot#279), and each controller of a file has its own (knot#283). Those of a Kotlin file (knot#274) and of a type nested in another file, `ApiPaths.Items.ALL` (knot#284), are found, and the route follows that file. A few constants, each twice the one before, no longer fill the memory of the server.

  Upgrade every node, then clean-sync the outdated repositories, as the upgrade note in the README tells.

### Fixed
- **`GET /api/repos/{id}/graph` and `/graph/expand` took an unknown `direction` for `both`** ([#123](https://github.com/raultov/knot-server/issues/123)), and so one with capitals, such as `Outgoing`. They read it in any letter case, as `/graph/repos` does, and answer `400` to anything else.
- **`/mcp` answered `406` to a client that sends `Accept` in several lines** ([#124](https://github.com/raultov/knot-server/issues/124)) when `application/json` was not in the first one.

### Docs
- The README keeps the newest upgrade note only, and no longer says that knot-server and knot are in beta. The earlier notes are in the [README of v0.28.4](https://github.com/raultov/knot-server/blob/v0.28.4/README.md).

### Tests
- E2e: lifecycle Test BG covers the token of a URL, Tests BI and BK the routes of knot 1.39.2 and 1.39.3, and BJ their NuGet versions; index updates Test BH covers the dependencies. Test G27 covers `direction`, and M5 an `Accept` in two lines.

## [0.28.4] - 2026-12-30

### Security
- **The credentials of a repository URL were shown by the API**, which has no authentication, in the `url` of `GET /api/repos` and `GET /api/repos/{id}`, in `last_error` when a clone or a fetch failed, and in the log that `/api/logs` serves. A URL such as `https://<token>@host/repo.git` now has `***` there in their place, also in the errors an earlier version recorded. A client that finds a repository by such a URL has to use its `id`.

  Revoke a token that was registered in a URL: earlier logs still have it, and so do `repos.json` and the checkout's `.git/config`.

### Chore
- CodeQL leaves out the unit tests (`#[cfg(test)]`), whose made-up secrets it reported.

## [0.28.3] - 2026-12-29

### Added
- **A run of `POST /api/sync/outdated` names the consumers it rebuilt before a library newly linked to them** ([#121](https://github.com/raultov/knot-server/issues/121)). A dependency that first appears during the run, because a manifest gained it or a new knot version finds it, is not in its order, and the consumer may miss calls into the library. Once the run has ended, `possible_follow_ups` lists these pairs (`{"consumer": "app", "library": "lib"}`): a clean sync of each consumer is enough. `possible_follow_ups_error` says why when Neo4j does not tell them.

### Changed
- **knot 1.39.1**, from 1.39.0 ([#120](https://github.com/raultov/knot-server/issues/120); [release notes](https://github.com/raultov/knot/releases/tag/v1.39.1)):
  - A Maven project that leaves its `groupId` to its `<parent>` is linked to its consumers (knot#261). A renamed dependency is linked to the package it is on, not to the repository called like its alias, in `Cargo.toml` (knot#264) and in `package.json` (knot#265), and nothing is read from a comment of a `build.gradle` or a `Jenkinsfile` (knot#263). A dependency with `workspace = true` has the version of its workspace.
  - Python: `@router.delete("/items")` is no longer a call to the `delete` of its file (knot#267). Calls on the `as` name of a `with` (knot#262) and on what a method annotated `-> Self` returns (knot#268) have their caller, a function keeps what it imports to itself (knot#269), and reading an attribute of a function is no reference to a method of a class.

  Upgrade every node, then clean-sync the outdated repositories, as the upgrade note in the [README of v0.28.4](https://github.com/raultov/knot-server/blob/v0.28.4/README.md) tells.
- **A registration whose body does not parse answers `400`** ([#118](https://github.com/raultov/knot-server/issues/118)), no longer `415` or `422`, which `openapi.json` did not declare.

### Fixed
- **A node of a cluster reported its own old run, completed at 100%, as the progress of another node's** ([#113](https://github.com/raultov/knot-server/issues/113)), during that run and after it, and for a repository registered anew under the same id. While a job fetches the source, `/progress` is `idle` instead of the end of the run before.
- **A file that upstream had deleted stayed in the index** when the server had been stopped while git wrote it ([#114](https://github.com/raultov/knot-server/issues/114)), even after a clean sync. A sync now removes from a checkout what is not in its commit.
- **A node of a cluster exported the gauges of a deleted registration** once another node had registered the repository again ([#115](https://github.com/raultov/knot-server/issues/115)).
- **`install-admin-skills.sh` deleted the user's own files that mention `knot-server`** ([#116](https://github.com/raultov/knot-server/issues/116)): a note in `~/.agents/skills`, an `/index` command, a file in `.knot-server-agent-skills/`. It deletes those the previous installer wrote, by the lines they begin with.
- **`install-admin-skills.sh` could overwrite the backup of the original `opencode.json`** ([#117](https://github.com/raultov/knot-server/issues/117)) with one it had already edited, in the same second. Each backup has a name of its own.
- **Refused requests answered in plain text** ([#118](https://github.com/raultov/knot-server/issues/118)): a query parameter or a body that does not parse, an id that is not UTF-8, and a body that is too large. They answer `{"error": "<reason>"}`, with a status `openapi.json` declares.
- **The `knot-server-index` skill registered a directory again, and rebuilt its index, when it was registered as `file://<path>` or with a `/` at the end** ([#119](https://github.com/raultov/knot-server/issues/119)). It syncs it.

### Tests
- E2e: a suite of its own for `install-admin-skills.sh`, which needs no database. Test K2 checks every refusal against `openapi.json`, progress cluster scenarios 6 and 7 a repository that both nodes have run, recovery Test AR the files of a killed git, and lifecycle Test J the lookup of the index skill. Index updates Tests BD and BE cover the dependencies and the Python calls of knot 1.39.1, and Test BF the follow-ups of a run.

## [0.28.2] - 2026-12-28

### Changed
- **knot 1.39.0**, from 1.38.0 ([#112](https://github.com/raultov/knot-server/issues/112); [release notes](https://github.com/raultov/knot/releases/tag/v1.39.0)):
  - A method that a JavaScript or TypeScript constructor function lacks is bound to the one it inherits, wherever its parent is declared, and not to a homonym of its own file (knot#253).
  - A sync no longer gives the callers of a method to another one of its file with the same name, when they change places or lines are added above them. With a thousand of them, it ran Neo4j out of memory.
  - Objective-C: `callers` finds `Motor.boost`, a method without arguments (knot#254). Methods with names of one or two letters, messages with `i++`, the methods after an `#else` and every name of `@property int width, height;` are indexed (knot#257 to knot#260).
  - `/mcp`: the `path` `.` of `list_files` lists every file instead of none (knot#255), and `list_repo_dependencies` refuses a blank `repo_name` (knot#256).

  Upgrade every node, then clean-sync the repositories holding JavaScript, TypeScript or Objective-C. The upgrade note in the [README of v0.28.4](https://github.com/raultov/knot-server/blob/v0.28.4/README.md) picks them from the dry run.
- **A `webhook_secret` that starts or ends with whitespace is rejected with `400`** ([#108](https://github.com/raultov/knot-server/issues/108)), as an empty one is. HTTP drops that whitespace from the header GitLab's token comes in, so no delivery could match it.

### Security
- **A repository that commits `.knot` as a symlink, or a symlink in it, no longer overwrites another repository's index state, or any other file the server can write** ([#105](https://github.com/raultov/knot-server/issues/105)). A `.knot` that a repository commits is left out of its checkout, and the server's own is kept through each sync. The next job removes the links an earlier version left there, and logs where each led.

### Fixed
- **A repository that commits its own `.knot/index_state.json` kept the entities of deleted files**, because each sync took that state for the server's ([#105](https://github.com/raultov/knot-server/issues/105)). A clean sync removes those that are left.
- **Every sync failed once the remote had replaced the registered branch with a tag of the same name**, or the reverse ([#110](https://github.com/raultov/knot-server/issues/110)). The sync now follows the name to the ref the remote has.
- **A GitLab token with a letter beyond ASCII answered `401`** ([#108](https://github.com/raultov/knot-server/issues/108)), although it was the registered secret.
- **A Bitbucket change without a type, named `refs/heads/<branch>`, started a sync** ([#107](https://github.com/raultov/knot-server/issues/107)). Its name is compared with the branch only.
- **`--tracing-enabled=false` was refused** ([#106](https://github.com/raultov/knot-server/issues/106)), and so was `=true`. It takes an optional value, as the other switches do.
- **`knot-server --help` printed the Neo4j password** held in `KNOT_NEO4J_PASSWORD` ([#111](https://github.com/raultov/knot-server/issues/111)).
- **`docker-compose.yml` set the Neo4j user in `KNOT_NEO4J_USER`, which the server does not read** ([#109](https://github.com/raultov/knot-server/issues/109)). It is `KNOT_SERVER_NEO4J_USER`.

### Tests
- E2e: lifecycle Test BB covers a committed `.knot`, and Test U the webhook secrets; index updates Test BC a tag replaced with a branch, and Tests AZ and BA the call fixes of knot 1.39.0. Test G26 covers more of Objective-C, M8 and M9 the MCP fixes, and S9d `path=.` in both search routes.

## [0.28.1] - 2026-12-27

### Added
- **The dry run of `POST /api/sync/outdated` tells which languages each repository holds** ([#104](https://github.com/raultov/knot-server/issues/104)): `extensions` counts the files of its last index by extension (`{"java": 120, "ts": 34}`, `null` when unknown), next to `last_full_rebuild_knot_version`. When an upgrade note names some languages only, the ids to send in `repo` can be picked from one answer. What is planned, and a run, do not change.
- Objective-C entities have a category in `/graph`: classes and categories, protocols, and methods and properties show like those of the other languages.

### Changed
- **knot 1.38.0**, from 1.37.0 ([#103](https://github.com/raultov/knot-server/issues/103); [release notes](https://github.com/raultov/knot/releases/tag/v1.38.0)):
  - Objective-C and Objective-C++ are indexed (knot#244): `.m`, `.mm` and the headers holding Objective-C. A method is named by its selector, `Motor::startWithSpeed:`.
  - A C# type is no longer bound to one of the same name in TypeScript, Python or C++ (knot#245), nor a method that a JavaScript or TypeScript object lacks to that of another object of its file (knot#246). `p.store.open()`, on an object in a class field, has its caller in the file of the class too (knot#247).
  - `/mcp` refuses a `repo_name` without a name (`""`, `[""]`), which searched every repository (knot#249).

  Upgrade every node, then clean-sync the repositories holding JavaScript, TypeScript or C#, or headers with Objective-C. The upgrade note in the [README of v0.28.4](https://github.com/raultov/knot-server/blob/v0.28.4/README.md) picks them from the dry run.

### Fixed
- **`POST /api/sync/outdated` rebuilt a consumer before its library when a clean pass of the library had been cut short** ([#102](https://github.com/raultov/knot-server/issues/102)), and its calls into the library were lost. A clean pass now leaves the repository and its dependencies in the graph until they are written again. A repository the graph does not know, as 0.28.0 could leave one, goes before the others.
- **Every sync failed once the remote had replaced the branch `rel` with the registered `rel/1.0`** ([#101](https://github.com/raultov/knot-server/issues/101)), or the reverse, and so with tags. A sync now deletes the refs of the checkout that are in the way.

### Tests
- Lifecycle e2e Tests AX and AY cover the call fixes of knot 1.38.0 and the extensions in a dry run, and Tests AA and AW a library whose clean pass was cut short. Test G26 covers Objective-C callers and graph nodes, and M9 a blank `repo_name`.

## [0.28.0] - 2026-12-26

### Added
- **`POST /api/sync/outdated` clean-syncs the repositories an older knot built, libraries before their consumers** ([#100](https://github.com/raultov/knot-server/issues/100)). One at a time, on one node of the cluster, leaving a slot of the job queue free. When a library fails, those depending on it are not requested and the others go on. `dry_run=true` returns the plan, and `GET /api/sync/outdated` shows how the run goes. It needs `KNOT_SERVER_ALLOW_CLEAN_SYNC=true`, as any clean sync.

### Changed
- **knot 1.37.0**, from 1.35.1 ([#99](https://github.com/raultov/knot-server/issues/99); release notes of [1.36.0](https://github.com/raultov/knot/releases/tag/v1.36.0) and [1.37.0](https://github.com/raultov/knot/releases/tag/v1.37.0)):
  - One file no longer hangs a job, and every job queued behind it, nor empties an index: a Kotlin file ending in an annotation, or an `application*.yml` that does not parse. A file that cannot be parsed is left out, with a warning in the logs.
  - A method called on a value is that of the value's type, in every language, so `callers` lists fewer unrelated rows. The type of a field or of a returned value written in another file, and the items of a container, are followed too (knot#235), except in Rust. TypeScript default imports under another name get their callers.
  - A function handed over as a value (`register(handle)`) has a `REFERENCES` edge in C, C++, C#, Kotlin, Python and Rust (knot#237), and the arrow functions of a JavaScript or TypeScript object are entities (knot#236).
  - Java, Kotlin, Groovy and C# overrides of an interface declared in a registered library get their `OVERRIDES` edge, when the library was indexed first.
  - Files in UTF-16, or with an invalid byte, are indexed.

  Upgrade every node, then clean-sync every repository holding source code, libraries first (`POST /api/sync/outdated?repo=all`): some names change, such as those of the Rust methods a trait defines, or of the members of a Kotlin object expression.

### Fixed
- **`/metrics` kept the gauges of a deleted repository** ([#95](https://github.com/raultov/knot-server/issues/95)), so the age of its last index grew for ever in Grafana. They go with the repository, on every node.
- **A DELETE during a Neo4j or Qdrant outage answered `200`, left the index there and could not be repeated** ([#96](https://github.com/raultov/knot-server/issues/96)). It now answers `503` and deletes nothing. If a store fails halfway, the repository stays registered, in `error`, and the DELETE can be repeated. A client that hangs up no longer cuts a delete short.
- **Every sync of a repository failed once its remote had replaced a tag with one below it** (`v1` with `v1/rc1`, [#97](https://github.com/raultov/knot-server/issues/97)). A sync now fetches the tracked branch or tag only.
- **`GET /api/health`, `/metrics` and the other reads waited up to 10 s for another node's write to the registry** ([#98](https://github.com/raultov/knot-server/issues/98)), once this node had a write waiting for it. They now answer from what the node already knows, also on a node with one CPU.

## [0.27.0] - 2026-12-25

### Changed
- **knot 1.35.1**, from 1.34.0 ([#94](https://github.com/raultov/knot-server/issues/94); release notes of [1.35.0](https://github.com/raultov/knot/releases/tag/v1.35.0) and [1.35.1](https://github.com/raultov/knot/releases/tag/v1.35.1)):
  - knot#206, knot#219 (Rust): the written type of a variable decides which method a call reaches, and a trait is followed through `pub use`.
  - knot#205: a call is no longer bound to a homonym in another language.
  - knot#204, knot#212: a JavaScript or TypeScript file indexed again alone keeps its edges to renamed imports, and a C `static` function reached through several `#include "x.c"` gets its `CALLS` edge.
  - knot#207: `callers` looks a name the scope does not declare up in the repositories it depends on, up to three levels away, and names it in `resolution.in_dependencies_of`. Only registered repositories are looked in, or crossed.
  - knot#208, knot#209: the `path` of a search filters the lookups instead of their results, which could leave none, and same-named entities at the same line of two files are no longer merged.
  - knot#210, knot#214: a file put back after a failed sync no longer stays out of the index, and deleting the last file while switching Qdrant collection leaves nothing in Neo4j.

  What concerns callers and search applies at once. Repositories holding Rust, C, C++, JavaScript or TypeScript need a clean sync, once every node of a cluster is upgraded: until then their wrong edges stay, and a plain sync can miss calls to the methods of a trait.

### Fixed
- **The callers and search routes showed references made from repositories out of the registry** ([#94](https://github.com/raultov/knot-server/issues/94)). A repository no longer registered whose data was still in Neo4j was listed among the callers of a registered one, and counted with its search results. `total_targets`, `truncated` and `caller_count` now leave it out.
- **The graph overview of a repository included entities of other ones** ([#90](https://github.com/raultov/knot-server/issues/90)): a class or interface it extends came back as a node without an edge, and was counted. `depth` has no effect on the overview, and a failed read is an error instead of a partial graph.
- **The tooltip of the `/graph` viewer ran the markup in file paths, names and versions** ([#91](https://github.com/raultov/knot-server/issues/91)), on the origin of the API. They are escaped, as is the kind in the details panel.
- **`/mcp` took an argument of the wrong type for an absent one** ([#92](https://github.com/raultov/knot-server/issues/92)): `repo_name: 5` searched every repository. An argument that the `inputSchema` of its tool does not allow (`[]`, `[42]`, `"ten"` for `max_results`) is now a tool error naming it, and the tool does not run.

### Docs
- The README and `down.sh --help` say that `--all` deletes the cloned repositories, and describe `--repos`, which deletes `repos.json` too ([#93](https://github.com/raultov/knot-server/issues/93)).
- The callers routes describe the lookup in dependencies in the README, OpenAPI and Postman.

### Tests
- **`run_all_e2e.sh` runs several suites at a time**, each lane with databases, ports and a share of the CPUs of its own: 1 min 30 s instead of 7 min on 16 cores. `KNOT_E2E_JOBS` sets the number of lanes, and `KNOT_E2E_JOBS=1` runs the suites one after another. It prints one line per suite, with the output in `tests/.e2e_logs/`, and stops the databases and servers when it is interrupted. A suite that hangs fails after 20 minutes.
- The index lifecycle suite is now four (`run_index_*_e2e.sh`, with `tests/lib/index_suite.sh`), with the same tests.
- The databases of the suites are kept in memory, and need no `cypher-shell`.
- Cross-repo Tests D1 to D4 cover overviews, callers and search across a library and its consumer, with either of them out of the registry. The MCP suite covers arguments of a wrong type.

## [0.26.1] - 2026-12-24

### Added
- **Repositories whose vectors are gone from Qdrant are indexed again without waiting for the age rule** ([#89](https://github.com/raultov/knot-server/issues/89)). When Qdrant lost its data (a volume recreated, an older snapshot restored), every repository stayed `indexed` and search found nothing for up to `KNOT_SERVER_MAX_INDEX_AGE_SECS`. A vector check now runs at startup and every `KNOT_SERVER_POLL_INTERVAL_SECS`: it names each repository that had vectors in the server's collection and has none, and syncs them, one at a time per node and leaving a slot of the job queue free. A repository last seen with vectors in another collection or of another model, or never seen with any, only gets a warning.

  The registry records where each repository was last seen with vectors, after every job and check, so a loss from before the upgrade is only warned about. A node on 0.26.0 or earlier drops that record when it rewrites the registry; the next check writes it again.
- `docker-compose.yml` takes the host ports of its databases from `KNOT_NEO4J_HTTP_PORT`, `KNOT_NEO4J_BOLT_PORT`, `KNOT_QDRANT_REST_PORT` and `KNOT_QDRANT_GRPC_PORT`, with the same defaults, so that it can run next to knot's stack or that of another checkout.

### Changed
- **Each checkout has E2E databases of its own**, as in knot: a Compose project named after its path, on free ports picked for each run, as are those of the servers under test. Until now, a run removed the databases of any other one on the machine. A second run within one checkout stops with an error, where `flock` is installed. `tests/docker-compose.e2e.yml` only starts through the scripts: `./tests/e2e_db.sh up` and `down` start and remove the databases by hand. `KNOT_E2E_EXTERNAL_DB=1` keeps its default ports, and `KNOT_E2E_*_PORT` name others.
- `make check` and CI check the E2E scripts (`tests/lint_e2e_scripts.sh`): each parses, and none fixes a port, a container name or a file in `/tmp`.

### Fixed
- `down.sh --clean` deleted the volumes of the stack called `knot-server`, whichever stack it was run for. It now deletes those of its own.

### Tests
- Unit tests cover what counts as a loss, when a sync is requested and what the registry records. Lifecycle e2e Test AS restarts the server once Qdrant has lost the vectors of a repository, on another collection, and once the whole collection is gone; a repository with nothing to index is never synced.

## [0.26.0] - 2026-12-23

### Changed
- **knot 1.34.0**, from 1.33.0 ([#85](https://github.com/raultov/knot-server/issues/85); release notes of [1.33.1](https://github.com/raultov/knot/releases/tag/v1.33.1) and [1.34.0](https://github.com/raultov/knot/releases/tag/v1.34.0)):
  - knot#192, knot#193: a sync links the unchanged files that use a declaration it adds, a superclass included, and keeps the callers of a method whose signature it changes. Only a clean sync did.
  - knot#199: a sync of a repository whose vectors are gone from Qdrant indexes every file again. It ended `indexed` and left search without results.
  - knot#198, knot#201, knot#202 (Rust): an `impl` written in another file than its type gets its `IMPLEMENTS` edge, a call after an item declared in a function body belongs to the function, and `Widget::make::<u8>()` gets its `CALLS` edge.
  - knot#195, knot#200, knot#203: a reference to a C# namespace or `partial` class always goes to the same file, a C or C++ `static` function is only called from its own file and those compiled with it, and a VCL file added after the files including it gets its `INCLUDES` edges. `CONTAINS` edges are no longer lost when a member is written before its type.

  knot#199 applies from the next sync. The rest reaches an existing index as its files are indexed again, or with a clean sync, which a C or C++ repository with a file that includes a source file (`#include "impl.c"`) needs. An edge already missing comes back when a sync changes the declaration it leads to, or with a clean sync. In a cluster, upgrade every node first.
- A sync clones a repository again when its checkout is incomplete, or is of another URL than the registered one, after the same check of the source as a registration's. It used to do so only for a missing checkout.

### Fixed
- **On NFSv4, Amazon EFS included, a repository left unfinished by a restart or a crash was never recovered** ([#86](https://github.com/raultov/knot-server/issues/86)). Its free lock read as held, so neither a restart, the stuck check nor a sync ran a job for it, and the change check never synced anything. A lock that cannot be probed for another reason still counts as held, and is now logged.
- **A job queued on a node that died blocked its repository on every other node** ([#79](https://github.com/raultov/knot-server/issues/79)). They answered that a job was already queued, and ran none. A node asked for a sync, a webhook push or a registration now queues a job of its own unless it has one.
- **A sync after a re-registration to another URL had failed indexed the old URL's content under the new one** ([#80](https://github.com/raultov/knot-server/issues/80)). It now reads the registered URL: it ends in `error` while that does not answer, and keeps the index and the checkout.
- **A re-registration still queued when the server restarted ran as a sync of the old checkout** ([#82](https://github.com/raultov/knot-server/issues/82)). The registry records the kind of the queued job.
- **A first clone cut short by a crash was resumed as a fetch** ([#81](https://github.com/raultov/knot-server/issues/81)): a repository on a tag ended in `error`, and one on a branch was synced by every change check.
- **The `.git/index.lock` left by a killed git made every later sync fail** ([#83](https://github.com/raultov/knot-server/issues/83)). A sync now gives it 10 s to go, then removes it.
- **Re-registering with a branch that only matches as a pattern (`mai*`) deleted the index and the checkout before failing** ([#84](https://github.com/raultov/knot-server/issues/84)). The check before the wipe compares exact names.
- When a re-registration on a tag newer than the checkout had failed, every later sync looked for a branch of that name and failed too.

### Docs
- The README and the `knot-server-repos` skill say which sync links a consumer to a declaration its library gains later. The cluster section says what becomes of the jobs queued on a node that dies.

### Tests
- Lifecycle Test AP (edges of unchanged files, vectors gone from Qdrant), Test AQ (a re-registration that fails, then a sync) and Test AR (a server killed during a first clone, with a re-registration queued behind it, and a leftover `index.lock`). Cluster steps 6 (jobs queued on a node that dies) and 7 (a workspace with NFSv4's rule for `flock()`).
- Upgrade check, by hand: a workspace and databases written by 0.25.0 (knot 1.33.0) are taken over by this version. A sync brings back the caller that 0.25.0 had missed without indexing every file again, and repairs the repositories #80 and #81 had left behind.

## [0.25.0] - 2026-12-22

### Changed
- **knot 1.33.0**, from 1.32.0 ([release notes](https://github.com/raultov/knot/releases/tag/v1.33.0)):
  - knot#176, knot#182: a declaration moved to another file keeps its callers on an incremental sync, and a file deleted by one sync and restored by a later one gets its unchanged callers back, those of other repositories included.
  - knot#183–#186 (`deps`): a root `build.gradle` takes the name of its `settings.gradle`, more Gradle dependency notations are read, a declared dependency is matched within its own ecosystem, and a repository whose `pom.xml` is gone or changed loses the edges of the consumers that no longer resolve to it.
  - knot#178 (C#), knot#187 (Python), knot#190 (HTTP clients): variables are typed by scope, a metaclass or type argument is no longer a base class, and a client path built from another file's constant resolves.
  - knot#177, knot#179–#181: a small React repository is no longer reported as JavaScript, homonyms of two repositories keep separate callers, `Max(int?)` and `Max(int)` resolve apart, and an exact `explore` path is not reported as ambiguous.

  knot#177, #179–#181 apply to an existing index at once, #185 and #186 from the next sync of the repository. The entities and edges of #178, #183, #184, #187 and #190 appear on a clean sync, or on the next sync that re-parses the file; edges lost by an earlier version come back with a clean sync only. In a cluster, upgrade every node first.
- A failed `git clone`, `git fetch` or `git reset` reports git's own message in `last_error`, not only its exit code.

### Fixed
- **A remote that accepts the connection and never answers held the worker for ever** ([#73](https://github.com/raultov/knot-server/issues/73)), and every repository queued behind it. The check before a fresh clone now gives up after 30 s, like the change check, and a clone or fetch once it makes no progress for 10 minutes; the job ends in `error`.
- **`SIGTERM` did not stop the server while git waited on a silent remote** ([#77](https://github.com/raultov/knot-server/issues/77)). A git still running at shutdown is now terminated, with the helpers it started.
- **Each change check that timed out left `git-upload-pack` processes behind** ([#74](https://github.com/raultov/knot-server/issues/74)). git runs in a process group of its own, which is ended as a whole.
- **A server run from a terminal prompted there for the credentials of an `https://` URL**, and the job never ended ([#76](https://github.com/raultov/knot-server/issues/76)). No git command of a job prompts any more: the registration fails with `could not read Username`. An unknown SSH host key cannot be accepted on the terminal either: add it to `known_hosts`.
- **A huge `KNOT_SERVER_QUEUE_CAPACITY` or `KNOT_SERVER_LOG_BUFFER_LINES` panicked at startup** ([#75](https://github.com/raultov/knot-server/issues/75)). Values above what the queue can hold, or above 1,000,000 log lines, now exit with code 2 and an error naming the variable.
- **`--metrics-enabled=false` was refused** ([#78](https://github.com/raultov/knot-server/issues/78)). The flag takes an optional `true` or `false`, like `--mcp-enabled`.

### Docs
- The `/deps` examples of the OpenAPI schema, the Postman collection and the README list rows by repository name, as the server returns them ([#72](https://github.com/raultov/knot-server/issues/72)).

### Tests
- Lifecycle Test AN (a deleted file restored by a later sync), Test AO (silent remotes, credentials, `SIGTERM`), and the upper bounds of #75 in Test R. Unit tests cover the end of git's helpers on a timeout and on a runtime shutdown.

## [0.24.0] - 2026-12-20

### Changed
- **knot 1.32.0**, from 1.30.0 ([#71](https://github.com/raultov/knot-server/issues/71)):
  - knot#172 (C#): a call through an interface-typed parameter or local (`void UseArchive(IArchive a) { a.Save(2); }`) now binds to the declared interface instead of by name alone, and a `var` local takes the type its `new T(...)` creates (shadowing any same-named field).
  - knot#173 (`deps`): `GET /api/repos/:id/deps` keeps its flat `dependencies` array, with every row now carrying `depth` (hops from the queried repository, starting at `1`) and `via` (`null` when direct, or the parent repository on the shortest path for transitive dependencies), listed once per repository. In MCP `list_repo_dependencies`, transitive dependencies nest under the repository they come through.
  - knot#174 (`list_repositories`): `LANGUAGE` is now the most common source-code language within the build-system family when present (`cargo` → Rust, `maven`/`gradle` → Java, Kotlin, Groovy, `npm` → TypeScript, JavaScript, `nuget` → C#; documentation, markup and stylesheets only count in repositories without code), with ties broken alphabetically instead of randomly. A repository's reported language can change on upgrade or next sync without edits.
  - knot#175 (`list_files`) and knot 1.31.1 (`list_endpoints`): single-repository Markdown answers of MCP `list_files` name the repository once above a `| File | Entities |` table (and `list_endpoints` names a single repository once above the table and omits package prefixes from handlers); multi-repository scopes keep the `Repository` column, and JSON output is unchanged.
  - knot 1.31.0 (knot#168–#171): TypeScript/JavaScript lowercase decorators (`@logged`) are referenced by the methods/classes they decorate, `.properties` escaped trailing backslashes no longer swallow the next key, Varnish VCC parentheses inside quoted default values are handled properly, and CLI output handles broken pipes cleanly.

  For existing C# repositories to pick up the fixed interface-parameter/local call edges of knot#172 (and TypeScript/JavaScript lowercase decorator edges of knot#169), run a clean sync (`POST /api/repos/:id/sync?clean=true`, which requires `KNOT_SERVER_ALLOW_CLEAN_SYNC=true`) after every node in the cluster has been upgraded, or wait for the next sync that re-parses the file. Do not re-register repositories to rebuild them: re-registration drops incoming cross-repository edges. The `deps`, `list_repositories`, and `list_files`/`list_endpoints` changes require no re-index, though a repository's reported language can change on next sync without edits.

### Fixed
- **`GET /api/repos/:id/deps` rejects unrecognized payload shapes with `500` instead of returning an empty `200`** ([#71](https://github.com/raultov/knot-server/issues/71)). Previously, a non-array payload from knot was silently coerced into an empty `dependencies` array while skipping diagnostics. Dependency rows (`repo_name`, `depth`, `via`) are now validated before the emptiness and diagnostics check.

### Docs
- README: the token-efficiency table follows knot's 2026-12-20 measurement (14 tasks over six of the seven MCP tools, 91.3% fewer tokens). The upgrade notes for v0.2.9 and v0.2.19 (knot 1.5.x) are dropped (they remain in this changelog); the `callers` route documents its `http_calls` bucket; the SSH key mounts of the `docker run` and multi-instance examples use `/tmp/ssh_keys`, which the entrypoint copies with the right permissions; the versioned installer URL, the quality-gate commands (`--all-features`, as in the Makefile), the `curl` walkthrough heading and the roadmap are brought up to date.

### Tests
- Unit tests in `deps_response` cover dependency row validation, unrecognized shape rejection, forward and reverse transitive chain parity (`app` → `mid` → `lib` at `max_depth=2`) between REST rows and knot's MCP tree formatter, and OpenAPI schema documentation of `depth` and `via`.
- The unit tests (573) and the ten e2e suites (`tests/run_all_e2e.sh`, including `run_e2e.sh`, `run_mcp_e2e.sh` and `run_index_lifecycle_e2e.sh` gated in `.github/workflows/e2e.yml`) pass against knot 1.32.0.
- E2E coverage added for C# explicit interface implementation callers (`tests/fixtures/csharp/Store.cs`, Test G25 in `tests/run_e2e.sh`), transitive forward/reverse deps parity and empty diagnostics (Test AM in `tests/run_index_lifecycle_e2e.sh`), `list_repositories` language and single-repo `list_files` table (`tests/run_mcp_e2e.sh`), and `last_full_rebuild_knot_version` `1.32.0` (Lifecycle Test AL).

## [0.23.0] - 2026-12-19

### Changed
- **knot 1.30.0**, from 1.29.0 ([#70](https://github.com/raultov/knot-server/issues/70)):
  - knot#161: `callers "@Transactional"` and `callers "CacheEvict"` found nothing. A query starting with `@` now resolves the name after it, a Java `@interface` is indexed as an interface, and the method an annotation or a TypeScript/JavaScript decorator is written on references it, so `GET /api/repos/:id/callers?entity=%40CacheEvict`, `/api/callers` and MCP `find_callers` list the annotated methods.
  - knot#162: a C# class implementing two same-named interfaces of different namespaces (`: Qa.A.IStore, Qa.B.IStore`) gets `IMPLEMENTS` and `OVERRIDES` edges for both. It does not fix #63 (a wrong `CALLS` binding).
  - knot#163: `.markdown` files are discovered and indexed.
  - knot#165, knot#166: Varnish VCC `$Event` and `$Restrict` reach the index, and a parameter list spanning several lines is kept whole.
  - knot#167: YAML integer, float, boolean and null mapping keys keep their text (`codes.200.description`) instead of `?`, and a `.properties` key ends at its first unescaped `=`, `:` or whitespace. knot-server does not index configuration files as entities (`include_config_files` is off), so this only changes the values knot reads from them, such as service names and context paths.
  - `rust-mcp-sdk` stays on 1.1.1: `/mcp` still negotiates protocol `2025-11-25`, now pinned by a test.

  The new entities and edges reach what is already indexed with a clean sync (`POST /api/repos/:id/sync?clean=true`, refused with `403` unless `KNOT_SERVER_ALLOW_CLEAN_SYNC=true`), or with the next sync that re-indexes the file; until then callers of an annotation stay empty for unchanged files. In a cluster, upgrade every worker before requesting clean syncs. `last_full_rebuild_knot_version` records the knot version of the last full rebuild, not whether each file has been re-parsed since.

### Fixed
- **A registration over an emptied `repos.json` dropped every registration, and another repository's running job then deleted its index** ([#67](https://github.com/raultov/knot-server/issues/67)). A registry file that read empty or did not parse was taken for an empty registry and saved with the new entry only; the running job of another repository then found it gone and removed its graph nodes, vectors and workspace directory. Every change to the registry now fails with an error naming the file instead (a registration answers `500`), and the file is left as it is until it is restored, or deleted. A job that fails meanwhile does not wipe a never-indexed repository, since the registry cannot tell.
- **Per-repo search and callers answered for a repository no longer registered** ([#68](https://github.com/raultov/knot-server/issues/68)). `GET /api/repos/:id/search` and `/callers` returned the entities a job left behind after a `DELETE`; like `explore`, they now answer `404` for an id that is not registered.
- **A restart wiped a local repository whose sync was queued or running** ([#69](https://github.com/raultov/knot-server/issues/69)). A local source's mirror has no `.git`, so the sync was recovered as a `Clone`, whose wipe dropped the `CALLS` edges other repositories held into it. It is now resumed as an incremental sync when the mirror exists.
- **A local mirror kept deleted entries named `.knot*`** ([#64](https://github.com/raultov/knot-server/issues/64)), such as `.knotes/`, and they stayed indexed. Only `.knot/` and `.knot.lock` at the mirror's root, the indexer's state, are kept.
- **A local mirror copied files a nested `.gitignore` ignores through an anchored pattern** ([#65](https://github.com/raultov/knot-server/issues/65)), such as `/generated/` in `services/api/.gitignore`, and counted them in the change check. Each `.gitignore` is now matched relative to its own directory, as git reads it.
- **A local source entry that changed type stayed outdated in the mirror and the index** ([#66](https://github.com/raultov/knot-server/issues/66)): a directory replaced by a file or the reverse, or a file replaced by a symlink. The mirror now follows the new type, and a file replaced by a symlink leaves it.

### Tests
- Lifecycle Test AI: a local mirror drops a deleted `.knotes/`, leaves out what a nested `.gitignore` ignores through an anchored pattern, and follows a directory replaced by a file, a file replaced by a directory and a file replaced by a symlink, in the index too.
- Lifecycle Test AL: callers of `@CacheEvict` list the annotated method and not an unannotated one, and `last_full_rebuild_knot_version` is `1.30.0`.
- Lifecycle Test AJ: a local library's sync left queued at a restart is resumed as a `Pull`, and its consumer's `CALLS` into it are kept.
- Lifecycle Test AK: on a server ingesting one entity per batch, a registration over an emptied `repos.json` answers `500` and leaves it as it is, and the running job of another repository keeps its entities and directory.
- Cross-repo Test G5d: per-repo search and callers of a repository removed from the registry, its rows left in the databases, answer `404`.

## [0.22.0] - 2026-12-17

### Changed
- **knot 1.29.0**, from 1.28.0:
  - knot#155: a C# call through the null-conditional operator (`_repo?.Find()`) binds to the implementation method, as `_repo.Find()` on the same field does; it got no `CALLS` edge.
  - knot#156: a C++ call with explicit template arguments (`make<int>()`, `ns::f<int>()`, `r.get<int>()`) gets its `CALLS` edge.
  - knot#157: C++ destructors, declared in their class (`~Pump();`) or defined out of it (`Pump::~Pump() {}`), are indexed as `cpp_method` entities named `~Pump`. A definition qualified by four scopes or more is indexed too.
  - knot#158: a C# explicit interface implementation (`void IStore.Save(int x)`) overrides the interface it names only, so `find_callers` no longer lists calls dispatched through another interface declaring the same method. Its signature now carries that interface (`IStore.Save(int x)`).
  - knot#159: deleting or renaming the `Cargo.toml` of a crate whose directory name holds a `=` (`crates/a=b`) moves its files off the old crate FQNs on an incremental sync.
  - knot#160: fastembed 8.0 and tokenizers 1.0. Token IDs, vectors and top-10 retrieval are identical to 1.28.0's for both models, so existing indexes need no re-index; indexing and search speed are unchanged. ONNX Runtime stays the same (`ort` 2.0.0-rc.15).

  The entities and edges of knot#155 to knot#158 reach what is already indexed with a clean sync, or with the next sync that re-indexes the file; until then a C# explicit implementation keeps its extra `OVERRIDES` edges.

## [0.21.0] - 2026-12-16

### Changed
- **knot 1.28.0**, from 1.27.0:
  - knot#146: a Rust type named through a `use` (flat, nested or renamed) or written as a path (`crate::beta::Config`) references the type of that module, not a homonym of another module nor the `impl` block sharing its FQN.
  - knot#150: a Rust call through a crate or module path (`coreb::util::helper()`) binds to the function of that FQN, inside macro bodies too, where it was dropped when another crate declared the same `util::helper`.
  - knot#147: renaming a crate's `[package].name` re-indexes its files under the new FQNs; a version or dependency bump re-indexes `Cargo.toml` alone.
  - knot#149: a JavaScript call through a renamed import (`import { helper as h }`, `const { helper: hh } = require("./a")`) binds to the imported function, never to the caller's own homonym.
  - knot#145: a Rayon pool of 0 threads hung every run once it had deleted the modified files' entities. `KNOT_SERVER_RAYON_THREADS` of `0`, or above what a Rayon pool runs (`65535` on 64-bit targets), now stops the server at startup with code `2`, naming the variable.
  - `rust-mcp-sdk` 1.1.1, which knot needs for its own `knot-mcp` (knot#143). knot-server's own `/mcp` was not affected: it answers a method it does not serve, `server/discover` included, with `-32601`, with or without an `initialize` first.

  The edges of knot#146, knot#149 and knot#150 reach what is already indexed with a clean sync, or with the next sync that re-indexes the referencing file. A Rust file indexed by an earlier version records its crate the next time it is parsed: until then, or a clean sync, a crate rename is not followed for it.
- **Re-registering a local working tree as its own `.git`, or back, keeps the index** ([#60](https://github.com/raultov/knot-server/issues/60)). The switch #59 suggests, to index one branch of a local repository, cost a rebuild of the whole index: hours for a large repository. Its `Clone` now replaces the checkout (a fresh clone of the `.git`, or a fresh mirror of the tree) without deleting the index, carries the saved index state over, and indexes the new checkout incrementally: only the files whose content differs are indexed again, and those it lacks are removed. The edges other repositories hold into it and `last_full_rebuild_knot_version` are kept. It needs the repository indexed, no clean sync pending and a saved state that loads for the configured model; otherwise, and for any other re-registration, the index is rebuilt from scratch as before. Until the switch's job succeeds, registering the same URL again, e.g. to retry it with another `branch`, or a sync that clones the `.git` keeps the index too; once it has succeeded, the same URL again rebuilds the index, as before. Deleting the repository and registering it again always rebuilds it. When the clone or mirror fails, the saved state is put back in the directory for that retry; a server killed during it loses the state, and the next job rebuilds the index. The registry records the pending switch in a new `keep_index` field: a node older than 0.21.0 that runs the job, or rewrites the registry meanwhile, rebuilds the index.

### Tests
- Lifecycle Test AH: a working tree on a feature branch with an uncommitted file, re-registered as its `.git` on `master`, indexes `master` only and keeps the entities of its unchanged file and its `last_full_rebuild_knot_version`; re-registered back as the tree, it indexes the branch and the file again, still keeping them; the same tree registered again rebuilds the index.
- Lifecycle Test R: `KNOT_SERVER_RAYON_THREADS` of `0` and of `65536` stop the server at startup with code `2`, naming the variable and its bound.

### Chore
- **Dependabot and CodeQL.** `.github/dependabot.yml` proposes weekly grouped Cargo and GitHub Actions updates and monthly Docker ones, never a major version; `knot`, `neo4rs` and the Rust toolchain are bumped by hand. A CodeQL workflow scans the Rust sources and the workflows. Both leave `tests/` out: what it holds are samples the E2E suites index. The E2E workflow's token is now read-only (`permissions: contents: read`).

## [0.20.0] - 2026-12-15

### Changed
- **knot 1.27.0**, from 1.26.0:
  - knot#140: a JavaScript call to an imported function (`import { helper } from "./a.js"`, or `require`) binds to the function of the module it is imported from, not to a same-named function of an unrelated file.
  - knot#142: `<script src>` and `<link rel="stylesheet" href>` give a page `IMPORTS_SCRIPT` and `IMPORTS_STYLESHEET` edges to the imported files.
  - knot#141: a sync with no indexed file changed relinks the repository's HTTP calls when its service names or context paths changed, e.g. after editing only `application.yml`.
  - knot#139: a batch size or ingest concurrency above what knot's pipeline holds made every job fail. `KNOT_SERVER_BATCH_SIZE` (at most `576460752303423487`) and `KNOT_SERVER_INGEST_CONCURRENCY` (at most `2305843009213693951`) above it now stop the server at startup with code `2`, naming the variable.

  The edges of knot#140 and knot#142 reach what is already indexed with a clean sync, or with the next sync that re-indexes the calling file or the page.
- **A repository's `.git` registered by path gets the name of the directory holding it** ([#59](https://github.com/raultov/knot-server/issues/59)): `/home/dev/monorepo/.git` gets the id `monorepo`, where it got an empty id and `400`. It is cloned like a bare repository, so registering it with a `branch` indexes that branch's commits only, without the working tree's checked-out branch or uncommitted edits, and the change check syncs it when the branch moves. It shares the working tree's id, so the two registrations replace each other. A working tree registered by its own path is still mirrored as it is on disk, whatever branch it has checked out: there `branch` only filters webhook pushes. The README says so and drops the `branch` from its local-source example.

### Fixed
- **A webhook push to a tag named like the tracked branch synced the repository** ([#58](https://github.com/raultov/knot-server/issues/58)), and so did a push to a branch named like a tracked tag: both answered `202` and ran a sync that changed nothing. The webhook now reads what the checkout tracks, as a sync does: `refs/heads/<branch>` for a branch clone, `refs/tags/<branch>` for a tag clone. A push to the other ref answers `200` with an "ignored" message. Bitbucket changes are matched on their `new.type` too. Before the first clone, and for a local source's mirror, either ref still syncs.

### Tests
- Lifecycle Test AF: a signed push to `refs/tags/main` on a repository cloned on the branch `main`, and to `refs/heads/v1` on one cloned on the tag `v1`, answer `200` and enqueue nothing; a push to each tracked ref syncs it.
- Lifecycle Test AG: a working tree's `.git`, registered on `master` while the tree is on a feature branch with an uncommitted file, gets the tree's id and indexes `master` only; a sync follows `master`'s new commit.
- Lifecycle Test R: `KNOT_SERVER_BATCH_SIZE` and `KNOT_SERVER_INGEST_CONCURRENCY` one above knot's maximum stop the server at startup with code `2`, naming the variable and its maximum.

## [0.19.0] - 2026-12-14

### Added
- **Change check: sync a repository when its source changed** ([#57](https://github.com/raultov/knot-server/issues/57)). `KNOT_SERVER_CHANGE_CHECK_INTERVAL_SECS`, `0` (off) by default, makes a node check at that interval every `indexed` repository with no job queued, pending or running, and enqueue a `Pull` only for those whose source changed since their last successful job.
  - A git remote is read with `git ls-remote` (the ref the checkout tracks: the branch, else the tag, peeled), at most 30 s, with prompts off. A local source is read as a SHA-256 of the paths, sizes and modification times of the files a sync mirrors, through the same selection as the mirror.
  - Each successful job records the source it indexed in the registry entry (`source_revision`): the commit a clone or pull checked out, or the local source's fingerprint, taken before mirroring so that an edit made meanwhile shows on the next check. A job whose revision cannot be read records none, and the next check syncs again. A git repository with none recorded is compared with its checkout's commit; a local source with none is synced once.
  - Sources are read four at a time, and each repository is read again from the registry before its sync is requested, so a job that ended meanwhile is not repeated. The next check starts an interval after the previous one ends.
  - A source that cannot be read, or a full job queue, is logged (`service=scheduler`), and the repository left to the next check and to the age rule.
  - The local mirror still copies every file on each sync; only the repositories that changed are synced.

### Fixed
- **The scheduler ran late, or never** ([#57](https://github.com/raultov/knot-server/issues/57)).
  - It skipped its first tick, so a server restarted more often than `KNOT_SERVER_POLL_INTERVAL_SECS` (24 h by default) never ran a pass. The first pass now runs at startup.
  - Its interval counted on a clock that stops while the host is suspended, so a daily pass on a laptop could run days late. Passes now follow the wall clock, and a pass is at most a minute late after the host resumes.
  - `last_indexed` is stamped when a job ends, so with the poll interval equal to `KNOT_SERVER_MAX_INDEX_AGE_SECS`, the next pass found the repository just under the age and skipped it: repositories were synced every other pass, every 48 h with the defaults. A pass now syncs a repository whose index reaches the age within half a poll interval, and `KNOT_SERVER_POLL_INTERVAL_SECS` defaults to `3600` (was `86400`), so a repository is synced within half an hour of its maximum age.
  - A pass now logs a repository it could not enqueue because the job queue was full.
- **Java `new Outer.Zeta().ping()` bound to nothing beside a homonym `Outer.Zeta` in another package** ([#55](https://github.com/raultov/knot-server/issues/55)), through knot 1.26.0 (knot#138): a call on a `new` expression now takes the created type as its receiver, as `Outer.Zeta z = new Outer.Zeta(); z.ping();` does. A type written with its package (`new qa.alpha.Outer.Zeta().ping()`) still leaves the call without a receiver.
- **A registration URL starting with `-` reached git as an option.** `--upload-pack=<command>` written as an scp-like URL (a colon before any slash) passed validation, and the job's `git ls-remote` ran the command. Such a URL is now rejected with `400`, and every git call takes the URL after `--`.

### Changed
- **knot 1.26.0** ([#55](https://github.com/raultov/knot-server/issues/55), [#56](https://github.com/raultov/knot-server/issues/56)), from 1.25.0. `/mcp` serves knot's tool list, dispatcher and server details, so these reach it with no server change:
  - knot#131: `tools/list` declares `repo_name` as a name, an array of names or `null`, the forms the dispatcher accepts, so a client validating its arguments can scope a call to several repositories.
  - knot#130: `max_results`, `max_targets` and `max_depth` sent as an integral float (`1000.0`) or an integer beyond `i64` are read as integers and clamped with a notice, instead of falling back to the default. REST keeps its integer query parameters.
  - knot#129: `initialize` advertises `websiteUrl` `https://github.com/raultov/knot`.
  - knot#132: a Python call through a dotted receiver (`models.Outer.Mid.Leaf(3)`) no longer binds to a homonym nested in another class.
  - knot#138: a Java call on a `new` expression is typed by the created type (see #55 above).
  - knot#133: entities of two files whose paths, with the repository name, collide once joined by `:` no longer share UUIDs. Repository ids cannot hold `:`, so in knot-server only a file path holding `:` is concerned: its entities get new UUIDs as the file is re-indexed.
  - knot#136, knot#137: a sync with no file changed now links the repository's dependencies both ways, and records the embedding-model marker of an index that has none.
  - knot#135: a sync re-parsing only a nested module's `pom.xml` no longer takes that module for the repository's identity, which dropped the consumers' `DEPENDS_ON` edges.

  Wrong calls of the knot#132 and knot#138 cases already indexed are fixed by a clean sync, or by the next sync that re-indexes the calling file.

### Tests
- `run_index_lifecycle_e2e.sh` Test AE: on a server checking every 2 s, the check runs, unchanged sources are not synced, an uncommitted local edit and a push to a git remote are synced once each, and a server restarted with a poll interval of a day and a maximum age of 1 s syncs an overdue repository at startup. Test AB adds `models.Outer.Mid.Leaf(3)` and `new Outer.Zeta().ping()`, from a class outside `Zeta`'s hierarchy, beside their homonyms, on a clone and after a sync re-parsing the caller.
- `run_mcp_e2e.sh` checks the `repo_name` forms of the five scoped tools, `websiteUrl`, `max_targets` `1.0`, and `max_results` `1000.0` and `18446744073709551615`; `run_cross_repo_search_e2e.sh` G0 scopes a search to an array of two of three repositories.

## [0.18.0] - 2026-12-13

### Fixed
- **A clean sync keeps the calls other repositories make into the repository** ([#54](https://github.com/raultov/knot-server/issues/54)). A clean sync of a library deleted its entities, and with them every consumer's `CALLS`, `REFERENCES` and other edges into it. Callers of the library lost those rows until each consumer was rebuilt, and nothing said they were missing.
  - The clean pass now deletes only the saved state and the `:Repository` node itself, and leaves the entities and points to knot's own clean run. knot 1.25.0 reads the edges from other repositories before its delete and re-points them once every file is indexed again: same FQN, kind and signature, even in another file. An edge into an entity the library no longer declares is dropped.
  - knot's delete fails the run before anything is ingested, so a clean pass still never indexes on top of data it could not delete (#44), and a failed one records no rebuild (#51).
  - A re-registration, or a sync that has to clone again, still drops those edges. A clean pass that fails after the delete loses them too: they are held only while the job runs. Calls already lost come back with a clean sync of each consumer.
- **`DELETE /api/repos/{id}` during a running job leaves nothing behind** ([#52](https://github.com/raultov/knot-server/issues/52)). The DELETE cleaned the stores and the directory while the job kept writing. The job then failed to record its result, and since the repository had been indexed before, kept everything it wrote: entities, the `:Repository` node, points and the local directory stayed behind.
  - Once a job ends, it checks under the repository lock whether its repository is still registered. If it is not, it removes the index from both stores, the local directory, the progress snapshot and the lock file, whatever the job's outcome. This also works when the DELETE was served by another node. A job whose repository was deleted before it took the lock fetches nothing.
  - The check reads the registry file itself, not the cached copy. A registry that cannot be read, or reads empty, is no proof of a delete: nothing is removed then.
  - A DELETE no longer removes the lock file of a running job. Unlinked, a re-registration's job could lock a new file at the same path and index while the first one still wrote. The DELETE takes the lock before removing an idle job's file, and a running job removes its own at the end.
  - Not covered: a node that stops before its job ends, a job run by a node on 0.17.0 or earlier, and a repository registered again under the same id before the job ends. In the last case, the old job's completion can mark the new entry `indexed` with its own data. Wait for the job to end before registering a deleted repository again.
- **`GET /api/health` reports an unreachable Neo4j or Qdrant** ([#53](https://github.com/raultov/knot-server/issues/53)). It answered `200` with `"status": "ok"` whatever the state of the stores, though the README said it checked them.
  - Each request now runs a query on the server's own Neo4j connection pool and checks that Qdrant holds the server's collection, each within 3 seconds. An outage is logged when it starts and when it ends, not on every request.
  - New fields: `neo4j` and `qdrant` (`"ok"` or `"error"`), and `neo4j_error` / `qdrant_error` with the reason. With either failing, `status` is `"degraded"` and the code `503`.
  - A liveness probe on it now restarts the node during a database outage: use it as a readiness probe.

### Changed
- **knot 1.25.0** ([#54](https://github.com/raultov/knot-server/issues/54)), from 1.24.2. Read the upgrade note in the [README of v0.28.4](https://github.com/raultov/knot-server/blob/v0.28.4/README.md) before upgrading.
  - knot#125: a full run keeps the edges other repositories hold into the repository (see above).
  - knot#126: a Java receiver typed `Outer.Zeta` (a field, `new Outer.Zeta()`) binds within the `Outer` the file imports, never a same-named `Outer.Zeta` of another package. A method only that other class declares binds to nothing, and `extends Outer.Zeta` gets its `EXTENDS` edge.
  - knot#127: Python `Outer.Worker(1)` calls `Outer.Worker.__init__`, not the `__init__` of another `Worker`.

  Clean-sync each consumer of a library once, to recover the calls an earlier clean sync of the library dropped, and Java and Python repositories for knot#126 and knot#127; the next sync re-indexing a calling file also fixes its calls. The lifecycle suite's Test AC checks a consumer's calls through two clean syncs of its library. Test AB checks the knot#126 and knot#127 cases; on 0.17.0 all four of those checks fail.

### Tests
- Unit tests no longer reach `localhost:6334` and `localhost:7687`, where a developer's own Qdrant and Neo4j may listen: the test state points every store address at a closed port.

## [0.17.0] - 2026-12-12

### Added
- **Progress per stage** ([#45](https://github.com/raultov/knot-server/issues/45)). With knot 1.24.2, each stage of a run has its own percentage. Before, every entity written showed as 90.0%, and relationship creation reported nothing.
  - `GET /api/repos/{id}/progress` and `GET /api/progress` add `stage_percent`, `total_entities`, `relationships_created` and `total_relationships`. `stage_percent` counts files parsed while `parsing`, entities written while `ingesting`, and relationships created while `resolving_references`. `percent_complete` still covers the whole run and never decreases.
  - New gauges: `knot_indexing_stage_percent` (`repo_id`, `stage`), `knot_indexing_total_entities`, `knot_indexing_relationships_created` and `knot_indexing_total_relationships`.
  - The `/graph` repository dropdown shows the stage and its percentage, e.g. `my-repo (entities 97%)`, where it showed `my-repo (indexing 88%)`.
  - In a cluster, a job run by a node on 0.16.1 or earlier reports `stage_percent` as `null` and `0` for the new counters. The dropdown then shows the overall percentage, as it does when the answering node is on 0.16.1 or earlier.
- **`last_full_rebuild_knot_version` on `GET /api/repos` and `GET /api/repos/{id}`** ([#51](https://github.com/raultov/knot-server/issues/51)). It holds the knot version that last rebuilt a repository's index from scratch, so an operator working through an upgrade note can see which repositories still need a clean sync. `last_indexed` cannot tell, since incremental syncs advance it too.
  - It is recorded only when a rebuild from scratch succeeds, judged by what the job actually ran: a clean pass, or a fresh clone or local mirror whose wipe of both stores and the checkout was confirmed. That includes a sync that falls back to a fresh clone. To support this, the cleanup reports whether it removed everything; a database or directory it could not remove means no rebuild is recorded.
  - It is cleared when a rebuild starts deleting the index, so a rebuild that fails, or a server killed during one, leaves `null`.
  - Incremental syncs, re-registrations and failures before the wipe keep it.
  - `null` means unknown, which includes every repository indexed before this version. A node on 0.16.1 or earlier drops the field when it rewrites the registry. It records provenance only, not that the index is current.
- **`/graph` logs panel** ([#45](https://github.com/raultov/knot-server/issues/45)):
  - Each line shows the date as well as the time, `MM/DD/YYYY HH:MM:SS.mmm`, in the browser's time zone. The terminal keeps ISO 8601 UTC.
  - The panel opens or stays closed on reload as it was left, remembered in `localStorage`. A panel restored open connects to the log stream.
  - `[Progress]` lines are bold with a blue border, and the panel's header repeats the latest one. They are matched by knot's tracing target, `knot::pipeline::progress`, not by their text.

### Security
- **`/mcp` refuses foreign browser origins** ([#48](https://github.com/raultov/knot-server/issues/48)). A request whose `Origin` header names another site gets `403`, as MCP requires against DNS rebinding. A page on a rebinding domain could otherwise read the whole index through `/mcp` from inside the network. Loopback origins (`localhost`, `127.0.0.1`, `[::1]`, any port) are allowed. `KNOT_SERVER_MCP_ALLOWED_ORIGINS` (comma-separated, or `*`) allows others. Requests without `Origin`, which every non-browser MCP client sends, are served as before. The check covers `POST`, `GET` and `DELETE /mcp`, not the REST API, which serves the same index unauthenticated: a rebinding page can still read it there, so keep the server on a trusted network as before. Swagger UI's "Try it out" on `/mcp` sends the page's origin, so through an address other than `localhost` it needs that origin listed.

### Fixed
- **`/mcp` refuses an unsupported `MCP-Protocol-Version`** ([#46](https://github.com/raultov/knot-server/issues/46)). A request declaring a revision the server does not support, or no valid revision at all, got a normal answer. It now gets `400` with JSON-RPC code `-32000`, and the message lists the supported revisions. A request without the header is served, and `initialize` is exempt since it negotiates the revision in its body.
- **`/mcp` answers invalid messages with the right JSON-RPC code** ([#47](https://github.com/raultov/knot-server/issues/47)). Any valid JSON that failed to deserialize was a parse error (`-32700`). Now:
  - A message that is not a request, notification or response (no `method`, a null or non-integer `id`, `jsonrpc` other than `"2.0"`, not an object) gets `400` with `-32600`. It carries the message's `id` when that is valid.
  - A request with a null `id` used to get `202` and no answer, as if it were a notification. It now gets `-32600`.
  - A supported method whose params do not fit it, such as `tools/call` without `params`, gets `-32602` with the request's `id`, where it got "Method not found" (`-32601`).
- **The README states the graph defaults the server applies** ([#49](https://github.com/raultov/knot-server/issues/49)). `GET /api/repos/{id}/graph/expand` has no fixed `depth=1`: it takes `depth`, default 2, like `/graph`. Without `relationships`, an entity's subgraph follows `CALLS,REFERENCES,CONTAINS`; only the overview follows `CALLS,EXTENDS,IMPLEMENTS`. `/docs` states these defaults too.

### Changed
- **knot 1.24.2** ([#50](https://github.com/raultov/knot-server/issues/50)), from 1.23.0. Read the upgrade note in the [README of v0.28.4](https://github.com/raultov/knot-server/blob/v0.28.4/README.md) before upgrading.
  - 1.24.1: a member of a nested class in Java, Kotlin or Python carries every class around it in its FQN, and its class contains it. `execute` in `Outer.Worker` was `qa.Outer.execute`, contained in `Outer`, so its `super.run()` resolved against `Outer`'s hierarchy. It is now `qa.Outer.Worker.execute`, and its `super.run()` calls `WorkerBase.run`. A nested Python class is `Outer.Worker`, where it was `Worker`.
  - 1.24.0: an inherited Java or Groovy call binds to the base class of the caller's own package, not to a same-named base class of another package.
  - 1.24.2: `[Progress]` log lines have a percentage per stage (see the `/graph` entries below), and the per-batch write lines move to DEBUG.

  Rebuild Java, Kotlin, Groovy and Python repositories with a clean sync once every node runs this version: a sync re-indexes only the files that changed. The lifecycle suite's Test AB checks a nested class's FQN, `CONTAINS` and `CALLS` edges, and callers on a clone and after a sync of the nested class's file alone. On 0.16.1 the same fixture gives `qa.nest.Outer.execute`, contained in `Outer`, with `super.run()` bound to `OuterBase.run`.

## [0.16.1] - 2026-12-11

### Added
- **Clean sync: `POST /api/repos/{id}/sync?clean=true`** ([#44](https://github.com/raultov/knot-server/issues/44)). It rebuilds a repository's index from scratch on its existing checkout. The job fetches the checkout (or mirrors a local source) as a sync does, and only once that has succeeded deletes the repository's entities from Neo4j and Qdrant and indexes every file. Re-registering, the earlier way to rebuild, clones again and needs the original `webhook_secret`, which the API never returns. A clean sync keeps the registration, the secret included.
  - It needs `KNOT_SERVER_ALLOW_CLEAN_SYNC=true` (default `false`), since the route is unauthenticated: `403` otherwise.
  - A remote repository without a checkout answers `409`: re-register it instead. A clean pass never clones; if the checkout disappears after the request, the job falls back to a fresh clone as a sync's does, which rebuilds everything too.
  - `GET /api/repos` reports `clean_pending` until a clean pass succeeds. A clean pass that fails, or is interrupted by a restart, runs again with the next job. One whose fetch fails, as for a deleted branch, keeps the index and the checkout as a failed sync does. One whose delete of the index fails stops there.
  - Webhooks and the scheduler never request one.

  In a cluster, enable the flag only once every node runs this version: an older node drops a pending clean sync when it rewrites the registry, and the job then runs as a plain sync.

### Fixed
- **A sync that meets a held repository lock is no longer left `queued` for ever** ([#43](https://github.com/raultov/knot-server/issues/43)). When the worker claimed a job while another node or process held the repository's lock, as another node does just after finishing its own job, it moved the repository back to `queued` and dropped the job. Nothing enqueued it again, and every later sync or push answered "already queued", until a restart. The job is now enqueued again once the lock is released. A node that starts while a queued repository's lock is held does the same, where it used to leave it queued.

### Changed
- The README's upgrade notes for knot 1.22.0 and v0.16.0 advise a clean sync instead of re-registering.

## [0.16.0] - 2026-12-10

### Security
- **A local source inside the workspace is no longer deleted** ([#37](https://github.com/raultov/knot-server/issues/37)). A working tree or bare repository registered from `<workspace>/<id>`, which is the repository's own directory there, was wiped with its `.git` history by the first job, before the copy's same-path guard ran. A source anywhere inside that directory was wiped the same way. Registration now answers `400` for a local source that is, or lies inside, `<workspace>/<id>`, or is the workspace itself. Jobs check this before taking the lock and again once they hold it, so a source moved into place while a job waited is caught too. A cleanup (the failure of a never-indexed repository, a delete) leaves such a directory in place. Directories are compared by identity (device and inode), so a symlinked or relative spelling of the workspace, a letter case that a case-insensitive file system ignores, or a bind mount does not hide the overlap.
- **An empty `webhook_secret` is no secret** ([#38](https://github.com/raultov/knot-server/issues/38)). `"webhook_secret": ""` was stored as the secret, so anyone could trigger syncs with an empty `X-Gitlab-Token`, or with an HMAC keyed with `""`. Registration now answers `400` for a secret that is empty or only whitespace. A blank secret stored by an earlier version counts as none: `has_webhook_secret` is `false` and deliveries get `401`.

### Fixed
- **A local source that holds the workspace is mirrored once** ([#39](https://github.com/raultov/knot-server/issues/39)). With `KNOT_WORKSPACE_DIR` inside a registered local source, the mirror lay inside the source it copied. The copy walked into its own output until the path got too long, which left hundreds of copies of every file, the registry and the locks among them, and as many duplicate entities. The sync now skips the workspace and prunes a copy an earlier version left in the mirror.
- **Webhook deliveries of up to 25 MiB are accepted** ([#41](https://github.com/raultov/knot-server/issues/41)). axum's default limit answered `413` to a push over 2 MiB, so a push of thousands of commits or files was never synced. GitHub sends payloads of up to 25 MB. The other routes keep the 2 MiB limit. Since a body is unauthenticated until its HMAC is checked, the larger limit comes with three bounds:
  - A delivery for an unknown repository, for one without a secret, without a signature header or with a wrong GitLab token is refused before its body is read.
  - Bodies are read 4 at a time. A delivery that waits 5 s for its turn answers `503`.
  - A body that has not arrived within 10 s answers `408`.

  Anyone who knows a repository id can still hold the turns by stalling, so the README advises a reverse proxy that buffers request bodies in front of a public webhook route.
- **Stored file paths are repo-relative with a relative or symlinked workspace** ([#42](https://github.com/raultov/knot-server/issues/42)). knot makes file paths repo-relative by stripping the canonical repository root, and knot-server gave it the registry's spelling. With `KNOT_WORKSPACE_DIR=rel-ws`, entities were stored as `rel-ws/<id>/a.py`; with a workspace reached through a symlink (as macOS's `/tmp` and `/var` are), as the absolute symlinked path. Lookups by repo-relative path, such as `explore?path=a.py`, found nothing. The worker now gives knot the canonical path, and a relative `KNOT_WORKSPACE_DIR` is made absolute at startup, so the registry stores absolute directories. An empty `KNOT_WORKSPACE_DIR` stops the server at startup.
- **A source file nested thousands of levels deep no longer aborts the server** (knot 1.23.0, knot#109). knot-server parses in-process, so the stack overflow on an expression in 20,000 parentheses, as generated code holds, killed the whole server, and every restart died on the same job. The file is now skipped with a warning, and the rest of the repository is indexed.
- From knot 1.23.0, applied by the next sync that re-indexes the affected files:
  - A bare call to an inherited method (`Title()`) binds through the enclosing type's base classes, as `this.Title()` does (C#, Java, Kotlin, Groovy). In C#, `this.field.M()` resolves through the field's declared type, and `base.M()` and `this.M()` in a nested type use that type's own hierarchy.
  - Python `Leaf()` and `super().__init__()` reach the nearest inherited `__init__`, and a `ClassName()` call keeps its `__init__` redirect when only the calling file is re-indexed.
  - A route whose constant resolved nowhere picks it up once a file of its package declares it. A Varnish built-in sub keeps a single aggregator when one of its files changes.
  - A sync that re-indexes only some files resolves calls into the unchanged ones as a full index does.

### Changed
- **knot 1.22.0 → 1.23.0.** Only knot moves in `Cargo.lock`, and no code changes were needed.
- **Upgrade notes.**
  - **Re-register the affected repositories.** Register them again with their original `url`, `branch`, `auth_type` and `webhook_secret`. Their clone wipes the index and the checkout first, so schedule it. A sync does not repair them:
    - Every repository indexed under a relative or symlinked `KNOT_WORKSPACE_DIR`. Its stored paths only change when a file is re-indexed, and then the stale entity stays next to the new one, so the file shows twice.
    - Rust and C++ repositories, which get corrected FQNs (a Rust `impl` reached through `use super::*` or written `impl super::Model`, C++ functions with a qualified return type or several scopes, and function-like macros).
  - **Blank webhook secrets.** A repository registered with a blank `webhook_secret` no longer accepts webhooks. Register it again with a real secret.
  - **Sources inside the workspace.** A repository whose local source is inside its own workspace directory now fails its jobs with the reason. Deleting it keeps the source; move the source out of the workspace and register it again.

### Documentation
- **The README no longer describes request fields the API does not have** ([#40](https://github.com/raultov/knot-server/issues/40)). For several private repositories of one host, it recommended an `"auth": {"type": "https", "token": "..."}` field. That field was ignored, and the clone then failed without credentials. The README now describes an SSH host alias per deploy key. The local-repository example sent `"name"` and `"auth"`, and said the repository was indexed in place; it now sends only accepted fields and says the working tree is mirrored into `<workspace>/<id>`.

### Added
- **`run_index_lifecycle_e2e.sh` covers #37 to #39, #41, #42 and knot#109** (Tests T to X and Z):
  - Local sources at, inside and holding the workspace.
  - Blank webhook secrets, at registration and stored by an earlier version.
  - Signed pushes of 3 MiB and over 25 MiB.
  - A relative and a symlinked workspace, on servers of their own.
  - A C file nested 20,000 levels deep, on a fresh server.

  26 of the suite's 124 checks fail against 0.15.0; all pass on this version.

## [0.15.0] - 2026-12-09

### Security
- **A registration can no longer delete the workspace, its parent or another repository's files** ([#34](https://github.com/raultov/knot-server/issues/34)). The repository id is the last part of the URL, and a URL ending in `/.` or `/..` gave the id `.` or `..`, whose directory is the workspace itself or its parent. The job of that registration wiped it: every other repository's checkout and lock, and with `..` everything next to the workspace. Such an id is now rejected with `400`, and so is an id ending in `.` (Windows drops the dot, so `app.` is `app`'s directory) or named like one of the server's own workspace entries (`.locks`, `progress`, `fastembed_cache`, `repos.json`, `repos.json.lock`, `repos.json.tmp`, in any letter case, or with a letter macOS or Windows may read as one of theirs, such as `ſ` for `s`), whose job would have wiped that entry. As a second guard, a job refuses to run, and a cleanup leaves the directory in place, when the id is not valid or the registry's local path is not the id's directory in the workspace (another spelling of the same directory, through a symlink or a relative path, is fine). The `400` message names the id but not the URL, which may carry credentials.
- **Nothing from a gitignored file, or read through a symlink, reaches the index any more** (knot 1.21.0 and 1.22.0, [#36](https://github.com/raultov/knot-server/issues/36)). In a cloned checkout, a route constant read through a symlink, or from a file `.gitignore` keeps out of git but a sync left in place, went into endpoint names; a gitignored `application-local.yml` gave HTTP clients their base URL; and a symlinked or gitignored `Directory.Packages.props` gave a `.csproj` its package versions. These now stay unresolved (`GET /<ApiPaths.BASE>/x`, version `unknown`) or come from the files git tracks.

### Fixed
- **A count or period of 0 is rejected at startup** ([#35](https://github.com/raultov/knot-server/issues/35)). `KNOT_SERVER_QUEUE_CAPACITY=0` made the server panic at startup, `KNOT_SERVER_POLL_INTERVAL_SECS=0` made the scheduler panic, which stopped the periodic re-index and the stale-lock recovery, `KNOT_SERVER_BATCH_SIZE=0` made every job panic, and `KNOT_SERVER_INGEST_CONCURRENCY=0` made every job hang at 90%, with the repository left in `indexing`. Each now stops the server at startup with exit code 2 and `<VARIABLE> must be 1 or more`. `KNOT_SERVER_STUCK_CHECK_INTERVAL_SECS` and `KNOT_SERVER_LOG_BUFFER_LINES`, which already rejected 0, now give the same message.
- **A Rust repository with two directory symlinks to itself no longer stalls the worker** (knot 1.21.0, [#36](https://github.com/raultov/knot-server/issues/36)). Crate discovery followed the links level after level, so the job never ended, and as the worker runs one job at a time, no other repository was indexed and the server could not shut down until it was killed.
- From knot 1.21.0 and 1.22.0, applied by the next sync that re-indexes the affected files:
  - A sync that re-indexes only a subclass keeps its `this.m()` call to a grandparent's method (TypeScript, JavaScript).
  - A sync that re-indexes only a JavaScript file keeps its edges to the HTML ids and CSS classes of unchanged files.
  - A sync that re-indexes only some files gives the same `CALLS` edges as a full index for member accesses and bare calls into the unchanged ones: `app.use(this.handler)` stays a call, and a bare call never binds to a constant.
  - A Kotlin route constant declared in a file whose directory does not follow its package resolves after a sync as after a clone.
  - A `.csproj` follows a push that edits, adds or deletes only its `Directory.Packages.props`. Since knot-server indexes in-process, it also used to keep the versions read first until it restarted.
  - Methods of a Rust `impl` block written in a child module of their type's module get the type's FQN (`splitimpl::model::Model::run`, not `splitimpl::model::ops::Model::run`).
  - An embedding batch that returns fewer vectors than entities fails the job (status `error`, with the reason in `last_error`). The missing entities used to be dropped while their files were recorded as indexed.
  - Rust crate discovery reads the repository once per run instead of once per Rust file.

### Changed
- **knot 1.20.1 → 1.22.0** ([#36](https://github.com/raultov/knot-server/issues/36)), with fastembed 7.8.1, the version knot is tested with, which also checks the size of every embedding batch. Only those two crates move in `Cargo.lock`; `ort` stays 2.0.0-rc.15, so the ONNX Runtime 1.31 requirement of `ort-load-dynamic` builds is unchanged. No code changes were needed.
- **Upgrade notes.** A sync re-indexes only the files that changed, so until theirs change, Rust repositories keep the old FQNs of the methods above, and Java/Kotlin repositories keep routes and client links read from gitignored or symlinked files. To rebuild a repository, register it again with its original `url`, `branch`, `auth_type` and `webhook_secret`: a registration replaces all four, and its clone wipes the index and the checkout first, so schedule it. A repository registered before this version under an id that is now rejected fails every job with the reason and leaves the workspace alone; delete it (for `.`: `curl --path-as-is -X DELETE <server>/api/repos/%2E`, and `%2E%2E` for `..`). Likewise, a repository whose directory in the registry is not in the server's workspace, as after moving the workspace to another directory or on a cluster node that mounts it at another path, fails its jobs until it is registered again.

### Added
- **`run_index_lifecycle_e2e.sh` covers #34, #35 and #36** (Tests N to S): a cloned Java repository with a symlinked and a gitignored constants file and a gitignored `application-local.yml`; a grandparent's `this.m()` and a `Directory.Packages.props` edit after a sync; registrations ending in `/.` and `/..` or named `.locks`, with files in the workspace, its parent, another checkout and its lock that must survive; each of the four settings at 0; and a cloned Rust crate with two links to itself. 27 of the suite's 91 checks fail against 0.14.0 (two of them in Test M, because the stalled worker of Test S also holds up the shutdown); all pass on this version.

## [0.14.0] - 2026-12-08

### Security
- **`Cargo.lock` moves 13 crates to versions that fix their published advisories** ([#32](https://github.com/raultov/knot-server/issues/32)): cookie 0.18.3, ctutils 0.4.4, h2 0.4.16, quinn-proto 0.11.19, quinn-udp 0.5.16, rustix 1.1.6, rustls 0.23.46, rustls-webpki 0.103.17, webpki-roots and webpki-root-certs 1.0.10, serde_json 1.0.157, tokio 1.53.3 and url 2.5.9 (with form_urlencoded 1.2.3). Patch and minor releases only; no code changes. These advisories were not shown to be exploitable through knot-server. Release binaries are built `--locked`, so they ship these versions.
- **zip 3.0.0, with six advisories including a critical one, leaves the dependency tree** ([#33](https://github.com/raultov/knot-server/issues/33)). It was a build dependency of `utoipa-swagger-ui`, which unpacks the bundled Swagger UI archive at build time; the server never used it at run time. See *Changed*.
- What OSV still reports for `Cargo.lock` are five "unmaintained" notices with no fixed version, all pulled in through knot: chrono, chrono-tz, paste, rustls-pemfile and unsafe-libyaml.

### Fixed
- **SIGTERM stops the server while a `/api/logs/stream` client is connected** ([#28](https://github.com/raultov/knot-server/issues/28)). The graceful shutdown waits for every open connection, and the log stream never ended, so with the `/graph` Logs panel open the process kept running after "Received SIGTERM" until the client left or a supervisor sent SIGKILL. The server now ends every log stream when shutdown starts, and exits in about 25 ms with a stream open, as it does without one.
- **`/graph/repos` with the default `direction=both` labels a repository that depends on the root `dependent`** ([#29](https://github.com/raultov/knot-server/issues/29)). Every neighbour was labelled `dependency`; only `direction=incoming` gave `dependent`. Nodes and edges were already right.
- **The class overview draws a method call only to the class of the called method** ([#30](https://github.com/raultov/knot-server/issues/30)). `GET /api/repos/{id}/graph` with a kind filter (`kinds=classes`) lifted a call between methods onto every class with the callee's simple name, so `c.Caller` → `a.Helper` also drew `c.Caller` → `b.Helper`. A member's class is now the one knot links to it with `CONTAINS`; when that one is hidden by the kind filter (an interface with `kinds=classes`), the call is not drawn. Without that link, which is the case for a Rust `impl` in another file than its struct, it is the one class in the repository with that name. When several classes share the name, the call is not drawn. On knot's own repository the overview keeps 105 of its 335 class edges, adds none, and takes as long as before (~0.1 s).
- **A local path or `file://` URL ending in `/` registers** ([#31](https://github.com/raultov/knot-server/issues/31)). Shell completion adds the slash to directories, and the registration answered 400 "Generated repository ID is empty". The id now ignores trailing slashes, so `/src/app/` and `/src/app` both register as `app`.
- **In a cluster, a write to the registry waits for another node's instead of failing**. Each node locks the shared `repos.json` to update it, and gave up at once when another node held the lock, with "Resource temporarily unavailable (os error 11)". When that hit a worker claiming a job, the job was dropped and the repository stayed `queued` until a restart: a sync of a queued repository adds no job, and the stuck-repository check only looks at running jobs. It showed up as an intermittent failure of the Cluster Progress Coherence E2E suite. A registry write now waits up to 10 s for the other node's, which takes milliseconds. A claim that still fails puts its job back on the queue after 1 s.
- **A Windows path gets the id of its last directory.** `C:\src\app` registered as `-src-app`, since only `/` separated the name; it is now `app`, like `C:/src/app`. A repository registered by such a path before the upgrade keeps its old id; registering the path again creates a second repository under the new id, so delete the old one.

### Changed
- **Upgrade `utoipa` to 6, `utoipa-axum` to 0.3 and `utoipa-swagger-ui` to 10** ([#33](https://github.com/raultov/knot-server/issues/33)). This brings in zip 9.9.0 and Swagger UI 5.32.6, still bundled into the binary (`vendored`), and drops `rust-embed`. `/docs` and the knot-version badge work as before. The OpenAPI document keeps version 3.1.0 and the same 19 paths, and differs only in the order of six `oneOf` lists, where `null` now comes last.

### Added
- **`run_index_lifecycle_e2e.sh` covers #28 to #31** (Tests J to M): a path and a `file://` URL ending in `/`, the labels of `/graph/repos` with the default direction, the class overview with two `Helper` classes, an interface and a class both named `Shape`, and a Rust `impl` in another file, and SIGTERM with a log stream open. 10 of the suite's 58 checks fail against 0.13.0, each for the reason its issue gives; all pass on this version.

## [0.13.0] - 2026-12-08

### Security
- **A crafted `path` sent to explore can no longer rewrite the Neo4j query** (knot 1.19.0, [#26](https://github.com/raultov/knot-server/issues/26), [#27](https://github.com/raultov/knot-server/issues/27)). `GET /api/repos/{id}/explore` and the `/mcp` `explore_file` tool wrote the path of their "did you mean" lookup into a Cypher string literal. The server has no authentication and every repository shares one Neo4j, so one request could rewrite the query, for example to delete every repository's entities. The path is now a query parameter. A filename with an apostrophe (`it's_util.py`) now gets its candidates too; it got none before.

### Fixed
- **A working tree registered by `file://` URL is indexed** ([#24](https://github.com/raultov/knot-server/issues/24)). The registration accepted it as a local working tree, but the sync got the raw URL, so every job ended in `error` with "Source path is not a directory: file://…". It now mirrors the directory the URL names, as the plain path does.
- **A repository registered on a tag syncs, and follows the tag when it is moved** ([#25](https://github.com/raultov/knot-server/issues/25)). The first clone worked, but every sync and webhook push ended in `error` with "git reset failed with exit code: Some(128)": fetching a tag creates no `origin/<tag>` to reset to. A pull now fetches the tracked ref explicitly: a branch into `origin/<branch>` as before, a tag onto itself, forced so that a moved tag is followed. A name that is both a branch and a tag tracks the branch, as `git clone --branch` does.
- **A cloned repository with a corrupt `.knot/index_state.json` syncs again** (knot 1.19.0). Every sync used to fail with "Failed to deserialize index state JSON" until the repository was re-registered. The run now indexes every file and writes the state again, as local repositories already did.
- From knot 1.19.0 to 1.20.1, applied by the next sync that re-indexes the affected files:
  - Java endpoint paths built from an `import static` constant resolve (`GET /api/v1/orders/{id}` instead of `GET /<BASE>/orders/{id}`), and follow an edit of the constants file alone.
  - A Kotlin route whose top-level `const val` is declared in another file of its package resolves, also when a later push adds that file.
  - `/deps` and `list_repo_dependencies` drop a dependency removed from a manifest. Its `DEPENDS_ON` edge used to stay.
  - Re-indexing a C# class alone keeps its `EXTENDS`, `IMPLEMENTS` and `OVERRIDES` edges, and moving a file keeps the edges from its unchanged callers.
  - A file deleted or edited while a sync indexes no longer fails the job or leaves the edit unindexed.
  - `list_repo_dependencies` floors a negative `max_depth` to 1.
- **The `/mcp` E2E check of `explore_file` explored nothing.** It sent `path` instead of `file_path` and only checked for HTTP 200. It now checks that the answer lists the file's classes.

### Changed
- **Upgrade `knot` to 1.20.1.** fastembed is built without `image-models`, so 56 crates leave the dependency tree, and no crate is added. `ort` (2.0.0-rc.15) and fastembed (7.8.0) are unchanged, so the `ort-load-dynamic` recipe still needs ONNX Runtime 1.31. No re-index is needed. Verified by indexing four repositories with 0.12.0, then restarting on this version with the same workspace and stores: one sync without edits reports "No files changed" for each, with the same entities and vector points. Routes and dependency edges computed by an earlier version stay as they were until their files change. To refresh them, re-register the repository (`POST /api/repos` with the same URL), which re-indexes it in full.

### Added
- **`run_index_lifecycle_e2e.sh` covers #24 to #27** (Tests C to I): a `file://` working tree, a tag moved and synced, explore of `it's_util.py` over REST and `/mcp` with every entity kept, a Java `import static` route and a Kotlin route constant followed through pushes, a dependency dropped from `Cargo.toml`, and a truncated index state. 17 of its 40 checks fail against 0.12.0, each for the reason its issue gives; all pass on this version.

## [0.12.0] - 2026-12-06

### Security
- **Files symlinked into a cloned repository are no longer indexed** (knot 1.18.0, [#23](https://github.com/raultov/knot-server/issues/23)). knot followed a file symlink, so a repository could link to a file outside it (`/etc/passwd`, another repository's mirror under `KNOT_WORKSPACE_DIR`) and its content came back from search and explore over REST and `/mcp`. Local-path repositories were already safe, since the local sync skips symlinks; clones were not. Now only regular files are indexed, and symlinks to files inside the repository are skipped as duplicates. Content indexed through a symlink before the upgrade stays searchable until its repository's next sync, which removes it (verified: index with 0.11.1, restart on this version against the same stores, `POST /api/repos/{id}/sync` without re-registering). After upgrading, sync every repository instead of waiting for the max-age re-index.

### Fixed
- **A repository left `pending` by a full job queue is picked up on the next scheduler tick** ([#21](https://github.com/raultov/knot-server/issues/21)). When a job ended with a sync pending and the queue was full, the repository stayed `pending` with `resync_pending: true` until the stale-lock timeout (1 h by default) or another sync, because the scheduler only picked it up when no lock file existed, and every job leaves its lock file behind. It now picks it up when no worker holds the lock.
- **Idle repositories are no longer re-indexed on every scheduler tick** ([#22](https://github.com/raultov/knot-server/issues/22)). Once the lock file of a repository's last job was older than `KNOT_SERVER_STALE_LOCK_TIMEOUT_SECS`, the stale-lock recovery treated it as orphaned and enqueued a sync on every tick, ignoring `KNOT_SERVER_MAX_INDEX_AGE_SECS`. Only a repository still in `cloning` / `pulling` / `indexing` can have an orphaned lock now; it is re-queued with the same compare-and-set and `Clone`/`Pull` choice as the stuck-repository check. With the defaults (poll interval and max age both 24 h) this matched the daily re-index, so it was only visible with a shorter poll interval.
- **Incremental syncs keep the `OVERRIDES` edges of a Java/Kotlin/Groovy/C# class edited alone** (knot 1.18.0). Its *Overrides* group, and its methods' *Overridden by* and *Dispatched calls* groups, were lost until a full re-index.
- **A push that deletes a repository's last supported file removes its entities** (knot 1.18.0) instead of leaving them in search, explore and callers.
- **The `/mcp` `list_files` tool no longer stalls on globs with many `**`** (knot 1.18.0).
- **E2E Neo4j checks no longer pass without running** ([#19](https://github.com/raultov/knot-server/issues/19)). `run_e2e.sh` and `run_reindex_recovery_e2e.sh` queried Neo4j with `docker exec … cypher-shell` and printed `SKIP` when that failed, so a run against any other Neo4j passed without checking the `entity_repo_fqn` index or that a failed re-index keeps the previous index ([#7](https://github.com/raultov/knot-server/issues/7)). They now query Neo4j's HTTP API with `curl` and `jq` (`tests/lib/neo4j_query.sh`) and fail when they cannot. `run_progress_cluster_e2e.sh` also exits non-zero when a setup step fails; it used to report success.

### Changed
- **Upgrade `knot` to 1.18.0** (fastembed 7.8.0, `ort` 2.0.0-rc.15; the Oniguruma C library leaves the dependency tree). Token IDs and vectors are unchanged, so existing indexes stay valid and no re-index is needed.
- **`ort-load-dynamic` needs ONNX Runtime 1.31 or newer** (was 1.27). An older library stops the server at startup with an error naming `ORT_DYLIB_PATH`. The "Running on CPUs without AVX2" recipe now installs 1.31.0 from Microsoft's NuGet package, since the GitHub release archive it downloaded no longer resolves.
- **The packaged `Cargo.lock` no longer references a yanked crate.** It recorded `pin-project-lite` 0.2.17, now yanked on crates.io; it is 0.2.19. Only `cargo install knot-server --locked` would have warned about it.
- **The E2E suites test the binary you choose, and CI tests the release build** ([#18](https://github.com/raultov/knot-server/issues/18)). Every suite ran `cargo build` and started `target/debug/knot-server`, so the binary that ships (LTO, no debug assertions) was never the one tested, and CI built a debug binary before each suite. `tests/lib/knot_server_bin.sh` now picks the binary: `KNOT_SERVER_BIN` when set, `target/release/knot-server` with `KNOT_SKIP_BUILD=1`, else `cargo build` and `target/debug/knot-server` as before. `run_all_e2e.sh` picks it once and no suite invokes `cargo`. CI builds the release binary once and runs the suites against it.
- **The E2E suites run against databases that are already up** ([#20](https://github.com/raultov/knot-server/issues/20)). With `KNOT_E2E_EXTERNAL_DB=1` no suite runs a Docker command: they use Neo4j (`17687`, `17474`) and Qdrant (`16333`, `16334`) on the e2e ports, wait for them with bash's `/dev/tcp` instead of `nc`, empty them before testing (every node, constraint and non-LOOKUP index, every collection) and leave them running. `run_all_e2e.sh` starts the Docker stack once for all suites instead of recreating it before each, or checks the external databases once.
- **The tracing suite is skipped, not failed, without a Jaeger.** With `KNOT_E2E_EXTERNAL_DB=1` and nothing answering on `24317` / `26686`, `run_tracing_e2e.sh` exits 77 and `run_all_e2e.sh` lists it as skipped, apart from the passed and failed suites. Its Jaeger checks only accept spans of the current run, so a Jaeger left up by an earlier run cannot make it pass.

### Added
- **E2E suite `run_index_lifecycle_e2e.sh`** ([#23](https://github.com/raultov/knot-server/issues/23)): a file symlink to outside a cloned repository never reaches Neo4j, Qdrant, search or explore, and a push deleting the last supported file removes its entities from both stores. 6 of its 13 checks fail against 0.11.1.

## [0.11.1] - 2026-11-28

### Changed
- **Agent skills are now three admin skills in the Agent Skills format.** Code exploration goes through the MCP endpoint (`/mcp`), so the curl-based skills that duplicated it (`search`, `callers`, `explore`, `deps`, `workflows`), the raw-subgraph `graph` skill and the Cursor/Copilot/system-prompt variants are removed. What `/mcp` cannot do (it is read-only) is covered by `skills/<name>/SKILL.md` with `name` and `description` frontmatter, so agents only load a skill when they need it:
  - `knot-server-repos`: register, sync, delete, webhooks and failure reasons (`last_error`).
  - `knot-server-ops`: health, progress, logs by service, metrics, stuck repositories, multi-node checks and the `/mcp` check.
  - `knot-server-index`: register or re-index the current directory.
- **New installer `scripts/install-admin-skills.sh`, which also upgrades old installations.** Run without options, it finds every installation, its own or the old `.knot-server-agent-skills.sh`'s (OpenCode, Claude Code, Gemini CLI, `~/.agents/skills`), and upgrades it in place. It writes the new skills where the old ones were and deletes the old `knot-server-*` skills. It also deletes the `/index` command files, the flat `.md` copies and the `.knot-server-agent-skills/` directory, but only when their content shows the knot-server installer created them. It removes the old installer's `knot-server-*` entries from `opencode.json`, after a timestamped backup, because they would override the new skills. With nothing to upgrade it installs into `~/.agents/skills` (Codex, Cursor, Gemini CLI, Copilot, OpenCode) and `~/.claude/skills` (Claude Code). If an OpenCode permission rule denies `knot-server-*` skills, it asks whether to allow them (adapting the rule, or adding an allow rule after a broader one), remove the rule, or keep it (`--permissions allow|remove|keep` answers without asking; without a terminal the rule is kept). `opencode.json` is only rewritten when it is strict JSON, after a backup. `--dry-run` previews the changes; `--global`, `--project` and `--dir` choose the targets explicitly; `--uninstall` removes everything. `.knot-server-agent-skills.sh` now only prints how to migrate. The base64 bundle and its generator, the tarball and per-file installers, the `.knot-server-agent-skills/` copy and the Gemini `/index` TOML command are removed from the repository: Gemini CLI reads Agent Skills directly.

## [0.11.0] - 2026-11-28

### Security
- **`GET /api/repos` and `GET /api/repos/{id}` no longer return webhook secrets** ([#13](https://github.com/raultov/knot-server/issues/13)). They returned each repository's `webhook_secret` in plain text, so anyone who could reach the unauthenticated API could forge signed webhook deliveries. Both endpoints now return a `RepoView` with `has_webhook_secret: true|false` instead; the registry file still stores the secret for webhook validation. If the API was reachable by untrusted clients, rotate your webhook secrets.

### Fixed
- **A sync requested while a repository is being indexed is no longer dropped** ([#17](https://github.com/raultov/knot-server/issues/17)). A webhook or `POST /api/repos/{id}/sync` during a running job set the status to `queued`; when the job ended it set `indexed`, and the worker then dropped the queued `Pull` as stale. The request is now recorded on the repository and one extra job runs when the current one ends (several requests collapse into one, a re-registration's `Clone` superseding a `Pull`), including after a failed job. The status keeps showing the running job (`cloning` / `pulling` / `indexing`), and the repository endpoints expose `resync_pending: true` meanwhile. A re-registration during a running job no longer loses its `Clone` either.
- **The scheduler's max-age sync runs again.** `KNOT_SERVER_MAX_INDEX_AGE_SECS` enqueued a `Pull` without moving the repository to `queued`, so the worker dropped it as stale and overdue repositories were never re-indexed.
- **Webhooks only sync on a push to the tracked branch** ([#16](https://github.com/raultov/knot-server/issues/16)). Every validly signed delivery enqueued a sync, including GitHub's `ping`, other subscribed events and pushes to other branches. Now GitHub syncs on `X-GitHub-Event: push`, GitLab on `Push Hook` / `Tag Push Hook`, and Bitbucket on `repo:push`, when the pushed ref is the tracked branch (or a tag of that name). Other events answer `200` with e.g. `{"message": "event 'ping' ignored"}` and enqueue nothing. A delivery without the event header still syncs, as before.
- **`auth_type` is validated against the URL and inferred when omitted** ([#14](https://github.com/raultov/knot-server/issues/14)). git picks the transport from the URL, so `"auth_type": "ssh"` with an `https://` URL (or `"https"` with `git@host:path` / `ssh://`) is now rejected with `400` and a message naming the mismatch. When omitted, `auth_type` is `https` for `https://` / `http://` URLs instead of always `ssh`. Local paths and `file://` are not checked. The README's registration example used non-existent `name` and `auth` fields; it now documents `auth_type`. Unknown fields are still ignored, so existing clients keep working.

### Added
- **Why a repository is in `error` is visible through the API** ([#14](https://github.com/raultov/knot-server/issues/14)). The failed job's error (e.g. the `git ls-remote` output for an unreachable source) is stored as `last_error` and returned by `GET /api/repos` and `GET /api/repos/{id}`, and as `error` by `GET /api/progress` and `GET /api/repos/{id}/progress` while the repository is in `error`. It is cleared by the next successful job.
- **Server logs panel on `/graph`** ([#15](https://github.com/raultov/knot-server/issues/15)). A **Logs** toggle in the footer opens a resizable panel, closed by default, with the server's log lines: the recent ones, then new ones live. A **Service** dropdown (`All` by default) narrows it to `api`, `webhook`, `mcp`, `worker`, `scheduler`, `pipeline`, `db` or `other`, derived from each event's tracing target. It follows the newest line unless you scroll up, and reconnects after a server restart.
- **`GET /api/logs`** (buffered lines, oldest first, with `service` and `limit`) and **`GET /api/logs/stream`** (new lines over Server-Sent Events, with `service`). A new tracing layer copies every event the `RUST_LOG` filter lets through, as plain text, into an in-memory ring buffer. Unknown `service` → `400`. These endpoints open no trace span and log nothing themselves. Like the rest of the API they have no authentication, and logs include repository URLs, local paths and git error output: do not expose them publicly.
- **`KNOT_SERVER_LOG_BUFFER_LINES`** (default `2000`): how many recent log lines the buffer keeps.

## [0.10.3] - 2026-11-15

### Changed
- **The packaged `Cargo.lock` no longer references a yanked crate.** It recorded `chacha20` 0.10.1, which is yanked on crates.io, so `cargo publish` warned about it and the published `.crate` carried that lock. It is now 0.10.2. Only `cargo install knot-server --locked` was affected, and only by the warning: `chacha20` is reached through `rand` 0.10, which the lock records but no enabled feature uses, so no compiled code changes.

## [0.10.2] - 2026-11-15

### Changed
- **Upgrade `knot` to 1.16.2.** That release only moves knot's build toolchain to Rust 1.100.0: no API, behaviour or index format changed, so no re-index is needed.
- **Build with Rust 1.100.0.** The Docker build stage installs the 1.100.0 toolchain instead of 1.98.0. A new `rust-toolchain.toml` pins the channel (with `rustfmt` and `clippy`), and every GitHub workflow installs `dtolnay/rust-toolchain@1.100.0` instead of the moving `stable` ref. The release workflow also pins the toolchain in `build-local-artifacts` before `dist build`, so the artifacts attached to a GitHub Release are compiled with 1.100.0 rather than whichever stable the runner carries.

## [0.10.1] - 2026-11-14

### Fixed
- **`explore_file` over `POST /mcp` returns the whole outline to every client** (knot 1.16.1, [#12](https://github.com/raultov/knot-server/issues/12)). Its `structuredContent` held only `markup_count` and `markup_references`, while the outline was only in the text, so MCP clients that read `structuredContent` when it is present lost the entities. The tool now returns text only, like the other six tools.

### Changed
- **Upgrade `knot` to 1.16.1.** The `serverInfo` description and the `explore_file`, `find_callers` and `search_hybrid_context` descriptions list every indexed language family instead of only Java/TypeScript. No re-index needed.

## [0.10.0] - 2026-11-14

### Added
- **`ort-load-dynamic` cargo feature** (knot 1.16.0, [knot#54](https://github.com/raultov/knot/issues/54)). It forwards knot's feature of the same name: `knot-server` loads Microsoft's official ONNX Runtime shared library (1.27 or newer) from `ORT_DYLIB_PATH` instead of linking the prebuilt static one, which needs a CPU with AVX and glibc 2.38. A missing or too old library stops the server at startup with an error naming `ORT_DYLIB_PATH`. The "Running on CPUs without AVX2" recipe now uses `cargo build --release --features ort-load-dynamic` instead of editing `Cargo.toml` with `cargo add ort`.

### Changed
- **Upgrade `knot` to 1.16.0.** Default builds are unchanged. No re-index needed.
- **`make build` / `make install` use default features.** `--all-features` would now turn on `ort-load-dynamic`, and the binary would then need the shared library at run time.

## [0.9.8] - 2026-11-01

### Fixed
- **Incremental re-indexing no longer leaves duplicate entities** (knot 1.15.1, [knot#53](https://github.com/raultov/knot/issues/53)). On every sync or webhook run, the previous entities of a modified file were never deleted, because the deletion compared absolute paths with the repo-relative paths stored in Neo4j and Qdrant. Every entity that moved to another line or was removed from the file stayed next to its new copy, so `find_callers` resolved several targets, listed callers twice and showed members that no longer exist. Edges from unchanged files and other repositories into a re-indexed file are now re-pointed at its new entities.
- **Existing indexes keep their duplicates until a full re-index.** Delete its `.knot/index_state.json` in the workspace and trigger a sync, or run `knot-indexer --clean` on it with the server's database settings.

## [0.9.7] - 2026-10-31

### Changed
- **Upgrade `knot` to 1.15.0.** The `find_callers` tool of `POST /mcp` returns compact Markdown answers: references made from test code (test files, Rust `#[cfg(test)]`) are counted (`+N in tests`) and listed only with the new `include_tests: true` argument, a single-repository answer names its repository once on the `Found` line, rows are one line each with a compact signature, and a file's `<module>` import row is folded into its other rows. Counts are unchanged. No re-index needed.
- **Reference rows carry `is_test_context`.** The JSON of `GET /api/repos/:id/callers` and `GET /api/callers` gains the `is_test_context` field on every row (knot 1.15.0); all rows are still returned.
- **Token-efficiency table re-measured.** 87.4% fewer tokens (≈7.9×) across the nine benchmark tasks with knot 1.15.0, on recorded snapshots of spring-ai, puppeteer and knot. The README now states that the saving is measured on the Markdown answers that `POST /mcp` serves; the REST routes return the same results as structured JSON, which is larger.

## [0.9.6] - 2026-10-31

### Fixed
- **Release binaries are built again.** dist 0.31 builds Apple Silicon on `macos-14`, whose runner image GitHub retires on 2026-11-02. Its brownout cancelled the `aarch64-apple-darwin` job, so v0.9.4 and v0.9.5 have no GitHub Release; both are on crates.io and Docker Hub. The Apple Silicon build now runs on `macos-15`. No code changes since 0.9.5.

## [0.9.5] - 2026-10-31

### Added
- **`HTTP_CALLS` in the graph API.** `relationships=HTTP_CALLS` draws the heuristic edges from an HTTP client call to the endpoint it hits, possibly in another repository (knot 1.14). The `endpoints` kind category now includes `http_client_call` next to `http_endpoint`, so `relationships=HTTP_CALLS,ROUTES_TO&kinds=endpoints,functions` follows a client call to the handler that serves it.

### Changed
- **Upgrade `knot` to 1.14.1.** knot relinks `HTTP_CALLS` in one transaction serialized by a lock on a singleton `:HttpCallsLock` node, unique by a constraint created at startup. Cluster nodes finishing an index run at the same time no longer leave the edges missing or stale, and the subgraph query accepts `HTTP_CALLS`. No re-index needed.

### Fixed
- Both limitations listed in 0.9.4 (graph support for `HTTP_CALLS` and the cluster relink race) are resolved.

### Tests
- E2E G24: the Feign client fixture `tests/fixtures/http_endpoints/ItemsClient.java` reaches `GET /items/{id}` over `HTTP_CALLS` in the graph, and the handler's callers list it under `http_calls`. G17 adds `HTTP_CALLS` to the relationship round-trip; G21 accepts client calls in the `endpoints` category.

## [0.9.4] - 2026-10-31

### Changed
- **Upgrade `knot` to 1.14.0.** Updated the `knot` dependency from 1.12.2 to 1.14.0. No API code changes were required. Re-index Java, Kotlin, TypeScript and JavaScript repositories to build the HTTP client calls and drop the false edges fixed upstream.
- **HTTP callers** (knot 1.14.0, Java/Kotlin). `GET /api/repos/:id/callers`, `GET /api/callers` and the `find_callers` MCP tool gain an `http_calls` bucket: the HTTP client calls linked by heuristic `HTTP_CALLS` edges to the queried endpoint or handler, from any indexed repository. Covered clients are OpenFeign, MicroProfile REST Client, Spring `@HttpExchange`, `RestTemplate`, `WebClient` and `RestClient`. Each client call is an `http_client_call` entity, found by search and listed by `explore_file`. Indexing reads each repository's `application*` / `bootstrap*` configuration for base URLs, service names and context paths, and recomputes the links across all repositories after every run, so they do not depend on indexing order.
- **Overload addressing** (knot 1.14.0). `entity=com.x.Foo.bar(int, int)` resolves a single overload; `resolution.overload` reports the parameter list, whether it matched and, when it did not, the declared overloads. Query-side only, no re-index needed.
- **Untyped receivers** (knot 1.14.0, Java/Kotlin). A call on a receiver of unknown type binds by name alone only to a method whose type is visible from the caller's file, and `var x = new Foo()` types the receiver.
- **Compact search answers** (knot 1.13.0). In search JSON, `*_samples` hold production rows only; test rows are counted in `*_test_count` / `*_test_samples`. The MCP `search_hybrid_context` tool gains `detail` (`full` / `brief`) and `include_tests`. TypeScript/JavaScript `this.x` reads and writes become references instead of calls.
- **TypeScript fixes** (knot 1.12.3, 1.12.4). Function locals and parameters passed as arguments no longer produce cross-module calls, receiverless calls are restricted to module scope, and class members no longer inherit an earlier member's decorators.
- **E2E G6** pins the `http_calls` bucket in the callers key set.

### Known limitations
- `HTTP_CALLS` is not yet accepted by the graph API's `relationships` filter: knot's subgraph query does not list it.
- In a cluster, two nodes finishing an index run at the same time may briefly leave the `HTTP_CALLS` edges missing or stale until the next run: knot recomputes them in two separate statements.

## [0.9.3] - 2026-10-29

### Changed
- **Upgrade `knot` to 1.12.2.** Updated the `knot` dependency from 1.12.1 to 1.12.2. Upstream, Groovy calls whose only argument is a trailing closure (both receiver calls like `parts.each { ... }` and bare DSL-style calls like `withLock { ... }`) are now detected and produce a `CALLS` intent with arity one, so repository methods invoked only through this syntax no longer look unused to `find_callers`. No API changes required. **Re-index Groovy repositories** to add the missing `CALLS` edges.

## [0.9.2] - 2026-10-27

### Added
- **`KNOT_SERVER_STUCK_CHECK_INTERVAL_SECS`** (default `60`, minimum `1`): how often the server looks for repositories stuck in `cloning` / `pulling` / `indexing` with no worker holding their lock.
- **Postman collection brought up to date** with the current API: correct registration bodies, a webhook request with its token header, the repo detail, entity graph (including `ROUTES_TO`), graph expand and metrics requests, and every MCP tool.

### Fixed
- **A repository could stay in `cloning` forever** ([#10](https://github.com/raultov/knot-server/issues/10)). A second `knot-server` started on the same workspace and port loaded the registry, re-enqueued every unfinished repository, and its worker claimed one (and began wiping it) before the process failed to bind the port and exited. The running server then dropped its own job for that repository as stale, and nothing reset the status until the daily scheduler poll. Now the server binds its port before touching the registry (`failed to bind …: is another knot-server already listening on it?`); startup recovery skips repositories whose lock a live node holds, so restarting a cluster node no longer resets another node's in-flight job; a new check (`KNOT_SERVER_STUCK_CHECK_INTERVAL_SECS`, default 60s) re-enqueues a repository seen in `cloning` / `pulling` / `indexing` with no lock holder on two consecutive passes; the stale-lock recovery never removes a lock file that is still held; and a dropped job logs the status it found (`repo no longer Queued (found: cloning)`).

## [0.9.1] - 2026-10-27

### Changed
- **Upgrade `knot` to 1.12.1.** Updated the `knot` dependency from 1.12.0 to 1.12.1. Upstream, a Groovy receiver call `a.b(..)` is no longer also reported as a bare call `b(..)`, so a call on an unindexed type (`Canvas.render(..)`) no longer becomes a caller of the repository's only same-named method; the receiver keeps its whole dotted path (`StringUtils.INSTANCE.countWords(..)`). No API changes required. **Re-index Groovy repositories** to drop the false `CALLS` edges.

## [0.9.0] - 2026-10-25

### Added
- **HTTP endpoints in the graph API and viewer.** The graph API accepts `ROUTES_TO` in `relationships` and a new `endpoints` kind category (`http_endpoint`), so `relationships=ROUTES_TO&kinds=endpoints,functions` returns the endpoint → handler map without the noisy `other` category (which turns the kind filter off). The `/graph` viewer gains a **Routes** relationship toggle and an **Endpoints** kind toggle; turning on Routes turns on Endpoints and Functions.
- **`list_endpoints` MCP tool and `routes_to` callers bucket.** Served through knot's shared tool list and callers output: `/mcp` lists `list_endpoints`, and `GET /api/callers` / `GET /api/repos/{id}/callers` report the HTTP endpoints routed to a handler in `routes_to`, so a handler reached only over HTTP is not reported as unused.

### Changed
- **Upgrade `knot` to 1.12.0.** Updated the `knot` dependency from 1.11.12 to 1.12.0. Upstream adds an HTTP endpoint catalogue for Java/Kotlin (JAX-RS and Spring MVC handlers become `http_endpoint` entities linked to their handler by a `ROUTES_TO` edge) (1.12.0). Kotlin FQNs now carry their package (1.11.13); local JS/TS variables are no longer indexed as class members and `this.m()` walks the supertypes (1.11.14); calls inside one-line Groovy methods are attached to them (1.11.15); same-named Java/Kotlin types resolve through the caller's imports (1.11.16). **Re-index Java, Kotlin, TypeScript/JavaScript and Groovy repositories** to pick up the new entities and corrected edges.
- **`POST /api/repos` rejects a local path that does not exist with `400`** instead of accepting it and failing in the worker. A local source must exist when it is registered.

### Fixed
- **Re-registering a repository with an unreachable source wiped its index** ([#11](https://github.com/raultov/knot-server/issues/11)). A `Clone` job wiped the databases and the local directory before trying the clone, and a re-registration reset `last_indexed`, so the failure path treated the repository as never indexed and wiped again. Now, before any wipe, the worker checks that the source is reachable (`git ls-remote` for a remote URL, which also checks that the branch exists, or the source directory for a local path), and `last_indexed` is kept across a re-registration and cleared only once the worker has wiped the index. A re-registration whose source cannot be reached now ends in `error` and keeps the previous index and local checkout. A failure *after* the wipe (for example, the clone breaks off partway) still loses the old index; cloning into a temporary directory would avoid that and is left for later.

## [0.8.9] - 2026-10-24

### Changed
- **Upgrade `knot` to 1.11.12.** Updated the `knot` dependency from 1.11.9 to 1.11.12. Upstream, Kotlin, TypeScript and Groovy calls carry their argument count so overload disambiguation applies to them, while arity never constrains JavaScript (1.11.10); cross-repo calls no longer bind to a dependency's homonym when the receiver type is local, and the primary project identity is picked deterministically (1.11.11); calls on types outside the indexed repositories (`String.valueOf`, a third-party `ModelMapper.map`) no longer bind to unrelated same-named repository methods (1.11.12). No API changes required. Existing indexes keep the wrong edges until re-indexed.

## [0.8.8] - 2026-10-24

### Changed
- **Upgrade `knot` to 1.11.9.** Updated the `knot` dependency from 1.11.7 to 1.11.9. Upstream, Rust `self.method()`, field-path (`self.repo.save()`) and call-chain receivers now produce `CALLS` edges (1.11.8), and overload disambiguation no longer crosses classes: calls bind to the exact-arity overload of the receiver's own type (or its nearest supertype), Java invocations carry their argument count, and arity alone no longer resolves a name-only homonym (1.11.9). No API changes required. Existing indexes keep the missing/wrong edges until re-indexed.

## [0.8.7] - 2026-10-22

### Changed
- **Upgrade `knot` to 1.11.7.** Updated the `knot` dependency from 1.11.6 to 1.11.7. Upstream, `qdrant-client` no longer prints version-compatibility warnings to stdout, and the relationship summary returned by search (`GET /api/search`, `GET /api/repos/{id}/search` and the MCP `search_hybrid_context` tool) now agrees with `find_callers`: each result is enriched from its own entity instead of every same-named homonym, callers reached only through dynamic dispatch are reported separately (`dispatched_caller_count` / `dispatched_caller_samples`), and callees are labelled with their owning type or module. No API changes or re-index required.

### Fixed
- **Two cluster nodes could index the same repository concurrently.** The per-repository lock lived at `<local_path>/.knot.lock`, inside the directory the worker wipes under that lock before a fresh clone. The wipe unlinked the held lock file, so another node created a new file at the same path and acquired it too; both nodes then wrote to the same graph/vector data and working tree, and one node's failure cleanup deleted the directory under the other (seen as `Missing 'name' field` / `No such file or directory` in the cluster progress E2E). Locks now live at `<workspace>/.locks/<repo_id>.lock`, outside every repository directory (dot-prefixed so a repository whose id is `locks` cannot collide), and `DELETE /api/repos/{id}` removes the lock file along with the other artifacts. **Upgrade every node of a cluster together:** nodes on 0.8.6 or earlier still lock the old path and do not exclude nodes on 0.8.7. Leftover `.knot.lock` files inside repository directories are harmless and can be deleted.

## [0.8.6] - 2026-10-21

### Changed
- **Upgrade `knot` to 1.11.6.** Updated the `knot` dependency from 1.11.5 to 1.11.6. Upstream `OVERRIDES` edges now respect overloads (matched by arity and parameter types for Java/Kotlin/Groovy/C#), so **Overridden by** and **Dispatched calls** no longer report the wrong overload; no API changes required. Existing indexes keep the stale edges until re-indexed.

## [0.8.5] - 2026-10-20

### Changed
- **Upgrade `knot` to 1.11.5.** Updated the `knot` dependency from 1.11.4 to 1.11.5. Upstream fixes doubled FQNs on annotated Java/Kotlin types (restoring their `OVERRIDES` edges) and tightens receiver matching for untyped interface calls; re-indexing Java/Kotlin repositories is recommended to pick up the corrected graph.
- **Callers responses gain a `dispatched_calls` bucket.** `GET /api/callers`, `GET /api/repos/{id}/callers` and the MCP `find_callers` tool now include knot's new *Dispatched calls* bucket (callers bound to an override of the target or to a supertype method it overrides). The E2E G6 key-set pin and the README were updated accordingly.

## [0.8.4] - 2026-10-19

### Changed
- **Upgrade `knot` to 1.11.4.** Updated the `knot` dependency from 1.11.3 to 1.11.4 to pick up upstream patch fixes; no API or indexing changes required.

## [0.8.3] - 2026-10-06

### Changed
- **Upgrade `knot` to 1.11.3.** Updated the `knot` dependency from 1.11.2 to 1.11.3 to pick up upstream patch fixes; no API or indexing changes required.

## [0.8.2] - 2026-10-04

### Changed
- **Upgrade `knot` to 1.11.2.** Updated the `knot` dependency to 1.11.2 to pick up upstream patch fixes.
- **Update toolchain pin in Dockerfile.** Updated default Rust toolchain pin to 1.98.0 in Dockerfile.

### Documentation
- **Update batch size defaults in README.md.** Updated default `KNOT_SERVER_BATCH_SIZE` references from 64 to 128 in documentation tables.

## [0.8.1] - 2026-09-20

### Changed
- **Upgrade `knot` to 1.11.1.** Updated the `knot` dependency from 1.11.0 to 1.11.1 to pick up upstream patch fixes; no API or indexing changes required.
- **REST/MCP parity for dependency lookup (`GET /api/repos/{id}/deps`) — BREAKING:** The response shape changed from a bare JSON array `[{"repo_name": ...}]` to an object `{"dependencies": [...], "diagnostics": {...} | null, "depth": {...}}`. When `dependencies` is empty, `diagnostics` is lazily populated with a structured explanation (e.g. declared dependencies that resolve to no indexed repo, stale graph, unindexed repo, or unmatchable build identity), establishing parity with `list_repo_dependencies` MCP tool.
- **Surface depth report:** `GET /api/repos/{id}/deps` now surfaces a `depth` report object containing `requested`, `effective`, `clamped`, and `ceiling` (derived from knot core constants `DEFAULT_MAX_DEPTH` and `MAX_DEPTH_CEILING`).

### Fixed
- **Silent clamping on `/deps`:** A requested `max_depth` exceeding `MAX_DEPTH_CEILING` (10) or floored below 1 is now reported in `depth.clamped` and `depth.effective`.
- **Parameter name mismatch in agent skills:** Corrected parameter name from `depth` to `max_depth` across all `knot-server-deps` skill documentation copies (`.opencode/skills/knot-server-deps/SKILL.md`, `skills/deps.md`, `.knot-server-agent-skills/deps.md`).

## [0.8.0]

### Changed
- **Upgrade `knot` to 1.11.0 (two-model embedding selection).** The default
  embedding model is `AllMiniLML6V2` (384, on `knot_entities`) —
  **upgrading from `v0.7.0` with a MiniLM index needs zero re-index and zero
  configuration change**. The supported set is closed to exactly two models:
  `AllMiniLML6V2` (384, default) and `BGEBaseENV15` (768, opt-in via
  `KNOT_EMBED_MODEL`). The previously accepted model names
  (`BGESmallENV15`, `MultilingualE5Small`, `JinaEmbeddingsV2BaseCode`,
  `NomicEmbedTextV15`) are removed upstream; selecting one now aborts with
  the two accepted names.
- **Derived dimension.** The vector dimension is derived from
  `KNOT_EMBED_MODEL` (MiniLM → 384, BGE-base → 768).
  **`KNOT_SERVER_EMBED_DIM` / `--embed-dim` are deprecated**: an agreeing
  value still parses and warns (removed in the next major); a contradicting
  one aborts, because it means the operator believes a different model is
  active.
- **Derived collection.** When `KNOT_SERVER_QDRANT_COLLECTION` is not
  explicitly set, the model's suffix is applied to the base default:
  MiniLM keeps `knot_entities` byte-for-byte; a BGE-base operator lands on
  `knot_entities_bge768` automatically instead of colliding with a
  fixed-size collection. An explicit value always wins.

### Added
- **Marker-aware startup guard.** Before any collection is touched,
  `knot-server` runs knot's guard ladder: it probes the Qdrant collection's
  real vector dimension and reads the per-repository embedding markers from
  the Neo4j `:Repository` nodes. Outcome: proceed silently (fresh
  deployment / everything agrees), **abort with an actionable message**
  naming the collection, both dimensions and the model (dimension
  mismatch / every marked repo on another model), or **warn naming every
  repository** indexed with the other model — those repos exist in the
  graph but are invisible to semantic search from this collection. A
  server running `v0.7.0` was blind to partial model mixing; it now
  surfaces at startup instead of as silently missing semantic hits.
- **`GET /api/health` transparency fields**: `embed_model`, `embed_dim` and
  `qdrant_collection` report which model answers, at which dimension and
  in which collection — the cheapest way for an operator to see the active
  model through the API.
- **`knot_build_info` metric carries the `embed_model` label**, so the
  active model is visible in scrapes as well.
- **`tests/run_embed_guard_e2e.sh`**: regression E2E pinning the
  zero-re-index MiniLM upgrade path (defaults start ready; `/api/health`
  reports the derived model/dimension/collection), the abort against a
  mismatched collection (exit non-zero; the message names the collection,
  both dimensions and the model), and — scenario 3 — that a BGE-base server
  with **no** explicit collection derives and probes `knot_entities_bge768`.

### Fixed
- **No silent vector mixing across models.** Repositories whose on-disk
  state was written by another embedding model now fail the indexing job
  with an actionable error (remote repos) or delete the stale state and
  re-index fully (local repos), instead of mixing vectors from two models.
- **Collection derivation now actually applies.** `ServerConfig::resolved_collection`
  decides between an explicitly supplied `KNOT_SERVER_QDRANT_COLLECTION` /
  `--qdrant-collection` and the model-derived name, using clap's `ValueSource`
  (command line *or* environment). Previously the raw field was passed as if it
  were always explicit, so a BGE-base operator without an explicit collection
  silently got `knot_entities` instead of `knot_entities_bge768`.
- **Indexing jobs use the startup-validated model.** `build_knot_config` now
  reads `AppState.embed_model` instead of re-reading `KNOT_EMBED_MODEL`, so a
  job cannot run under a model the startup guard did not validate.

## [0.7.0] - 2026-09-18

### Added
- **Embedding model guard.** `knot-server` now resolves `KNOT_EMBED_MODEL`
  exactly as `knot` does and validates it against `KNOT_SERVER_EMBED_DIM` at
  startup, aborting with both dimensions named before any database is touched
  when the selected model's native dimension differs (e.g. a 768-dim model with
  the default 384 dimension). Mirrors `knot`'s own `validate_embed_pair` guard.

### Changed
- **Upgrade `knot` to 1.10.0.** Updated the `knot` dependency to 1.10.0 to support `Config.embed_model`.

### Fixed
- **Compatibility with `knot` 1.10 `Config.embed_model`.** Populate the new
  `embed_model` field when building `knot::config::Config`, sourced from the
  same `KNOT_EMBED_MODEL` variable that the indexer and search embedders read,
  so the indexing model and query model cannot drift apart.
- **Version-agnostic index-state test.** The state-loading test now persists
  through `IndexState::save()` instead of hard-coding a schema version, so it
  survives `IndexState` bumps (v5 → v6).

## [0.6.4] - 2026-09-16

### Changed
- **Upgrade `knot` to 1.9.8.** Updated the `knot` dependency to 1.9.8, which fixes
  residual entry-point recall failures in `search_hybrid_context` (definition
  channel, root-seed union, depth-2 caller bridge, neutral-kind boost). Query-time
  only — no re-indexing required. Search results routed through knot-server's REST
  and MCP search surfaces inherit the improved ranking.

## [0.6.3] - 2026-09-15

### Changed
- **Upgrade `knot` to 1.9.7.** Updated `knot` dependency to 1.9.7 to pick up expanded callers resolution metadata and new relationship keys.

### Tests
- Updated `tests/run_cross_repo_search_e2e.sh` G6 caller empty-body key set expectations for `knot` 1.9.7.

## [0.6.2] - 2026-09-14

### Changed
- **Upgrade `knot` to 1.9.6.** Updated `knot` dependency to 1.9.6 to pass context options down to `run_find_callers` in caller search handlers.

### Fixed
- Forward optional context parameters to `run_find_callers` in `callers_handler` and `callers_all_handler`.

## [0.6.1] - 2026-09-13

### Added
- **`path` filter on the search routes (REST).** `GET /api/repos/{id}/search` and
  `GET /api/search` now accept an optional `path` filter — a repo-relative directory
  prefix (`src/api`, matched on a path boundary) or a glob (`src/**/*_test.rs`) —
  forwarded to knot's `run_search_hybrid_context`. Mirrors the `path` argument knot's
  MCP `search_hybrid_context` tool now exposes, so REST and MCP match.
- **`kinds` filter on the search routes (REST).** `GET /api/repos/{id}/search` and
  `GET /api/search` now accept an optional comma-separated `kinds` filter, forwarded
  verbatim to knot's `run_search_hybrid_context` (exact wire-format kinds such as
  `rust_function` or aliases like `definition` / `class` / `function`; omit for no
  filtering). Mirrors the `kinds` argument the MCP `search_hybrid_context` tool already
  exposes, so both surfaces agree.
- **`max_targets` on the callers routes (REST).** `GET /api/repos/{id}/callers`
  and `GET /api/callers` now accept an optional `max_targets` (default 25,
  clamped to 1..=500 by `scope::clamp_max_targets`, whose bounds mirror knot's
  `DEFAULT_MAX_TARGETS` / `MAX_TARGETS_CEILING`). It is the opt-in path to the
  full impact set when a response reports truncation.

### Changed
- **`max_results` bound is now knot-derived and enforced on every search surface.**
  `scope::DEFAULT_MAX_RESULTS` / `MAX_MAX_RESULTS` are no longer hardcoded: they are
  derived from `knot::cli_tools::DEFAULT_MAX_RESULTS` / `MAX_RESULTS_CEILING` (with a
  drift-guard test), so REST can never widen — or lag behind — the bound the MCP tool
  advertises. The per-repo route (`GET /api/repos/{id}/search`) now clamps through
  `clamp_max_results` like the cross-repo route, closing the gap where
  `max_results=1000` returned unclamped results. Both routes' OpenAPI descriptions and
  `SearchParams` advertise `maximum = 100`, the enforced default of 5, the no-pagination
  rule, and the narrow-with-`kinds`/`path`/`repo` guidance. Rebuilding against knot
  1.9.5 also updates the `/mcp` passthrough: the `search_hybrid_context` schema now
  advertises `maximum = 100` and clamps over-ceiling requests with an explicit notice.
- **`list_files` MCP tool is documented as MCP-only.** knot added a `list_files`
  tool (file layout discovery); the README's MCP-vs-REST table records the decision
  not to add a REST counterpart — it is an agent-oriented aid for picking `path`
  filters, and REST clients have `GET /api/repos/{id}/explore` plus the search
  routes' `path` filter instead.
- **Callers truncation is now explicit and quantified on both surfaces.**
  Bumped `knot` to the build carrying the `find_callers` truncation fix
  (`resolution.total_targets` is the true pre-truncation count and
  `resolution.truncated` flags a sample; `max_targets` raises the target cap).
  The REST handlers pass knot's JSON through unchanged and record the
  true/returned/truncated triple on the tracing span, so a partial impact set is
  visible in traces as well as in the body. The MCP `find_callers` tool is a
  faithful passthrough of knot, so it carries the same semantics verbatim and
  forwards the new `max_targets` argument without server-side rewriting.
- **Empty-registry callers body** (`GET /api/callers` with no registered
  repositories) now includes `resolution.total_targets: 0`, keeping the
  resolution key set identical to knot's natural empty response.

### Fixed
- **Impact-analysis under-counting.** Before this change a callers response
  bounded by knot's 25-target resolution cap did not surface the true total, so
  a sample could be mistaken for the complete set. `resolution.total_targets`
  now always reports the real count, `resolution.truncated` is explicit, and
  `max_targets` (REST and MCP) retrieves more targets.

### Tests
- Unit tests for `clamp_max_targets` bounds, `CallersParams` /
  `GlobalCallersParams` parsing, the callers truncation metadata helper (true
  total vs returned entries), the empty-registry response shape, and an MCP test
  pinning that knot's new `max_targets` schema is forwarded.
- `tests/run_mcp_e2e.sh` M7 forces a truncated resolution and asserts `/mcp`
  and REST agree on the true total, the shown count, and the truncation flag;
  M6 now also compares the total. `tests/run_cross_repo_search_e2e.sh` adds
  C10–C12 (truncation vs full-list, per-repo `max_targets`, and REST/MCP total
  parity) and updates the G6 empty-body drift guard for `total_targets`.
- New drift-guard tests for the search bound: `MAX_MAX_RESULTS` /
  `DEFAULT_MAX_RESULTS` must equal knot's `MAX_RESULTS_CEILING` /
  `DEFAULT_MAX_RESULTS`, REST and knot's `resolve_max_results` must agree for
  every requested value (floor, default, in-range, ceiling), the clamp
  acceptance matrix (`0 -> 1`, `5 -> 5`, `1000 -> 100`, `None -> 5`), and knot's
  clamp notice must state the ceiling and the no-pagination rule.
- `tests/run_cross_repo_search_e2e.sh` adds S9b (per-repo `max_results=1000`
  clamped to 100, parity with `/api/search`) and S9c (per-repo `path` filter).

### Documentation
- README callers sections, `skills/callers.md` (bundled copy regenerated),
  Swagger/OpenAPI (`CallersParams` / `GlobalCallersParams`) and the Postman
  collection document `max_targets` and the `resolution` truncation contract.
- README search sections (per-repo and cross-repo) document the enforced
  1..=100 bound, the no-pagination rule, the `path` filter, and the
  narrow-scope guidance; the MCP section now lists six tools (knot's new
  `list_files`) and records the MCP-only decision for it;
  `skills/search.md` (bundled copy regenerated) and the OpenAPI
  `SearchParams` / `GlobalSearchParams` schemas match.

> **Release blocker:** `knot = { path = "../knot" }` is not publishable. Before
> shipping this version, publish knot carrying the `max_results` contract fix
> and switch to a versioned dependency (`Cargo.lock` currently pins knot
> without `source`/`checksum`).

---

## [0.6.0] - 2026-09-12

### Added
- **MCP endpoint at `/mcp` (stateless, cluster-ready).** knot-server now also
  serves the exact `knot-mcp` tool surface (`search_hybrid_context`,
  `find_callers`, `explore_file`, `list_repo_dependencies`,
  `list_repositories`) as a stateless JSON-RPC-over-HTTP MCP endpoint, backed
  by the connections the server already holds. Key properties:
  - **Stateless by design:** the server never emits `Mcp-Session-Id` and keeps
    no handshake state, so a load balancer needs no session affinity — any
    node answers any request, and rolling deployments need no draining.
  - **Hand-rolled on axum** rather than mounting `rust-mcp-axum`: the SDK's
    HTTP layer stores live `Arc<ServerRuntime>` objects in a node-local
    session store, which would force sticky sessions (404 `session_not_found`
    when a request lands on another node).
  - **Same engine, two transports:** tool execution reuses knot 1.9.4's
    runtime-free `KnotMcpHandler::tools()` / `dispatch()` API, so `/mcp` and
    `knot-mcp` behave identically by construction. Tool failures surface as
    `CallToolResult { isError: true }` inside a `200` — never as JSON-RPC
    errors — mirroring the stdio runtime.
  - **Protocol contract:** `initialize` echoes supported protocol versions
    (`2024-11-05` … `2025-11-25`) and falls back to the latest otherwise;
    notifications and client replies are acknowledged with `202` + empty body;
    batches are rejected (`400`, `-32600`); malformed JSON is `400`/`-32700`;
    unknown methods are `200`/`-32601`; `GET /mcp` is `405` (`Allow: POST,
    DELETE`); `DELETE /mcp` is a no-op `200`.
  - **Scope semantics:** `repo_name: "all"` over `/mcp` is a pure passthrough
    to knot (everything in Neo4j), whereas `repo=all` on the REST surface
    expands to registered repositories. Documented in the README.
  - **Configuration:** `KNOT_SERVER_MCP_ENABLED` / `--mcp-enabled`
    (default `true`).
  - **Tests:** 25 protocol-level unit tests driven through `tower::oneshot`
    (no database required), a metrics drift-guard entry, and a new E2E suite
    (`tests/run_mcp_e2e.sh`, registered in `tests/run_all_e2e.sh`) that
    exercises a two-node cluster: cross-node conversations, a restarted node
    with zero in-memory state, real indexed results, protocol errors, and
    MCP/REST parity on `find_callers`. The statelessness invariant (no
    `Mcp-Session-Id` on any response) is asserted on every captured response
    of both nodes — including the restarted node and the error paths — not
    just on the handshake; the protocol-error block runs against both nodes,
    and node A's MCP output is compared byte-for-byte against node B's.
  - **Discoverability:** a `MCP (/mcp)` folder in
    `knot-server.postman_collection.json` with the six representative calls
    (`initialize`, `notifications/initialized`, `ping`, `tools/list`, and two
    `tools/call` examples); per-client configuration snippets in the README
    (opencode, Claude Code, Codex CLI, Cursor, VS Code/Copilot, Gemini CLI), a
    "what `/mcp` exposes vs. the REST API" routing table, a no-client smoke
    test and a troubleshooting table; `MCP`-specific notes in the agent skills
    (bundled copy regenerated); and the three `/mcp` operations annotated with
    `utoipa::path` so they appear in Swagger UI with "Try it out".
  - **Diagnostics:** the `initialize` response's `instructions` now list the
    REST-only capabilities (register/sync/delete, health, progress, raw
    subgraphs) so MCP clients learn the boundary during the handshake.

### Fixed
- **E2E: hardened `tests/run_mcp_e2e.sh` for multi-node coverage.** Captured
  response headers on every MCP call (`mcp_post` helper + `assert_no_session_header`),
  duplicated the protocol-error checks to both nodes, added on-the-wire checks
  for `Allow: POST, DELETE`, `DELETE /mcp` and `Accept` without JSON, and made
  M6 genuinely cross-node (MCP on node A vs REST on node B), comparing the two
  nodes' `find_callers` output byte-for-byte (knot >= 1.9.4 renders the
  `### Target:` sections in a stable `BTreeMap` order; 1.9.3's process-random
  `HashMap` ordering is what the byte comparison caught).

### Changed
- **Upgrade `knot` to 1.9.4:** picks up the runtime-free MCP dispatch API
  (`KnotMcpHandler::tools()` / `dispatch()`, `build_server_details()`) that
  the `/mcp` endpoint embeds, plus the deterministic `find_callers` formatter
  ordering (`HashMap` → `BTreeMap`) that makes cross-node MCP output
  byte-reproducible.

---

## [0.5.4] - 2026-09-08

### Fixed
- **Clippy: fixed `clippy::result_large_err` in graph handlers.** Modern Rust toolchains trigger `clippy::result_large_err` when returning `Result<T, Response>` because `axum::response::Response` is ≥128 bytes. Wrapped response errors in `HandlerError(pub Box<Response>)`, reducing the `Err` variant size to 8 bytes while implementing `IntoResponse` and `From<Response>`.

---

## [0.5.3] - 2026-09-08

### Changed
- **Upgrade `knot` to 1.9.1:** patch bump of the core indexing engine. Additive only: no signature changes, no re-index required.

### Refactored
- **Webhook: deduplicated `validate_github_signature` and `validate_bitbucket_signature`.** Both functions previously shared an identical 18-line HMAC-SHA256 verification body differing only in identifier, tripping the new `cargo-dupes` gate. The shared prefix-strip + hex-decode + constant-time-compare logic is now in a single private `validate_prefixed_hmac_sha256` helper; both public wrappers delegate to it. No behaviour change; the existing unit suite covers both wrappers unchanged.

### Added
- **Code duplication quality gate.** `dupes.toml` configures `cargo-dupes` 0.2.1 with `max_exact_duplicates = 0` / `max_near_duplicates = 0`, so any duplication fails CI.
- **Local development workflow.** `Makefile` exposes `make check` (fmt + clippy + test + dupes), `make check-all` (adds the E2E suite), plus individual targets (`fmt`, `fmt-check`, `clippy`, `test`, `dupes`, `dupes-cleanup`, `build`, `install`, `e2e`).
- **Quality gates in CI.** The E2E and Release workflows now run a `test-unit` job (fmt-check, clippy `-D warnings`, full test suite, `cargo dupes check`, `cargo dupes cleanup --dry-run`); the downstream E2E job and `dist plan` step declare `needs: test-unit`, so quality gates block integration and release on every push and PR.

### Docs
- **README: documented Development & Quality Gates** with `make check` and the individual `cargo fmt / clippy / test / dupes` commands.

---

## [0.5.2] - 2026-09-08

### Fixed
- **Graph viewer: `ReferenceError: hasRepo is not defined` on repo selection.** The repo `<select>`
  change handler referenced `hasRepo`, but the variable was declared with `var` inside the nested
  `updateSearchEnabledState()` function, so it was out of scope in the outer handler that needed
  it. The exception aborted the handler before `loadOverview()` could be called, so selecting any
  repository produced no network call and no entities. The check now uses `state.selectedRepo`
  directly. No rebuild of any external state required; the change ships with the next binary
  because the file is embedded via `include_str!`.

---

## [0.5.1] - 2026-09-06

### Fixed
- **E2E: hardened the snapshot cleanup assertion in the Cluster Progress Coherence suite.** The
  final check ("snapshot file removed on completion") only waited 3s while polling the filesystem
  without re-querying the API, and raced against a transient re-index cycle on slow CI runners: the
  forced sync in Scenario 2 can requeue `alpha` on the other node, whose worker legitimately
  re-creates `progress/alpha.json` after both instances first reported `indexed`. The assertion now
  polls up to 15s re-fetching both batch endpoints, passes as soon as the snapshot is gone, and
  includes the last observed statuses in the failure message. Test-only change; no runtime behavior
  was modified.

---

## [0.5.0] - 2026-09-06

### Changed
- **Upgrade `knot` to 1.9.0:** bumped core dependency from 1.8.1 to 1.9.0 to incorporate the latest indexing engine updates and performance fixes.
- **Code legibility & maintenance refactoring:** reduced function complexity and line counts across core modules.
  - Split the monolithic worker into structured sub-modules (`src/worker/mod.rs`, `src/worker/plan.rs`, and `src/worker/state.rs`).
  - Refactored `fetch_subgraph` parameter handling using `SubgraphRequest` and `CommonGraphParams` trait, eliminating `#[expect(clippy::too_many_arguments)]`.

### Internal & Maintenance
- **Test helper consolidation:** centralized `make_test_repo` and `create_test_state_with_rx` in `src/handlers/tests_common.rs`.
- **Filesystem utilities:** introduced `src/fs_utils.rs` module for safe filesystem operations.

---

## [0.4.1] - 2026-09-03

### Fixed
- **`repo=all` reached unregistered repositories.** `resolve_scope` short-circuited
  `RepoScope::All` past the registry membership check, so `GET /api/search` and
  `GET /api/callers` with `repo=all` — or with `repo` omitted, the default — ran as an
  *unfiltered* database query and returned rows for repositories that had been deleted from
  the registry. The asymmetry was visible: `repo=<deleted>` was rejected with 400 while
  `repo=all` happily returned its rows. `All` now expands to the registry id list, so both
  spellings mean "all **registered** repositories". Named scopes, the 400 shape and the
  per-repo routes are unchanged. Note that `RepoScope::Many(vec![])` cannot express
  "nothing" — knot's DB layer reads an empty filter list as *unfiltered* — so an empty
  registry is handled by a distinct code path that returns an empty result without querying.
- **Graph viewer: details panel hidden behind the toolbar.** `#node-details` pinned
  `top: 50px` while the toolbar grows to ~92px when its controls wrap, hiding the entity
  name. Top and height are now derived from the live toolbar height.
- **Graph viewer: search results dropdown overflowed the viewport.** `#search-results` is
  now right-anchored.

### Added
- **Graph viewer: cross-repository search.** An "All repos" checkbox next to the search box
  switches it from `GET /api/repos/{id}/search` to the cross-repo `GET /api/search`. Checking
  "All repos" enables global searching even when no repository is selected. Results are grouped
  and badged by repository, and selecting a result from another repository automatically switches
  the active repository before focusing the entity. The 3D graph itself remains single-repo.

---

## [0.4.0] - 2026-09-02

### Added
- **Cross-repository search (`GET /api/search`):** new top-level endpoint exposing knot's
  repository scope selection. `repo` accepts a single id, a comma-separated list,
  or the sentinel `all` / `*`; omitting it searches every indexed repository. Each result
  entity carries `repo_name`, so multi-repo results are self-labeling. `max_results` is a
  global cap across the scope and is clamped to 1..=100. Unknown repository ids are
  rejected with 400 (the per-repo routes keep their existing silent-empty behavior).
- **Cross-repository caller analysis (`GET /api/callers`):** same scope syntax over
  `entity`, for impact analysis spanning several repositories. Every row identifies the
  repository of the caller (`repo_name`) and of the referenced entity (`target_repo_name`),
  so a genuine cross-repo reference is the row where the two differ; `resolution.targets[]`
  is labeled too. There is no `max_results`: the response is bounded by knot's 25-target
  resolution cap, surfaced as `resolution.truncated`.

### Changed
- **knot 1.8.1:** bumped from 1.8.0 (which itself replaced 1.7.2 in this cycle). Required by
  the new `/api/callers` endpoint — before it, multi-repo caller rows carried no repository
  and were unattributable, since file paths are repo-relative and collide across
  repositories. Additive only: no re-index, no signature change. It also makes the existing
  `GET /api/repos/{id}/callers` rows self-labeling (`repo_name` / `target_repo_name` on
  every reference row and `repo_name` on `resolution.targets[]`).
- **knot 1.8.0 (mid-cycle bump):** the search/callers/explore handlers now build a
  `knot::models::RepoScope::One` from the registry id instead of passing `Option<&str>`,
  preserving the single-repo-per-request contract; `run_deps` and `run_get_subgraph`
  signatures are unchanged. No re-index or user action required — knot 1.8.0 keeps the
  on-disk index-state format and Neo4j/Qdrant schemas untouched. As an additive,
  non-breaking response shape enhancement, `GET /api/repos/{id}/search` entity results
  include a `repo_name` field per entity.

### Fixed
- **HTTP metrics attributed to `unmatched`:** `/api/repos/{id}/graph/repos` (live since
  0.3.4) was missing from `KNOWN_ROUTES`, so every request to it was counted under the
  `unmatched` route label. Added, together with `/api/search` and `/api/callers`, plus a
  drift-guard test that fails when a handler declares a route that the allowlist does not
  know.

---

## [0.3.6] - 2026-08-30
 
### Fixed
- **Worker status claim revert and atomic multi-instance registry updates:** (a) worker no longer leaves a claimed `cloning`/`pulling` status stuck when the repo lock is held by another node (the 202 sync could silently no-op), and (b) registry mutations now re-read repos.json under the workspace lock so multi-instance deployments can no longer lose status/last_indexed updates (last-writer-wins full-file overwrites).
- **Nested types invisible in the graph overview:** nested declarations (inner classes, C# nested records/enums) were unreachable in the graph overview because the traversal closure started from `CONTAINS`-free roots and followed outgoing relationships only. The overview now merges in a one-hop `CONTAINS` query so every visible-kind declaration is present; node counts grow (openlogi-net 335→400, csharp-code-map 687→710); `fetch_edges` and the response schema are untouched.
- **C# kinds categorised (graph overview was empty for C# repos):** the C# support recently added to the knot library emits `csharp_*` entity kinds, but none of them were present in `KIND_CATEGORY_CLASSES`, `KIND_CATEGORY_INTERFACES` or `KIND_CATEGORY_FUNCTIONS` in `src/handlers/models.rs`, so `parse_kinds("classes,interfaces")` matched nothing and `GET /api/repos/{id}/graph` returned an empty graph for every indexed C# repository. All C# declaration kinds are now categorised — types (`csharp_class`, `csharp_struct`, `csharp_record`, `csharp_enum`, `csharp_delegate`) in `classes`, `csharp_interface` in `interfaces`, and members (`csharp_method`, `csharp_constructor`, `csharp_local_function`, `csharp_operator`, `csharp_indexer`, `csharp_property`, `csharp_field`, `csharp_event`, `csharp_constant`) in `functions`. `assets/graph-viewer.html` gained matching `KIND_COLORS` entries (rebuild required, the file is embedded via `include_str!`). `csharp_namespace` intentionally stays uncategorized (only reachable via the `other` category): knot does not emit `namespace CONTAINS type` edges and namespace nodes carry almost no CALLS/EXTENDS/IMPLEMENTS edges, so they would otherwise flood the default overview with isolated containers. Four C# drift-guard unit tests added; the existing `kind_categories_are_disjoint_and_have_no_duplicates` test still passes (no kind belongs to two categories).

---

## [0.3.4] - 2026-08-28

### Added
- **Repository Dependency Graph endpoint**: Added `GET /api/repos/{id}/graph/repos` to query repository-level dependency graphs (`DEPENDS_ON` relations).
- **Graph Viewer Cross-Repo mode**: Added "Repo Deps" toggle and direction selector to the 3D graph viewer to visually explore codebase dependencies/dependents across the indexed ecosystem.
- **Details Panel Open Repository button**: Added an option to transition/explore another repository directly from the details panel when selecting dependency nodes.
- **Postman collection**: Added the new endpoint request to `knot-server.postman_collection.json`.
- **Spec**: Added the TDD/BDD implementation plan at `docs/specs/cross_repo_dependencies_graph_plan.md`.

### Fixed
- **Viewer `.hidden` CSS Rule**: Added `.hidden { display: none !important; }` to `assets/graph-viewer.html` stylesheet to fix existing buttons (`#clear-btn`, `#back-btn`, `#explore-btn`) not visually hiding on state changes.

---

## [0.3.3] - 2026-08-28

### Fixed
- **Fixed the `/index` skill:** the registration payload sent `"auth_type": {"type": "none"}`, an object form that the API never accepted (`AuthType` only deserializes the plain strings `"ssh"` and `"https"`), so every registration attempt failed with `422 Unprocessable Entity`. The skill now omits `auth_type` (optional, defaults to `"ssh"`) and documents the accepted values. Also corrected the same broken payload in the `repos` skill.

---

## [0.3.2] - 2026-08-15

### Changed
- **Bump `knot` to v1.6.2:** Upgraded the core library dependency to include the latest fixes and additions (including `total_entities` field for indexing progress).

---

## [0.3.1] - 2026-08-13

### Changed
- **Bump `knot` to v1.6.1:** Upgraded the core library dependency to include the latest fixes from knot.

---

## [0.3.0] - 2026-08-08

### Changed
- **Bump `knot` to v1.6.0:** Upgraded to the new knot 1.6.0 API.
- **Lint hardening:** Updated `clippy.toml` measured curves based on `knot-server` data, specifically raising `cognitive-complexity-threshold` to 40. Removed four stale `allow` suppressions across `src/git.rs`, `src/progress_store.rs`, and `src/telemetry.rs`.

### Added
- **Varnish support:** Added support for six new Varnish relationship types (`USES_BACKEND`, `USES_PROBE`, `USES_ACL`, `INCLUDES`, `IMPORTS_VMOD`, `DECLARED_UNUSED`) and properly categorized 18 Varnish entity kinds so they are visible by default in the graph view.

---

## [0.2.19] - 2026-07-31

### Changed
- **Bump `knot` to v1.5.6:** latest patch release of the indexing engine. Brings Groovy property accessor synthesis, bare property declarations, parser/Javadoc hardening, and reopens the `OVERRIDES` link between Groovy properties and interface getters (e.g. `nextflow.Session.getBaseDir` → `nextflow.ISession.getBaseDir`). **Existing Groovy repos must be re-indexed** (`POST /api/repos/{id}/sync`) for the new entities and override edges to materialize. Verified against the full unit suite (192 tests) and all E2E suites.

### Added
- **Graph viewer: synthetic accessor badge.** Nodes whose `signature` contains the `<synthetic Groovy property accessor>` marker (emitted by knot 1.5.6 for compiler-generated `getX`/`setX`/`isX`) now display a purple `synthetic` badge next to the entity kind in the detail panel. The raw marker string is stripped from the displayed signature so it does not masquerade as a parameter list.

### Fixed
- **`kotlin_enum` categorised as `classes`:** previously absent from `KIND_CATEGORY_CLASSES`, so Kotlin enums were invisible in the default graph overview (only reachable via the `other` category). They now appear alongside `kotlin_class`, `kotlin_object`, and other class-like Kotlin kinds. This affects the default graph contents for every indexed Kotlin repository.

---

## [0.2.18] - 2026-07-26

### Changed
- **Bump `knot` to v1.5.5:** latest patch release of the indexing engine. Brings the new `OVERRIDES` relationship type for JVM method-level overrides/implementations. Verified against the full unit suite (192 tests) and all E2E suites.

### Added
- `OVERRIDES` relationship support in the graph API: the `GET /api/repos/:id/graph?relationships=OVERRIDES` endpoint now accepts and traverses method-level override edges (JVM only, opt-in).
- `Overrides` relationship toggle in the `/graph` viewer, placed next to `Implements`. Works with the default `Classes`/`Interfaces` kinds, where method-level override edges are projected onto their enclosing classes.
- New test fixture `tests/fixtures/Greeter.java` with Java interface, implementation, and extended class for E2E override coverage.
- Unit tests in `src/handlers/graph_parse.rs` for OVERRIDES acceptance, rejection of wrong types, and defaults guard.
- Drift-guard unit test in `src/handlers/models.rs` asserting no duplicates and upper-case wire format in `VALID_RELATIONSHIPS`.
- E2E tests G14–G18 in `tests/run_e2e.sh`: method-level OVERRIDES via focused mode, class-level projection in overview mode (G14b), edge direction, error advertising, full allow-list round-trip, and default overview opt-in guard.
- Design spec `docs/specs/0001-overrides-relationship.md` documenting why `OVERRIDES` is only reachable via focused mode or class projection, never via an overview query scoped to `kinds=functions`.

---

## [0.2.17] - 2026-07-19

### Changed
- **Bump `knot` to v1.5.4:** latest patch release of the indexing engine. Verified against the full unit suite (185 tests) and all six E2E suites (lifecycle, reindex/recovery, cluster coordination, progress coherence, metrics, tracing).
- **Double default `KNOT_SERVER_BATCH_SIZE` from 64 to 128:** better fits typical Neo4j ingestion throughput and reduces per-batch commit overhead on large repositories.

### Added
- Test in `src/config.rs` asserting the default `batch_size` is 128.

---

## [0.2.16] - 2026-07-12

### Fixed
- **Release builds no longer download Swagger UI at compile time:** enabled the `vendored` feature of `utoipa-swagger-ui`, embedding the Swagger UI assets in the crate. This fixes the v0.2.15 release pipeline failure on the `aarch64-apple-darwin` runner, where the build script's `curl` download of Swagger UI failed with a DNS resolution error (`Could not resolve host: github.com`).

---

## [0.2.15] - 2026-07-12

### Changed
- **Bump `knot` to v1.5.3:** brings more complete Groovy language support to the indexing engine. Verified against the full unit suite (185 tests) and all six E2E suites (lifecycle, reindex/recovery, cluster coordination, progress coherence, metrics, tracing).

---

## [0.2.14] - 2026-07-11

### Changed
- **Bump `knot` to v1.5.2:** includes composite index `entity_repo_fqn ON (repo_name, fqn)` that fixes CONTAINS auto-link timeouts on large repositories (~50K entities). The index is created with `IF NOT EXISTS` so it migrates automatically into existing deployments without manual intervention.

### Added
- **E2E regression test B0:** verifies `entity_repo_fqn` index is created at server startup.
- **E2E regression test Qa:** verifies the index survives server restart (guards the `IF NOT EXISTS` migration path).
- **README roadmap:** updated language support status.

---

## [0.2.13] - 2026-07-09

### Fixed
- **CI/CD:** Fixed an issue where the `dist` binary was not found in the `$PATH` on `macos-14` (Apple Silicon) runners during the GitHub Actions release workflow.

---

## [0.2.12] - 2026-07-09

### Added
- **Distributed Tracing (OpenTelemetry):** Implemented W3C-compliant distributed tracing via `tracing-opentelemetry`. 
- Spans are exported asynchronously via OTLP gRPC. Disabled by default (`KNOT_SERVER_TRACING_ENABLED=false`).
- Instrumented all HTTP endpoints (with `http.route` and status codes), background indexing jobs (`Clone`, `Pull`, `Sync`), and the scheduler loop.
- Support for distributed context propagation: inbound W3C `traceparent` headers are correctly picked up and used as the root span's parent.
- E2E tests for tracing (`run_tracing_e2e.sh`) verifying OTLP export, Jaeger ingestion, and `traceparent` propagation.

---

## [0.2.11] - 2026-07-08

### Added
- **Prometheus Metrics:** Added `/metrics` endpoint (on the same port) to expose HTTP, indexing pipeline, registry queue, and process metrics.
- End-to-end metrics tests (`run_metrics_e2e.sh`).
- Documentation and scrape config for Grafana/Prometheus integration in `README.md`.

### Fixed
- Stabilized `Cluster Coordination: Stale Lock Recovery` E2E tests by adding wait loop for recovery job completion.

---

## [0.2.10] - 2026-07-07

### Fixed
- **Re-registering a repository no longer races with the indexing worker
  (issue #7, Bug A).** `POST /api/repos` used to spawn a background task that
  wiped the databases and `remove_dir_all`'d the local directory while the
  worker could already be pulling the *same* directory, causing
  `git fetch failed ... 255` (`Unable to read current working directory`) and
  leaving a previously-healthy repo in `error` with emptied databases. The
  destructive cleanup now happens exclusively inside the worker's `Clone` job,
  under the per-repo file lock, so it is serialized with all git/index work.

### Added — Indexing failure recovery (issue #7)
- The indexing jobs now have explicit semantics: `Clone` = *wipe databases +
  wipe local directory + fresh clone* ("start from scratch"); `Pull` =
  incremental, **falling back to a fresh clone when the local directory is
  missing** (so `POST /api/repos/{id}/sync` on an errored repo without a
  directory recovers instead of failing with "cannot pull").
- **On indexing failure**, the repo is always set to `error`, its progress
  snapshot and in-memory tracker are dropped, and the registry entry is kept
  (still visible via `GET /api/repos`; re-registering re-clones it clean).
  Additionally, **only** when the repo never indexed successfully
  (`last_indexed == None`) its Neo4j/Qdrant data and local directory are wiped
  ("remove from databases and erase metadata in disk"). A repo that was already
  indexed and fails a transient pull keeps its index and directory.

### Notes
- A registration with a malformed URL (e.g. `...repo.gitr`) derives a *different*
  id than the corrected URL, so the broken entry persists; remove it with
  `DELETE /api/repos/{id}`.
- Known limitation (multi-node): the file lock is per-fd, so on a shared
  workspace another node could recreate the lock file after the wipe's unlink.
  Pre-existing and not made worse here; documented in `worker.rs`/`cleanup.rs`.

---

## [0.2.9] - 2026-07-04

### Changed
- Upgrade `knot` dependency from 1.5.0 to 1.5.1.

### ⚠️ Breaking (indexer state & stored paths)
- **On-disk index state bumped v3 → v4.** knot 1.5.1 rejects the older v3
  `.knot/index_state.json` with *"Detected index_state v3; current version is
  v4. The on-disk index is incompatible."* The first sync after upgrading a
  repository automatically discards the incompatible state and performs a full
  re-index — no manual `knot-indexer --clean` is required for repos managed by
  knot-server (the worker's recovery path clears the stale file and rebuilds).
  Expect the first post-upgrade sync of each repository to take as long as an
  initial index.
- **Stored `file_path` is now repo-relative** instead of absolute (see the knot
  `relative_file_paths` spec). This too is materialized by the automatic
  re-index above; the Neo4j/Qdrant entries for a repo are rebuilt on its first
  post-upgrade sync.

### Fixed
- `GET /api/repos/{id}/explore?path=...` returned an empty `entities` array
  after the upgrade because the handler still prepended the repo's
  `local_path` to build an absolute path, which no longer matches knot 1.5.1's
  repo-relative `file_path` storage. The handler now passes the caller-supplied
  relative path straight through to `run_explore_file`, which normalizes it.
- Unit-test fixtures that seed a valid `index_state.json` now write `version: 4`
  so they load successfully under knot 1.5.1.

### Removed
- E2E: dropped the inherently racy *"Node B never saw live progress from A"*
  assertion from the cluster progress-coherence suite. Its `beta` observation
  could never win the timing race against `alpha`'s multi-second head start
  before the poll loop exited on `alpha` reaching `indexed`. Cross-node progress
  visibility remains covered by the reciprocal *"Node A reported live progress
  for a repo indexed by B"* assertion plus the terminal-coherence and
  snapshot-cleanup checks.

## [0.2.8] - 2026-07-04

### Added
- `GET /api/progress` batch endpoint: returns live indexing progress for every registered repository in a single call. Each entry resolves via the in-process `ProgressTracker`, then falls back to the on-disk snapshot at `<workspace>/progress/<id>.json`, so a request served by node B reports the real progress of a job running on node A.
- New `src/progress_store` module: atomic (temp + rename) write/read/remove of per-repo progress snapshots in the shared workspace. Worker persists the in-memory `ProgressTracker` snapshot at most every 1 s; the snapshot is removed on terminal success or failure.
- Graph viewer: the repository dropdown now refreshes its option labels every time the user opens it (mouse and keyboard), showing live percentages for repos that are actively indexing. Requests to `/api/progress` are throttled to 1.5 s so rapid re-opens do not spam the API; failures degrade silently.

### Fixed
- Registry: cross-instance coherence bugs (BUG-1, BUG-2 from the design plan).
  `Registry` is now read-through with an mtime fast-path, and all mutations
  (`add_or_replace`, `remove`, `update_status`, `update_last_indexed`) perform
  read-modify-write under the `repos.json.lock` so a node's stale in-memory
  copy can no longer clobber a peer's recent status change. `get`/`list` take
  `&mut self` (callers already hold the `Mutex<Registry>` in `AppState`,
  so only borrow sites changed). `repos.json` is now written atomically
  (temp + `fsync` + rename) so readers never observe a partially written
  file.
- Cross-instance progress visibility (BUG-3): a node with no in-process
  `ProgressTracker` for a repo now serves the peer's live progress from the
  shared snapshot file, so `GET /api/repos/{id}/progress` and
  `GET /api/progress` stay coherent across nodes.

## [0.2.7] - 2026-07-03

### Added
- `GET /api/repos/{id}/progress` endpoint exposing live indexing progress (stage, files parsed/total, percent, entities/batches ingested, error) powered by knot 1.5.0's `ProgressTracker`.

### Changed
- Upgrade `knot` dependency from 1.4.13 to 1.5.0.

## [0.2.6] - 2026-06-28

### Changed
- Upgrade `knot` dependency from 1.4.12 to 1.4.13

## [0.2.5] - 2026-06-28

### Fixed
- Graph viewer: relationship toggles (e.g. `CONTAINS`, `REFERENCES`) now
  correctly restore the kind filters to their state before that relationship
  was turned on, instead of leaving stray kinds active. Previously, toggling
  `CONTAINS` on auto-enabled `functions`/`other`, and toggling it back off
  either kept them pinned (because other active rels declared the same
  kinds in `REL_KINDS_MAP`) or removed them unconditionally — breaking
  the user's expected restore-to-default behavior and any subsequent chain
  of relationship activations.
- Chain activations: turning on a second relationship that overlaps the
  kinds of a previously activated one now joins the claim, so deactivating
  the first keeps the kinds alive as long as the second is still on.
- Manual kind toggles are now "sticky": if the user activates a kind by
  hand, no later relationship deactivation will remove it.

## [0.2.4] - 2026-06-21

### Changed
- Upgrade `knot` dependency from 1.4.10 to 1.4.12

### Docs
- Showcase the graph viewer and Swagger UI in the README intro
  with side-by-side animated WebP previews (`docs/demo-graph.webp`
  and `docs/demo-swagger.webp`)

### Chore
- Ignore `opencode.json` in `.gitignore`

## [0.2.3] - 2026-06-20

### Fixed
- Local repos no longer trigger a full re-embed on every scheduler Pull. The
  previous behaviour was caused by `copy_tree` copying the source repo's
  `.knot/` directory over the mirror's incremental state. `.knot/` and
  `.knot.lock` are now excluded from the local sync, symmetrically with `.git`.

### Added
- `docker-compose.yml` now exposes `KNOT_SERVER_POLL_INTERVAL_SECS`,
  `KNOT_SERVER_MAX_INDEX_AGE_SECS` and `KNOT_SERVER_STALE_LOCK_TIMEOUT_SECS`
  so scheduler timing can be tuned without rebuilding the image.
- More verbose worker logs for index state loading: the worker now reports
  whether the state was loaded successfully (with entry count and file size),
  was absent, was cleared as legacy, or fell back after a parse error.

## [0.2.2] - 2026-06-14

### Fixed
- Docker: include `build.rs` in the build context. The script emits the
  `KNOT_VERSION` env var that `/docs` substitutes into the Swagger UI,
  and the Dockerfile only copied `Cargo.toml`, `Cargo.lock`, `assets/`
  and `src/`. The release build failed with "environment variable
  `KNOT_VERSION` not defined at compile time". Add an explicit
  `COPY build.rs build.rs` step right after the manifest copy so Cargo
  auto-discovers the script.

## [0.2.1] - 2026-06-14

### Added
- Local working-tree sync: registering a local filesystem path mirrors the
  working tree into the workspace and indexes it like a normal clone.
  Universal build/IDE/dependency outputs are skipped (e.g. `target/`,
  `node_modules/`, `.gradle/`, `build/`, `dist/`, `__pycache__/`, `.idea/`,
  `.vscode/`). Self-overwrite (source equal to mirror destination) is
  refused with a clear error.
- `POST /api/repos` is now idempotent. Re-registering an existing
  repository atomically replaces the registry entry, cleans its graph and
  vector entries and removes the old local path in the background, then
  enqueues a fresh clone job. The response distinguishes "registered"
  from "re-registered".
- `Registry::add_or_replace` for atomic in-place updates, with unit
  tests covering both insert and overwrite paths.
- Knot library version badge rendered on `/docs` next to the SwaggerUI
  version stamp, mirroring the graph viewer.
- `build.rs` that resolves the linked `knot` version by reading
  `Cargo.lock` (falling back to `Cargo.toml`) and exports it as
  `KNOT_VERSION`.
- `/index` OpenCode slash command (`commands/index.toml`) that registers
  the current repository (or re-syncs an existing one) end-to-end:
  health check, derive id, register or sync, poll until `indexed`,
  verify with a quick search.
- Self-extracting agent-skills installer bundle
  (`.knot-server-agent-skills.sh`) plus three companion scripts:
  - `scripts/generate_skills_script.py` rebuilds the bundle from
    `skills/*.md`
  - `scripts/install-agent-skills.sh` runs the bundle locally
  - `scripts/download-agent-skills.sh` fetches the `.md` files
    individually when the tarball is blocked by a firewall
- Nine new per-topic skills (each documents a single endpoint or
  workflow, replacing the per-IDE monolithic files): `preflight`,
  `search`, `callers`, `explore`, `deps`, `graph`, `repos`, `index`,
  `workflows`.

### Changed
- README: replaced the per-IDE `curl` one-liners with a single
  installer (`curl | bash`) and added manual-registration fallbacks for
  Cursor and GitHub Copilot when the installer is skipped.
- `src/handlers/system.rs::docs_handler` substitutes the
  `{{KNOT_VERSION}}` placeholder in the embedded `swagger-ui.html` at
  startup.
- The three monolithic skill files (`copilot-instructions.md`,
  `cursor-rules.md`, `system-prompt.md`) were restructured to delegate
  to the new topic skills; they now share a single Connection & Port
  Handling section instead of duplicating the full REST reference.

### Fixed
- E2E: local live-repo sources are now placed under `/tmp` outside the
  workspace. The registry derives `local_path = workspace/<id>` from the
  URL basename, so a source inside the workspace used to collide with
  its own mirror and `fs::copy(file, file)` truncated every file to
  zero bytes.
- E2E: `/explore` check reads from the new `.entities[]` response
  wrapper instead of the previous flat array.
- E2E: `RECOVERY_LOG_R` is preserved through the local-sync phase so
  the S5 stale-state-removal assertion can grep it.

## [0.2.0] - 2026-06-07

### Changed
- Upgrade `knot` dependency from 1.3.13 to 1.4.0 — significant code cleanup and refactoring

## [0.1.17] - 2026-06-06

### Added
- `up.sh` and `down.sh` convenience scripts for Docker Compose lifecycle management

### Changed
- Upgrade `knot` dependency from 1.3.11 to 1.3.13

### Fixed
- E2E tests: cache fastembed model to avoid Hugging Face 429 rate limits in CI

## [0.1.16] - 2026-06-01

### Changed
- Upgrade `knot` dependency from 1.3.10 to 1.3.11

### Fixed
- Graph viewer: reset overview defaults on repo switch, isolate clear button, focus depth=1

### Docs
- Update roadmap language support status, remove duplicate line

## [0.1.15] - 2026-05-31

### Added
- Graph viewer: improve color coding, auto-enable kind filters, save depth on focus
- Postman collection for API testing
- Beta disclaimer and roadmap to README

### Changed
- Upgrade `knot` dependency from 1.3.9 to 1.3.10

### Fixed
- Filter self-referencing edges from graph responses

## [0.1.14] - 2026-05-29

### Added
- utoipa Swagger UI and OpenAPI spec generation (`/docs` endpoint)
- Expose Neo4j (7474, 7687) and Qdrant (6333, 6334) ports in docker-compose

### Docs
- Document Swagger UI, update installer URL, add API workflow step

## [0.1.13] - 2026-05-28

### Fixed
- CI: downgrade actions/download-artifact from v7 to v4 and actions/checkout from v6 to v4

## [0.1.12] - 2026-05-28

### Changed
- Rename `RepoStatus::Idle` to `Indexed` and introduce `Pending` initial state

## [0.1.11] - 2026-05-28

### Added
- Display knot-server version in `/graph` UI via compile-time placeholder substitution

## [0.1.10] - 2026-05-28

### Added
- Make `KNOT_SERVER_PORT` configurable in docker-compose.yml

## [0.1.9] - 2026-05-27

### Changed
- Version bump (no functional changes)

## [0.1.8] - 2026-05-26

### Added
- Dev compose overlay (`docker-compose.dev.yml`) and entrypoint script
- OpenAPI docs endpoint

### Fixed
- CI: use correct variant for allow-dirty
- CI: trigger docker publish only on tags to avoid duplicates
- CI: allow dirty release workflow for manual edits
- CI: handle existing release in gh release step
- CI: prevent duplicate docker push on tag+master events

## [0.1.7] - 2026-05-24

### Added
- Enhanced graph viewer UX and connectivity
- Enable docker publish on master push

## [0.1.6] - 2026-05-23

### Added
- Enhanced graph overview with relationship toggles and FQN support

## [0.1.5] - 2026-05-15

### Added
- Make `batch_size` and `ingest_concurrency` configurable for performance tuning
- Cluster coordination E2E test

### Docs
- Add performance tuning section and network host guide

## [0.1.4] - 2026-05-10

### Fixed
- Fix glibc compatibility with ubuntu-24.04 custom runner

## [0.1.3] - 2026-05-10

### Added
- cargo-dist installer with auto OS/arch detection
- E2E test workflow

### Docs
- Single curl install command with auto OS/arch detection

## [0.1.2] - 2026-05-10

### Added
- crates.io metadata
- AI assistant skills (Cursor, Copilot, Claude, Gemini)
- Retry logic for transient failures
- Docker Compose hardening

## [0.1.0] - 2026-05-10

### Added
- Initial release: clustered indexing engine with distributed locking and webhooks
- Docker support with debian:trixie-slim builder for glibc 2.40+ compatibility
- CI/CD pipeline with Docker build/push and GitHub releases

---

[Unreleased]: https://github.com/raultov/knot-server/compare/v0.6.3...HEAD
[0.6.3]: https://github.com/raultov/knot-server/compare/v0.6.2...v0.6.3
[0.6.2]: https://github.com/raultov/knot-server/compare/v0.6.1...v0.6.2
[0.5.4]: https://github.com/raultov/knot-server/compare/v0.5.3...v0.5.4
[0.5.3]: https://github.com/raultov/knot-server/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/raultov/knot-server/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/raultov/knot-server/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/raultov/knot-server/compare/v0.4.1...v0.5.0
[0.4.1]: https://github.com/raultov/knot-server/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/raultov/knot-server/compare/v0.3.2...v0.4.0
[0.3.2]: https://github.com/raultov/knot-server/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/raultov/knot-server/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/raultov/knot-server/compare/v0.2.19...v0.3.0
[0.2.9]: https://github.com/raultov/knot-server/compare/v0.2.8...v0.2.9
[0.2.8]: https://github.com/raultov/knot-server/compare/v0.2.7...v0.2.8
[0.2.7]: https://github.com/raultov/knot-server/compare/v0.2.6...v0.2.7
[0.2.6]: https://github.com/raultov/knot-server/compare/v0.2.5...v0.2.6
[0.2.5]: https://github.com/raultov/knot-server/compare/v0.2.4...v0.2.5
[0.2.4]: https://github.com/raultov/knot-server/compare/v0.2.3...v0.2.4
[0.2.2]: https://github.com/raultov/knot-server/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/raultov/knot-server/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/raultov/knot-server/compare/v0.1.17...v0.2.0
[0.1.17]: https://github.com/raultov/knot-server/compare/v0.1.16...v0.1.17
[0.1.16]: https://github.com/raultov/knot-server/compare/v0.1.15...v0.1.16
[0.1.15]: https://github.com/raultov/knot-server/compare/v0.1.14...v0.1.15
[0.1.14]: https://github.com/raultov/knot-server/compare/v0.1.13...v0.1.14
[0.1.13]: https://github.com/raultov/knot-server/compare/v0.1.12...v0.1.13
[0.1.12]: https://github.com/raultov/knot-server/compare/v0.1.11...v0.1.12
[0.1.11]: https://github.com/raultov/knot-server/compare/v0.1.10...v0.1.11
[0.1.10]: https://github.com/raultov/knot-server/compare/v0.1.9...v0.1.10
[0.1.9]: https://github.com/raultov/knot-server/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/raultov/knot-server/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/raultov/knot-server/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/raultov/knot-server/compare/v0.1.5...v0.1.6
[0.1.5]: https://github.com/raultov/knot-server/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/raultov/knot-server/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/raultov/knot-server/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/raultov/knot-server/compare/v0.1.0...v0.1.2
[0.1.0]: https://github.com/raultov/knot-server/releases/tag/v0.1.0
