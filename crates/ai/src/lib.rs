//! Kết nối AI API cho Switch Sound.
//!
//! Gom các nhà cung cấp theo **chuẩn API** (adapter) thay vì viết riêng từng hãng:
//! - [`Adapter::OpenAi`]: OpenAI và mọi server tương thích (OpenRouter, Groq, DeepSeek, Mistral, xAI,
//!   Together, Fireworks, Ollama, LM Studio, llama.cpp, vLLM…);
//! - [`Adapter::Anthropic`]: Claude (Messages API);
//! - [`Adapter::Gemini`]: Google Gemini API;
//! - [`Adapter::Azure`]: Azure OpenAI (URL theo deployment).
//!
//! Danh mục nhà cung cấp có sẵn ở [`catalog`]. API key do app lưu (keychain hệ điều hành) và truyền
//! vào qua [`Endpoint`]; crate này không lưu gì xuống đĩa.

mod anthropic;
mod azure;
pub mod detect;
mod error;
mod gemini;
mod http;
pub mod oauth;
pub mod summary;
mod openai;
mod provider;
pub mod realtime;
pub mod session;
pub mod translate;

pub use error::AiError;
pub use provider::{by_id, catalog, Adapter, Caps, ProviderInfo};

/// Một điểm kết nối cụ thể: nhà cung cấp + địa chỉ + key + model đã chọn.
#[derive(Debug, Clone, Default)]
pub struct Endpoint {
    pub adapter: Adapter,
    /// Địa chỉ gốc, VD `https://api.openai.com/v1`, `http://127.0.0.1:11434/v1`.
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    /// Header thêm (VD: `HTTP-Referer` cho OpenRouter, header riêng của proxy).
    pub extra_headers: Vec<(String, String)>,
    /// Chỉ Azure: `api-version`.
    pub api_version: Option<String>,
    /// Thời gian chờ tối đa cho một yêu cầu (giây). 0 = mặc định 120 s.
    pub timeout_secs: u64,
    /// Nhận dạng giọng nói qua `/chat/completions` với `input_audio` (model nghe được trên llama.cpp…)
    /// thay vì `/audio/transcriptions`. Xem [`Caps::stt_chat`](crate::Caps::stt_chat).
    pub stt_chat: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone)]
pub struct Message {
    pub role: Role,
    pub content: String,
}

impl Message {
    pub fn user(s: impl Into<String>) -> Self {
        Self { role: Role::User, content: s.into() }
    }
    pub fn assistant(s: impl Into<String>) -> Self {
        Self { role: Role::Assistant, content: s.into() }
    }
}

/// Một yêu cầu hội thoại.
#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// Yêu cầu model trả JSON (nếu nhà cung cấp hỗ trợ chế độ JSON).
    pub json: bool,
}

/// Nhận từng đoạn chữ khi nhà cung cấp trả về dạng streaming.
pub type OnToken<'a> = &'a mut dyn FnMut(&str);

/// Danh sách model của điểm kết nối.
pub fn list_models(ep: &Endpoint) -> Result<Vec<String>, AiError> {
    let mut v = match ep.adapter {
        Adapter::OpenAi => openai::list_models(ep),
        Adapter::Anthropic => anthropic::list_models(ep),
        Adapter::Gemini => gemini::list_models(ep),
        Adapter::Azure => azure::list_models(ep),
    }?;
    v.sort();
    v.dedup();
    Ok(v)
}

/// Gửi hội thoại. Có `on_token` thì dùng streaming (nếu adapter hỗ trợ), trả về toàn bộ câu trả lời.
pub fn chat(ep: &Endpoint, req: &ChatRequest, mut on_token: Option<OnToken<'_>>) -> Result<String, AiError> {
    // Claude đời mới (và một số model suy luận của OpenAI) không nhận `temperature`: không gửi cho Claude;
    // nhà cung cấp khác báo lỗi 400 vì `temperature` thì gửi lại một lần không kèm tham số này.
    let mut req = std::borrow::Cow::Borrowed(req);
    if ep.adapter == Adapter::Anthropic && req.temperature.is_some() {
        req.to_mut().temperature = None;
    }
    // Bọc callback để dùng được cho cả lần gửi lại.
    let stream = on_token.is_some();
    let mut emit = |t: &str| {
        if let Some(cb) = on_token.as_mut() {
            cb(t);
        }
    };
    match send_chat(ep, &req, if stream { Some(&mut emit) } else { None }) {
        Err(AiError::Http { status: 400, body }) if req.temperature.is_some() && body.contains("temperature") => {
            req.to_mut().temperature = None;
            send_chat(ep, &req, if stream { Some(&mut emit) } else { None })
        }
        r => r,
    }
}

fn send_chat(ep: &Endpoint, req: &ChatRequest, on_token: Option<OnToken<'_>>) -> Result<String, AiError> {
    match ep.adapter {
        Adapter::OpenAi => openai::chat(ep, req, on_token),
        Adapter::Anthropic => anthropic::chat(ep, req, on_token),
        Adapter::Gemini => gemini::chat(ep, req, on_token),
        Adapter::Azure => azure::chat(ep, req, on_token),
    }
}

/// Nhận dạng giọng nói một đoạn âm thanh (f32 mono). Chỉ adapter OpenAI-compatible hỗ trợ
/// (`/audio/transcriptions`: OpenAI, Groq…; hoặc `/chat/completions` + `input_audio` khi `ep.stt_chat`).
pub fn transcribe(ep: &Endpoint, samples: &[f32], sample_rate: u32, lang: Option<&str>) -> Result<String, AiError> {
    match ep.adapter {
        Adapter::OpenAi if ep.stt_chat => openai::transcribe_chat(ep, samples, sample_rate, lang),
        Adapter::OpenAi => openai::transcribe(ep, samples, sample_rate, lang),
        _ => Err(AiError::Unsupported),
    }
}

/// Mở phiên nhận dạng realtime (WebSocket). Chỉ adapter OpenAI-compatible (OpenAI Realtime API).
/// `in_rate`: tần số âm thanh sẽ đưa vào [`realtime::RealtimeStt::send`].
pub fn realtime(
    ep: &Endpoint,
    in_rate: u32,
    opts: &realtime::RealtimeOptions,
) -> Result<Box<dyn realtime::RealtimeStt>, AiError> {
    match ep.adapter {
        Adapter::OpenAi => Ok(Box::new(realtime::RealtimeSession::connect(ep, in_rate, opts)?)),
        _ => Err(AiError::Unsupported),
    }
}
