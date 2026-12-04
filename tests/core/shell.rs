use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use yutou::agent::shell::{self, BashArgs};

#[tokio::test]
async fn shell_cancel_is_prompt_and_output_is_utf8_safe() {
    let tmp = TempDir::new().unwrap();
    let token = CancellationToken::new();
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel.cancel();
    });
    let start = Instant::now();
    let args = BashArgs {
        command: "printf '中文'; sleep 30".into(),
        timeout_s: None,
    };
    let output = shell::run(
        &args,
        tmp.path(),
        tmp.path(),
        &tmp.path().join("out"),
        120,
        500,
        &token,
    )
    .await
    .unwrap();
    assert!(output.cancelled);
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(output.text.contains("cancelled"));
    let path = tmp.path().join("large");
    std::fs::write(&path, "中文🦀".repeat(2000)).unwrap();
    assert!(
        shell::read_output(&path, 300)
            .unwrap()
            .contains("full output:")
    );
}

#[tokio::test]
async fn timeout_kills_descendant_processes() {
    let tmp = TempDir::new().unwrap();
    let args = BashArgs {
        command: "(sleep 2; printf leaked > escaped) & wait".into(),
        timeout_s: Some(1),
    };
    let output = shell::run(
        &args,
        tmp.path(),
        tmp.path(),
        &tmp.path().join("out"),
        120,
        500,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(output.text.contains("timeout"));
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert!(!tmp.path().join("escaped").exists());
}
