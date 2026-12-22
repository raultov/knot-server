use clap::parser::ValueSource;
use clap::{CommandFactory, FromArgMatches, Parser};

/// Base Qdrant collection name. The default embedding model uses it verbatim;
/// a non-default model derives a suffixed name from it via
/// [`knot::pipeline::embed::EmbedModelChoice::default_collection`].
pub const DEFAULT_COLLECTION: &str = "knot_entities";

#[derive(Debug, Parser)]
#[command(
    name = "knot-server",
    version,
    about = "Distributed REST API server for knot codebase indexing"
)]
pub struct ServerConfig {
    #[arg(long, env = "KNOT_SERVER_PORT", default_value_t = 3000)]
    pub port: u16,

    #[arg(long, env = "KNOT_SERVER_BIND_ADDR", default_value = "0.0.0.0")]
    pub bind_addr: String,

    #[arg(
        long,
        env = "KNOT_SERVER_QDRANT_URL",
        default_value = "http://localhost:6334"
    )]
    pub qdrant_url: String,

    /// Default `knot_entities`; a different embedding model derives a suffixed
    /// collection automatically (`ServerConfig::resolved_collection`). An
    /// explicitly supplied value always wins.
    #[arg(
        long,
        env = "KNOT_SERVER_QDRANT_COLLECTION",
        default_value = DEFAULT_COLLECTION
    )]
    pub qdrant_collection: String,

    /// Whether `qdrant_collection` was supplied explicitly (command line or
    /// environment). Not a CLI argument: `from_env` fills it from clap's
    /// `ValueSource`, because clap materializes the default value into the
    /// `String` above and thus erases the distinction.
    #[arg(skip)]
    pub qdrant_collection_explicit: bool,

    #[arg(
        long,
        env = "KNOT_SERVER_NEO4J_URI",
        default_value = "bolt://localhost:7687"
    )]
    pub neo4j_uri: String,

    #[arg(long, env = "KNOT_SERVER_NEO4J_USER", default_value = "neo4j")]
    pub neo4j_user: String,

    #[arg(long, env = "KNOT_NEO4J_PASSWORD")]
    pub neo4j_password: String,

    #[arg(
        long,
        env = "KNOT_WORKSPACE_DIR",
        default_value = "/var/lib/knot/repos",
        value_parser = absolute_dir
    )]
    pub workspace_dir: String,

    /// Deprecated: the dimension is derived from `KNOT_EMBED_MODEL`.
    /// Hidden and optional; `resolve_embed_dim` validates it.
    #[arg(long, env = "KNOT_SERVER_EMBED_DIM", hide = true)]
    pub embed_dim: Option<u64>,

    #[arg(
        long,
        env = "KNOT_SERVER_RAYON_THREADS",
        value_parser = one_to("KNOT_SERVER_RAYON_THREADS", knot::config::max_rayon_threads())
    )]
    pub rayon_threads: Option<usize>,

    #[arg(
        long,
        env = "KNOT_SERVER_BATCH_SIZE",
        default_value_t = 128,
        value_parser = one_to("KNOT_SERVER_BATCH_SIZE", knot::config::MAX_BATCH_SIZE)
    )]
    pub batch_size: usize,

    #[arg(
        long,
        env = "KNOT_SERVER_INGEST_CONCURRENCY",
        default_value_t = 4,
        value_parser = one_to(
            "KNOT_SERVER_INGEST_CONCURRENCY",
            knot::config::MAX_INGEST_CONCURRENCY
        )
    )]
    pub ingest_concurrency: usize,

    #[arg(
        long,
        env = "KNOT_SERVER_POLL_INTERVAL_SECS",
        default_value_t = 3600,
        value_parser = at_least_one::<u64>("KNOT_SERVER_POLL_INTERVAL_SECS")
    )]
    pub poll_interval_secs: u64,

    #[arg(
        long,
        env = "KNOT_SERVER_STALE_LOCK_TIMEOUT_SECS",
        default_value_t = 3600
    )]
    pub stale_lock_timeout_secs: u64,

    /// How often repositories stuck in an in-progress status with no worker
    /// holding their lock are looked for (re-enqueued on the second sighting).
    #[arg(
        long,
        env = "KNOT_SERVER_STUCK_CHECK_INTERVAL_SECS",
        default_value_t = 60,
        value_parser = at_least_one::<u64>("KNOT_SERVER_STUCK_CHECK_INTERVAL_SECS")
    )]
    pub stuck_check_interval_secs: u64,

    #[arg(long, env = "KNOT_SERVER_MAX_INDEX_AGE_SECS", default_value_t = 86400)]
    pub max_index_age_secs: u64,

    /// How often the sources of `indexed` repositories are checked for a
    /// change, a sync being enqueued only for those that changed (issue #57).
    /// `0`, the default, turns the check off.
    #[arg(
        long,
        env = "KNOT_SERVER_CHANGE_CHECK_INTERVAL_SECS",
        default_value_t = 0
    )]
    pub change_check_interval_secs: u64,

    #[arg(
        long,
        env = "KNOT_SERVER_QUEUE_CAPACITY",
        default_value_t = 16,
        value_parser = one_to(
            "KNOT_SERVER_QUEUE_CAPACITY",
            tokio::sync::Semaphore::MAX_PERMITS
        )
    )]
    pub queue_capacity: usize,

    #[arg(
        long,
        env = "KNOT_SERVER_METRICS_ENABLED",
        default_value_t = true,
        default_missing_value = "true",
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        require_equals = false,
        help = "Serve Prometheus metrics at /metrics"
    )]
    pub metrics_enabled: bool,

    #[arg(
        long,
        env = "KNOT_SERVER_MCP_ENABLED",
        default_value_t = true,
        default_missing_value = "true",
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        require_equals = false,
        help = "Serve the knot MCP tool surface at /mcp (stateless JSON-RPC over HTTP)"
    )]
    pub mcp_enabled: bool,

    /// Origins, comma-separated, whose browser pages may call /mcp besides
    /// the loopback ones (issue #48), e.g. `https://tools.example.com`; `*`
    /// allows any. A request without an Origin header is always served.
    #[arg(
        long,
        env = "KNOT_SERVER_MCP_ALLOWED_ORIGINS",
        value_delimiter = ',',
        help = "Origins, besides localhost, whose browser pages may call /mcp (comma-separated, or *)"
    )]
    pub mcp_allowed_origins: Vec<String>,

    #[arg(
        long,
        env = "KNOT_SERVER_ALLOW_CLEAN_SYNC",
        default_value_t = false,
        default_missing_value = "true",
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        require_equals = false,
        help = "Accept POST /api/repos/{id}/sync?clean=true, which rebuilds a repository's index from scratch"
    )]
    pub allow_clean_sync: bool,

    #[arg(long, env = "KNOT_SERVER_TRACING_ENABLED", default_value_t = false)]
    pub tracing_enabled: bool,

    #[arg(
        long,
        env = "KNOT_SERVER_OTLP_ENDPOINT",
        default_value = "http://localhost:4317"
    )]
    pub otlp_endpoint: String,

    #[arg(long, env = "KNOT_SERVER_TRACE_SAMPLE_RATIO", default_value_t = 1.0)]
    pub trace_sample_ratio: f64,

    /// Number of recent log lines kept in memory for `GET /api/logs` and the
    /// `/graph` logs panel.
    #[arg(
        long,
        env = "KNOT_SERVER_LOG_BUFFER_LINES",
        default_value_t = crate::log_buffer::DEFAULT_BUFFER_LINES,
        value_parser = one_to(
            "KNOT_SERVER_LOG_BUFFER_LINES",
            crate::log_buffer::MAX_BUFFER_LINES
        )
    )]
    pub log_buffer_lines: usize,
}

