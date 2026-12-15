use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::git::TrackedKind;

type HmacSha256 = Hmac<Sha256>;

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut result = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        result |= x ^ y;
    }
    result == 0
}

pub fn validate_gitlab_token(header_value: &str, secret: &str) -> bool {
    let header_bytes = header_value.as_bytes();
    let secret_bytes = secret.as_bytes();
    constant_time_eq(header_bytes, secret_bytes)
}

fn validate_prefixed_hmac_sha256(header: &str, body: &[u8], secret: &str, prefix: &str) -> bool {
    if header.len() < prefix.len() || !header.starts_with(prefix) {
        return false;
    }

    let signature_hex = &header[prefix.len()..];
    let expected = match hex::decode(signature_hex) {
        Ok(v) => v,
        Err(_) => return false,
    };

    let mut mac = match HmacSha256::new_from_slice(secret.as_bytes()) {
        Ok(m) => m,
        Err(_) => return false,
    };
    mac.update(body);
    let computed = mac.finalize().into_bytes();

    constant_time_eq(&computed, &expected)
}

pub fn validate_github_signature(header: &str, body: &[u8], secret: &str) -> bool {
    validate_prefixed_hmac_sha256(header, body, secret, "sha256=")
}

pub fn validate_bitbucket_signature(header: &str, body: &[u8], secret: &str) -> bool {
    validate_prefixed_hmac_sha256(header, body, secret, "sha256=")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    GitHub,
    GitLab,
    Bitbucket,
}

impl Provider {
    /// The header naming the event type of a delivery.
    pub fn event_header(self) -> &'static str {
        match self {
            Self::GitHub => "X-GitHub-Event",
            Self::GitLab => "X-Gitlab-Event",
            Self::Bitbucket => "X-Event-Key",
        }
    }
}

/// What to do with a delivery whose signature is valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookAction {
    Sync,
    /// Nothing to sync; the message says why.
    Ignore(String),
}

/// Sync only for a push to the tracked ref: `refs/heads/<branch>` when the
/// checkout `tracked` a branch, `refs/tags/<branch>` when it tracked a tag,
/// either when that is unknown (no checkout yet). A delivery without an event
/// header syncs, as before event filtering existed, and so does a push whose
/// payload cannot be read, so a push is never lost.
pub fn decide_webhook_action(
    provider: Provider,
    event: Option<&str>,
    body: &[u8],
    branch: &str,
    tracked: Option<TrackedKind>,
) -> WebhookAction {
    let Some(event) = event else {
        return WebhookAction::Sync;
    };
    let is_push = match provider {
        Provider::GitHub => event == "push",
        Provider::GitLab => event == "Push Hook" || event == "Tag Push Hook",
        Provider::Bitbucket => event == "repo:push",
    };
    if !is_push {
        return WebhookAction::Ignore(format!("event '{event}' ignored"));
    }
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(body) else {
        return WebhookAction::Sync;
    };
    let pushed = match provider {
        Provider::GitHub | Provider::GitLab => match payload.get("ref").and_then(|r| r.as_str()) {
            Some(r) => vec![r.to_string()],
            None => return WebhookAction::Sync,
        },
        Provider::Bitbucket => match bitbucket_pushed_refs(&payload) {
            Some(refs) => refs,
            None => return WebhookAction::Sync,
        },
    };
    let heads = format!("refs/heads/{branch}");
    let tags = format!("refs/tags/{branch}");
    let is_tracked = |r: &str| match tracked {
        // A Bitbucket change of unknown type is reported by its name alone.
        _ if provider == Provider::Bitbucket && r == branch => true,
        Some(TrackedKind::Branch) => r == heads,
        Some(TrackedKind::Tag) => r == tags,
        None => r == heads || r == tags,
    };
    if pushed.iter().any(|r| is_tracked(r)) {
        return WebhookAction::Sync;
    }
    let tracked_ref = match tracked {
        Some(TrackedKind::Branch) => heads.as_str(),
        Some(TrackedKind::Tag) => tags.as_str(),
        None => branch,
    };
    WebhookAction::Ignore(format!(
        "push to '{}' ignored: the repository tracks '{tracked_ref}'",
        pushed.join("', '")
    ))
}

