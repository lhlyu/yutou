use std::fs;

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
fn prompt_loads_global_then_workdir_instructions_without_scanning_subdirectories() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let cwd = tmp.path().join("project");
    fs::create_dir_all(cwd.join("src")).unwrap();
    let session = Session::create(&home, &cwd, &config()).unwrap();
    fs::write(home.join("AGENTS.md"), "global rules {transcript_path}").unwrap();
    fs::write(cwd.join("AGENTS.md"), "project rules").unwrap();
    fs::write(cwd.join("src/AGENTS.md"), "nested rules").unwrap();
    fs::write(tmp.path().join("AGENTS.md"), "parent rules").unwrap();

    let prompt = session.prompt().unwrap();
    assert!(prompt.find("global rules").unwrap() < prompt.find("project rules").unwrap());
    assert!(prompt.contains(&format!(
        "<user_instructions path=\"{}\">\nglobal rules {{transcript_path}}\n</user_instructions>",
        home.join("AGENTS.md").display()
    )));
    assert!(prompt.contains(&format!(
        "<project_instructions path=\"{}\">\nproject rules\n</project_instructions>",
        session.meta.cwd.join("AGENTS.md").display()
    )));
    assert!(prompt.contains(&format!("cwd: {}", session.meta.cwd.display())));
    assert!(!prompt.contains("nested rules"));
    assert!(!prompt.contains("parent rules"));
    assert!(session.messages.is_empty());
    assert!(session.meta.title.is_empty());
}

#[test]
fn prompt_discovers_new_instructions_and_refreshes_them_between_requests() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let cwd = tmp.path().join("project");
    fs::create_dir(&cwd).unwrap();
    let session = Session::create(&home, &cwd, &config()).unwrap();
    assert!(!session.prompt().unwrap().contains("<project_instructions"));

    fs::write(home.join("AGENTS.md"), "global version one").unwrap();
    fs::write(cwd.join("AGENTS.md"), "project version one").unwrap();
    let first = session.prompt().unwrap();
    assert!(first.contains("global version one"));
    assert!(first.contains("project version one"));

    fs::write(home.join("AGENTS.md"), "global version two").unwrap();
    fs::write(cwd.join("AGENTS.md"), "project version two").unwrap();
    let next = session.prompt().unwrap();
    assert!(next.contains("global version two"));
    assert!(next.contains("project version two"));
    assert!(!next.contains("version one"));
    assert_eq!(next.matches("<user_instructions").count(), 1);
    assert_eq!(next.matches("<project_instructions").count(), 1);
}

#[test]
fn resumed_session_adds_progressive_rules_to_saved_prompt_using_its_workdir() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let cwd = tmp.path().join("project");
    let other = tmp.path().join("other");
    fs::create_dir(&cwd).unwrap();
    fs::create_dir(&other).unwrap();
    let session = Session::create(&home, &cwd, &config()).unwrap();
    let saved = "Custom old prompt: {transcript_path}";
    fs::write(session.dir.join("prompt.md"), saved).unwrap();
    fs::write(home.join("AGENTS.md"), "global rules").unwrap();
    fs::write(cwd.join("AGENTS.md"), "original project rules").unwrap();
    fs::write(other.join("AGENTS.md"), "other project rules").unwrap();
    let id = session.meta.id.clone();
    drop(session);

    let session = Session::open(&home, &id, &other).unwrap();
    let prompt = session.prompt().unwrap();
    assert!(prompt.starts_with(&format!(
        "Custom old prompt: {}",
        session.dir.join("transcript.json").display()
    )));
    assert!(prompt.contains("Before reading or modifying a file"));
    assert!(prompt.contains("global rules"));
    assert!(prompt.contains("original project rules"));
    assert!(!prompt.contains("other project rules"));
    assert_eq!(
        fs::read_to_string(session.dir.join("prompt.md")).unwrap(),
        saved
    );
    assert!(session.messages.is_empty());
}

#[cfg(unix)]
#[test]
fn prompt_injects_a_shared_instruction_file_only_once() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let cwd = tmp.path().join("project");
    fs::create_dir(&cwd).unwrap();
    let session = Session::create(&home, &cwd, &config()).unwrap();
    fs::write(home.join("AGENTS.md"), "shared rules").unwrap();
    std::os::unix::fs::symlink(home.join("AGENTS.md"), cwd.join("AGENTS.md")).unwrap();

    let prompt = session.prompt().unwrap();
    assert_eq!(prompt.matches("shared rules").count(), 1);
}

#[cfg(unix)]
#[test]
fn prompt_preserves_project_scope_when_instructions_are_symlinked() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let cwd = tmp.path().join("project");
    fs::create_dir(&cwd).unwrap();
    let session = Session::create(&home, &cwd, &config()).unwrap();
    let shared = tmp.path().join("shared-rules.md");
    fs::write(&shared, "project rules from a shared file").unwrap();
    std::os::unix::fs::symlink(&shared, cwd.join("AGENTS.md")).unwrap();

    let prompt = session.prompt().unwrap();
    assert!(prompt.contains(&format!(
        "<project_instructions path=\"{}\">\nproject rules from a shared file\n</project_instructions>",
        session.meta.cwd.join("AGENTS.md").display()
    )));
}

#[test]
fn prompt_reports_instruction_read_errors_with_the_source_path() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let cwd = tmp.path().join("project");
    fs::create_dir(&cwd).unwrap();
    let session = Session::create(&home, &cwd, &config()).unwrap();
    let path = cwd.join("AGENTS.md");
    fs::write(&path, [0xff]).unwrap();

    let error = session.prompt().unwrap_err();
    assert!(
        error
            .to_string()
            .contains(&path.canonicalize().unwrap().display().to_string())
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
