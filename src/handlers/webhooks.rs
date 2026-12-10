use axum::Json;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use std::sync::Arc;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::handlers::models::*;
use crate::models::AppState;
use crate::webhook::{Provider, WebhookAction, decide_webhook_action};

/// The largest webhook delivery accepted: GitHub caps payloads at 25 MB, and
/// axum's default of 2 MiB refused larger pushes with 413 (issue #41). The
/// body is read whole before its signature can be checked.
pub const WEBHOOK_BODY_LIMIT: usize = 25 * 1024 * 1024;

/// The webhook route, with its body limit ([`WEBHOOK_BODY_LIMIT`]).
pub fn webhook_routes() -> OpenApiRouter<Arc<AppState>> {
    OpenApiRouter::new()
        .routes(routes!(webhook_handler))
        .layer(DefaultBodyLimit::max(WEBHOOK_BODY_LIMIT))
}

#[utoipa::path(
    post,
    path = "/api/webhook/{id}",
    tag = "Webhooks",
    request_body(content_type = "application/json", description = "Raw webhook payload (validated via HMAC signature)"),
    params(
        ("id" = String, Path, description = "Repository ID"),
    ),
    responses(
        (status = 200, description = "Signature valid, but the event is not a push to the tracked branch (e.g. `ping`): nothing enqueued", body = serde_json::Value),
        (status = 202, description = "Push to the tracked branch: indexing job enqueued, already queued, or deferred until the running job ends", body = serde_json::Value),
        (status = 401, description = "Invalid or missing webhook signature, or no webhook secret configured", body = ErrorResponse),
        (status = 404, description = "Repository not found", body = ErrorResponse),
        (status = 413, description = "Body larger than 25 MiB (GitHub's payload cap)"),
        (status = 429, description = "Indexing queue is full", body = ErrorResponse),
    ),
    description = "Endpoint for Git provider webhooks (GitHub, GitLab, Bitbucket). Validates payload signatures and triggers incremental re-indexing on a push to the tracked branch (`refs/heads/<branch>`, or `refs/tags/<branch>` for a tag): GitHub `X-GitHub-Event: push`, GitLab `X-Gitlab-Event: Push Hook` / `Tag Push Hook`, Bitbucket `X-Event-Key: repo:push` with a `push.changes[].new.name` equal to the branch. Any other signed event (including GitHub's `ping`) returns 200 and enqueues nothing. A delivery without an event header still triggers a sync. An invalid signature returns 401 before the event is inspected.",
)]
#[tracing::instrument(
    name = "webhook",
    skip_all,
    fields(repo_id = %id, provider = tracing::field::Empty)
)]
pub async fn webhook_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // Check repo exists and get its webhook secret and tracked branch
    let (webhook_secret, branch) = {
        let mut registry = state.registry.lock().unwrap();
        match registry.get(&id) {
            Some(entry) => (
                entry.configured_webhook_secret().map(str::to_owned),
                entry.branch.clone(),
            ),
            None => {
                return error_response(
                    StatusCode::NOT_FOUND,
                    format!("Repository '{}' not found", id),
                );
            }
        }
    };

    let Some(secret) = webhook_secret else {
        return error_response(
            StatusCode::UNAUTHORIZED,
            "Webhook secret not configured for this repository",
        );
    };

    let provider = match validate_signature(&headers, &body, &secret) {
        Ok(provider) => provider,
        Err(response) => return response.into_response(),
    };

    let event = headers
        .get(provider.event_header())
        .and_then(|v| v.to_str().ok());
    match decide_webhook_action(provider, event, &body, &branch) {
        WebhookAction::Sync => enqueue_pull_job(&state, &id),
        WebhookAction::Ignore(message) => {
            tracing::info!("Webhook validated for '{}', {}", id, message);
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "message": message,
                    "repo_id": id
                })),
            )
                .into_response()
        }
    }
}

/// Validate the delivery's signature (GitLab token, GitHub or Bitbucket
/// HMAC) and return its provider, or the 401 response to send.
fn validate_signature(
    headers: &HeaderMap,
    body: &[u8],
    secret: &str,
) -> Result<Provider, HandlerError> {
    let span = tracing::Span::current();
    if let Some(token) = headers.get("X-Gitlab-Token").and_then(|v| v.to_str().ok()) {
        span.record("provider", "gitlab");
        if crate::webhook::validate_gitlab_token(token, secret) {
            return Ok(Provider::GitLab);
        }
        return Err(unauthorized("Invalid GitLab webhook token"));
    }

    if let Some(sig) = headers
        .get("X-Hub-Signature-256")
        .and_then(|v| v.to_str().ok())
    {
        span.record("provider", "github");
        if crate::webhook::validate_github_signature(sig, body, secret) {
            return Ok(Provider::GitHub);
        }
        return Err(unauthorized("Invalid GitHub webhook signature"));
    }

    if let Some(sig) = headers.get("X-Hub-Signature").and_then(|v| v.to_str().ok()) {
        span.record("provider", "bitbucket");
        if crate::webhook::validate_bitbucket_signature(sig, body, secret) {
            return Ok(Provider::Bitbucket);
        }
        return Err(unauthorized("Invalid Bitbucket webhook signature"));
    }

    Err(unauthorized(
        "Missing webhook signature header (X-Gitlab-Token, X-Hub-Signature-256, or X-Hub-Signature)",
    ))
}

