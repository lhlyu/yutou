use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::error::ApiError;
use super::types::{Function, Message, Reply, ToolCall, Usage, function_type};
use crate::config::{Api, Config};

fn tool_schema() -> Value {
    json!({"name":"bash", "description":"Run a bash command in the working directory. Returns output and exit status. Set timeout_s for long commands.",
        "parameters":{"type":"object","properties":{"command":{"type":"string"},
        "timeout_s":{"type":"integer","minimum":1,"maximum":86400}},"required":["command"],
        "additionalProperties":false}})
}

pub fn request_body(cfg: &Config, prompt: &str, messages: &[Message]) -> Result<Value> {
    let tool = tool_schema();
    let mut body = match cfg.api {
        Api::Chat => {
            let mut all = vec![json!({"role":"system", "content":prompt})];
            for message in messages {
                let mut value = serde_json::to_value(message)?;
                if let Some(obj) = value.as_object_mut() {
                    obj.remove("images");
                }
                if !message.images.is_empty() {
                    let mut content = Vec::new();
                    if let Some(text) = message.content.as_ref().filter(|text| !text.is_empty()) {
                        content.push(json!({"type":"text", "text":text}));
                    }
                    for image in &message.images {
                        content.push(
                            json!({"type":"image_url", "image_url":{"url":image.data_url()}}),
                        );
                    }
                    value["content"] = content.into();
                }
                all.push(value);
            }
            json!({"model":cfg.model,"messages":all,"tools":[{"type":"function","function":tool}],
                "stream":cfg.stream})
        }
        Api::Responses => {
            let mut input = Vec::new();
            for m in messages {
                if m.role == "tool" {
                    input.push(json!({"type":"function_call_output","call_id":m.tool_call_id,"output":m.content}));
                } else {
                    if !m.images.is_empty() {
                        let mut content = Vec::new();
                        if let Some(text) = m.content.as_ref().filter(|text| !text.is_empty()) {
                            content.push(json!({"type":"input_text", "text":text}));
                        }
                        for image in &m.images {
                            content
                                .push(json!({"type":"input_image", "image_url":image.data_url()}));
                        }
                        input.push(json!({"role":m.role,"content":content}));
                    } else if let Some(text) = m.content.as_ref().filter(|text| !text.is_empty()) {
                        input.push(json!({"role":m.role,"content":text}));
                    }
                    for call in &m.tool_calls {
                        input.push(json!({"type":"function_call","call_id":call.id,
                            "name":call.function.name,"arguments":call.function.arguments}));
                    }
                }
            }
            let mut tool = tool;
            tool["type"] = "function".into();
            json!({"model":cfg.model,"instructions":prompt,"input":input,"tools":[tool],
                "stream":cfg.stream,"store":false})
        }
        Api::Anthropic => {
            let mut all: Vec<Value> = Vec::new();
            for m in messages {
                let (role, mut content) = if m.role == "tool" {
                    (
                        "user",
                        vec![
                            json!({"type":"tool_result","tool_use_id":m.tool_call_id,"content":m.content}),
                        ],
                    )
                } else {
                    let mut blocks = Vec::new();
                    if let Some(text) = m.content.as_ref().filter(|text| !text.is_empty()) {
                        blocks.push(json!({"type":"text","text":text}));
                    }
                    for image in &m.images {
                        blocks.push(json!({"type":"image", "source":{
                            "type":"base64", "media_type":image.media_type, "data":image.data
                        }}));
                    }
                    for c in &m.tool_calls {
                        blocks.push(json!({"type":"tool_use","id":c.id,"name":c.function.name,
                            "input":serde_json::from_str::<Value>(&c.function.arguments).unwrap_or(json!({}))}));
                    }
                    (m.role.as_str(), blocks)
                };
                if content.is_empty() {
                    continue;
                }
                if let Some(last) = all.last_mut().filter(|last| last["role"] == role) {
                    if let Some(arr) = last["content"].as_array_mut() {
                        arr.append(&mut content);
                    } else {
                        all.push(json!({"role":role,"content":content}));
                    }
                } else {
                    all.push(json!({"role":role,"content":content}));
                }
            }
            json!({"model":cfg.model,"system":prompt,"messages":all,"max_tokens":8192,
                "tools":[{"name":tool["name"],"description":tool["description"],"input_schema":tool["parameters"]}],
                "stream":cfg.stream})
        }
    };
    if cfg.api == Api::Chat && cfg.stream {
        body["stream_options"] = json!({"include_usage":true});
    }
    if let Some(effort) = &cfg.reasoning_effort {
        match cfg.api {
            Api::Chat => body["reasoning_effort"] = effort.clone().into(),
            Api::Responses => body["reasoning"] = json!({"effort":effort}),
            Api::Anthropic if effort == "none" => body["thinking"] = json!({"type":"disabled"}),
            Api::Anthropic => {
                body["thinking"] = json!({"type":"adaptive"});
                body["output_config"] = json!({"effort":effort});
            }
        }
    }
    body.as_object_mut()
        .unwrap()
        .extend(cfg.request_extra.clone());
    Ok(body)
}

