//! Cấu hình người dùng: quy tắc theo ứng dụng, lưu ở ~/.config/switch-sound/config.json

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::model::Stream;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Rule {
    /// Khoá ứng dụng (xem [`app_key`]).
    pub app: String,
    /// Tên các thiết bị (sink) mà ứng dụng luôn phát ra.
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    #[serde(default)]
    pub rules: Vec<Rule>,
    /// Bluetooth ngắt và không còn thiết bị nào trong quy tắc -> về loa máy.
    #[serde(default = "yes")]
    pub fallback_to_speaker: bool,
    /// Phụ đề: model nhận dạng mặc định ("en" | "multi").
    #[serde(default)]
    pub caption_model: Option<String>,
    /// Phụ đề: ngôn ngữ dịch mặc định (None = không dịch).
    #[serde(default)]
    pub caption_translate: Option<String>,
    /// Bộ xử lý cho nhận dạng: "cpu" | "gpu" (GPU qua Vulkan, dùng cho Whisper).
    #[serde(default)]
    pub compute_device: Option<String>,
    /// GPU chạy Whisper, theo tên card (None = tự chọn, ưu tiên card rời). Lưu tên chứ không lưu số thứ
    /// tự vì thứ tự Vulkan liệt kê có thể đổi (cập nhật driver, cắm card ngoài).
    #[serde(default)]
    pub gpu_name: Option<String>,
    /// Số luồng CPU cho nhận dạng / dịch (None = tự chọn).
    #[serde(default)]
    pub cpu_threads: Option<u32>,
    /// Thư mục lưu phụ đề (None = ~/Documents/Switch Sound).
    #[serde(default)]
    pub caption_save_dir: Option<String>,
    /// Kiểu chữ của phụ đề nổi.
    #[serde(default)]
    pub caption_style: CaptionStyle,
    /// Ngôn ngữ giao diện: "vi" (mặc định) | "en" | "system".
    #[serde(default)]
    pub language: Option<String>,
    /// Kết nối AI API (không chứa API key: key nằm trong keychain hệ điều hành).
    #[serde(default)]
    pub ai: AiSettings,
    /// Thanh bên cửa sổ chính đang thu nhỏ (chỉ hiện icon).
    #[serde(default)]
    pub sidebar_collapsed: bool,
}

/// Cấu hình AI API.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AiSettings {
    /// Nhà cung cấp đã cấu hình.
    pub providers: Vec<AiProvider>,
    /// Nhà cung cấp dùng để dịch phụ đề (None = dịch trên máy bằng Opus-MT / M2M100).
    pub translate_with: Option<String>,
    /// Nhà cung cấp dùng để nhận dạng giọng nói qua API.
    pub stt_with: Option<String>,
    /// Nhận dạng qua API theo kiểu realtime (WebSocket) thay vì theo câu, nếu nhà cung cấp hỗ trợ.
    pub stt_realtime: bool,
    /// Ngôn ngữ nói khi nhận dạng qua API ("vi", "en"…; None = tự nhận diện). Báo trước ngôn ngữ giúp
    /// model không đoán nhầm câu ngắn sang ngôn ngữ khác.
    pub stt_lang: Option<String>,
    /// Nhà cung cấp dùng để tóm tắt phụ đề.
    pub summary_with: Option<String>,
}

/// Một nhà cung cấp AI đã cấu hình.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AiProvider {
    /// Mã trong danh mục (openai, anthropic, gemini, ollama…).
    pub id: String,
    /// Địa chỉ gốc; trống = mặc định của nhà cung cấp.
    pub base_url: String,
    /// Model dùng cho chat (dịch, tóm tắt).
    pub model: String,
    /// Model nhận dạng giọng nói (VD: whisper-1, gpt-4o-transcribe, whisper-large-v3).
    pub stt_model: String,
    /// Azure: api-version.
    pub api_version: String,
    /// Đã kết nối (kiểm tra thành công hoặc đã lưu key).
    pub connected: bool,
}

impl AiSettings {
    pub fn provider(&self, id: &str) -> Option<&AiProvider> {
        self.providers.iter().find(|p| p.id == id)
    }

