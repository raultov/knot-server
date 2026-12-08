//! Server log viewer endpoints backing the `/graph` logs panel.
//!
//! These handlers must never call a `tracing` macro: every log line they
//! produced would be captured and streamed back to the viewer, which then
//! triggers more requests (a feedback loop). `/api/logs` is also skipped by
//! `telemetry::trace_http`, so it opens no span.

use std::convert::Infallible;
use std::sync::Arc;

use axum::Json;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::{Stream, StreamExt as _};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use utoipa::{IntoParams, ToSchema};

use super::models::error_response;
use crate::log_buffer::{LogLine, LogStore, Service};

#[derive(Debug, Deserialize, IntoParams)]
pub struct LogsParams {
    /// Only lines of this service: `api`, `webhook`, `mcp`, `worker`,
    /// `scheduler`, `pipeline`, `db` or `other`. Omit for every line.
    #[param(example = "worker")]
    pub service: Option<String>,
    /// Keep only the newest `limit` matching lines. Omit for the whole buffer.
    #[param(example = 200)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct LogsStreamParams {
    /// Only lines of this service: `api`, `webhook`, `mcp`, `worker`,
    /// `scheduler`, `pipeline`, `db` or `other`. Omit for every line.
    #[param(example = "worker")]
    pub service: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LogsResponse {
    /// Buffered lines, oldest first.
    pub lines: Vec<LogLine>,
}

/// `None` for an omitted service, `Err` (a 400 response) for an unknown one.
fn parse_service(service: Option<&str>) -> Result<Option<Service>, Box<Response>> {
    let Some(name) = service else {
        return Ok(None);
    };
    Service::parse(name).map(Some).ok_or_else(|| {
        let known: Vec<&str> = Service::ALL.iter().map(|s| s.as_str()).collect();
        Box::new(error_response(
            StatusCode::BAD_REQUEST,
            format!(
                "Unknown service '{name}'. Expected one of: {}",
                known.join(", ")
            ),
        ))
    })
}

#[utoipa::path(
    get,
    path = "/api/logs",
    tag = "Logs",
    params(LogsParams),
    responses(
        (status = 200, description = "Buffered server log lines, oldest first", body = LogsResponse),
        (status = 400, description = "Unknown service", body = super::models::ErrorResponse),
    ),
    description = "Recent server log lines kept in memory (`KNOT_SERVER_LOG_BUFFER_LINES`, default 2000), oldest first. Only lines the `RUST_LOG` filter lets through are kept. Logs include repository URLs, local paths and git error output: do not expose this endpoint publicly.",
)]
pub async fn logs_handler(Query(params): Query<LogsParams>) -> Response {
    logs_response(crate::log_buffer::global(), &params)
}

fn logs_response(store: &LogStore, params: &LogsParams) -> Response {
    let service = match parse_service(params.service.as_deref()) {
        Ok(s) => s,
        Err(e) => return *e,
    };
    let lines = store.snapshot(service, params.limit);
    (StatusCode::OK, Json(LogsResponse { lines })).into_response()
}