/// The refs a Bitbucket push updated, from `push.changes[].new`: its `name`,
/// as `refs/heads/<name>` or `refs/tags/<name>` when its `type` is `branch`
/// or `tag`. `new` is null for a deleted ref. `None` when there is no list.
fn bitbucket_pushed_refs(payload: &serde_json::Value) -> Option<Vec<String>> {
    let changes = payload.pointer("/push/changes")?.as_array()?;
    let refs = changes
        .iter()
        .filter_map(|c| {
            let name = c.pointer("/new/name")?.as_str()?;
            Some(match c.pointer("/new/type").and_then(|t| t.as_str()) {
                Some("branch") => format!("refs/heads/{name}"),
                Some("tag") => format!("refs/tags/{name}"),
                _ => name.to_string(),
            })
        })
        .collect();
    Some(refs)
}

#[cfg(test)]
pub fn compute_hmac_sha256(secret: &str, body: &[u8]) -> Vec<u8> {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC can take key of any size");
    mac.update(body);
    mac.finalize().into_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gitlab_token_validation_success() {
        let secret = "my-webhook-secret";
        let header_value = "my-webhook-secret";
        assert!(validate_gitlab_token(header_value, secret));
    }

    #[test]
    fn test_gitlab_token_validation_failure() {
        let secret = "my-webhook-secret";
        let header_value = "wrong-token";
        assert!(!validate_gitlab_token(header_value, secret));
    }

    #[test]
    fn test_gitlab_token_empty_secret() {
        assert!(!validate_gitlab_token("anything", ""));
        assert!(!validate_gitlab_token("", "secret"));
    }

    #[test]
    fn test_github_hmac_sha256_validation_success() {
        let secret = "my-secret";
        let body = b"payload-body";
        let signature = compute_hmac_sha256(secret, body);
        let header = format!("sha256={}", hex::encode(&signature));
        assert!(validate_github_signature(&header, body, secret));
    }

    #[test]
    fn test_github_hmac_sha256_validation_failure() {
        let secret = "my-secret";
        let body = b"payload-body";
        let header = "sha256=0000000000000000000000000000000000000000000000000000000000000000";
        assert!(!validate_github_signature(header, body, secret));
    }

    #[test]
    fn test_github_validation_rejects_malformed_header() {
        let secret = "my-secret";
        let body = b"payload-body";
        assert!(!validate_github_signature(
            "not-a-valid-header",
            body,
            secret
        ));
        assert!(!validate_github_signature("sha256=", body, secret));
        assert!(!validate_github_signature("sha256=nothex", body, secret));
    }

    #[test]
    fn test_bitbucket_hmac_sha256_validation_success() {
        let secret = "bb-secret";
        let body = b"bitbucket-payload";
        let signature = compute_hmac_sha256(secret, body);
        let header = format!("sha256={}", hex::encode(&signature));
        assert!(validate_bitbucket_signature(&header, body, secret));
    }

    #[test]
    fn test_bitbucket_hmac_sha256_validation_failure() {
        let secret = "bb-secret";
        let body = b"bitbucket-payload";
        let header = "sha256=deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef";
        assert!(!validate_bitbucket_signature(header, body, secret));
    }

    fn decide(provider: Provider, event: Option<&str>, body: serde_json::Value) -> WebhookAction {
        decide_tracking(provider, event, body, None)
    }

    fn decide_tracking(
        provider: Provider,
        event: Option<&str>,
        body: serde_json::Value,
        tracked: Option<TrackedKind>,
    ) -> WebhookAction {
        decide_webhook_action(
            provider,
            event,
            body.to_string().as_bytes(),
            "main",
            tracked,
        )
    }

    /// Issue #58: once the checkout is known to track the branch `main`, a
    /// push to the tag `main` is ignored, and the other way round.
    #[test]
    fn test_push_to_the_other_kind_of_ref_is_ignored() {
        use TrackedKind::{Branch, Tag};
        let heads = serde_json::json!({"ref": "refs/heads/main"});
        let tags = serde_json::json!({"ref": "refs/tags/main"});
        for (provider, event, body) in [
            (Provider::GitHub, "push", &heads),
            (Provider::GitHub, "push", &tags),
            (Provider::GitLab, "Push Hook", &heads),
            (Provider::GitLab, "Tag Push Hook", &tags),
        ] {
            let pushed = body["ref"].as_str().unwrap();
            let (kind, other, other_ref) = if pushed == "refs/heads/main" {
                (Branch, Tag, "refs/tags/main")
            } else {
                (Tag, Branch, "refs/heads/main")
            };
            assert_eq!(
                decide_tracking(provider, Some(event), body.clone(), Some(kind)),
                WebhookAction::Sync,
                "{provider:?} {pushed}"
            );
            assert_eq!(
                decide_tracking(provider, Some(event), body.clone(), Some(other)),
                WebhookAction::Ignore(format!(
                    "push to '{pushed}' ignored: the repository tracks '{other_ref}'"
                )),
                "{provider:?} {pushed}"
            );
        }
    }

    /// Issue #58: a Bitbucket change names its ref's type; one without a type
    /// is matched by name alone.
    #[test]
    fn test_bitbucket_push_filters_on_the_ref_type() {
        let change = |kind: Option<&str>| {
            let mut new = serde_json::json!({"name": "main"});
            if let Some(kind) = kind {
                new["type"] = kind.into();
            }
            serde_json::json!({"push": {"changes": [{"new": new}]}})
        };
        let decide_bb =
            |body, tracked| decide_tracking(Provider::Bitbucket, Some("repo:push"), body, tracked);
        assert_eq!(
            decide_bb(change(Some("tag")), Some(TrackedKind::Branch)),
            WebhookAction::Ignore(
                "push to 'refs/tags/main' ignored: the repository tracks 'refs/heads/main'".into()
            )
        );
        assert_eq!(
            decide_bb(change(Some("branch")), Some(TrackedKind::Tag)),
            WebhookAction::Ignore(
                "push to 'refs/heads/main' ignored: the repository tracks 'refs/tags/main'".into()
            )
        );
        for (kind, tracked) in [
            (Some("branch"), Some(TrackedKind::Branch)),
            (Some("tag"), Some(TrackedKind::Tag)),
            (Some("tag"), None),
            (Some("branch"), None),
            (None, Some(TrackedKind::Tag)),
        ] {
            assert_eq!(
                decide_bb(change(kind), tracked),
                WebhookAction::Sync,
                "{kind:?} {tracked:?}"
            );
        }
        let mixed = serde_json::json!({"push": {"changes": [
            {"new": null},
            {"new": {"name": "main", "type": "tag"}},
            {"new": {"name": "main", "type": "branch"}}
        ]}});
        assert_eq!(
            decide_bb(mixed, Some(TrackedKind::Branch)),
            WebhookAction::Sync
        );
    }

    #[test]
    fn test_github_push_to_tracked_branch_syncs() {
        let body = serde_json::json!({"ref": "refs/heads/main"});
        assert_eq!(
            decide(Provider::GitHub, Some("push"), body),
            WebhookAction::Sync
        );
    }

    #[test]
    fn test_github_push_to_tracked_tag_syncs() {
        let body = serde_json::json!({"ref": "refs/tags/main"});
        assert_eq!(
            decide(Provider::GitHub, Some("push"), body),
            WebhookAction::Sync
        );
    }

    #[test]
    fn test_github_push_to_other_branch_is_ignored() {
        let body = serde_json::json!({"ref": "refs/heads/dev"});
        let action = decide(Provider::GitHub, Some("push"), body);
        assert_eq!(
            action,
            WebhookAction::Ignore(
                "push to 'refs/heads/dev' ignored: the repository tracks 'main'".into()
            )
        );
    }

    #[test]
    fn test_github_ping_and_other_events_are_ignored() {
        let body = serde_json::json!({"zen": "Keep it logically awesome."});
        assert_eq!(
            decide(Provider::GitHub, Some("ping"), body.clone()),
            WebhookAction::Ignore("event 'ping' ignored".into())
        );
        assert_eq!(
            decide(Provider::GitHub, Some("issues"), body),
            WebhookAction::Ignore("event 'issues' ignored".into())
        );
    }

    #[test]
    fn test_missing_event_header_syncs() {
        let body = serde_json::json!({"ref": "refs/heads/dev"});
        for provider in [Provider::GitHub, Provider::GitLab, Provider::Bitbucket] {
            assert_eq!(decide(provider, None, body.clone()), WebhookAction::Sync);
        }
    }

    #[test]
    fn test_unreadable_push_payload_syncs() {
        let action = decide_webhook_action(
            Provider::GitHub,
            Some("push"),
            b"payload=%7B",
            "main",
            Some(TrackedKind::Tag),
        );
        assert_eq!(action, WebhookAction::Sync);
    }

    #[test]
    fn test_gitlab_push_hook_filters_on_ref() {
        let main = serde_json::json!({"ref": "refs/heads/main"});
        let dev = serde_json::json!({"ref": "refs/heads/dev"});
        let tag = serde_json::json!({"ref": "refs/tags/main"});
        assert_eq!(
            decide(Provider::GitLab, Some("Push Hook"), main),
            WebhookAction::Sync
        );
        assert_eq!(
            decide(Provider::GitLab, Some("Tag Push Hook"), tag),
            WebhookAction::Sync
        );
        assert!(matches!(
            decide(Provider::GitLab, Some("Push Hook"), dev),
            WebhookAction::Ignore(_)
        ));
    }

    #[test]
    fn test_gitlab_non_push_events_are_ignored() {
        let body = serde_json::json!({"object_kind": "merge_request"});
        assert_eq!(
            decide(Provider::GitLab, Some("Merge Request Hook"), body),
            WebhookAction::Ignore("event 'Merge Request Hook' ignored".into())
        );
    }

    #[test]
    fn test_bitbucket_push_filters_on_changes() {
        let main = serde_json::json!({"push": {"changes": [
            {"new": {"name": "dev", "type": "branch"}},
            {"new": {"name": "main", "type": "branch"}}
        ]}});
        let dev = serde_json::json!({"push": {"changes": [
            {"new": {"name": "dev", "type": "branch"}},
            {"new": null}
        ]}});
        assert_eq!(
            decide(Provider::Bitbucket, Some("repo:push"), main),
            WebhookAction::Sync
        );
        assert_eq!(
            decide(Provider::Bitbucket, Some("repo:push"), dev),
            WebhookAction::Ignore(
                "push to 'refs/heads/dev' ignored: the repository tracks 'main'".into()
            )
        );
    }

    #[test]
    fn test_bitbucket_non_push_events_are_ignored() {
        let body = serde_json::json!({"pullrequest": {}});
        assert_eq!(
            decide(Provider::Bitbucket, Some("pullrequest:created"), body),
            WebhookAction::Ignore("event 'pullrequest:created' ignored".into())
        );
    }

    #[test]
    fn test_constant_time_eq() {
        assert!(constant_time_eq(b"hello", b"hello"));
        assert!(!constant_time_eq(b"hello", b"world"));
        assert!(!constant_time_eq(b"hello", b"hello!"));
    }
}
