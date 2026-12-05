use super::support::{Mock, assistant_call, chat, config};
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use yutou::{
    config::{Api, Config},
    provider::{self, Collector, Message, Provider, Sse},
};

#[test]
fn three_protocols_share_messages_but_use_native_wire_shapes() {
    let messages = vec![
        Message::text("user", "hello"),
        assistant_call("call_1", "pwd"),
        Message::tool("call_1", "ok".into()),
    ];
    for api in [Api::Chat, Api::Responses, Api::Anthropic] {
        let cfg = Config { api, ..config() };
        let body = provider::request_body(&cfg, "system", &messages).unwrap();
        match api {
            Api::Chat => {
                assert_eq!(body["messages"][0]["role"], "system");
                assert_eq!(body["messages"][3]["tool_call_id"], "call_1");
                assert_eq!(body["tools"][0]["function"]["name"], "bash");
            }
            Api::Responses => {
                assert_eq!(body["instructions"], "system");
                assert_eq!(body["input"][1]["type"], "function_call");
                assert_eq!(body["input"][2]["type"], "function_call_output");
            }
            Api::Anthropic => {
                assert_eq!(body["system"], "system");
                assert_eq!(body["messages"][1]["content"][0]["type"], "tool_use");
                assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], "call_1");
            }
        }
    }
}

#[test]
fn images_use_native_content_blocks_in_all_three_protocols() {
    use yutou::provider::Image;
    for text in ["解释截图", ""] {
        let messages = [Message::user(
            text,
            vec![Image::png(b"png-one"), Image::png(b"png-two")],
        )];
        for api in [Api::Chat, Api::Responses, Api::Anthropic] {
            let cfg = Config { api, ..config() };
            let body = provider::request_body(&cfg, "system", &messages).unwrap();
            let offset = usize::from(!text.is_empty());
            let content = match api {
                Api::Chat => &body["messages"][1]["content"],
                Api::Responses => &body["input"][0]["content"],
                Api::Anthropic => &body["messages"][0]["content"],
            };
            assert_eq!(content.as_array().unwrap().len(), offset + 2);
            if offset > 0 {
                assert_eq!(content[0]["text"], text);
            }
            for index in 0..2 {
                let image = &messages[0].images[index];
                let block = &content[offset + index];
                match api {
                    Api::Chat => {
                        assert_eq!(block["type"], "image_url");
                        assert_eq!(block["image_url"]["url"], image.data_url());
                        assert!(body["messages"][1].get("images").is_none());
                    }
                    Api::Responses => {
                        assert_eq!(block["type"], "input_image");
                        assert_eq!(block["image_url"], image.data_url());
                    }
                    Api::Anthropic => {
                        assert_eq!(block["type"], "image");
                        assert_eq!(block["source"]["type"], "base64");
                        assert_eq!(block["source"]["media_type"], "image/png");
                        assert_eq!(block["source"]["data"], image.data);
                    }
                }
            }
        }
    }
}

#[test]
fn reasoning_settings_and_usage_remain_consistent_across_protocols() {
    for api in [Api::Chat, Api::Responses, Api::Anthropic] {
        let cfg = Config {
            api,
            reasoning_effort: Some("high".into()),
            ..config()
        };
        let body = provider::request_body(&cfg, "system", &[Message::text("user", "hi")]).unwrap();
        match api {
            Api::Chat => {
                assert_eq!(body["reasoning_effort"], "high");
                assert_eq!(body["stream_options"]["include_usage"], true);
            }
            Api::Responses => assert_eq!(body["reasoning"]["effort"], "high"),
            Api::Anthropic => {
                assert_eq!(body["thinking"]["type"], "adaptive");
                assert_eq!(body["output_config"]["effort"], "high");
            }
        }
    }
    let response = json!({"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":1000,"completion_tokens":50,"prompt_tokens_details":{"cached_tokens":900},"cost":0.002}});
    let reply = provider::parse_reply(Api::Chat, &response).unwrap();
    let mut total = provider::Usage::default();
    total.add(&reply.usage);
    total.add(&reply.usage);
    assert_eq!(
        (
            total.input,
            total.cached,
            total.last_input,
            total.last_cached,
            total.context_tokens
        ),
        (2000, 1800, 1000, 900, 1050)
    );
    assert_eq!(total.cost_usd, Some(0.004));
    total.add(&provider::Usage {
        input: 10,
        ..provider::Usage::default()
    });
    assert_eq!(total.cost_usd, None);
    assert!(
        serde_json::from_str::<provider::Usage>("{\"input\":12,\"output\":3,\"cached\":4}").is_ok()
    );
}

