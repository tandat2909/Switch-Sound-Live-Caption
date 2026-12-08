//! Đa ngôn ngữ cho chuỗi trong mã Rust.
//!
//! Tiếng Việt là ngôn ngữ gốc: chuỗi viết thẳng tiếng Việt trong code, bọc bằng [`t!`].
//! Bản tiếng Anh nằm ở `locales/en.json` (khoá = chuỗi tiếng Việt), được nhúng vào binary.
//! Giao diện Slint dịch riêng bằng `@tr(...)` + file `.po` (xem crates/app/lang).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Vi,
    En,
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Đổi ngôn ngữ cho các chuỗi `t!()` từ giờ trở đi.
pub fn set_lang(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == Lang::En as u8 { Lang::En } else { Lang::Vi }
}

/// Cài đặt ngôn ngữ ("vi" | "en" | "system") -> ngôn ngữ dùng thật.
/// "system": máy dùng tiếng Việt thì tiếng Việt, còn lại tiếng Anh.
pub fn resolve(setting: &str, system_locale: Option<&str>) -> Lang {
    match setting {
        "en" => Lang::En,
        "system" => match system_locale {
            Some(l) if l.to_ascii_lowercase().starts_with("vi") => Lang::Vi,
            _ => Lang::En,
        },
        _ => Lang::Vi,
    }
}

fn english() -> &'static HashMap<String, String> {
    static EN: OnceLock<HashMap<String, String>> = OnceLock::new();
    EN.get_or_init(|| serde_json::from_str(include_str!("../locales/en.json")).expect("locales/en.json hợp lệ"))
}

/// Dịch một chuỗi gốc tiếng Việt theo ngôn ngữ hiện tại (không có bản dịch thì giữ nguyên).
pub fn tr(vi: &'static str) -> &'static str {
    match lang() {
        Lang::Vi => vi,
        Lang::En => english().get(vi).map(|s| s.as_str()).unwrap_or(vi),
    }
}

/// Thay lần lượt từng `{}` trong mẫu bằng các tham số.
pub fn fill(template: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut it = args.iter();
    let mut rest = template;
    while let Some(i) = rest.find("{}") {
        out.push_str(&rest[..i]);
        match it.next() {
            Some(a) => out.push_str(a),
            None => out.push_str("{}"),
        }
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}

/// Chuỗi đa ngôn ngữ: `t!("Đã lưu {}", ten_file)` — mẫu viết tiếng Việt, `{}` là chỗ điền.
#[macro_export]
macro_rules! t {
    ($s:literal) => {
        $crate::i18n::tr($s).to_string()
    };
    ($s:literal, $($arg:expr),+ $(,)?) => {
        $crate::i18n::fill($crate::i18n::tr($s), &[$(($arg).to_string()),+])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_setting() {
        assert_eq!(resolve("vi", Some("en-US")), Lang::Vi);
        assert_eq!(resolve("en", Some("vi-VN")), Lang::En);
        assert_eq!(resolve("system", Some("vi-VN")), Lang::Vi);
        assert_eq!(resolve("system", Some("fr-FR")), Lang::En);
        assert_eq!(resolve("system", None), Lang::En);
        assert_eq!(resolve("", None), Lang::Vi);
    }

    #[test]
    fn fill_placeholders() {
        assert_eq!(fill("Đặt {} làm {}", &["A".into(), "B".into()]), "Đặt A làm B");
        assert_eq!(fill("{} %", &["5".into()]), "5 %");
        assert_eq!(fill("không có", &[]), "không có");
    }

    #[test]
    fn english_catalog_parses() {
        assert!(!english().is_empty());
    }
}
