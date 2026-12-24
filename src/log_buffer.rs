//! In-memory capture of the server's own log lines for the `/graph` logs
//! panel (`GET /api/logs` and `GET /api/logs/stream`).
//!
//! [`LogCaptureLayer`] is a `tracing_subscriber` layer installed by
//! [`crate::telemetry::init_subscriber`] after the `EnvFilter`, so it sees
//! exactly the events the terminal output sees. Each event becomes a
//! [`LogLine`] (plain text, no ANSI codes) that is appended to a bounded ring
//! buffer and published on a `broadcast` channel for live subscribers.
//!
//! The subscriber is installed before `AppState` exists, so the store the
//! handlers read is a process-wide [`global`]. [`LogStore`] itself is an
//! ordinary value, constructible in tests independently of the global.
//!
//! Nothing in this module may call a `tracing` macro: a log line produced
//! while capturing or serving a log line would feed back into the buffer.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::{broadcast, watch};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;
use utoipa::ToSchema;

/// Ring buffer size when `KNOT_SERVER_LOG_BUFFER_LINES` is not set.
pub const DEFAULT_BUFFER_LINES: usize = 2000;

/// Most lines the buffer may be set to keep (issue #75): its memory is
/// reserved at startup, and lines are usually a few hundred bytes.
pub const MAX_BUFFER_LINES: usize = 1_000_000;

/// Live lines a slow SSE subscriber may fall behind before it skips ahead.
const BROADCAST_CAPACITY: usize = 1024;

/// A knot-server component, derived from the tracing `target` of an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Api,
    Webhook,
    Mcp,
    Worker,
    Scheduler,
    Pipeline,
    Db,
    Other,
}

impl Service {
    pub const ALL: [Service; 8] = [
        Service::Api,
        Service::Webhook,
        Service::Mcp,
        Service::Worker,
        Service::Scheduler,
        Service::Pipeline,
        Service::Db,
        Service::Other,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Service::Api => "api",
            Service::Webhook => "webhook",
            Service::Mcp => "mcp",
            Service::Worker => "worker",
            Service::Scheduler => "scheduler",
            Service::Pipeline => "pipeline",
            Service::Db => "db",
            Service::Other => "other",
        }
    }

    /// Parse a service name as accepted by the `service` query parameter.
    pub fn parse(name: &str) -> Option<Service> {
        Service::ALL.into_iter().find(|s| s.as_str() == name)
    }

    /// Map a tracing target (module path) to its service.
    pub fn from_target(target: &str) -> Service {
        if in_module(target, "knot_server::handlers::webhooks") {
            Service::Webhook
        } else if in_module(target, "knot_server::handlers::mcp") {
            Service::Mcp
        } else if in_module(target, "knot_server::handlers") {
            Service::Api
        } else if target.starts_with("knot_server::worker")
            || in_module(target, "knot_server::git")
            || in_module(target, "knot_server::locking")
        {
            Service::Worker
        } else if in_module(target, "knot_server::scheduler")
            || in_module(target, "knot_server::change_check")
            || in_module(target, "knot_server::vector_check")
        {
            Service::Scheduler
        } else if in_module(target, "knot::pipeline") {
            Service::Pipeline
        } else if in_module(target, "knot::db") {
            Service::Db
        } else {
            Service::Other
        }
    }
}

/// Whether `target` is `module` or one of its submodules (matched on a `::`
/// boundary, so `knot_server::gitx` is not inside `knot_server::git`).
fn in_module(target: &str, module: &str) -> bool {
    target
        .strip_prefix(module)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

/// One captured log event.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct LogLine {
    /// Monotonic sequence number within this server process, starting at 1.
    /// Lets a client merge the buffered lines with the live stream without
    /// duplicates; it restarts from 1 when the server restarts.
    pub seq: u64,
    /// UTC timestamp, ISO 8601 with milliseconds.
    #[schema(example = "2026-11-28T10:15:30.123Z")]
    pub timestamp: String,
    /// `ERROR`, `WARN`, `INFO`, `DEBUG` or `TRACE`.
    #[schema(example = "INFO")]
    pub level: String,
    /// Tracing target (module path) of the event.
    #[schema(example = "knot_server::worker")]
    pub target: String,
    pub service: Service,
    /// `repo_id` of the event, or of its innermost span that records one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<String>,
    /// Message, followed by the other event fields as `key=value`.
    pub message: String,
}