#[test]
fn json_responses_normalize_text_tool_calls_and_usage() {
    let call = assistant_call("call_1", "pwd");
    let value = chat(&call);
    let reply = provider::parse_reply(Api::Chat, &value).unwrap();
    assert_eq!(reply.message.tool_calls[0].function.name, "bash");
    assert_eq!(reply.usage.cached, 5);
    let value = json!({"status":"completed","error":null,"output":[{"type":"function_call","call_id":"call_1", "name":"bash","arguments":"{}"}],
        "usage":{"input_tokens":12,"output_tokens":4}});
    assert_eq!(
        provider::parse_reply(Api::Responses, &value)
            .unwrap()
            .message
            .tool_calls[0]
            .id,
        "call_1"
    );
    let value = json!({"stop_reason":"tool_use","content":[{"type":"tool_use","id":"call_1","name":"bash","input":{"command":"pwd"}}],
        "usage":{"input_tokens":10,"cache_read_input_tokens":20,"output_tokens":3}});
    let reply = provider::parse_reply(Api::Anthropic, &value).unwrap();
    assert_eq!(reply.usage.input, 30);
    assert_eq!(
        reply.message.tool_calls[0].function.arguments,
        "{\"command\":\"pwd\"}"
    );
}

#[test]
fn sse_survives_byte_boundaries_crlf_and_multiline_data() {
    let wire = "event: delta\r\ndata: 你好\r\ndata: world\r\n\r\ndata: [DONE]";
    let mut sse = Sse::default();
    let mut frames = Vec::new();
    for byte in wire.as_bytes() {
        frames.extend(sse.push(&[*byte]).unwrap());
    }
    frames.extend(sse.finish().unwrap());
    assert_eq!(frames, vec!["你好\nworld", "[DONE]"]);
}

#[test]
fn streamed_tool_arguments_are_joined_and_incomplete_streams_fail() {
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    let mut collector = Collector::new(Api::Chat);
    collector.feed(&json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"bash","arguments":"{\"command\":"}}]}}]}).to_string(), &tx).unwrap();
    collector.feed(&json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"pwd\"}"}}]},"finish_reason":"tool_calls"}]}).to_string(), &tx).unwrap();
    let reply = collector.finish().unwrap();
    assert_eq!(
        reply.message.tool_calls[0].function.arguments,
        "{\"command\":\"pwd\"}"
    );
    let mut incomplete = Collector::new(Api::Chat);
    incomplete
        .feed("{\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}", &tx)
        .unwrap();
    assert!(incomplete.finish().is_err());
    let mut responses = Collector::new(Api::Responses);
    responses.feed("[DONE]", &tx).unwrap();
    assert!(responses.finish().is_err());
}