/// Parser for a setting that must be 1 or more: at 0, a queue, a batch, a
/// concurrency limit or a period has no room and the server panics or hangs
/// (issue #35). The message names `env`, where operators set these.
fn at_least_one<T: TryFrom<u64>>(
    env: &'static str,
) -> impl Fn(&str) -> Result<T, String> + Clone + Send + Sync + 'static {
    move |value| {
        let n: u64 = value
            .parse()
            .map_err(|e| format!("{env} must be a whole number of 1 or more: {e}"))?;
        if n == 0 {
            return Err(format!("{env} must be 1 or more"));
        }
        T::try_from(n).map_err(|_| format!("{env} is too large"))
    }
}

/// [`at_least_one`] up to `max`: knot refuses a batch size, an ingest
/// concurrency or a number of Rayon threads its pipeline cannot hold, and
/// every job would fail (knot#139, knot#145); a queue or a log buffer larger
/// than can be allocated would panic at startup (issue #75).
fn one_to(
    env: &'static str,
    max: usize,
) -> impl Fn(&str) -> Result<usize, String> + Clone + Send + Sync + 'static {
    let at_least_one = at_least_one::<usize>(env);
    move |value| {
        let n = at_least_one(value)?;
        if n > max {
            return Err(format!("{env} must be at most {max}"));
        }
        Ok(n)
    }
}