/// Bounded ring buffer of [`LogLine`]s plus a broadcast channel for live
/// subscribers.
pub struct LogStore {
    capacity: usize,
    inner: Mutex<Ring>,
    tx: broadcast::Sender<Arc<LogLine>>,
    /// Set by [`LogStore::close_streams`].
    closed: watch::Sender<bool>,
}

struct Ring {
    next_seq: u64,
    lines: VecDeque<Arc<LogLine>>,
}

impl LogStore {
    /// A store keeping the newest `capacity` lines (at least one).
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            capacity,
            inner: Mutex::new(Ring {
                next_seq: 1,
                lines: VecDeque::with_capacity(capacity),
            }),
            tx,
            closed: watch::Sender::new(false),
        }
    }

    /// Assign the next sequence number to `line`, append it (evicting the
    /// oldest line when full) and publish it to live subscribers.
    pub fn push(&self, mut line: LogLine) {
        // A poisoned lock only means another thread panicked mid-push; the
        // ring itself is always consistent, so keep capturing.
        let mut ring = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        line.seq = ring.next_seq;
        ring.next_seq += 1;
        let line = Arc::new(line);
        if ring.lines.len() == self.capacity {
            ring.lines.pop_front();
        }
        ring.lines.push_back(Arc::clone(&line));
        // Sent under the lock so live subscribers observe `seq` in order. An
        // error only means nobody is subscribed.
        let _ = self.tx.send(line);
    }

    /// Buffered lines, oldest first, restricted to `service` when given.
    /// `limit` keeps only the newest `limit` matching lines.
    pub fn snapshot(&self, service: Option<Service>, limit: Option<usize>) -> Vec<LogLine> {
        let ring = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut newest_first: Vec<LogLine> = ring
            .lines
            .iter()
            .rev()
            .filter(|l| service.is_none_or(|s| l.service == s))
            .take(limit.unwrap_or(usize::MAX))
            .map(|l| LogLine::clone(l))
            .collect();
        newest_first.reverse();
        newest_first
    }

    /// Receive every line pushed from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<LogLine>> {
        self.tx.subscribe()
    }

    /// Ask every live stream to end, including streams opened afterwards.
    /// Lines are still captured. Called when the server starts shutting
    /// down: an open stream would otherwise hold its connection, and so the
    /// graceful shutdown, until the client leaves (issue #28).
    pub fn close_streams(&self) {
        self.closed.send_replace(true);
    }

    /// Resolves once [`LogStore::close_streams`] has been called, or the
    /// store is dropped.
    pub fn streams_closed(&self) -> impl Future<Output = ()> + Send + use<> {
        let mut closed = self.closed.subscribe();
        async move {
            // An error means the store is gone, which ends the streams too.
            let _ = closed.wait_for(|closed| *closed).await;
        }
    }
}

static GLOBAL: OnceLock<Arc<LogStore>> = OnceLock::new();

/// Create the process-wide store with `capacity` lines. Only the first call
/// decides the capacity; later calls return the existing store.
pub fn install(capacity: usize) -> Arc<LogStore> {
    Arc::clone(GLOBAL.get_or_init(|| Arc::new(LogStore::new(capacity))))
}

/// The process-wide store read by the log handlers. Falls back to a default
/// store when [`install`] has not run (e.g. in handler tests).
pub fn global() -> &'static LogStore {
    GLOBAL.get_or_init(|| Arc::new(LogStore::new(DEFAULT_BUFFER_LINES)))
}

/// Copies every event that reaches it into a [`LogStore`].
pub struct LogCaptureLayer {
    store: Arc<LogStore>,
}

impl LogCaptureLayer {
    pub fn new(store: Arc<LogStore>) -> Self {
        Self { store }
    }
}

/// The `repo_id` recorded on a span, kept in the span's extensions.
struct SpanRepoId(String);

/// Extracts the `repo_id` field from span attributes or records.
#[derive(Default)]
struct RepoIdVisitor(Option<String>);

impl Visit for RepoIdVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "repo_id" {
            self.0 = Some(value.to_owned());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "repo_id" {
            self.0 = Some(format!("{value:?}"));
        }
    }
}

/// Collects an event's message, `repo_id` and remaining fields as plain text.
#[derive(Default)]
struct EventVisitor {
    message: String,
    fields: String,
    repo_id: Option<String>,
    /// Real target of an event bridged from the `log` crate, whose metadata
    /// target is just `log`.
    log_target: Option<String>,
}

impl EventVisitor {
    fn record_value(&mut self, field: &Field, value: String) {
        match field.name() {
            "message" => self.message = value,
            "repo_id" => self.repo_id = Some(value),
            "log.target" => self.log_target = Some(value),
            name if name.starts_with("log.") => {}
            name => {
                let _ = write!(self.fields, " {name}={value}");
            }
        }
    }
}

