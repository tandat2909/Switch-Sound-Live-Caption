//! Ngôn ngữ giao diện: tiếng Việt (gốc, mặc định) hoặc tiếng Anh.
//!
//! - Chuỗi Slint: `@tr("…")`, bản dịch đóng gói từ `lang/en/LC_MESSAGES/switch-sound-app.po`.
//! - Chuỗi Rust: `switch_sound_core::t!("…")`, bản dịch ở `crates/core/locales/en.json`.
//! Kiểm tra bản dịch còn thiếu: `scripts/i18n.py check`.

use switch_sound_core::i18n::{self, Lang};

/// Cài đặt đang lưu ("vi" | "en" | "system"); chưa chọn thì tiếng Việt.
pub fn setting(cfg: &switch_sound_core::Config) -> String {
    cfg.language.clone().filter(|l| !l.is_empty()).unwrap_or_else(|| "vi".into())
}

/// Áp ngôn ngữ cho toàn app (gọi sau khi đã tạo cửa sổ Slint đầu tiên).
pub fn apply(setting: &str) {
    let lang = i18n::resolve(setting, sys_locale::get_locale().as_deref());
    i18n::set_lang(lang);
    let code = match lang {
        Lang::Vi => "", // ngôn ngữ gốc
        Lang::En => "en",
    };
    if let Err(e) = slint::select_bundled_translation(code) {
        eprintln!("không đổi được ngôn ngữ giao diện: {e:?}");
    }
}