pub(super) fn usage(api: Api, value: &Value) -> Usage {
    let mut result = match api {
        Api::Chat => Usage {
            input: value["prompt_tokens"].as_u64().unwrap_or(0),
            output: value["completion_tokens"].as_u64().unwrap_or(0),
            cached: value["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .or_else(|| value["prompt_cache_hit_tokens"].as_u64())
                .unwrap_or(0),
            ..Usage::default()
        },
        Api::Responses => Usage {
            input: value["input_tokens"].as_u64().unwrap_or(0),
            output: value["output_tokens"].as_u64().unwrap_or(0),
            cached: value["input_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or(0),
            ..Usage::default()
        },
        Api::Anthropic => Usage {
            input: value["input_tokens"].as_u64().unwrap_or(0)
                + value["cache_read_input_tokens"].as_u64().unwrap_or(0)
                + value["cache_creation_input_tokens"].as_u64().unwrap_or(0),
            output: value["output_tokens"].as_u64().unwrap_or(0),
            cached: value["cache_read_input_tokens"].as_u64().unwrap_or(0),
            ..Usage::default()
        },
    };
    result.cache_write = value["cache_creation_input_tokens"]
        .as_u64()
        .or_else(|| value["input_tokens_details"]["cache_write_tokens"].as_u64())
        .or_else(|| value["prompt_tokens_details"]["cache_write_tokens"].as_u64())
        .unwrap_or(0);
    result.cost_usd = value["cost"]
        .as_f64()
        .or_else(|| value["cost_usd"].as_f64())
        .filter(|cost| cost.is_finite() && *cost >= 0.0);
    result
}

pub fn parse_reply(api: Api, value: &Value) -> Result<Reply> {
    if let Some(error) = ApiError::from_value(value) {
        return Err(error.into());
    }
    let mut message = Message::text("assistant", "");
    let truncated;
    match api {
        Api::Chat => {
            let choice = value["choices"]
                .get(0)
                .context("API response has no choices")?;
            ensure!(
                !choice["finish_reason"].is_null(),
                "API response has no finish_reason"
            );
            message = serde_json::from_value(choice["message"].clone())
                .context("Invalid assistant message")?;
            truncated = choice["finish_reason"] == "length";
        }
        Api::Responses => {
            ensure!(
                matches!(value["status"].as_str(), Some("completed" | "incomplete")),
                "Responses API did not complete"
            );
            for item in value["output"]
                .as_array()
                .context("API response has no output")?
            {
                match item["type"].as_str() {
                    Some("function_call") => message.tool_calls.push(ToolCall {
                        id: item["call_id"]
                            .as_str()
                            .context("Tool call has no ID")?
                            .into(),
                        kind: function_type(),
                        function: Function {
                            name: item["name"].as_str().unwrap_or("").into(),
                            arguments: item["arguments"].as_str().unwrap_or("{}").into(),
                        },
                    }),
                    Some("message") => {
                        for block in item["content"].as_array().unwrap_or(&Vec::new()) {
                            if let Some(t) =
                                block["text"].as_str().or_else(|| block["refusal"].as_str())
                            {
                                message.content.as_mut().unwrap().push_str(t);
                            }
                        }
                    }
                    _ => {}
                }
            }
            truncated = value["status"] == "incomplete";
        }
        Api::Anthropic => {
            ensure!(
                !value["stop_reason"].is_null(),
                "Anthropic response has no stop_reason"
            );
            for block in value["content"]
                .as_array()
                .context("API response has no content")?
            {
                match block["type"].as_str() {
                    Some("text") => message
                        .content
                        .as_mut()
                        .unwrap()
                        .push_str(block["text"].as_str().unwrap_or("")),
                    Some("tool_use") => message.tool_calls.push(ToolCall {
                        id: block["id"].as_str().context("Tool call has no ID")?.into(),
                        kind: function_type(),
                        function: Function {
                            name: block["name"].as_str().unwrap_or("").into(),
                            arguments: block["input"].to_string(),
                        },
                    }),
                    _ => {}
                }
            }
            truncated = value["stop_reason"] == "max_tokens";
        }
    }
    ensure!(
        message.role == "assistant",
        "API returned a non-assistant message"
    );
    ensure!(
        message
            .content
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            || !message.tool_calls.is_empty(),
        "Model returned an empty reply; try again or switch models"
    );
    Ok(Reply {
        message,
        usage: usage(api, &value["usage"]),
        truncated,
    })
}
