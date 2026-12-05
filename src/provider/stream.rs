use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use super::{
    Function, Message, Reply, ToolCall,
    error::ApiError,
    protocol::{parse_reply, usage},
    types::function_type,
};
use crate::{agent::Event, config::Api};

#[derive(Default)]
pub struct Sse {
    bytes: Vec<u8>,
    data: Vec<String>,
    event: String,
    event_bytes: usize,
}
impl Sse {
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            // Count the whole event, including data already moved out of the line buffer.
            ensure!(
                part.len() <= (16 * 1024 * 1024usize).saturating_sub(self.event_bytes),
                "API event exceeded 16 MB"
            );
            self.event_bytes += part.len();
            self.bytes.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                continue;
            }
            let line = std::str::from_utf8(&self.bytes)?.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                self.event_bytes = 0;
                if !self.data.is_empty() {
                    let data = self.data.join("\n");
                    out.push(if self.event == "error" {
                        let value =
                            serde_json::from_str::<Value>(&data).unwrap_or(Value::String(data));
                        if value.get("error").is_some() {
                            value.to_string()
                        } else {
                            json!({"type":"error", "error":value}).to_string()
                        }
                    } else {
                        data
                    });
                    self.data.clear();
                }
                self.event.clear();
            } else if let Some(event) = line.strip_prefix("event:") {
                self.event = event.trim().into();
            } else if let Some(data) = line.strip_prefix("data:") {
                self.data
                    .push(data.strip_prefix(' ').unwrap_or(data).into());
            }
            self.bytes.clear();
        }
        Ok(out)
    }
    pub fn finish(&mut self) -> Result<Vec<String>> {
        self.push(b"\n\n")
    }
}