fn unauthorized(message: &str) -> HandlerError {
    HandlerError::from(error_response(StatusCode::UNAUTHORIZED, message))
}

fn enqueue_pull_job(state: &Arc<AppState>, repo_id: &str) -> Response {
    let outcome = crate::jobs::request_job(state, repo_id, crate::models::JobKind::Pull);
    let message =
        match crate::handlers::indexing::job_outcome_message(&outcome, repo_id, "Indexing job") {
            Ok(message) => message,
            Err(e) => return e.into_response(),
        };
    tracing::info!("Webhook validated for '{}': {}", repo_id, message);
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "message": format!("Webhook received. {message}"),
            "repo_id": repo_id
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::tests_common::{create_test_state_with_rx, make_test_repo};
    use crate::models::{IndexJob, RepoStatus};
    use axum::http::HeaderValue;
    use tempfile::TempDir;

    const SECRET: &str = "s3cret";

    async fn state_with_repo() -> (
        TempDir,
        Arc<AppState>,
        tokio::sync::mpsc::Receiver<IndexJob>,
    ) {
        let dir = TempDir::new().unwrap();
        let (state, rx) = create_test_state_with_rx(dir.path()).await;
        let mut repo = make_test_repo("hooked", &dir.path().join("hooked"), RepoStatus::Indexed);
        repo.webhook_secret = Some(SECRET.into());
        state.registry.lock().unwrap().add_or_replace(repo).unwrap();
        (dir, state, rx)
    }

    /// Signed headers for `provider` delivering `event` with `body`.
    fn signed(provider: Provider, event: &str, body: &[u8]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let sig = format!(
            "sha256={}",
            hex::encode(crate::webhook::compute_hmac_sha256(SECRET, body))
        );
        match provider {
            Provider::GitHub => {
                headers.insert("X-Hub-Signature-256", HeaderValue::from_str(&sig).unwrap());
            }
            Provider::GitLab => {
                headers.insert("X-Gitlab-Token", HeaderValue::from_static(SECRET));
            }
            Provider::Bitbucket => {
                headers.insert("X-Hub-Signature", HeaderValue::from_str(&sig).unwrap());
            }
        }
        headers.insert(
            provider.event_header(),
            HeaderValue::from_str(event).unwrap(),
        );
        headers
    }

    async fn deliver(state: &Arc<AppState>, headers: HeaderMap, body: &[u8]) -> StatusCode {
        webhook_handler(
            State(state.clone()),
            Path("hooked".into()),
            headers,
            Bytes::copy_from_slice(body),
        )
        .await
        .status()
    }

    fn push_body(provider: Provider, branch: &str) -> Vec<u8> {
        let json = match provider {
            Provider::GitHub | Provider::GitLab => {
                serde_json::json!({"ref": format!("refs/heads/{branch}")})
            }
            Provider::Bitbucket => {
                serde_json::json!({"push": {"changes": [{"new": {"name": branch}}]}})
            }
        };
        json.to_string().into_bytes()
    }

    fn push_event(provider: Provider) -> &'static str {
        match provider {
            Provider::GitHub => "push",
            Provider::GitLab => "Push Hook",
            Provider::Bitbucket => "repo:push",
        }
    }

    /// Issue #16: for each provider, only a push to the tracked branch
    /// enqueues a job.
    #[tokio::test]
    async fn test_only_push_to_tracked_branch_enqueues() {
        for provider in [Provider::GitHub, Provider::GitLab, Provider::Bitbucket] {
            let (_dir, state, mut rx) = state_with_repo().await;
            let event = push_event(provider);

            let other = push_body(provider, "dev");
            let status = deliver(&state, signed(provider, event, &other), &other).await;
            assert_eq!(status, StatusCode::OK, "{provider:?} push to dev");

            let ping = br#"{"zen":"hi"}"#;
            let ping_event = match provider {
                Provider::GitHub => "ping",
                Provider::GitLab => "Merge Request Hook",
                Provider::Bitbucket => "pullrequest:created",
            };
            let status = deliver(&state, signed(provider, ping_event, ping), ping).await;
            assert_eq!(status, StatusCode::OK, "{provider:?} {ping_event}");
            assert!(rx.try_recv().is_err(), "{provider:?}: nothing enqueued yet");

            let tracked = push_body(provider, "main");
            let status = deliver(&state, signed(provider, event, &tracked), &tracked).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{provider:?} push to main");
            assert!(matches!(rx.try_recv(), Ok(IndexJob::Pull { .. })));
        }
    }

    #[tokio::test]
    async fn test_ignored_event_reports_why() {
        let (_dir, state, _rx) = state_with_repo().await;
        let body = br#"{"zen":"hi"}"#;
        let response = webhook_handler(
            State(state.clone()),
            Path("hooked".into()),
            signed(Provider::GitHub, "ping", body),
            Bytes::from_static(body),
        )
        .await;
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["message"], "event 'ping' ignored");
        assert_eq!(
            state.registry.lock().unwrap().get("hooked").unwrap().status,
            RepoStatus::Indexed
        );
    }

    #[tokio::test]
    async fn test_invalid_signature_is_rejected_before_the_event() {
        let (_dir, state, mut rx) = state_with_repo().await;
        let body = br#"{"zen":"hi"}"#;
        let mut headers = signed(Provider::GitHub, "ping", body);
        headers.insert("X-Hub-Signature-256", HeaderValue::from_static("sha256=00"));
        assert_eq!(
            deliver(&state, headers, body).await,
            StatusCode::UNAUTHORIZED
        );
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn test_missing_event_header_still_syncs() {
        let (_dir, state, mut rx) = state_with_repo().await;
        let body = push_body(Provider::GitLab, "dev");
        let mut headers = signed(Provider::GitLab, "Push Hook", &body);
        headers.remove("X-Gitlab-Event");
        assert_eq!(deliver(&state, headers, &body).await, StatusCode::ACCEPTED);
        assert!(matches!(rx.try_recv(), Ok(IndexJob::Pull { .. })));
    }

    /// Issue #17: a push during a running job is deferred, not reported as
    /// queued and later dropped.
    #[tokio::test]
    async fn test_push_during_running_job_is_deferred() {
        let (_dir, state, mut rx) = state_with_repo().await;
        state
            .registry
            .lock()
            .unwrap()
            .update_status("hooked", RepoStatus::Indexing)
            .unwrap();
        let body = push_body(Provider::GitHub, "main");
        let status = deliver(&state, signed(Provider::GitHub, "push", &body), &body).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(rx.try_recv().is_err());
        let entry = state
            .registry
            .lock()
            .unwrap()
            .get("hooked")
            .unwrap()
            .clone();
        assert_eq!(entry.status, RepoStatus::Indexing);
        assert!(entry.pending_job.is_some());
    }

    /// Issue #41: a signed push up to 25 MiB is accepted through the route;
    /// a larger body gets 413 before anything is enqueued.
    #[tokio::test]
    async fn test_route_accepts_pushes_up_to_the_body_limit() {
        use tower::util::ServiceExt;

        let (_dir, state, mut rx) = state_with_repo().await;
        let (router, api) = webhook_routes().split_for_parts();
        assert!(api.paths.paths.contains_key("/api/webhook/{id}"));
        let app = router.with_state(state);

        for (size, want) in [
            (3 * 1024 * 1024, StatusCode::ACCEPTED),
            (WEBHOOK_BODY_LIMIT + 1, StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let mut body = br#"{"ref":"refs/heads/main","pad":""#.to_vec();
            body.resize(size - 2, b'x');
            body.extend_from_slice(br#""}"#);
            let mut request = axum::http::Request::post("/api/webhook/hooked")
                .header("Content-Type", "application/json")
                .body(axum::body::Body::from(body.clone()))
                .unwrap();
            request
                .headers_mut()
                .extend(signed(Provider::GitHub, "push", &body));
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), want, "{size} bytes");
            rx.try_recv().ok();
        }
        assert!(rx.try_recv().is_err(), "the oversized push enqueued a job");
    }

    /// Issue #38: a blank secret stored by an earlier version is no secret:
    /// deliveries signed with it are refused like unsigned ones.
    #[tokio::test]
    async fn test_blank_stored_secret_refuses_deliveries_signed_with_it() {
        let (_dir, state, mut rx) = state_with_repo().await;
        let body = push_body(Provider::GitHub, "main");
        for blank in ["", " "] {
            let mut repo = state
                .registry
                .lock()
                .unwrap()
                .get("hooked")
                .unwrap()
                .clone();
            repo.webhook_secret = Some(blank.into());
            state.registry.lock().unwrap().add_or_replace(repo).unwrap();

            let sig = format!(
                "sha256={}",
                hex::encode(crate::webhook::compute_hmac_sha256(blank, &body))
            );
            let mut github = HeaderMap::new();
            github.insert("X-Hub-Signature-256", HeaderValue::from_str(&sig).unwrap());
            github.insert("X-GitHub-Event", HeaderValue::from_static("push"));
            let mut gitlab = HeaderMap::new();
            gitlab.insert("X-Gitlab-Token", HeaderValue::from_str(blank).unwrap());
            gitlab.insert("X-Gitlab-Event", HeaderValue::from_static("Push Hook"));
            for headers in [github, gitlab] {
                assert_eq!(
                    deliver(&state, headers, &body).await,
                    StatusCode::UNAUTHORIZED,
                    "{blank:?}"
                );
            }
        }
        assert!(rx.try_recv().is_err(), "no job may be enqueued");
    }
}
