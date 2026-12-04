use super::support::{assistant_call, config};
use serde_json::json;
use tempfile::TempDir;
use yutou::{
    provider::Message,
    session::{Session, validate},
};

#[test]
fn session_locks_repairs_pending_calls_and_preserves_invalid_edits() {
    let tmp = TempDir::new().unwrap();
    let mut session = Session::create(tmp.path(), tmp.path(), &config()).unwrap();
    let id = session.meta.id.clone();
    assert!(Session::open(tmp.path(), &id, tmp.path()).is_err());
    session.messages = vec![Message::text("user", "task"), assistant_call("c1", "pwd")];
    session.save().unwrap();
    drop(session);
    let mut session = Session::open(tmp.path(), &id, tmp.path()).unwrap();
    assert!(validate(&session.messages).unwrap().is_empty());
    assert_eq!(
        session.messages.last().unwrap().tool_call_id.as_deref(),
        Some("c1")
    );
    std::fs::write(session.dir.join("transcript.json"), "broken JSON").unwrap();
    assert!(session.reload().is_err());
    assert_eq!(
        std::fs::read_to_string(session.dir.join("transcript.json")).unwrap(),
        "broken JSON"
    );
}

#[test]
fn context_rejects_orphan_results_and_duplicate_ids() {
    assert!(validate(&[Message::tool("c1", "orphan".into())]).is_err());
    assert!(
        validate(&[
            assistant_call("c1", "pwd"),
            Message::tool("c1", "ok".into()),
            assistant_call("c1", "pwd")
        ])
        .is_err()
    );
    assert!(
        validate(&[
            assistant_call("c1", "pwd"),
            Message::text("user", "interleaved")
        ])
        .is_err()
    );
}

#[test]
fn config_rejects_credentials_in_urls_and_core_parameter_overrides() {
    let mut cfg = config();
    cfg.base_url = "https://user@example.test/v1".into();
    assert!(cfg.validate().is_err());
    cfg.base_url = "http://localhost/v1".into();
    cfg.request_extra.insert("messages".into(), json!([]));
    assert!(cfg.validate().is_err());
}
