//! Danh mục nhà cung cấp có sẵn và khả năng của từng nhà cung cấp.

/// Chuẩn API (cách gọi) của nhà cung cấp.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Adapter {
    #[default]
    OpenAi,
    Anthropic,
    Gemini,
    Azure,
}

impl Adapter {
    pub fn key(self) -> &'static str {
        match self {
            Adapter::OpenAi => "openai",
            Adapter::Anthropic => "anthropic",
            Adapter::Gemini => "gemini",
            Adapter::Azure => "azure",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        Some(match s {
            "openai" => Adapter::OpenAi,
            "anthropic" => Adapter::Anthropic,
            "gemini" => Adapter::Gemini,
            "azure" => Adapter::Azure,
            _ => return None,
        })
    }
}

/// Khả năng của nhà cung cấp; giao diện chỉ hiện nhà cung cấp ở chỗ dùng được.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Caps {
    /// Hội thoại (dùng cho dịch phụ đề, tóm tắt).
    pub chat: bool,
    /// Trả lời dạng streaming (chữ hiện dần).
    pub stream: bool,
    /// Nhận dạng giọng nói theo đoạn âm thanh (`/audio/transcriptions`).
    pub stt_file: bool,
    /// Nhận dạng giọng nói realtime qua WebSocket (OpenAI Realtime API).
    pub stt_realtime: bool,
    /// `stt_file` làm bằng model nghe được âm thanh qua `/chat/completions` (`input_audio`: Gemma 3n / 4,
    /// Qwen2.5-Omni… trên llama.cpp server) thay vì `/audio/transcriptions`.
    pub stt_chat: bool,
    /// Lấy được danh sách model.
    pub models_list: bool,
    /// Đăng nhập một chạm (OAuth) để lấy key.
    pub oauth: bool,
    /// Chạy trên máy (không gửi dữ liệu ra ngoài, không cần key).
    pub local: bool,
    /// Chế độ trả JSON (để ra checklist có cấu trúc).
    pub json: bool,
}

/// Một nhà cung cấp trong danh mục.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub adapter: Adapter,
    pub base_url: &'static str,
    /// Trang tạo API key (nút "Lấy API key").
    pub key_url: Option<&'static str>,
    pub caps: Caps,
    /// Tên file logo trong `crates/app/ui/icons/providers/` (không có thì hiện chữ cái đầu).
    pub logo: &'static str,
    /// Model gợi ý khi chưa chọn.
    pub default_model: &'static str,
    /// Cần API key mới dùng được.
    pub needs_key: bool,
}

const CHAT: Caps = Caps {
    chat: true,
    stream: true,
    stt_file: false,
    stt_realtime: false,
    stt_chat: false,
    models_list: true,
    oauth: false,
    local: false,
    json: true,
};

