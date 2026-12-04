use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use super::{
    Message, ModelInfo, Reply,
    error::{ApiError, redact},
    protocol::{parse_reply, request_body},
    stream::{Collector, Sse},
};
use crate::{
    agent::Event,
    config::{Api, Config},
};

pub struct Provider {
    client: reqwest::Client,
    cfg: Config,
}
impl Provider {
    fn endpoint(&self, suffix: &str) -> String {
        let mut base = self.cfg.base_url.trim_end_matches('/').to_owned();
        for endpoint in ["/chat/completions", "/responses", "/messages"] {
            if base.ends_with(endpoint) {
                base.truncate(base.len() - endpoint.len());
                break;
            }
        }
        if self.cfg.api == Api::Anthropic && !base.ends_with("/v1") {
            base.push_str("/v1");
        }
        format!("{base}{suffix}")
    }

    fn authenticate(&self, request: reqwest::RequestBuilder, key: &str) -> reqwest::RequestBuilder {
        if self.cfg.api == Api::Anthropic {
            let request = request.header("anthropic-version", "2023-06-01");
            if key.is_empty() {
                request
            } else {
                request.header("x-api-key", key)
            }
        } else if key.is_empty() {
            request
        } else {
            request.bearer_auth(key)
        }
    }

    pub(crate) async fn model_info(&self) -> Result<ModelInfo> {
        let key = self.cfg.api_key()?;
        let response: Value = self
            .authenticate(self.client.get(self.endpoint("/models")), &key)
            .timeout(Duration::from_secs(3))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let model = response["data"]
            .as_array()
            .and_then(|list| list.iter().find(|m| m["id"] == self.cfg.model));
        Ok(ModelInfo {
            context_window: model.and_then(|m| {
                m["context_window"]
                    .as_u64()
                    .or_else(|| m["context_length"].as_u64())
                    .or_else(|| m["max_model_len"].as_u64())
                    .or_else(|| m["limits"]["context"].as_u64())
            }),
        })
    }

