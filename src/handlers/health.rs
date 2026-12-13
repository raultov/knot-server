use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::models::AppState;

/// How long each store has to answer a health probe.
const STORE_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Whether the last probe of each store failed, so that an outage is logged
/// when it starts and ends, not on every probe.
static NEO4J_DOWN: AtomicBool = AtomicBool::new(false);
static QDRANT_DOWN: AtomicBool = AtomicBool::new(false);

#[utoipa::path(
    get,
    path = "/api/health",
    tag = "Health",
    responses(
        (status = 200, description = "Server healthy: Neo4j and Qdrant answer"),
        (status = 503, description = "Degraded: Neo4j or Qdrant does not answer; `neo4j_error` or `qdrant_error` says why"),
    ),
    description = "Check server health, uptime, queue capacity, and repository statistics. \
        Neo4j must answer a query and Qdrant must hold the server's collection, each within \
        3 seconds: `neo4j` and `qdrant` are `ok` or `error`, and with an error the answer is 503 \
        with `status` `degraded`.",
)]
pub async fn health_handler(State(state): State<Arc<AppState>>) -> Response {
    let (neo4j, qdrant) = tokio::join!(probe_neo4j(&state), probe_qdrant(&state));
    let mut health = server_stats(&state);
    let healthy = neo4j.is_ok() && qdrant.is_ok();
    health["status"] = (if healthy { "ok" } else { "degraded" }).into();
    record_probe(&mut health, "neo4j", &NEO4J_DOWN, neo4j);
    record_probe(&mut health, "qdrant", &QDRANT_DOWN, qdrant);
    let code = if healthy {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(health)).into_response()
}

fn server_stats(state: &AppState) -> serde_json::Value {
    let mut registry = state.registry.lock().unwrap();
    let repos = registry.list();
    let count =
        |status: crate::models::RepoStatus| repos.iter().filter(|r| r.status == status).count();
    serde_json::json!({
        "uptime_seconds": state.start_time.elapsed().as_secs(),
        "queue_capacity": state.job_tx.capacity(),
        "repositories_total": repos.len(),
        "repositories_cloning": count(crate::models::RepoStatus::Cloning),
        "repositories_pulling": count(crate::models::RepoStatus::Pulling),
        "repositories_indexing": count(crate::models::RepoStatus::Indexing),
        "workspace_dir": state.workspace_dir,
        "metrics_endpoint": "/metrics",
        // Transparency: an operator must be able to tell from the API which
        // embedding model is answering, at which dimension and in which
        // Qdrant collection.
        "embed_model": state.embed_model,
        "embed_dim": state.embed_dim,
        "qdrant_collection": state.qdrant_collection,
    })
}

/// `<store>`: `ok` or `error`, and `<store>_error` with the reason.
fn record_probe(
    health: &mut serde_json::Value,
    store: &str,
    down: &AtomicBool,
    probe: Result<(), String>,
) {
    match probe {
        Ok(()) => {
            if down.swap(false, Ordering::Relaxed) {
                tracing::info!("Health: {store} answers again");
            }
            health[store] = "ok".into();
        }
        Err(reason) => {
            if !down.swap(true, Ordering::Relaxed) {
                tracing::warn!("Health: {store} does not answer: {reason}");
            }
            health[store] = "error".into();
            health[format!("{store}_error")] = reason.into();
        }
    }
}

/// Whether Neo4j answers a query on the server's own connection pool, the
/// one search and the worker use. The query looks up a `:Repository` node by
/// its unique name, one no repository has: the cheapest query knot's API
/// offers. A new connection per probe would log a pool's creation each time.
async fn probe_neo4j(state: &AppState) -> Result<(), String> {
    use knot::db::graph::RepoQueryExt as _;
    let probe = state.graph_db.find_repository_identity("");
    match tokio::time::timeout(STORE_PROBE_TIMEOUT, probe).await {
        Ok(result) => result.map(drop).map_err(|e| format!("{e:#}")),
        Err(_) => Err(no_answer()),
    }
}

/// Whether Qdrant answers and holds the server's collection.
async fn probe_qdrant(state: &AppState) -> Result<(), String> {
    let probe = knot::db::vector::probe_collection_dim(&state.qdrant_url, &state.qdrant_collection);
    match tokio::time::timeout(STORE_PROBE_TIMEOUT, probe).await {
        Ok(Ok(Some(_))) => Ok(()),
        Ok(Ok(None)) => Err(format!(
            "collection '{}' is missing, or has no single vector size",
            state.qdrant_collection
        )),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(_) => Err(no_answer()),
    }
}

fn no_answer() -> String {
    format!("no answer within {}s", STORE_PROBE_TIMEOUT.as_secs())
}