/// Các nhà cung cấp có sẵn. Thứ tự là thứ tự hiển thị.
pub fn catalog() -> Vec<ProviderInfo> {
    vec![
        ProviderInfo {
            id: "openai",
            name: "OpenAI",
            adapter: Adapter::OpenAi,
            base_url: "https://api.openai.com/v1",
            key_url: Some("https://platform.openai.com/api-keys"),
            caps: Caps { stt_file: true, stt_realtime: true, ..CHAT },
            logo: "openai.svg",
            default_model: "gpt-4o-mini",
            needs_key: true,
        },
        ProviderInfo {
            id: "anthropic",
            name: "Claude (Anthropic)",
            adapter: Adapter::Anthropic,
            base_url: "https://api.anthropic.com/v1",
            key_url: Some("https://console.anthropic.com/settings/keys"),
            caps: Caps { json: false, ..CHAT },
            logo: "anthropic.svg",
            default_model: "claude-haiku-5-5",
            needs_key: true,
        },
        ProviderInfo {
            id: "gemini",
            name: "Google Gemini",
            adapter: Adapter::Gemini,
            base_url: "https://generativelanguage.googleapis.com/v1beta",
            key_url: Some("https://aistudio.google.com/apikey"),
            caps: CHAT,
            logo: "gemini.svg",
            default_model: "gemini-2.5-flash",
            needs_key: true,
        },
        ProviderInfo {
            id: "openrouter",
            name: "OpenRouter",
            adapter: Adapter::OpenAi,
            base_url: "https://openrouter.ai/api/v1",
            key_url: Some("https://openrouter.ai/settings/keys"),
            caps: Caps { oauth: true, ..CHAT },
            logo: "openrouter.svg",
            default_model: "openai/gpt-4o-mini",
            needs_key: true,
        },
        ProviderInfo {
            id: "groq",
            name: "Groq",
            adapter: Adapter::OpenAi,
            base_url: "https://api.groq.com/openai/v1",
            key_url: Some("https://console.groq.com/keys"),
            caps: Caps { stt_file: true, ..CHAT },
            logo: "groq.svg",
            default_model: "llama-3.3-70b-versatile",
            needs_key: true,
        },
        ProviderInfo {
            id: "deepseek",
            name: "DeepSeek",
            adapter: Adapter::OpenAi,
            base_url: "https://api.deepseek.com/v1",
            key_url: Some("https://platform.deepseek.com/api_keys"),
            caps: CHAT,
            logo: "deepseek.svg",
            default_model: "deepseek-chat",
            needs_key: true,
        },
        ProviderInfo {
            id: "mistral",
            name: "Mistral AI",
            adapter: Adapter::OpenAi,
            base_url: "https://api.mistral.ai/v1",
            key_url: Some("https://console.mistral.ai/api-keys"),
            caps: CHAT,
            logo: "mistral.svg",
            default_model: "mistral-small-latest",
            needs_key: true,
        },
        ProviderInfo {
            id: "xai",
            name: "xAI (Grok)",
            adapter: Adapter::OpenAi,
            base_url: "https://api.x.ai/v1",
            key_url: Some("https://console.x.ai/"),
            caps: CHAT,
            logo: "xai.svg",
            default_model: "grok-3-mini",
            needs_key: true,
        },
        ProviderInfo {
            id: "azure",
            name: "Azure OpenAI",
            adapter: Adapter::Azure,
            base_url: "https://YOUR-RESOURCE.openai.azure.com",
            key_url: Some("https://portal.azure.com/"),
            caps: Caps { models_list: false, ..CHAT },
            logo: "azure.svg",
            default_model: "",
            needs_key: true,
        },
        ProviderInfo {
            id: "ollama",
            name: "Ollama",
            adapter: Adapter::OpenAi,
            base_url: "http://127.0.0.1:11434/v1",
            key_url: None,
            caps: Caps { local: true, ..CHAT },
            logo: "ollama.svg",
            default_model: "",
            needs_key: false,
        },
        ProviderInfo {
            id: "lmstudio",
            name: "LM Studio",
            adapter: Adapter::OpenAi,
            base_url: "http://127.0.0.1:1234/v1",
            key_url: None,
            caps: Caps { local: true, json: false, ..CHAT },
            logo: "lmstudio.svg",
            default_model: "",
            needs_key: false,
        },
        ProviderInfo {
            id: "llamacpp",
            name: "llama.cpp server",
            adapter: Adapter::OpenAi,
            base_url: "http://127.0.0.1:8080/v1",
            key_url: None,
            // Nhận dạng giọng nói khi server nạp model nghe được (llama-server -m ... --mmproj ...).
            caps: Caps { local: true, json: false, stt_file: true, stt_chat: true, ..CHAT },
            logo: "llamacpp.svg",
            default_model: "",
            needs_key: false,
        },
        ProviderInfo {
            id: "custom",
            name: "OpenAI-compatible (tuỳ chỉnh)",
            adapter: Adapter::OpenAi,
            base_url: "http://127.0.0.1:8000/v1",
            key_url: None,
            caps: Caps { json: false, ..CHAT },
            logo: "",
            default_model: "",
            needs_key: false,
        },
    ]
}

pub fn by_id(id: &str) -> Option<ProviderInfo> {
    catalog().into_iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_unique_and_lookup() {
        let c = catalog();
        let mut ids: Vec<_> = c.iter().map(|p| p.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), c.len());
        assert_eq!(by_id("anthropic").unwrap().adapter, Adapter::Anthropic);
        assert!(by_id("nope").is_none());
        let rt: Vec<_> = c.iter().filter(|p| p.caps.stt_realtime).map(|p| p.id).collect();
        assert_eq!(rt, vec!["openai"]);
        for p in &c {
            assert_eq!(Adapter::from_key(p.adapter.key()), Some(p.adapter));
            assert!(p.caps.chat, "{} phải chat được", p.id);
            if p.caps.stt_realtime {
                assert!(p.caps.stt_file && p.adapter == Adapter::OpenAi, "{}", p.id);
            }
            if p.caps.local {
                assert!(!p.needs_key);
            }
        }
    }
}
