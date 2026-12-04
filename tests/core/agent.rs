use super::support::{Mock, assistant_call, chat, config};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use yutou::{agent::Agent, config::Config, provider::Message, session::Session};

#[tokio::test]
async fn agent_executes_tools_updates_context_and_resumes() {
    let tmp = TempDir::new().unwrap();
    let server = Mock::new(vec![
        (
            "application/json",
            chat(&assistant_call(
                "c1",
                "printf '你好 yutou' > result.txt; cat result.txt",
            ))
            .to_string(),
        ),
        (
            "application/json",
            chat(&Message::text("assistant", "done")).to_string(),
        ),
    ]);
    let cfg = Config {
        base_url: server.url.clone(),
        ..config()
    };
    let session = Session::create(tmp.path(), tmp.path(), &cfg).unwrap();
    let id = session.meta.id.clone();
    let mut agent = Agent { cfg, session };
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    agent
        .run("write a file", &tx, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("result.txt")).unwrap(),
        "你好 yutou"
    );
    let first = server.request();
    assert!(
        first["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("transcript.json")
    );
    let second = server.request();
    assert_eq!(second["messages"][3]["role"], "tool");
    assert!(
        second["messages"][3]["content"]
            .as_str()
            .unwrap()
            .contains("你好 yutou")
    );
    assert_eq!(agent.session.meta.usage.input, 30);
    drop(agent);
    let resumed = Session::open(tmp.path(), &id, tmp.path()).unwrap();
    assert_eq!(
        resumed.messages.last().unwrap().content.as_deref(),
        Some("done")
    );
}

#[tokio::test]
async fn instructions_refresh_between_tool_steps_without_changing_user_messages() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let cwd = tmp.path().join("project");
    std::fs::create_dir(&cwd).unwrap();
    let server = Mock::new(vec![
        (
            "application/json",
            chat(&assistant_call(
                "c1",
                "printf 'project version two' > AGENTS.md",
            ))
            .to_string(),
        ),
        (
            "application/json",
            chat(&Message::text("assistant", "done")).to_string(),
        ),
    ]);
    let cfg = Config {
        base_url: server.url.clone(),
        ..config()
    };
    let session = Session::create(&home, &cwd, &cfg).unwrap();
    std::fs::write(home.join("AGENTS.md"), "global rules").unwrap();
    std::fs::write(cwd.join("AGENTS.md"), "project version one").unwrap();
    let mut agent = Agent { cfg, session };
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    agent
        .run("update project rules", &tx, &CancellationToken::new())
        .await
        .unwrap();

    let first = server.request();
    let second = server.request();
    let first_prompt = first["messages"][0]["content"].as_str().unwrap();
    let second_prompt = second["messages"][0]["content"].as_str().unwrap();
    assert!(first_prompt.contains("global rules"));
    assert!(first_prompt.contains("project version one"));
    assert!(second_prompt.contains("global rules"));
    assert!(second_prompt.contains("project version two"));
    assert!(!second_prompt.contains("project version one"));
    assert_eq!(first["messages"][1]["content"], "update project rules");
    assert_eq!(second["messages"][1]["content"], "update project rules");
    assert_eq!(agent.session.meta.title, "update project rules");
    assert_eq!(agent.session.messages.len(), 4);
    assert_eq!(
        agent.session.messages[0].content.as_deref(),
        Some("update project rules")
    );
}

#[tokio::test]
async fn image_only_tasks_reach_the_model_and_survive_session_resume() {
    use yutou::provider::Image;
    let tmp = TempDir::new().unwrap();
    let server = Mock::new(vec![(
        "application/json",
        chat(&Message::text("assistant", "看到了图片")).to_string(),
    )]);
    let cfg = Config {
        base_url: server.url.clone(),
        ..config()
    };
    let session = Session::create(tmp.path(), tmp.path(), &cfg).unwrap();
    let id = session.meta.id.clone();
    let mut agent = Agent { cfg, session };
    let image = Image::png(b"test-image");
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    agent
        .run_message(
            Message::user("", vec![image.clone()]),
            &tx,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let request = server.request();
    assert_eq!(
        request["messages"][1]["content"][0]["image_url"]["url"],
        image.data_url()
    );
    assert!(!agent.session.meta.title.is_empty());
    drop(agent);
    let resumed = Session::open(tmp.path(), &id, tmp.path()).unwrap();
    assert_eq!(resumed.messages[0].images[0].data, image.data);
    assert_eq!(resumed.messages[0].display_text(), "[图片 × 1]");
}

#[tokio::test]
async fn model_can_replace_its_context_without_losing_current_tool_output() {
    let tmp = TempDir::new().unwrap();
    let command = "printf '%s' '[{\"role\":\"user\",\"content\":\"short context\"}]' > \"$YUTOU_TRANSCRIPT\"; printf context-edited";
    let server = Mock::new(vec![
        (
            "application/json",
            chat(&assistant_call("c1", command)).to_string(),
        ),
        (
            "application/json",
            chat(&Message::text("assistant", "done")).to_string(),
        ),
    ]);
    let cfg = Config {
        base_url: server.url.clone(),
        ..config()
    };
    let session = Session::create(tmp.path(), tmp.path(), &cfg).unwrap();
    let mut agent = Agent { cfg, session };
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    agent
        .run("old task", &tx, &CancellationToken::new())
        .await
        .unwrap();
    server.request();
    let second = server.request();
    assert_eq!(second["messages"][1]["content"], "short context");
    assert!(
        second["messages"][2]["content"]
            .as_str()
            .unwrap()
            .contains("context-edited")
    );
    assert!(!second.to_string().contains("old task"));
}

#[tokio::test]
async fn retrying_a_failed_model_stream_does_not_repeat_completed_commands() {
    let tmp = TempDir::new().unwrap();
    let server = Mock::new(vec![
        (
            "application/json",
            chat(&assistant_call("c1", "printf once >> calls.txt")).to_string(),
        ),
        (
            "text/event-stream",
            "data: {\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n".into(),
        ),
        (
            "application/json",
            chat(&Message::text("assistant", "done")).to_string(),
        ),
    ]);
    let cfg = Config {
        base_url: server.url.clone(),
        ..config()
    };
    let session = Session::create(tmp.path(), tmp.path(), &cfg).unwrap();
    let mut agent = Agent { cfg, session };
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    agent
        .run("run once", &tx, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("calls.txt")).unwrap(),
        "once"
    );
    assert_eq!(agent.session.meta.steps, 2);
    server.request();
    assert_eq!(server.request(), server.request());
}
