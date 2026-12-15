use axum::Json;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::handlers::models::*;
use crate::models::AppState;
use crate::webhook::{Provider, WebhookAction, decide_webhook_action};

/// The largest webhook delivery accepted: GitHub caps payloads at 25 MB, and
/// axum's default of 2 MiB refused larger pushes with 413 (issue #41). The
/// body is read whole before its signature can be checked.
pub const WEBHOOK_BODY_LIMIT: usize = 25 * 1024 * 1024;

/// How many delivery bodies are read at once. Until its HMAC is checked, a
/// body is unauthenticated, and each may hold [`WEBHOOK_BODY_LIMIT`] of
/// memory; further deliveries wait for their turn.
const CONCURRENT_BODY_READS: usize = 4;

/// How long a delivery waits for its turn before it is answered 503, so that
/// clients holding every turn do not queue the others without end.
const TURN_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a delivery may take to send its body: GitHub gives up on a
/// delivery after 10 s anyway. The timeout frees the turn of a client that
/// stalls.
const BODY_READ_TIMEOUT: Duration = Duration::from_secs(10);

static BODY_READS: Semaphore = Semaphore::const_new(CONCURRENT_BODY_READS);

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
        (status = 408, description = "The body did not arrive within 10 s", body = ErrorResponse),
        (status = 413, description = "Body larger than 25 MiB (GitHub's payload cap)"),
        (status = 429, description = "Indexing queue is full", body = ErrorResponse),
        (status = 503, description = "Other deliveries held every turn to be read for 5 s", body = ErrorResponse),
    ),
    description = "Endpoint for Git provider webhooks (GitHub, GitLab, Bitbucket). Validates payload signatures and triggers incremental re-indexing on a push to the tracked ref: `refs/heads/<branch>` when the checkout tracks a branch, `refs/tags/<branch>` when it tracks a tag, either before the first clone, for a local source's mirror, or when the checkout cannot be read. GitHub `X-GitHub-Event: push`, GitLab `X-Gitlab-Event: Push Hook` / `Tag Push Hook`, Bitbucket `X-Event-Key: repo:push` with a `push.changes[].new` whose `name` is the branch and whose `type` (`branch` or `tag`), when given, is the tracked one. Any other signed event (including GitHub's `ping`) returns 200 and enqueues nothing. A delivery without an event header still triggers a sync. An invalid signature returns 401 before the event is inspected. A delivery for an unknown repository, one without a webhook secret, without a signature header or with a wrong GitLab token is refused before its body is read; bodies of up to 25 MiB are read 4 at a time: a delivery that waits 5 s for its turn answers 503, and one whose body has not arrived within 10 s answers 408.",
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
    request: Request,
) -> Response {
    // Check repo exists and get its webhook secret and tracked branch
    let (webhook_secret, repo) = {
        let mut registry = state.registry.lock().unwrap();
        match registry.get(&id) {
            Some(entry) => (
                entry.configured_webhook_secret().map(str::to_owned),
                entry.clone(),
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

    // What can be refused is refused before the body is read (issue #41).
    let credential = match check_credential(&headers, &secret) {
        Ok(credential) => credential,
        Err(response) => return response.into_response(),
    };
    let body = match read_body(request).await {
        Ok(body) => body,
        Err(response) => return response.into_response(),
    };
    let provider = match verify_credential(credential, &body, &secret) {
        Ok(provider) => provider,
        Err(response) => return response.into_response(),
    };

    let event = headers
        .get(provider.event_header())
        .and_then(|v| v.to_str().ok());
    let tracked = crate::git::tracked_kind_of(&repo).await;
    match decide_webhook_action(provider, event, &body, &repo.branch, tracked) {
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

/// The credential a delivery presents.
enum Credential<'a> {
    /// GitLab's token, already checked: it does not depend on the body.
    GitLabToken,
    /// GitHub's HMAC of the body.
    GitHubHmac(&'a str),
    /// Bitbucket's HMAC of the body.
    BitbucketHmac(&'a str),
}

/// Check what does not need the body: a credential header is present, and a
/// GitLab token is the secret. Returns what is left to check against the
/// body, or the 401 response to send.
fn check_credential<'a>(
    headers: &'a HeaderMap,
    secret: &str,
) -> Result<Credential<'a>, HandlerError> {
    let span = tracing::Span::current();
    if let Some(token) = headers.get("X-Gitlab-Token").and_then(|v| v.to_str().ok()) {
        span.record("provider", "gitlab");
        if crate::webhook::validate_gitlab_token(token, secret) {
            return Ok(Credential::GitLabToken);
        }
        return Err(unauthorized("Invalid GitLab webhook token"));
    }

    if let Some(sig) = headers
        .get("X-Hub-Signature-256")
        .and_then(|v| v.to_str().ok())
    {
        span.record("provider", "github");
        return Ok(Credential::GitHubHmac(sig));
    }

    if let Some(sig) = headers.get("X-Hub-Signature").and_then(|v| v.to_str().ok()) {
        span.record("provider", "bitbucket");
        return Ok(Credential::BitbucketHmac(sig));
    }

    Err(unauthorized(
        "Missing webhook signature header (X-Gitlab-Token, X-Hub-Signature-256, or X-Hub-Signature)",
    ))
}

/// Check `credential` against the delivery's body and return its provider,
/// or the 401 response to send.
fn verify_credential(
    credential: Credential<'_>,
    body: &[u8],
    secret: &str,
) -> Result<Provider, HandlerError> {
    match credential {
        Credential::GitLabToken => Ok(Provider::GitLab),
        Credential::GitHubHmac(sig)
            if crate::webhook::validate_github_signature(sig, body, secret) =>
        {
            Ok(Provider::GitHub)
        }
        Credential::GitHubHmac(_) => Err(unauthorized("Invalid GitHub webhook signature")),
        Credential::BitbucketHmac(sig)
            if crate::webhook::validate_bitbucket_signature(sig, body, secret) =>
        {
            Ok(Provider::Bitbucket)
        }
        Credential::BitbucketHmac(_) => Err(unauthorized("Invalid Bitbucket webhook signature")),
    }
}

/// Read the delivery's body, up to the route's limit ([`WEBHOOK_BODY_LIMIT`]),
/// [`CONCURRENT_BODY_READS`] at a time and within [`BODY_READ_TIMEOUT`].
async fn read_body(request: Request) -> Result<Bytes, HandlerError> {
    read_body_in_turn(&BODY_READS, request).await
}

/// [`read_body`], taking its turn from `turns`.
async fn read_body_in_turn(turns: &Semaphore, request: Request) -> Result<Bytes, HandlerError> {
    let Ok(Ok(_turn)) = tokio::time::timeout(TURN_TIMEOUT, turns.acquire()).await else {
        return Err(HandlerError::from(error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("{CONCURRENT_BODY_READS} webhook deliveries are being read; try again later"),
        )));
    };
    match tokio::time::timeout(BODY_READ_TIMEOUT, Bytes::from_request(request, &())).await {
        Ok(Ok(body)) => Ok(body),
        Ok(Err(rejection)) => Err(HandlerError::from(rejection.into_response())),
        Err(_) => Err(HandlerError::from(error_response(
            StatusCode::REQUEST_TIMEOUT,
            format!(
                "The webhook body did not arrive within {} s",
                BODY_READ_TIMEOUT.as_secs()
            ),
        ))),
    }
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
        deliver_body(
            state,
            "hooked",
            headers,
            axum::body::Body::from(body.to_vec()),
        )
        .await
    }

    async fn deliver_body(
        state: &Arc<AppState>,
        id: &str,
        headers: HeaderMap,
        body: axum::body::Body,
    ) -> StatusCode {
        webhook_handler(
            State(state.clone()),
            Path(id.into()),
            headers,
            Request::new(body),
        )
        .await
        .status()
    }

    /// A body that never arrives.
    fn stalled_body() -> axum::body::Body {
        axum::body::Body::from_stream(
            futures_util::stream::pending::<Result<Bytes, std::io::Error>>(),
        )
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

    /// Issue #58: once the repository is cloned on its branch, a push to a
    /// tag of the same name is ignored; before, either one syncs.
    #[tokio::test]
    async fn test_push_to_a_tag_named_like_the_tracked_branch_is_ignored() {
        let (dir, state, mut rx) = state_with_repo().await;
        let tag_push = serde_json::json!({"ref": "refs/tags/main"})
            .to_string()
            .into_bytes();
        let headers = || signed(Provider::GitHub, "push", &tag_push);
        assert_eq!(
            deliver(&state, headers(), &tag_push).await,
            StatusCode::ACCEPTED,
            "no checkout yet: the tracked ref is unknown"
        );
        assert!(matches!(rx.try_recv(), Ok(IndexJob::Pull { .. })));
        state
            .registry
            .lock()
            .unwrap()
            .update_status("hooked", RepoStatus::Indexed)
            .unwrap();

        let seed = dir.path().join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["commit", "-q", "--allow-empty", "-m", "c1"],
            &["clone", "-q", "-b", "main", ".", "../hooked"],
        ] {
            let status = std::process::Command::new("git")
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .current_dir(&seed)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        assert_eq!(deliver(&state, headers(), &tag_push).await, StatusCode::OK);
        assert!(rx.try_recv().is_err());
        let branch_push = push_body(Provider::GitHub, "main");
        let status = deliver(
            &state,
            signed(Provider::GitHub, "push", &branch_push),
            &branch_push,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(matches!(rx.try_recv(), Ok(IndexJob::Pull { .. })));
    }

    #[tokio::test]
    async fn test_ignored_event_reports_why() {
        let (_dir, state, _rx) = state_with_repo().await;
        let body = br#"{"zen":"hi"}"#;
        let response = webhook_handler(
            State(state.clone()),
            Path("hooked".into()),
            signed(Provider::GitHub, "ping", body),
            Request::new(axum::body::Body::from(&body[..])),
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

    /// Issue #41: a delivery for an unknown repository, for one without a
    /// secret, without a signature header or with a wrong GitLab token is
    /// refused without reading its body, which here never arrives.
    #[tokio::test]
    async fn test_unauthenticated_delivery_is_refused_before_its_body_is_read() {
        let (dir, state, mut rx) = state_with_repo().await;
        let bare = make_test_repo("bare", &dir.path().join("bare"), RepoStatus::Indexed);
        state.registry.lock().unwrap().add_or_replace(bare).unwrap();
        let mut wrong_token = HeaderMap::new();
        wrong_token.insert("X-Gitlab-Token", HeaderValue::from_static("guess"));
        let signed_push = signed(Provider::GitHub, "push", b"{}");

        for (id, headers, want) in [
            ("ghost", signed_push.clone(), StatusCode::NOT_FOUND),
            ("bare", signed_push, StatusCode::UNAUTHORIZED),
            ("hooked", HeaderMap::new(), StatusCode::UNAUTHORIZED),
            ("hooked", wrong_token, StatusCode::UNAUTHORIZED),
        ] {
            let delivery = deliver_body(&state, id, headers, stalled_body());
            let status = tokio::time::timeout(std::time::Duration::from_secs(5), delivery)
                .await
                .unwrap_or_else(|_| panic!("the delivery for '{id}' waited for its body"));
            assert_eq!(status, want, "{id}");
        }
        assert!(rx.try_recv().is_err());
    }

    /// Issue #41: a body that stalls gives its turn up after the timeout.
    #[tokio::test(start_paused = true)]
    async fn test_stalled_body_times_out() {
        let (_dir, state, mut rx) = state_with_repo().await;
        let headers = signed(Provider::GitHub, "push", b"{}");
        let status = deliver_body(&state, "hooked", headers, stalled_body()).await;
        assert_eq!(status, StatusCode::REQUEST_TIMEOUT);
        assert!(rx.try_recv().is_err());

        let turns = Semaphore::new(1);
        let stalled = read_body_in_turn(&turns, Request::new(stalled_body())).await;
        assert_eq!(
            stalled.unwrap_err().into_response().status(),
            StatusCode::REQUEST_TIMEOUT
        );
        assert_eq!(
            turns.available_permits(),
            1,
            "the stalled read kept its turn"
        );
    }

    /// Issue #41: while other deliveries hold every turn, a delivery waits
    /// for one only so long, then answers 503; it gets the next free turn.
    #[tokio::test(start_paused = true)]
    async fn test_delivery_waits_for_a_turn_only_so_long() {
        let turns = Semaphore::new(1);
        let held = turns.acquire().await.unwrap();
        let body = || Request::new(axum::body::Body::from("{}"));
        let waited = read_body_in_turn(&turns, body()).await;
        assert_eq!(
            waited.unwrap_err().into_response().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        drop(held);
        assert_eq!(&read_body_in_turn(&turns, body()).await.unwrap()[..], b"{}");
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
