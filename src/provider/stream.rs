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
}
impl Sse {
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<String>> {
        self.bytes.extend_from_slice(bytes);
        ensure!(
            self.bytes.len() <= 16 * 1024 * 1024,
            "API event exceeded 16 MB"
        );
        let mut out = Vec::new();
        while let Some(end) = self.bytes.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.bytes.drain(..=end).collect();
            let line = std::str::from_utf8(&line)?.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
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
        match self.api {
            Api::Chat => {
                if let Some(choice) = v["choices"].get(0) {
                    delta = choice["delta"]["content"].as_str().unwrap_or("").into();
                    self.reasoning
                        .push_str(choice["delta"]["reasoning_content"].as_str().unwrap_or(""));
                    for call in choice["delta"]["tool_calls"]
                        .as_array()
                        .unwrap_or(&Vec::new())
                    {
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
                Some("response.completed" | "response.incomplete") => {
                    self.done = true;
                    self.response = Some(v["response"].clone());
                }
                _ => {}
            },
            Api::Anthropic => match v["type"].as_str() {
                Some("message_start") => self.usage = v["message"]["usage"].clone(),
                Some("content_block_start") if v["content_block"]["type"] == "tool_use" => {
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
                    delta = v["delta"]["text"].as_str().unwrap_or("").into();
                    if let Some(call) = self.calls.get_mut(&v["index"].as_u64().unwrap_or(0)) {
                        call.function
                            .arguments
                            .push_str(v["delta"]["partial_json"].as_str().unwrap_or(""));
                    }
                }
                Some("message_delta") => {
                    if let Some(object) = v["usage"].as_object() {
                        self.usage
                            .as_object_mut()
                            .context("Invalid usage event")?
                            .extend(object.clone());
                    }
                    self.truncated = v["delta"]["stop_reason"] == "max_tokens";
                }
                Some("message_stop") => self.done = true,
                _ => {}
            },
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