#[test]
fn anthropic_stream_assembles_tools_and_cache_usage() {
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    let mut stream = Collector::new(Api::Anthropic);
    for value in [
        json!({"type":"message_start","message":{"usage":{"input_tokens":4,"cache_read_input_tokens":6}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"c1","name":"bash"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"command\":\"pwd\"}"}}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":8}}),
        json!({"type":"message_stop"}),
    ] {
        stream.feed(&value.to_string(), &tx).unwrap();
    }
    let reply = stream.finish().unwrap();
    assert_eq!(reply.message.tool_calls[0].id, "c1");
    assert_eq!(
        (reply.usage.input, reply.usage.output, reply.usage.cached),
        (10, 8, 6)
    );
}

#[tokio::test]
async fn responses_sse_final_message_is_emitted_even_without_deltas() {
    let value = json!({"type":"response.completed","response":{"status":"completed","output":[
        {"type":"message","content":[{"type":"output_text","text":"final text"}]}],"usage":{}}});
    let server = Mock::new(vec![("text/event-stream", format!("data: {value}\n\n"))]);
    let cfg = Config {
        api: Api::Responses,
        base_url: server.url.clone(),
        ..config()
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    Provider::new(&cfg)
        .unwrap()
        .complete(
            "system",
            &[Message::text("user", "hi")],
            &tx,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        matches!(rx.try_recv().unwrap(), yutou::agent::Event::Text(text) if text == "final text")
    );
}

#[test]
fn authentication_errors_explain_missing_or_rejected_keys_without_exposing_them() {
    for supplied in [false, true] {
        let server = Mock::with_status(401, vec![("application/json", "{}".into())]);
        let tmp = TempDir::new().unwrap();
        let name = "YUTOU_ISOLATED_AUTH_TEST";
        let key = format!("offline-{}", std::process::id());
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_yutou"));
        command
            .args([
                "--base-url",
                &server.url,
                "--model",
                "fake",
                "--api",
                "chat",
                "--api-key-env",
                name,
                "--cwd",
                tmp.path().to_str().unwrap(),
                "-p",
                "hello",
            ])
            .env("YUTOU_HOME", tmp.path().join("home"))
            .env_remove("YUTOU_CONFIG")
            .env_remove(name);
        if supplied {
            command.env(name, &key);
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(name));
        assert!(error.contains(if supplied {
            "were rejected"
        } else {
            "is not set or is empty"
        }));
        assert!(!error.contains(&key));
        server.request();
    }
}

#[tokio::test]
async fn transient_stream_errors_retry_the_request_but_context_errors_do_not() {
    let error =
        "event: error\ndata: {\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n";
    let server = Mock::new(vec![
        ("text/event-stream", error.into()),
        (
            "application/json",
            chat(&Message::text("assistant", "recovered")).to_string(),
        ),
    ]);
    let cfg = Config {
        base_url: server.url.clone(),
        ..config()
    };
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    let reply = Provider::new(&cfg)
        .unwrap()
        .complete(
            "system",
            &[Message::text("user", "hi")],
            &tx,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(reply.message.content.as_deref(), Some("recovered"));
    assert_eq!(server.request(), server.request());

    let failure = "data: {\"type\":\"response.failed\",\"response\":{\"id\":\"req-test\",\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"context too large\"}}}\n\n";
    let server = Mock::new(vec![("text/event-stream", failure.into())]);
    let cfg = Config {
        api: Api::Responses,
        base_url: server.url.clone(),
        ..config()
    };
    let error = Provider::new(&cfg)
        .unwrap()
        .complete(
            "system",
            &[Message::text("user", "hi")],
            &tx,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("context too large"));
    assert!(error.contains("req-test"));
    assert!(error.contains("/new"));
    server.request();
}

#[test]
fn cli_stdout_contains_only_completed_replies_after_stream_retries() {
    let partial = "data: {\"choices\":[{\"delta\":{\"content\":\"discard-me\"}}]}\n\n";
    for recovered in [true, false] {
        let responses = if recovered {
            vec![
                ("text/event-stream", partial.into()),
                (
                    "application/json",
                    chat(&Message::text("assistant", "recovered")).to_string(),
                ),
            ]
        } else {
            vec![("text/event-stream", partial.into()); 3]
        };
        let count = responses.len();
        let server = Mock::new(responses);
        let tmp = TempDir::new().unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_yutou"))
            .args([
                "--base-url",
                &server.url,
                "--model",
                "fake",
                "--api",
                "chat",
                "--api-key-env",
                "YUTOU_OFFLINE_TEST_KEY",
                "--cwd",
                tmp.path().to_str().unwrap(),
                "-p",
                "hello",
            ])
            .env("YUTOU_HOME", tmp.path().join("home"))
            .env_remove("YUTOU_CONFIG")
            .output()
            .unwrap();
        assert_eq!(output.status.success(), recovered);
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            if recovered { "recovered\n" } else { "" }
        );
        for _ in 0..count {
            server.request();
        }
    }
}