/// Parser for `KNOT_WORKSPACE_DIR`: a relative path is made absolute against
/// the working directory at startup, so that the repository directories the
/// registry stores are absolute too (issue #42). Symlinks are kept, so every
/// node of a cluster stores the same spelling of a shared workspace.
fn absolute_dir(value: &str) -> Result<String, String> {
    std::path::absolute(value)
        .map_err(|e| format!("KNOT_WORKSPACE_DIR cannot be made absolute: {e}"))?
        .into_os_string()
        .into_string()
        .map_err(|_| "KNOT_WORKSPACE_DIR is not valid UTF-8 once made absolute".to_string())
}

impl ServerConfig {
    pub fn from_env() -> Self {
        // `Self::parse()` loses whether an argument was explicitly supplied:
        // `get_matches` + `from_arg_matches` keeps the `ValueSource`, which
        // `resolved_collection` needs to distinguish "not set" from
        // "explicitly set to the base name".
        let matches = Self::command().get_matches();
        let mut cfg =
            Self::from_arg_matches(&matches).expect("clap-validated arguments must re-parse");
        cfg.qdrant_collection_explicit =
            collection_explicit(matches.value_source("qdrant_collection"));
        cfg
    }

    /// The effective Qdrant collection for `choice`: an explicitly supplied
    /// value always wins; otherwise the model's suffix is applied to
    /// [`DEFAULT_COLLECTION`] (MiniLM keeps `knot_entities` byte-for-byte, BGE
    /// lands on `knot_entities_bge768`).
    ///
    /// Always go through this method rather than calling [`resolve_collection`]
    /// with `Some(self.qdrant_collection)`: the raw field is *always* `Some`
    /// because clap fills the default value, which would make the derivation
    /// dead code.
    pub fn resolved_collection(&self, choice: &knot::pipeline::embed::EmbedModelChoice) -> String {
        let supplied = self
            .qdrant_collection_explicit
            .then_some(self.qdrant_collection.as_str());
        resolve_collection(supplied, DEFAULT_COLLECTION, choice)
    }

    /// `KNOT_SERVER_MCP_ALLOWED_ORIGINS` as `/mcp` compares them: normalised,
    /// without empty entries.
    pub fn mcp_allowed_origins(&self) -> Vec<String> {
        self.mcp_allowed_origins
            .iter()
            .map(|origin| normalize_origin(origin))
            .filter(|origin| !origin.is_empty())
            .collect()
    }
}

/// Whether `qdrant_collection` was supplied explicitly. `EnvVariable` counts:
/// an operator who sets `KNOT_SERVER_QDRANT_COLLECTION` has made an explicit
/// choice, and treating that as "not set" would silently override it with a
/// derived name.
fn collection_explicit(source: Option<ValueSource>) -> bool {
    matches!(
        source,
        Some(ValueSource::CommandLine | ValueSource::EnvVariable)
    )
}