impl Visit for EventVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_value(field, value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.record_value(field, format!("{value:?}"));
    }
}

impl<S> Layer<S> for LogCaptureLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let mut visitor = RepoIdVisitor::default();
        attrs.record(&mut visitor);
        if let (Some(repo_id), Some(span)) = (visitor.0, ctx.span(id)) {
            span.extensions_mut().replace(SpanRepoId(repo_id));
        }
    }

    // `repo_id` is often declared `Empty` and recorded once known.
    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let mut visitor = RepoIdVisitor::default();
        values.record(&mut visitor);
        if let (Some(repo_id), Some(span)) = (visitor.0, ctx.span(id)) {
            span.extensions_mut().replace(SpanRepoId(repo_id));
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let mut visitor = EventVisitor::default();
        event.record(&mut visitor);

        let repo_id = visitor.repo_id.take().or_else(|| {
            ctx.event_scope(event)?
                .find_map(|span| span.extensions().get::<SpanRepoId>().map(|r| r.0.clone()))
        });
        let target = visitor
            .log_target
            .take()
            .unwrap_or_else(|| event.metadata().target().to_owned());

        let mut message = visitor.message;
        message.push_str(&visitor.fields);

        self.store.push(LogLine {
            seq: 0,
            timestamp: now_iso8601_millis(),
            level: event.metadata().level().as_str().to_owned(),
            service: Service::from_target(&target),
            target,
            repo_id,
            message: strip_ansi(message.trim_start()),
        });
    }
}

/// Remove ANSI escape sequences (e.g. colors in captured git output), so the
/// stored line is plain text. Handles CSI sequences (`ESC [ ... final`) and
/// drops any other lone `ESC` together with the byte that follows it.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        if chars.next() == Some('[') {
            // Parameter and intermediate bytes, then one final byte @..~.
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
    }
    out
}

