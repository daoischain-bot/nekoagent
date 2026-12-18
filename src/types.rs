use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// opaque provider state (signatures, reasoning items) preserved verbatim
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opaque: Option<Value>,
    #[serde(default)]
    pub trust: String,
    /// image data urls / file refs for vision
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}
impl ChatMessage {
    pub fn system(s: impl Into<String>) -> Self {
        Self::new(Role::System, s, "system_policy")
    }
    pub fn user(s: impl Into<String>) -> Self {
        Self::new(Role::User, s, "user_instruction")
    }
    pub fn assistant(s: impl Into<String>) -> Self {
        Self::new(Role::Assistant, s, "assistant")
    }
    pub fn tool_result(id: &str, name: &str, s: impl Into<String>) -> Self {
        let mut m = Self::new(Role::Tool, s, "tool_result");
        m.tool_call_id = Some(id.into());
        m.name = Some(name.into());
        m
    }
    fn new(role: Role, s: impl Into<String>, trust: &str) -> Self {
        ChatMessage {
            role,
            content: s.into(),
            tool_calls: vec![],
            tool_call_id: None,
            name: None,
            opaque: None,
            trust: trust.into(),
            images: vec![],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub risk: String,
    pub idempotent: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Clone, Debug)]
pub struct ProviderResponse {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: String,
    pub usage: Usage,
    pub opaque: Option<Value>,
    pub model: String,
    pub provider: String,
}

#[derive(Clone, Debug)]
pub struct ProviderError {
    pub code: String,
    pub message: String,
    pub http_status: Option<u16>,
    pub retryable: bool,
    pub retry_after_s: Option<u64>,
    pub hint: Option<String>,
    pub partial_output: bool,
}
impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolResult {
    pub ok: bool,
    pub output: String,
    pub error_code: Option<String>,
    pub truncated: bool,
    pub artifact: Option<String>,
}
impl ToolResult {
    pub fn ok(s: impl Into<String>) -> Self {
        ToolResult {
            ok: true,
            output: s.into(),
            error_code: None,
            truncated: false,
            artifact: None,
        }
    }
    pub fn err(code: &str, s: impl Into<String>) -> Self {
        ToolResult {
            ok: false,
            output: s.into(),
            error_code: Some(code.into()),
            truncated: false,
            artifact: None,
        }
    }
}

pub struct Ctx {
    pub home: std::path::PathBuf,
    pub workspace: std::path::PathBuf,
    pub session_id: String,
    pub task_id: String,
    pub agent_name: String,
    pub permission_mode: String,
    pub allowed_tools: Vec<String>,
    pub channel: String, // cli|telegram|cron|subagent|dashboard
    pub telegram_chat_id: i64,
    pub depth: u32,
}
impl Ctx {
    /// Chat Telegram tujuan approval/notifikasi untuk konteks ini.
    /// `None` bila channel bukan Telegram atau chat id belum diisi (0),
    /// sehingga pemanggil tidak pernah mengirim approval ke chat 0.
    pub fn approval_chat_id(&self) -> Option<i64> {
        if self.channel == "telegram" && self.telegram_chat_id != 0 {
            Some(self.telegram_chat_id)
        } else {
            None
        }
    }
}