/// `origin` as `/mcp` compares it (issue #48): trimmed, lower case, without a
/// trailing `/` or its scheme's default port, as a browser sends it.
pub fn normalize_origin(origin: &str) -> String {
    let origin = origin.trim().trim_end_matches('/').to_ascii_lowercase();
    for (scheme, default_port) in [("http://", ":80"), ("https://", ":443")] {
        if origin.starts_with(scheme)
            && let Some(without) = origin.strip_suffix(default_port)
        {
            return without.to_string();
        }
    }
    origin
}

/// Embedding model knot's indexing pipeline and knot-server's query embedder
/// both resolve from `KNOT_EMBED_MODEL` (falling back to knot's default).
pub fn resolved_embed_model() -> String {
    std::env::var("KNOT_EMBED_MODEL")
        .unwrap_or_else(|_| knot::pipeline::embed::DEFAULT_EMBED_MODEL.to_owned())
}

/// `KNOT_SERVER_EMBED_DIM` / `--embed-dim` are deprecated: the dimension is
/// derived from `KNOT_EMBED_MODEL`. An agreeing value warns; a contradicting
/// one aborts, because it means the operator believes a different model is
/// active.
///
/// This check is local (mirroring upstreams `resolve_embed_dim`) rather than
/// reusing knot's `resolve_embed_and_collection`: that function is private and
/// its error text names `KNOT_EMBED_DIM` / `--embed-dim`, the wrong variable
/// to tell a knot-server operator to unset. The shared logic that matters
/// (model → dimension) is public upstream and used here — not duplicated.
pub fn resolve_embed_dim(embed_model: &str, supplied: Option<u64>) -> anyhow::Result<u64> {
    use std::str::FromStr;

    let choice = knot::pipeline::embed::EmbedModelChoice::from_str(embed_model)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    match supplied {
        None => Ok(choice.dim),
        Some(v) if v == choice.dim => {
            tracing::warn!(
                "KNOT_SERVER_EMBED_DIM={v} is deprecated and removed in the next major: the \
                 dimension is derived from the embedding model '{embed_model}' (native \
                 dimension {native}). Unset KNOT_SERVER_EMBED_DIM / --embed-dim.",
                native = choice.dim
            );
            Ok(choice.dim)
        }
        Some(v) => anyhow::bail!(
            "KNOT_SERVER_EMBED_DIM ({v}) does not match the selected embedding model \
             '{embed_model}' (native dimension {native}). \
             Unset KNOT_SERVER_EMBED_DIM / --embed-dim: the dimension is derived from \
             KNOT_EMBED_MODEL. Changing the model also requires a full re-index.",
            native = choice.dim
        ),
    }
}

/// The native dimension of knot's default embedding model. Fixtures use this
/// instead of a literal dimension so a future default flip cannot leave a
/// fixture lying about the active model.
#[cfg(test)]
pub fn default_embed_dim() -> u64 {
    resolve_embed_dim(knot::pipeline::embed::DEFAULT_EMBED_MODEL, None)
        .expect("knot's DEFAULT_EMBED_MODEL must be a known model")
}

