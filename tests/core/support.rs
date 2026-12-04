use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use yutou::{config::Config, provider::Message};

pub(super) fn config() -> Config {
    Config {
        model: "fake-model".into(),
        api_key_env: "YUTOU_OFFLINE_TEST_KEY".into(),
        ..Config::default()
    }
}
pub(super) fn assistant_call(id: &str, command: &str) -> Message {
    serde_json::from_value(json!({"role":"assistant","content":null,"tool_calls":[{
        "id":id,"type":"function","function":{"name":"bash","arguments":json!({"command":command}).to_string()}
    }]})).unwrap()
}
pub(super) fn chat(message: &Message) -> Value {
    json!({"choices":[{"message":message,"finish_reason":if message.tool_calls.is_empty(){"stop"}else{"tool_calls"}}],
        "usage":{"prompt_tokens":15,"completion_tokens":7,"prompt_tokens_details":{"cached_tokens":5}}})
}

pub(super) struct Mock {
    pub(super) url: String,
    requests: mpsc::Receiver<Value>,
    task: Option<thread::JoinHandle<()>>,
}
impl Mock {
    pub(super) fn new(replies: Vec<(&'static str, String)>) -> Self {
        Self::with_status(200, replies)
    }
    pub(super) fn with_status(status: u16, replies: Vec<(&'static str, String)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        let task = thread::spawn(move || {
            for (content_type, body) in replies {
                let deadline = Instant::now() + Duration::from_secs(8);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(_) if Instant::now() < deadline => {
                            thread::sleep(Duration::from_millis(5))
                        }
                        Err(_) => return,
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut data = Vec::new();
                let (header_end, length) = loop {
                    let mut buf = [0; 4096];
                    let count = stream.read(&mut buf).unwrap();
                    if count == 0 {
                        return;
                    }
                    data.extend_from_slice(&buf[..count]);
                    if let Some(index) = data.windows(4).position(|b| b == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&data[..index]);
                        let length = headers
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .and_then(|n| n.parse::<usize>().ok())
                            })
                            .unwrap();
                        break (index + 4, length);
                    }
                };
                while data.len() < header_end + length {
                    let mut buf = [0; 4096];
                    let count = stream.read(&mut buf).unwrap();
                    if count == 0 {
                        return;
                    }
                    data.extend_from_slice(&buf[..count]);
                }
                tx.send(serde_json::from_slice(&data[header_end..header_end + length]).unwrap())
                    .unwrap();
                write!(stream, "HTTP/1.1 {status} Response\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        Self {
            url,
            requests: rx,
            task: Some(task),
        }
    }
    pub(super) fn request(&self) -> Value {
        self.requests.recv_timeout(Duration::from_secs(2)).unwrap()
    }
}
impl Drop for Mock {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            let result = task.join();
            if !thread::panicking() {
                result.unwrap();
            }
        }
    }
}
