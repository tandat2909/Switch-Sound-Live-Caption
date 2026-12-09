use std::fmt;

use switch_sound_core::t;

/// Lỗi khi gọi AI API.
#[derive(Debug, Clone, PartialEq)]
pub enum AiError {
    /// Máy chủ trả mã lỗi HTTP (kèm nội dung để hiển thị / gỡ lỗi).
    Http { status: u16, body: String },
    /// Không kết nối được (mạng, DNS, timeout…).
    Network(String),
    /// Phản hồi không đọc được.
    Parse(String),
    /// Thiếu API key.
    MissingKey,
    /// Nhà cung cấp / adapter không có tính năng này.
    Unsupported,
    /// Người dùng huỷ hoặc hết thời gian chờ (VD: kết nối OAuth).
    Cancelled,
    /// Model từ chối trả lời yêu cầu này (`stop_reason: refusal`).
    Refused,
}

impl AiError {
    /// Thông báo gọn từ nội dung lỗi JSON thường gặp: {"error":{"message":"…"}} / {"error":"…"}.
    fn short_body(&self) -> String {
        let AiError::Http { body, .. } = self else { return String::new() };
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
            let e = &v["error"];
            if let Some(m) = e["message"].as_str().or_else(|| e.as_str()).or_else(|| v["message"].as_str()) {
                return m.to_string();
            }
        }
        body.chars().take(200).collect()
    }
}

impl fmt::Display for AiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            AiError::Http { status: 401 | 403, .. } => t!("API key không hợp lệ hoặc không có quyền ({})", self.short_body()),
            AiError::Http { status: 404, .. } => t!("Không tìm thấy (sai địa chỉ hoặc model): {}", self.short_body()),
            AiError::Http { status: 429, .. } => t!("Vượt giới hạn gọi API, thử lại sau: {}", self.short_body()),
            AiError::Http { status, .. } => t!("Lỗi máy chủ {}: {}", status, self.short_body()),
            AiError::Network(e) => t!("Không kết nối được: {}", e),
            AiError::Parse(e) => t!("Phản hồi không hợp lệ: {}", e),
            AiError::MissingKey => t!("Chưa nhập API key"),
            AiError::Unsupported => t!("Nhà cung cấp này không hỗ trợ tính năng này"),
            AiError::Cancelled => t!("Đã huỷ hoặc hết thời gian chờ"),
            AiError::Refused => t!("AI từ chối trả lời yêu cầu này. Thử viết lại yêu cầu."),
        };
        f.write_str(&s)
    }
}

impl std::error::Error for AiError {}

impl From<ureq::Error> for AiError {
    fn from(e: ureq::Error) -> Self {
        match e {
            ureq::Error::Status(status, resp) => {
                AiError::Http { status, body: resp.into_string().unwrap_or_default() }
            }
            ureq::Error::Transport(t) => AiError::Network(t.to_string()),
        }
    }
}

impl From<std::io::Error> for AiError {
    fn from(e: std::io::Error) -> Self {
        AiError::Network(e.to_string())
    }
}