#[utoipa::path(
    get,
    path = "/api/logs/stream",
    tag = "Logs",
    params(LogsStreamParams),
    responses(
        (status = 200, description = "Server-Sent Events stream; each `data` is one JSON log line", content_type = "text/event-stream", body = LogLine),
        (status = 400, description = "Unknown service", body = super::models::ErrorResponse),
    ),
    description = "New server log lines as Server-Sent Events, starting from the moment of the request (fetch `GET /api/logs` for the buffered ones; `seq` lets a client merge both without duplicates). A client that falls too far behind skips the lines it missed. Do not expose this endpoint publicly.",
)]
pub async fn logs_stream_handler(Query(params): Query<LogsStreamParams>) -> Response {
    let service = match parse_service(params.service.as_deref()) {
        Ok(s) => s,
        Err(e) => return *e,
    };
    let events = live_lines(crate::log_buffer::global(), service)
        .filter_map(|line| async move { serde_json::to_string(&*line).ok() })
        .map(|json| Ok::<_, Infallible>(Event::default().data(json)));
    Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Live lines of `store`, restricted to `service` when given, until the
/// store closes its streams at shutdown.
fn live_lines(
    store: &LogStore,
    service: Option<Service>,
) -> impl Stream<Item = Arc<LogLine>> + use<> {
    filtered_stream(store.subscribe(), service).take_until(store.streams_closed())
}

/// Live lines from `rx`, restricted to `service` when given. Lines missed
/// because the receiver lagged are skipped; the stream ends when the store
/// is dropped.
fn filtered_stream(
    rx: broadcast::Receiver<Arc<LogLine>>,
    service: Option<Service>,
) -> impl Stream<Item = Arc<LogLine>> {
    futures_util::stream::unfold(rx, move |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(line) if service.is_none_or(|s| line.service == s) => return Some((line, rx)),
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return None,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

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

    async fn body_json(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn params(service: Option<&str>, limit: Option<usize>) -> LogsParams {
        LogsParams {
            service: service.map(str::to_owned),
            limit,
        }
    }

    fn filled_store() -> LogStore {
        let store = LogStore::new(10);
        store.push(line(Service::Api, "a1"));
        store.push(line(Service::Worker, "w1"));
        store.push(line(Service::Api, "a2"));
        store
    }

    fn json_messages(json: &serde_json::Value) -> Vec<&str> {
        json["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["message"].as_str().unwrap())
            .collect()
    }

    #[tokio::test]
    async fn logs_without_service_returns_every_line_oldest_first() {
        let response = logs_response(&filled_store(), &params(None, None));
        assert_eq!(response.status(), StatusCode::OK);
        let json = body_json(response).await;
        assert_eq!(json_messages(&json), ["a1", "w1", "a2"]);
        assert_eq!(json["lines"][1]["service"], "worker");
    }

    #[tokio::test]
    async fn logs_filters_by_service_and_limit() {
        let store = filled_store();
        let json = body_json(logs_response(&store, &params(Some("api"), None))).await;
        assert_eq!(json_messages(&json), ["a1", "a2"]);

        let json = body_json(logs_response(&store, &params(Some("api"), Some(1)))).await;
        assert_eq!(json_messages(&json), ["a2"]);

        let json = body_json(logs_response(&store, &params(Some("db"), None))).await;
        assert!(json_messages(&json).is_empty());
    }

    #[tokio::test]
    async fn logs_rejects_unknown_service() {
        let response = logs_response(&filled_store(), &params(Some("bogus"), None));
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let json = body_json(response).await;
        let error = json["error"].as_str().unwrap();
        assert!(
            error.contains("bogus") && error.contains("worker"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn stream_rejects_unknown_service() {
        let response = logs_stream_handler(Query(LogsStreamParams {
            service: Some("bogus".into()),
        }))
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn stream_is_served_as_event_stream() {
        let response = logs_stream_handler(Query(LogsStreamParams { service: None })).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get("content-type").unwrap(),
            "text/event-stream"
        );
    }

    #[tokio::test]
    async fn stream_delivers_only_the_filtered_service() {
        let store = LogStore::new(10);
        let stream = filtered_stream(store.subscribe(), Some(Service::Worker));
        let mut stream = std::pin::pin!(stream);
        store.push(line(Service::Api, "other service"));
        store.push(line(Service::Worker, "matching"));

        let got = tokio::time::timeout(Duration::from_secs(1), stream.next())
            .await
            .expect("matching line must arrive")
            .unwrap();
        assert_eq!(got.message, "matching");
        assert_eq!(got.seq, 2);

        drop(store);
        assert!(
            stream.next().await.is_none(),
            "stream ends with the store, the api line was never delivered"
        );
    }

    #[tokio::test]
    async fn stream_without_service_delivers_everything() {
        let store = LogStore::new(10);
        let mut stream = std::pin::pin!(filtered_stream(store.subscribe(), None));
        store.push(line(Service::Api, "a"));
        store.push(line(Service::Db, "d"));
        assert_eq!(stream.next().await.unwrap().message, "a");
        assert_eq!(stream.next().await.unwrap().message, "d");
    }

    #[tokio::test]
    async fn stream_skips_lagged_lines() {
        let store = LogStore::new(10);
        let mut stream = std::pin::pin!(filtered_stream(store.subscribe(), None));
        // Overflow the broadcast channel so the receiver lags.
        for i in 0..2000 {
            store.push(line(Service::Api, &format!("m{i}")));
        }
        let first = stream.next().await.unwrap();
        assert!(first.seq > 1, "the oldest lines were skipped");
        assert_eq!(stream.next().await.unwrap().seq, first.seq + 1);
    }

    #[tokio::test]
    async fn live_lines_end_when_the_store_closes_its_streams() {
        let store = LogStore::new(10);
        let mut stream = std::pin::pin!(live_lines(&store, None));
        store.push(line(Service::Api, "before"));
        assert_eq!(stream.next().await.unwrap().message, "before");

        store.close_streams();
        store.push(line(Service::Api, "after"));
        let end = tokio::time::timeout(Duration::from_secs(1), stream.next())
            .await
            .expect("the stream must end without waiting for more lines");
        assert!(end.is_none(), "no line is delivered once closed");

        let mut late = std::pin::pin!(live_lines(&store, Some(Service::Api)));
        store.push(line(Service::Api, "late"));
        assert!(
            late.next().await.is_none(),
            "a stream opened after the close ends at once"
        );
        assert_eq!(store.snapshot(None, None).len(), 3, "lines are still kept");
    }

    #[tokio::test]
    async fn live_lines_without_a_close_wait_for_lines() {
        let store = LogStore::new(10);
        let mut stream = std::pin::pin!(live_lines(&store, None));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), stream.next())
                .await
                .is_err(),
            "an idle open stream stays open"
        );
    }
}