fn now_iso8601_millis() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = crate::time_utils::format_iso8601(now.as_secs());
    let without_z = secs.strip_suffix('Z').unwrap_or(&secs);
    format!("{without_z}.{:03}Z", now.subsec_millis())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    fn line(service: Service, message: &str) -> LogLine {
        LogLine {
            seq: 0,
            timestamp: "2026-11-28T00:00:00.000Z".into(),
            level: "INFO".into(),
            target: "test".into(),
            service,
            repo_id: None,
            message: message.into(),
        }
    }

    fn messages(lines: &[LogLine]) -> Vec<&str> {
        lines.iter().map(|l| l.message.as_str()).collect()
    }

    #[test]
    fn ring_buffer_keeps_only_the_newest_lines() {
        let store = LogStore::new(3);
        for i in 1..=5 {
            store.push(line(Service::Api, &format!("m{i}")));
        }
        let all = store.snapshot(None, None);
        assert_eq!(messages(&all), ["m3", "m4", "m5"]);
        assert_eq!(
            all.iter().map(|l| l.seq).collect::<Vec<_>>(),
            [3, 4, 5],
            "sequence numbers keep counting across evictions"
        );
    }

    #[test]
    fn ring_buffer_capacity_is_at_least_one() {
        let store = LogStore::new(0);
        store.push(line(Service::Api, "a"));
        store.push(line(Service::Api, "b"));
        assert_eq!(messages(&store.snapshot(None, None)), ["b"]);
    }

    #[test]
    fn snapshot_filters_by_service_and_limits_to_newest() {
        let store = LogStore::new(10);
        store.push(line(Service::Api, "a1"));
        store.push(line(Service::Worker, "w1"));
        store.push(line(Service::Api, "a2"));
        store.push(line(Service::Api, "a3"));

        assert_eq!(
            messages(&store.snapshot(Some(Service::Api), None)),
            ["a1", "a2", "a3"]
        );
        assert_eq!(
            messages(&store.snapshot(Some(Service::Api), Some(2))),
            ["a2", "a3"]
        );
        assert_eq!(messages(&store.snapshot(None, Some(1))), ["a3"]);
        assert!(store.snapshot(Some(Service::Db), None).is_empty());
        assert!(store.snapshot(None, Some(0)).is_empty());
    }

    #[test]
    fn push_publishes_to_subscribers() {
        let store = LogStore::new(2);
        let mut rx = store.subscribe();
        store.push(line(Service::Mcp, "live"));
        let got = rx.try_recv().unwrap();
        assert_eq!(got.message, "live");
        assert_eq!(got.seq, 1);
    }

    #[test]
    fn target_maps_to_service() {
        let cases = [
            ("knot_server::handlers", Service::Api),
            ("knot_server::handlers::repo", Service::Api),
            ("knot_server::handlers::search", Service::Api),
            ("knot_server::handlers::webhooks", Service::Webhook),
            ("knot_server::handlers::mcp", Service::Mcp),
            ("knot_server::worker", Service::Worker),
            ("knot_server::worker::plan", Service::Worker),
            ("knot_server::git", Service::Worker),
            ("knot_server::locking", Service::Worker),
            ("knot_server::scheduler", Service::Scheduler),
            ("knot_server::change_check", Service::Scheduler),
            ("knot_server::vector_check", Service::Scheduler),
            ("knot::pipeline", Service::Pipeline),
            ("knot::pipeline::runner", Service::Pipeline),
            // The [Progress] lines (knot 1.24.2, issue #45).
            (knot::pipeline::progress::PROGRESS_TARGET, Service::Pipeline),
            ("knot::db::graph", Service::Db),
            ("knot::db::vector", Service::Db),
            ("knot_server", Service::Other),
            ("knot_server::registry", Service::Other),
            ("knot_server::gitx", Service::Other),
            ("knot::pipelines", Service::Other),
            ("hyper::proto", Service::Other),
        ];
        for (target, expected) in cases {
            assert_eq!(Service::from_target(target), expected, "target {target}");
        }
    }

    #[test]
    fn service_names_round_trip() {
        for s in Service::ALL {
            assert_eq!(Service::parse(s.as_str()), Some(s));
        }
        assert_eq!(Service::parse("nope"), None);
        assert_eq!(Service::parse("API"), None);
    }

    #[test]
    fn layer_captures_message_fields_and_innermost_repo_id() {
        let store = Arc::new(LogStore::new(10));
        let subscriber =
            tracing_subscriber::registry().with(LogCaptureLayer::new(Arc::clone(&store)));
        tracing::subscriber::with_default(subscriber, || {
            let outer = tracing::info_span!("outer", repo_id = "outer-repo");
            let _o = outer.enter();
            let inner = tracing::info_span!("inner", repo_id = tracing::field::Empty);
            inner.record("repo_id", "inner-repo");
            let _i = inner.enter();
            tracing::warn!(target: "knot_server::worker", attempt = 2, "\x1b[1mhello\x1b[0m {}", "world");
        });
        tracing::subscriber::with_default(
            tracing_subscriber::registry().with(LogCaptureLayer::new(Arc::clone(&store))),
            || tracing::info!(target: "knot::db::graph", "no span"),
        );

        let lines = store.snapshot(None, None);
        assert_eq!(lines.len(), 2);
        let first = &lines[0];
        assert_eq!(first.level, "WARN");
        assert_eq!(first.service, Service::Worker);
        assert_eq!(first.target, "knot_server::worker");
        assert_eq!(first.repo_id.as_deref(), Some("inner-repo"));
        assert_eq!(first.message, "hello world attempt=2");
        assert!(first.timestamp.ends_with('Z') && first.timestamp.contains('.'));

        let second = &lines[1];
        assert_eq!(second.service, Service::Db);
        assert_eq!(second.repo_id, None);
        assert_eq!(second.message, "no span");
    }

    #[test]
    fn layer_honors_the_env_filter_in_front_of_it() {
        let store = Arc::new(LogStore::new(10));
        let subscriber = tracing_subscriber::registry()
            .with(tracing_subscriber::EnvFilter::new("info"))
            .with(LogCaptureLayer::new(Arc::clone(&store)));
        tracing::subscriber::with_default(subscriber, || {
            tracing::debug!("filtered out");
            tracing::info!("kept");
        });
        assert_eq!(messages(&store.snapshot(None, None)), ["kept"]);
    }

    #[test]
    fn strip_ansi_removes_escape_sequences() {
        assert_eq!(strip_ansi("plain"), "plain");
        assert_eq!(strip_ansi("\x1b[31;1mred\x1b[0m text"), "red text");
        assert_eq!(strip_ansi("a\x1b[2Kb"), "ab");
        assert_eq!(strip_ansi("ünïcode\x1b[0m✓"), "ünïcode✓");
        assert_eq!(strip_ansi("trailing\x1b"), "trailing");
    }

    #[test]
    fn timestamp_has_millisecond_precision() {
        let ts = now_iso8601_millis();
        // e.g. 2026-11-28T10:15:30.123Z
        assert_eq!(ts.len(), 24, "{ts}");
        assert_eq!(&ts[19..20], ".");
    }
}
