use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};

use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use yutou::{
    agent::shell::{self, BashArgs},
    agent::{Agent, Event},
    config::Config,
    session::Session,
};

#[tokio::test]
async fn dropped_shell_future_still_kills_its_process_group() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().to_owned();
    let task = tokio::spawn(async move {
        shell::run(
            &BashArgs {
                command: "printf started > started; (sleep 1; printf leaked > escaped) & wait"
                    .into(),
                timeout_s: None,
            },
            &dir,
            &dir,
            &dir.join("out"),
            120,
            1000,
            &CancellationToken::new(),
        )
        .await
    });
    for _ in 0..50 {
        if tmp.path().join("started").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(tmp.path().join("started").exists());
    task.abort();
    let _ = task.await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(!tmp.path().join("escaped").exists());
}

#[tokio::test]
async fn cancelled_network_stream_does_not_persist_partial_assistant_messages() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut stream = loop {
            if let Ok((stream, _)) = listener.accept() {
                break stream;
            }
            if Instant::now() > deadline {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut request = [0; 16_384];
        let _ = stream.read(&mut request);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 100000\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n");
        thread::sleep(Duration::from_millis(200));
    });
    let tmp = TempDir::new().unwrap();
    let cfg = Config {
        base_url: url,
        model: "fake".into(),
        api_key_env: "YUTOU_OFFLINE_TEST_KEY".into(),
        ..Config::default()
    };
    let session = Session::create(tmp.path(), tmp.path(), &cfg).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let token = CancellationToken::new();
    let cancel = token.clone();
    let task = tokio::spawn(async move {
        let mut agent = Agent { cfg, session };
        let result = agent.run("hello", &tx, &token).await;
        (agent, result)
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(event) = rx.recv().await {
            if matches!(event, Event::Text(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    cancel.cancel();
    let (agent, result) = task.await.unwrap();
    assert_eq!(result.unwrap_err().to_string(), "Cancelled");
    assert_eq!(agent.session.messages.len(), 1);
    assert_eq!(agent.session.messages[0].role, "user");
    assert_eq!(agent.session.meta.steps, 0);
    server.join().unwrap();
}
