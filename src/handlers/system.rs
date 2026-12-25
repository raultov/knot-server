use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::models::AppState;

pub async fn favicon_handler() -> Response {
    const FAVICON_BYTES: &[u8] = include_bytes!("../../assets/favicon.png");

    Response::builder()
        .header("content-type", "image/png")
        .body(axum::body::Body::from(FAVICON_BYTES))
        .unwrap()
}

pub async fn graph_viewer_handler(State(state): State<Arc<AppState>>) -> Response {
    // The version is compile-time (a `LazyLock`), but the embedding model and
    // its dimension are resolved at startup, so they are substituted per
    // request from the running state.
    let html = GRAPH_VIEWER_HTML
        .replace("{{KNOT_EMBED_MODEL}}", &state.embed_model)
        .replace("{{KNOT_EMBED_DIM}}", &state.embed_dim.to_string());
    (
        StatusCode::OK,
        [("content-type", "text/html; charset=utf-8")],
        html,
    )
        .into_response()
}

const GRAPH_VIEWER_HTML_TEMPLATE: &str = include_str!("../../assets/graph-viewer.html");

static GRAPH_VIEWER_HTML: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    GRAPH_VIEWER_HTML_TEMPLATE
        .replace("{{KNOT_SERVER_VERSION}}", env!("CARGO_PKG_VERSION"))
        .replace(
            "{{KNOT_PROGRESS_TARGET}}",
            knot::pipeline::progress::PROGRESS_TARGET,
        )
});

pub async fn docs_handler() -> Response {
    const DOCS_HTML_TEMPLATE: &str = include_str!("../../assets/swagger-ui.html");
    static DOCS_HTML: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        DOCS_HTML_TEMPLATE.replace("{{KNOT_VERSION}}", env!("KNOT_VERSION"))
    });
    axum::response::Html(DOCS_HTML.as_str()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #91: 3d-force-graph renders the tooltip as HTML, and a file name
    /// or a version may hold markup.
    #[test]
    fn graph_viewer_escapes_every_value_of_the_tooltip() {
        let callback = GRAPH_VIEWER_HTML
            .split_once(".nodeLabel(")
            .and_then(|(_, rest)| rest.split_once(".nodeColor("))
            .map(|(callback, _)| callback)
            .expect("the viewer sets a tooltip");
        for value in [
            "n.fqn || n.name",
            "n.kind",
            "n.filePath",
            "n.startLine || '?'",
            "n.buildSystem",
            "n.version",
        ] {
            assert!(
                callback.contains(&format!("escapeHtml({value})")),
                "{value}"
            );
        }
        assert!(!callback.contains("+ n."), "{callback}");
        assert!(!callback.contains("+ (n.fqn"), "{callback}");
    }
}
