use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Function {
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type", default = "function_type")]
    pub kind: String,
    pub function: Function,
}
pub(super) fn function_type() -> String {
    "function".into()
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Message {
    pub role: String,
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
}
impl Message {
    pub fn text(role: &str, text: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: Some(text.into()),
            ..Self::default()
        }
    }
    pub fn tool(id: &str, text: String) -> Self {
        Self {
            tool_call_id: Some(id.into()),
            ..Self::text("tool", text)
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    pub cache_write: u64,
    pub cost_usd: Option<f64>,
    pub last_input: u64,
    pub last_cached: u64,
    pub context_tokens: u64,
}
impl Usage {
    pub fn add(&mut self, other: &Self) {
        self.cost_usd = if self.input == 0 && self.output == 0 {
            other.cost_usd
        } else {
            self.cost_usd.zip(other.cost_usd).map(|(a, b)| a + b)
        };
        self.input += other.input;
        self.output += other.output;
        self.cached += other.cached;
        self.cache_write += other.cache_write;
        self.last_input = other.input;
        self.last_cached = other.cached;
        self.context_tokens = other.input + other.output;
    }
}

#[derive(Debug)]
pub struct Reply {
    pub message: Message,
    pub usage: Usage,
    pub truncated: bool,
}

#[derive(Default)]
pub(crate) struct ModelInfo {
    pub context_window: Option<u64>,
}
