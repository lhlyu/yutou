use serde_json::Value;
use std::fmt;

#[derive(Debug)]
pub(super) struct ApiError {
    pub message: String,
    pub retryable: bool,
}
impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ApiError {}

impl ApiError {
    pub fn from_value(value: &Value) -> Option<Self> {
        let error = value
            .get("error")
            .filter(|error| !error.is_null())
            .or_else(|| {
                value
                    .get("response")
                    .and_then(|response| response.get("error"))
                    .filter(|error| !error.is_null())
            });
        if error.is_none()
            && !matches!(
                value["type"].as_str(),
                Some("error" | "response.failed" | "response.error")
            )
        {
            return None;
        }
        let error = error.unwrap_or(value);
        let code = error["code"]
            .as_str()
            .or_else(|| error["type"].as_str())
            .unwrap_or("upstream_error");
        let detail = error["message"]
            .as_str()
            .or_else(|| error.as_str())
            .unwrap_or("上游未提供错误说明");
        let request = value["request_id"]
            .as_str()
            .or_else(|| error["request_id"].as_str())
            .or_else(|| value["response"]["id"].as_str());
        let retryable = matches!(
            code,
            "rate_limit_exceeded"
                | "rate_limit_error"
                | "overloaded_error"
                | "server_error"
                | "internal_error"
                | "api_error"
                | "service_unavailable"
                | "timeout"
                | "request_timeout"
        );
        let advice = if code.contains("context") || code == "request_too_large" {
            "请精简上下文或使用 /new。"
        } else if code.contains("auth") || code.contains("api_key") {
            "请用 /config 检查密钥和网关地址。"
        } else if code.contains("model") {
            "请用 /model 检查模型名称。"
        } else if retryable {
            "上游暂时不可用。"
        } else {
            "请检查网关日志和模型配置；也可用 --no-stream 启动后重试。"
        };
        let mut message = format!("模型服务错误 [{code}]：{detail}\n{advice}");
        if let Some(request) = request {
            message.push_str(&format!("\n请求编号：{request}"));
        }
        Some(Self { message, retryable })
    }
    pub fn interrupted() -> Self {
        Self {
            message: "模型流式连接提前断开，未保存不完整回复。".into(),
            retryable: true,
        }
    }
}

pub(super) fn redact(text: &str, key: &str) -> String {
    let text = if key.is_empty() {
        text.to_owned()
    } else {
        text.replace(key, "[redacted]")
    };
    crate::tui::clean(&text).chars().take(1500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn nested_errors_have_actionable_details_and_only_transient_failures_retry() {
        let error =
            ApiError::from_value(&json!({"type":"response.failed","response":{"id":"req-123",
            "error":{"code":"context_length_exceeded","message":"too many tokens"}}}))
            .unwrap();
        assert!(error.message.contains("too many tokens"));
        assert!(error.message.contains("req-123"));
        assert!(!error.retryable);
        assert!(
            ApiError::from_value(&json!({"error":{"type":"overloaded_error","message":"busy"}}))
                .unwrap()
                .retryable
        );
        assert!(ApiError::from_value(&json!({"error":null,"choices":[]})).is_none());
        assert_eq!(
            redact("key=sample-secret", "sample-secret"),
            "key=[redacted]"
        );
    }
}