    pub fn new(cfg: &Config) -> Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .timeout(Duration::from_secs(cfg.request_timeout))
                .user_agent(concat!("yutou/", env!("CARGO_PKG_VERSION")))
                .build()?,
            cfg: cfg.clone(),
        })
    }
    pub async fn complete(
        &self,
        prompt: &str,
        messages: &[Message],
        events: &UnboundedSender<Event>,
        cancel: &CancellationToken,
    ) -> Result<Reply> {
        let key = self.cfg.api_key()?;
        for attempt in 0..3 {
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => bail!("Cancelled"),
                result = self.request(prompt, messages, events) => result,
            };
            match result {
                Ok(reply) => return Ok(reply),
                Err(error) => {
                    let retryable = error
                        .downcast_ref::<ApiError>()
                        .is_some_and(|error| error.retryable);
                    if !retryable || attempt == 2 {
                        return Err(anyhow::anyhow!("{}", redact(&format!("{error:#}"), &key)));
                    }
                    let _ = events.send(Event::Status(format!(
                        "上游连接异常，{} 秒后重试 ({}/2)",
                        1 << attempt,
                        attempt + 1
                    )));
                    // Tool execution starts only after a complete response, so replaying this request cannot rerun tools.
                    let _ = events.send(Event::AssistantStart);
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => bail!("Cancelled"),
                        _ = tokio::time::sleep(Duration::from_secs(1 << attempt)) => {},
                    }
                }
            }
        }
        unreachable!()
    }
    async fn request(
        &self,
        prompt: &str,
        messages: &[Message],
        events: &UnboundedSender<Event>,
    ) -> Result<Reply> {
        let mut body = request_body(&self.cfg, prompt, messages)?;
        let suffix = match self.cfg.api {
            Api::Chat => "/chat/completions",
            Api::Responses => "/responses",
            Api::Anthropic => "/messages",
        };
        let url = self.endpoint(suffix);
        let key = self.cfg.api_key()?;
        let key = key.trim();
        let mut response = None;
        for attempt in 0..3 {
            let result = self
                .authenticate(self.client.post(&url).json(&body), key)
                .send()
                .await;
            match result {
                Ok(resp)
                    if resp.status().as_u16() == 400
                        && body.get("stream_options").is_some()
                        && attempt < 2 =>
                {
                    if let Some(obj) = body.as_object_mut() {
                        obj.remove("stream_options");
                    }
                }
                Ok(resp)
                    if (resp.status().as_u16() == 429 || resp.status().is_server_error())
                        && attempt < 2 =>
                {
                    let wait = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|h| h.to_str().ok())
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(1 << attempt)
                        .min(30);
                    let _ = events.send(Event::Status(format!(
                        "API {} · retry in {wait}s",
                        resp.status().as_u16()
                    )));
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                }
                Ok(resp) => {
                    response = Some(resp);
                    break;
                }
                Err(err) if attempt < 2 && (err.is_connect() || err.is_timeout()) => {
                    let _ = events.send(Event::Status("Connection failed · retrying".into()));
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                }
                Err(err) => return Err(err.without_url()).context("Model request failed"),
            }
        }
        let response = response.context("Model request failed after retries")?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            if key.is_empty() {
                bail!(
                    "API HTTP 401 · {} is not set or is empty. Open /config to save an API key, or set the environment variable before launching.",
                    self.cfg.api_key_env
                );
            }
            bail!(
                "API HTTP 401 · configured credentials were rejected. Update the key in /config, or check {} and the gateway endpoint.",
                self.cfg.api_key_env
            );
        }
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let request_id = response
                .headers()
                .get("x-request-id")
                .or_else(|| response.headers().get("request-id"))
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let bytes = response.bytes().await.unwrap_or_default();
            let detail = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|value| ApiError::from_value(&value))
                .map(|error| error.message)
                .unwrap_or_else(|| "请检查网关日志和模型配置。".into());
            let request = request_id
                .map(|id| format!("\n请求编号：{id}"))
                .unwrap_or_default();
            bail!("API HTTP {status} · {detail}{request}");
        }
        let sse = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/event-stream"));
        if !sse {
            let value: Value = response.json().await.context("API returned invalid JSON")?;
            let reply = parse_reply(self.cfg.api, &value)?;
            if let Some(text) = &reply.message.content {
                let _ = events.send(Event::Text(text.clone()));
            }
            return Ok(reply);
        }
        let mut collector = Collector::new(self.cfg.api);
        let mut frames = Sse::default();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| ApiError::interrupted())?;
            for data in frames.push(&chunk)? {
                collector.feed(&data, events)?;
            }
        }
        for data in frames.finish()? {
            collector.feed(&data, events)?;
        }
        let streamed = collector.text.clone();
        let reply = collector.finish()?;
        if let Some(tail) = reply
            .message
            .content
            .as_deref()
            .and_then(|text| text.strip_prefix(&streamed))
            .filter(|tail| !tail.is_empty())
        {
            let _ = events.send(Event::Text(tail.into()));
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_endpoints_share_the_same_models_root_and_authentication() {
        for (api, base, suffix) in [
            (
                Api::Chat,
                "https://example.test/v1/chat/completions",
                "/chat/completions",
            ),
            (
                Api::Responses,
                "https://example.test/v1/responses",
                "/responses",
            ),
            (Api::Anthropic, "https://example.test", "/messages"),
        ] {
            let cfg = Config {
                api,
                base_url: base.into(),
                ..Config::default()
            };
            let provider = Provider::new(&cfg).unwrap();
            assert_eq!(
                provider.endpoint("/models"),
                "https://example.test/v1/models"
            );
            assert_eq!(
                provider.endpoint(suffix),
                format!("https://example.test/v1{suffix}")
            );
            let request = provider
                .authenticate(
                    provider.client.get(provider.endpoint("/models")),
                    "offline-key",
                )
                .build()
                .unwrap();
            if api == Api::Anthropic {
                assert_eq!(request.headers()["x-api-key"], "offline-key");
                assert_eq!(request.headers()["anthropic-version"], "2023-06-01");
            } else {
                assert_eq!(request.headers()["authorization"], "Bearer offline-key");
            }
        }
    }
}