pub struct Collector {
    api: Api,
    pub(super) text: String,
    reasoning: String,
    calls: BTreeMap<u64, ToolCall>,
    usage: Value,
    done: bool,
    truncated: bool,
    response: Option<Value>,
}
impl Collector {
    pub fn new(api: Api) -> Self {
        Self {
            api,
            text: String::new(),
            reasoning: String::new(),
            calls: BTreeMap::new(),
            usage: json!({}),
            done: false,
            truncated: false,
            response: None,
        }
    }
    pub fn feed(&mut self, data: &str, events: &UnboundedSender<Event>) -> Result<()> {
        if data.trim() == "[DONE]" {
            if self.api == Api::Chat {
                self.done = true;
            }
            return Ok(());
        }
        let v: Value = serde_json::from_str(data).context("Invalid JSON in model stream")?;
        if let Some(error) = ApiError::from_value(&v) {
            return Err(error.into());
        }
        let mut delta = String::new();
        let mut status = None;
        match self.api {
            Api::Chat => {
                if let Some(choice) = v["choices"].get(0) {
                    delta = choice["delta"]["content"].as_str().unwrap_or("").into();
                    let reasoning = choice["delta"]["reasoning_content"].as_str().unwrap_or("");
                    self.reasoning.push_str(reasoning);
                    if !reasoning.is_empty() {
                        status = Some("模型正在思考");
                    }
                    for call in choice["delta"]["tool_calls"]
                        .as_array()
                        .unwrap_or(&Vec::new())
                    {
                        status = Some("正在生成工具命令");
                        let index = call["index"].as_u64().unwrap_or(0);
                        let slot = self.calls.entry(index).or_insert(ToolCall {
                            id: String::new(),
                            kind: function_type(),
                            function: Function::default(),
                        });
                        if let Some(id) = call["id"].as_str() {
                            slot.id = id.into();
                        }
                        slot.function
                            .name
                            .push_str(call["function"]["name"].as_str().unwrap_or(""));
                        slot.function
                            .arguments
                            .push_str(call["function"]["arguments"].as_str().unwrap_or(""));
                    }
                    if !choice["finish_reason"].is_null() {
                        self.done = true;
                        self.truncated = choice["finish_reason"] == "length";
                    }
                }
                if v["usage"].is_object() {
                    self.usage = v["usage"].clone();
                }
            }
            Api::Responses => match v["type"].as_str() {
                Some("response.output_text.delta" | "response.refusal.delta") => {
                    delta = v["delta"].as_str().unwrap_or("").into();
                }
                Some("response.reasoning_summary_text.delta" | "response.reasoning_text.delta") => {
                    status = Some("模型正在思考");
                }
                Some("response.output_item.added") => match v["item"]["type"].as_str() {
                    Some("reasoning") => status = Some("模型正在思考"),
                    Some("function_call") => status = Some("正在生成工具命令"),
                    _ => {}
                },
                Some("response.function_call_arguments.delta") => {
                    status = Some("正在生成工具命令");
                }
                Some("response.completed" | "response.incomplete") => {
                    self.done = true;
                    self.response = Some(v["response"].clone());
                }
                _ => {}
            },
            Api::Anthropic => match v["type"].as_str() {
                Some("message_start") => self.usage = v["message"]["usage"].clone(),
                Some("content_block_start")
                    if matches!(
                        v["content_block"]["type"].as_str(),
                        Some("thinking" | "redacted_thinking")
                    ) =>
                {
                    status = Some("模型正在思考");
                }
                Some("content_block_start") if v["content_block"]["type"] == "tool_use" => {
                    status = Some("正在生成工具命令");
                    self.calls.insert(
                        v["index"].as_u64().unwrap_or(0),
                        ToolCall {
                            id: v["content_block"]["id"].as_str().unwrap_or("").into(),
                            kind: function_type(),
                            function: Function {
                                name: v["content_block"]["name"].as_str().unwrap_or("").into(),
                                arguments: String::new(),
                            },
                        },
                    );
                }
                Some("content_block_delta") => {
                    if v["delta"]["type"] == "thinking_delta" {
                        status = Some("模型正在思考");
                    }
                    delta = v["delta"]["text"].as_str().unwrap_or("").into();
                    if let Some(call) = self.calls.get_mut(&v["index"].as_u64().unwrap_or(0)) {
                        status = Some("正在生成工具命令");
                        call.function
                            .arguments
                            .push_str(v["delta"]["partial_json"].as_str().unwrap_or(""));
                    }
                }
                Some("message_delta") => {
                    if let Some(object) = v["usage"].as_object()
                        && let Some(usage_obj) = self.usage.as_object_mut()
                    {
                        for (key, val) in object {
                            usage_obj.insert(key.clone(), val.clone());
                        }
                    }
                    self.truncated = v["delta"]["stop_reason"] == "max_tokens";
                }
                Some("message_stop") => self.done = true,
                _ => {}
            },
        }
        if let Some(status) = status {
            let _ = events.send(Event::Status(status.into()));
        }
        if !delta.is_empty() {
            self.text.push_str(&delta);
            let _ = events.send(Event::Text(delta));
        }
        Ok(())
    }
    pub fn finish(mut self) -> Result<Reply> {
        if !self.done {
            return Err(ApiError::interrupted().into());
        }
        if let Some(value) = self.response {
            return parse_reply(self.api, &value);
        }
        for (index, call) in &mut self.calls {
            if call.id.is_empty() {
                call.id = format!("yutou_call_{index}");
            }
            if call.function.arguments.is_empty() {
                call.function.arguments = "{}".into();
            }
        }
        ensure!(
            !self.text.trim().is_empty() || !self.calls.is_empty(),
            "Model returned an empty reply"
        );
        let mut message = Message::text("assistant", self.text);
        message.tool_calls = self.calls.into_values().collect();
        if !self.reasoning.is_empty() {
            message.reasoning_content = Some(self.reasoning);
        }
        Ok(Reply {
            message,
            usage: usage(self.api, &self.usage),
            truncated: self.truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_events_cannot_bypass_the_size_limit() {
        let mut frames = Sse::default();
        let line = format!("data: {}\n", "x".repeat(1024 * 1024));
        for _ in 0..15 {
            assert!(frames.push(line.as_bytes()).unwrap().is_empty());
        }
        assert!(frames.push(line.as_bytes()).is_err());
    }

    #[test]
    fn event_size_resets_and_fragmented_lines_preserve_utf8() {
        let mut frames = Sse::default();
        let event = format!("data: {}\n\n", "x".repeat(1024 * 1024));
        for _ in 0..17 {
            assert_eq!(frames.push(event.as_bytes()).unwrap().len(), 1);
        }
        // A network chunk can contain many individually valid events exceeding 16 MB in total.
        assert_eq!(frames.push(event.repeat(17).as_bytes()).unwrap().len(), 17);
        let mut received = Vec::new();
        for byte in "data: 中文\r\ndata: next\r\n\r\n".as_bytes() {
            received.extend(frames.push(&[*byte]).unwrap());
        }
        assert_eq!(received, ["中文\nnext"]);
    }

    #[test]
    fn all_protocols_report_reasoning_and_tool_generation_before_completion() {
        for (api, frames) in [
            (
                Api::Chat,
                vec![
                    json!({"choices":[{"delta":{"reasoning_content":"private reasoning"}}]}),
                    json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"bash","arguments":"{\"command\":"}}]}}]}),
                    json!({"choices":[{"delta":{"content":"preview"}}]}),
                ],
            ),
            (
                Api::Responses,
                vec![
                    json!({"type":"response.reasoning_summary_text.delta","delta":"reasoning summary"}),
                    json!({"type":"response.function_call_arguments.delta","delta":"{\"command\":"}),
                    json!({"type":"response.output_text.delta","delta":"preview"}),
                ],
            ),
            (
                Api::Anthropic,
                vec![
                    json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"private reasoning"}}),
                    json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"call_1","name":"bash"}}),
                    json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"preview"}}),
                ],
            ),
        ] {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let mut collector = Collector::new(api);
            for frame in frames {
                collector.feed(&frame.to_string(), &tx).unwrap();
            }
            assert!(
                matches!(rx.try_recv().unwrap(), Event::Status(stage) if stage == "模型正在思考")
            );
            assert!(
                matches!(rx.try_recv().unwrap(), Event::Status(stage) if stage == "正在生成工具命令")
            );
            assert!(matches!(rx.try_recv().unwrap(), Event::Text(text) if text == "preview"));
            assert!(rx.try_recv().is_err());
            assert!(
                collector.finish().is_err(),
                "partial tool arguments must not execute"
            );
        }
    }
}