    pub fn provider_mut(&mut self, id: &str) -> &mut AiProvider {
        if let Some(i) = self.providers.iter().position(|p| p.id == id) {
            return &mut self.providers[i];
        }
        self.providers.push(AiProvider { id: id.to_string(), ..Default::default() });
        self.providers.last_mut().unwrap()
    }

    /// Bỏ nhà cung cấp; các mục "dùng để…" trỏ tới nó cũng bị gỡ.
    pub fn remove(&mut self, id: &str) {
        self.providers.retain(|p| p.id != id);
        for slot in [&mut self.translate_with, &mut self.stt_with, &mut self.summary_with] {
            if slot.as_deref() == Some(id) {
                *slot = None;
            }
        }
        if self.stt_with.is_none() {
            self.stt_realtime = false;
        }
    }
}

/// Kiểu hiển thị phụ đề nổi: cỡ chữ, phông, màu chữ / bản dịch / nền.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CaptionStyle {
    pub font_size: u32,
    pub font_family: String,
    /// Màu dạng "#RRGGBB".
    pub text_color: String,
    pub translation_color: String,
    pub background: String,
    /// Độ đậm nền, 0–100 (%).
    pub background_opacity: u32,
    /// Số dòng hiển thị tối đa cho mỗi phần (gốc / bản dịch), 1–4.
    pub max_lines: u32,
}

impl Default for CaptionStyle {
    fn default() -> Self {
        Self {
            font_size: 24,
            font_family: "Be Vietnam Pro".into(),
            text_color: "#FFFFFF".into(),
            translation_color: "#FFE27A".into(),
            background: "#080A0E".into(),
            background_opacity: 78,
            max_lines: 2,
        }
    }
}

fn yes() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Self { rules: Vec::new(), fallback_to_speaker: true, caption_model: None, caption_translate: None, compute_device: None, gpu_name: None, cpu_threads: None, caption_save_dir: None, caption_style: CaptionStyle::default(), language: None, ai: AiSettings::default(), sidebar_collapsed: false }
    }
}

/// Khoá nhận diện ứng dụng: tên ứng dụng, nếu không có thì tên tiến trình.
/// (Tên tiến trình hay trùng giữa các app: python3, electron, pacat...)
pub fn app_key(s: &Stream) -> String {
    let name = s.app_name.trim();
    if !name.is_empty() {
        name.to_lowercase()
    } else {
        s.binary.as_deref().unwrap_or("?").to_lowercase()
    }
}

impl Config {
    /// Linux: ~/.config/switch-sound/config.json ($XDG_CONFIG_HOME),
    /// Windows: %APPDATA%\switch-sound, macOS: ~/Library/Application Support/switch-sound.
    pub fn path() -> PathBuf {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("switch-sound").join("config.json")
    }

    /// Đọc cấu hình; file không có hoặc hỏng thì dùng mặc định.
    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let p = Self::path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).expect("serialize config"))?;
        std::fs::rename(tmp, p)
    }

    pub fn rule_for(&self, app: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.app == app)
    }

    pub fn set_rule(&mut self, app: &str, targets: Vec<String>) {
        match self.rules.iter_mut().find(|r| r.app == app) {
            Some(r) => r.targets = targets,
            None => self.rules.push(Rule { app: app.to_string(), targets }),
        }
    }

    pub fn remove_rule(&mut self, app: &str) {
        self.rules.retain(|r| r.app != app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_crud_and_json() {
        let mut c = Config::default();
        c.set_rule("chrome", vec!["bluez_output.x".into()]);
        c.set_rule("chrome", vec!["a".into(), "b".into()]);
        c.set_rule("spotify", vec!["a".into()]);
        assert_eq!(c.rule_for("chrome").unwrap().targets.len(), 2);
        c.remove_rule("spotify");
        assert!(c.rule_for("spotify").is_none());
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        let old: Config = serde_json::from_str("{}").unwrap();
        assert!(old.fallback_to_speaker);
        // Cấu hình AI cũ (chưa có stt_realtime) vẫn đọc được.
        let old: Config = serde_json::from_str(r#"{"ai":{"stt_with":"openai"}}"#).unwrap();
        assert_eq!(old.ai.stt_with.as_deref(), Some("openai"));
        assert!(!old.ai.stt_realtime);
    }
}