/// Derive the effective Qdrant collection: **an explicitly supplied collection
/// always wins**; otherwise the model's suffix is applied to the base default
/// (MiniLM keeps `knot_entities` byte-for-byte; BGE lands on
/// `knot_entities_bge768`). Mirrors upstreams `resolve_collection`.
pub fn resolve_collection(
    supplied: Option<&str>,
    base_default: &str,
    choice: &knot::pipeline::embed::EmbedModelChoice,
) -> String {
    match supplied {
        Some(c) => c.to_owned(),
        None => choice.default_collection(base_default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn parse_args(args: &[&str]) -> ServerConfig {
        let mut full = vec!["knot-server", "--neo4j-password", "secret"];
        full.extend_from_slice(args);
        ServerConfig::try_parse_from(full).expect("Failed to parse")
    }

    #[test]
    fn test_default_port() {
        let cfg = parse_args(&[]);
        assert_eq!(cfg.port, 3000);
    }

    #[test]
    fn test_custom_port() {
        let cfg = parse_args(&["--port", "8080"]);
        assert_eq!(cfg.port, 8080);
    }

    #[test]
    fn test_default_values() {
        let cfg = parse_args(&[]);
        assert_eq!(cfg.bind_addr, "0.0.0.0");
        assert_eq!(cfg.qdrant_url, "http://localhost:6334");
        assert_eq!(cfg.qdrant_collection, DEFAULT_COLLECTION);
        // `parse_args` uses `try_parse_from`, so the explicit flag is untouched
        // (only `from_env` fills it).
        assert!(!cfg.qdrant_collection_explicit);
        assert_eq!(cfg.neo4j_uri, "bolt://localhost:7687");
        assert_eq!(cfg.neo4j_user, "neo4j");
        assert_eq!(cfg.embed_dim, None);
        assert_eq!(cfg.batch_size, 128);
    }

    #[test]
    fn test_embed_dim_flag_still_parses() {
        // Backward-compat pin: `--embed-dim` exists in the published v0.7.0,
        // so removing it outright would break operator scripts. It stays
        // hidden, deprecated and `Option<u64>`.
        let cfg = parse_args(&["--embed-dim", "384"]);
        assert_eq!(cfg.embed_dim, Some(384));
    }

    /// Issue #57: hourly passes sync a repository within half an hour of its
    /// maximum age.
    #[test]
    fn test_poll_interval_is_hourly_by_default() {
        let cfg = parse_args(&[]);
        assert_eq!(
            (cfg.poll_interval_secs, cfg.max_index_age_secs),
            (3600, 86_400)
        );
    }

    #[test]
    fn test_change_check_interval_is_off_by_default() {
        assert_eq!(parse_args(&[]).change_check_interval_secs, 0);
        let cfg = parse_args(&["--change-check-interval-secs", "600"]);
        assert_eq!(cfg.change_check_interval_secs, 600);
    }

    #[test]
    fn test_stuck_check_interval_default_and_custom() {
        assert_eq!(parse_args(&[]).stuck_check_interval_secs, 60);
        let cfg = parse_args(&["--stuck-check-interval-secs", "5"]);
        assert_eq!(cfg.stuck_check_interval_secs, 5);
    }

    #[test]
    fn test_stuck_check_interval_rejects_zero() {
        // A zero period would panic in `tokio::time::interval`.
        let args = [
            "knot-server",
            "--neo4j-password",
            "secret",
            "--stuck-check-interval-secs",
            "0",
        ];
        assert!(ServerConfig::try_parse_from(args).is_err());
    }

    #[test]
    fn test_custom_workspace_dir() {
        let cfg = parse_args(&["--workspace-dir", "/custom/path"]);
        let want = std::path::absolute("/custom/path").unwrap();
        assert_eq!(cfg.workspace_dir, want.to_str().unwrap());
    }

    /// Issue #42: a relative workspace is made absolute against the working
    /// directory; an empty one is refused.
    #[test]
    fn test_relative_workspace_dir_is_made_absolute() {
        let cfg = parse_args(&["--workspace-dir", "rel-ws"]);
        let want = std::env::current_dir().unwrap().join("rel-ws");
        assert_eq!(cfg.workspace_dir, want.to_str().unwrap());

        let args = [
            "knot-server",
            "--neo4j-password",
            "s",
            "--workspace-dir",
            "",
        ];
        assert!(ServerConfig::try_parse_from(args).is_err());
    }

    #[test]
    fn test_metrics_enabled_default_true() {
        assert!(parse_args(&[]).metrics_enabled);
    }

    /// Issue #78: the flag takes a value, and still works without one.
    #[test]
    fn test_metrics_can_be_disabled() {
        assert!(!parse_args(&["--metrics-enabled=false"]).metrics_enabled);
        assert!(!parse_args(&["--metrics-enabled", "false"]).metrics_enabled);
        assert!(parse_args(&["--metrics-enabled"]).metrics_enabled);
    }

    #[test]
    fn test_mcp_enabled_default_true() {
        assert!(parse_args(&[]).mcp_enabled);
    }

    /// Issue #44: clean syncs are refused unless the operator allows them.
    #[test]
    fn test_allow_clean_sync_default_false() {
        assert!(!parse_args(&[]).allow_clean_sync);
        assert!(parse_args(&["--allow-clean-sync", "true"]).allow_clean_sync);
        assert!(parse_args(&["--allow-clean-sync"]).allow_clean_sync);
    }

    #[test]
    fn test_mcp_can_be_disabled() {
        assert!(!parse_args(&["--mcp-enabled", "false"]).mcp_enabled);
    }

    /// Issue #48: only loopback origins by default; a list is normalised.
    #[test]
    fn test_mcp_allowed_origins() {
        assert!(parse_args(&[]).mcp_allowed_origins().is_empty());
        let cfg = parse_args(&[
            "--mcp-allowed-origins",
            " https://Tools.Example.com/ ,,http://10.0.0.5:8080",
        ]);
        assert_eq!(
            cfg.mcp_allowed_origins(),
            ["https://tools.example.com", "http://10.0.0.5:8080"]
        );
        assert_eq!(
            parse_args(&["--mcp-allowed-origins", "*"]).mcp_allowed_origins(),
            ["*"]
        );
    }

    /// Issue #48: a browser omits the scheme's default port from `Origin`.
    #[test]
    fn test_normalize_origin_drops_default_ports() {
        assert_eq!(
            normalize_origin("https://x.example:443"),
            "https://x.example"
        );
        assert_eq!(normalize_origin("HTTP://X.example:80/"), "http://x.example");
        assert_eq!(
            normalize_origin("http://x.example:8080"),
            "http://x.example:8080"
        );
        assert_eq!(
            normalize_origin("http://x.example:443"),
            "http://x.example:443"
        );
        assert_eq!(normalize_origin("https://[::1]:443"), "https://[::1]");
    }

    #[test]
    fn test_tracing_defaults() {
        let cfg = parse_args(&[]);
        // Off by default: exporting spans requires a running OTLP collector.
        assert!(!cfg.tracing_enabled);
        assert_eq!(cfg.otlp_endpoint, "http://localhost:4317");
        assert_eq!(cfg.trace_sample_ratio, 1.0);
    }

    #[test]
    fn test_tracing_custom_values() {
        let cfg = parse_args(&[
            "--tracing-enabled",
            "--otlp-endpoint",
            "http://jaeger:4317",
            "--trace-sample-ratio",
            "0.25",
        ]);
        assert!(cfg.tracing_enabled);
        assert_eq!(cfg.otlp_endpoint, "http://jaeger:4317");
        assert_eq!(cfg.trace_sample_ratio, 0.25);
    }

    #[test]
    fn test_log_buffer_lines_default_and_custom() {
        assert_eq!(parse_args(&[]).log_buffer_lines, 2000);
        let cfg = parse_args(&["--log-buffer-lines", "50"]);
        assert_eq!(cfg.log_buffer_lines, 50);
    }

    #[test]
    fn test_log_buffer_lines_rejects_zero() {
        let args = [
            "knot-server",
            "--neo4j-password",
            "secret",
            "--log-buffer-lines",
            "0",
        ];
        assert!(ServerConfig::try_parse_from(args).is_err());
    }

    /// Issue #35: 0 left a queue, a batch, a concurrency limit or a timer
    /// with no room, and the server panicked or hung.
    #[test]
    fn test_counts_and_periods_reject_zero_naming_their_variable() {
        let command = ServerConfig::command();
        for flag in [
            "batch-size",
            "ingest-concurrency",
            "poll-interval-secs",
            "stuck-check-interval-secs",
            "queue-capacity",
            "log-buffer-lines",
        ] {
            let env = command
                .get_arguments()
                .find(|arg| arg.get_long() == Some(flag))
                .and_then(|arg| arg.get_env())
                .unwrap_or_else(|| panic!("--{flag} has an environment variable"))
                .to_string_lossy()
                .into_owned();
            let parse = |value: &str| {
                let arg = format!("--{flag}={value}");
                ServerConfig::try_parse_from(["knot-server", "--neo4j-password", "secret", &arg])
            };
            let err = parse("0").unwrap_err().to_string();
            assert!(err.contains(&format!("{env} must be 1 or more")), "{err}");
            let err = parse("-1").unwrap_err().to_string();
            assert!(err.contains(&env), "{err}");
            assert!(parse("1").is_ok(), "--{flag} 1");
        }
    }

    /// knot 1.27.0 (knot#139) refuses a batch size or an ingest concurrency
    /// above what its pipeline holds, and knot 1.28.0 (knot#145) a number of
    /// Rayon threads of 0, which hung the run, or above what a pool runs: the
    /// server refuses them at startup. Issue #75: so it does a queue or a log
    /// buffer it cannot allocate.
    #[test]
    fn test_sizes_have_an_upper_bound() {
        for (flag, env, max) in [
            (
                "batch-size",
                "KNOT_SERVER_BATCH_SIZE",
                knot::config::MAX_BATCH_SIZE,
            ),
            (
                "ingest-concurrency",
                "KNOT_SERVER_INGEST_CONCURRENCY",
                knot::config::MAX_INGEST_CONCURRENCY,
            ),
            (
                "rayon-threads",
                "KNOT_SERVER_RAYON_THREADS",
                knot::config::max_rayon_threads(),
            ),
            (
                "queue-capacity",
                "KNOT_SERVER_QUEUE_CAPACITY",
                tokio::sync::Semaphore::MAX_PERMITS,
            ),
            (
                "log-buffer-lines",
                "KNOT_SERVER_LOG_BUFFER_LINES",
                crate::log_buffer::MAX_BUFFER_LINES,
            ),
        ] {
            let parse = |value: usize| {
                let arg = format!("--{flag}={value}");
                ServerConfig::try_parse_from(["knot-server", "--neo4j-password", "secret", &arg])
            };
            let err = parse(0).unwrap_err().to_string();
            assert!(err.contains(&format!("{env} must be 1 or more")), "{err}");
            assert!(parse(1).is_ok() && parse(max).is_ok(), "--{flag} 1, {max}");
            let err = parse(max + 1).unwrap_err().to_string();
            assert!(
                err.contains(&format!("{env} must be at most {max}")),
                "{err}"
            );
        }
    }

    #[test]
    fn test_default_derived_dim_matches_knot_default_model() {
        // Drift guard: if knot flips the default model again (or changes a
        // dimension) this fails in CI, not at startup.
        let choice = knot::pipeline::embed::EmbedModelChoice::from_str(
            knot::pipeline::embed::DEFAULT_EMBED_MODEL,
        )
        .expect("knot's DEFAULT_EMBED_MODEL must be a known model");
        assert_eq!(
            resolve_embed_dim(knot::pipeline::embed::DEFAULT_EMBED_MODEL, None).unwrap(),
            choice.dim
        );
    }

    #[test]
    fn test_resolve_embed_dim_accepts_none_and_matching() {
        assert_eq!(resolve_embed_dim("AllMiniLML6V2", None).unwrap(), 384);
        assert_eq!(resolve_embed_dim("BGEBaseENV15", None).unwrap(), 768);
        assert_eq!(resolve_embed_dim("AllMiniLML6V2", Some(384)).unwrap(), 384);
        assert_eq!(resolve_embed_dim("BGEBaseENV15", Some(768)).unwrap(), 768);
    }

    #[test]
    fn test_resolve_embed_dim_rejects_contradicting() {
        let err = resolve_embed_dim("BGEBaseENV15", Some(384))
            .unwrap_err()
            .to_string();
        assert!(err.contains("KNOT_SERVER_EMBED_DIM (384)"), "{err}");
        assert!(err.contains("BGEBaseENV15"), "{err}");
        assert!(err.contains("768"), "{err}");
    }

    #[test]
    fn test_resolve_embed_dim_rejects_unknown_model() {
        let err = resolve_embed_dim("GPT5", None).unwrap_err().to_string();
        assert!(err.contains("Unknown embedding model 'GPT5'"), "{err}");
        assert!(err.contains("AllMiniLML6V2"), "{err}");
        assert!(err.contains("BGEBaseENV15"), "{err}");
    }

    #[test]
    fn test_resolve_collection_default_minilm_keeps_base_name() {
        let choice = knot::pipeline::embed::EmbedModelChoice::from_str("AllMiniLML6V2").unwrap();
        assert_eq!(
            resolve_collection(None, "knot_entities", &choice),
            "knot_entities"
        );
    }

    #[test]
    fn test_resolve_collection_default_bge_derives_suffixed_name() {
        let choice = knot::pipeline::embed::EmbedModelChoice::from_str("BGEBaseENV15").unwrap();
        assert_eq!(
            resolve_collection(None, "knot_entities", &choice),
            "knot_entities_bge768"
        );
    }

    #[test]
    fn test_resolve_collection_explicit_value_wins_for_either_model() {
        let minilm = knot::pipeline::embed::EmbedModelChoice::from_str("AllMiniLML6V2").unwrap();
        let bge = knot::pipeline::embed::EmbedModelChoice::from_str("BGEBaseENV15").unwrap();
        assert_eq!(
            resolve_collection(Some("my_collection"), "knot_entities", &minilm),
            "my_collection"
        );
        assert_eq!(
            resolve_collection(Some("my_collection"), "knot_entities", &bge),
            "my_collection"
        );
    }

    #[test]
    fn test_value_source_distinguishes_default_from_explicit() {
        // The plumbing resolve_collection relies on: an explicitly supplied
        // collection that equals the base name must be distinguishable from
        // the untouched default (both carry the same string; only the source
        // differs).
        let matches = ServerConfig::command()
            .try_get_matches_from(vec![
                "knot-server",
                "--neo4j-password",
                "secret",
                "--qdrant-collection",
                "knot_entities",
            ])
            .unwrap();
        assert_eq!(
            matches.value_source("qdrant_collection"),
            Some(ValueSource::CommandLine)
        );

        let default_matches = ServerConfig::command()
            .try_get_matches_from(vec!["knot-server", "--neo4j-password", "secret"])
            .unwrap();
        assert_eq!(
            default_matches.value_source("qdrant_collection"),
            Some(ValueSource::DefaultValue)
        );
    }

    #[test]
    fn test_collection_explicit_classifies_sources() {
        assert!(!collection_explicit(None));
        assert!(!collection_explicit(Some(ValueSource::DefaultValue)));
        assert!(collection_explicit(Some(ValueSource::CommandLine)));
        // An env-supplied collection is an explicit choice too; misclassifying
        // it would silently override the operator with a derived name.
        assert!(collection_explicit(Some(ValueSource::EnvVariable)));
    }

    #[test]
    fn test_resolved_collection_derives_only_when_not_explicit() {
        // C2 regression: with the default (not explicit) collection, BGE must
        // derive the suffixed name. Passing `Some(cfg.qdrant_collection)`
        // instead would return the base name and this assertion fails.
        let bge = knot::pipeline::embed::EmbedModelChoice::from_str("BGEBaseENV15").unwrap();
        let matches = ServerConfig::command()
            .try_get_matches_from(vec!["knot-server", "--neo4j-password", "secret"])
            .unwrap();
        let mut cfg = ServerConfig::from_arg_matches(&matches).unwrap();
        cfg.qdrant_collection_explicit =
            collection_explicit(matches.value_source("qdrant_collection"));
        assert_eq!(cfg.resolved_collection(&bge), "knot_entities_bge768");

        // Explicitly naming the base collection still wins, even for BGE.
        cfg.qdrant_collection_explicit = true;
        cfg.qdrant_collection = DEFAULT_COLLECTION.to_owned();
        assert_eq!(cfg.resolved_collection(&bge), DEFAULT_COLLECTION);

        // An arbitrary explicit collection wins too.
        cfg.qdrant_collection = "my_collection".to_owned();
        assert_eq!(cfg.resolved_collection(&bge), "my_collection");
    }
}
