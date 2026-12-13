use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use std::sync::Arc;
use std::time::Duration;

use crate::models::AppState;

/// How long each store has to answer a health probe.
const STORE_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

#[utoipa::path(
    get,
    path = "/api/health",
    tag = "Health",
    responses(
        (status = 200, description = "Server healthy: Neo4j and Qdrant answer"),
        (status = 503, description = "Degraded: Neo4j or Qdrant does not answer; `neo4j_error` or `qdrant_error` says why"),
    ),
    description = "Check server health, uptime, queue capacity, and repository statistics. \
        Neo4j must answer `RETURN 1` and Qdrant must hold the server's collection, each within \
        3 seconds: `neo4j` and `qdrant` are `ok` or `error`, and with an error the answer is 503 \
        with `status` `degraded`.",
)]
pub async fn health_handler(State(state): State<Arc<AppState>>) -> Response {
    let (neo4j, qdrant) = tokio::join!(probe_neo4j(&state), probe_qdrant(&state));
    let mut health = server_stats(&state);
    let healthy = neo4j.is_ok() && qdrant.is_ok();
    health["status"] = (if healthy { "ok" } else { "degraded" }).into();
    record_probe(&mut health, "neo4j", neo4j);
    record_probe(&mut health, "qdrant", qdrant);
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
fn record_probe(health: &mut serde_json::Value, store: &str, probe: Result<(), String>) {
    match probe {
        Ok(()) => health[store] = "ok".into(),
        Err(reason) => {
            tracing::warn!("Health: {store} does not answer: {reason}");
            health[store] = "error".into();
            health[format!("{store}_error")] = reason.into();
        }
    }
}

/// Whether Neo4j answers `RETURN 1` with the server's credentials, on a
/// connection of its own.
async fn probe_neo4j(state: &AppState) -> Result<(), String> {
    let probe = async {
        let graph = neo4rs::Graph::new(&state.neo4j_uri, &state.neo4j_user, &state.neo4j_password)?;
        graph.run(neo4rs::query("RETURN 1")).await
    };
    match tokio::time::timeout(STORE_PROBE_TIMEOUT, probe).await {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(_) => Err(no_answer()),
    }
}

/// Whether Qdrant answers and holds the server's collection.
async fn probe_qdrant(state: &AppState) -> Result<(), String> {
    let probe = knot::db::vector::probe_collection_dim(&state.qdrant_url, &state.qdrant_collection);
    match tokio::time::timeout(STORE_PROBE_TIMEOUT, probe).await {
        Ok(Ok(Some(_))) => Ok(()),
        Ok(Ok(None)) => Err(format!(
            "collection '{}' does not exist",
            state.qdrant_collection
        )),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(_) => Err(no_answer()),
    }
}

fn no_answer() -> String {
    format!("no answer within {}s", STORE_PROBE_TIMEOUT.as_secs())
}
