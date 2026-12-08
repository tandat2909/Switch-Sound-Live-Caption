//! Dịch phụ đề bằng LLM: gửi kèm vài câu trước làm ngữ cảnh để dịch tự nhiên hơn.

use crate::{chat, AiError, ChatRequest, Endpoint, Message, OnToken};

/// Tên ngôn ngữ (tiếng Anh, để model hiểu) theo mã ngắn.
pub fn language_name(code: &str) -> &str {
    match code {
        "vi" => "Vietnamese",
        "en" => "English",
        "zh" => "Chinese (Simplified)",
        "ja" => "Japanese",
        "ko" => "Korean",
        "fr" => "French",
        "de" => "German",
        "es" => "Spanish",
        "ru" => "Russian",
        "th" => "Thai",
        "id" => "Indonesian",
        "ar" => "Arabic",
        "pt" => "Portuguese",
        "it" => "Italian",
        other => other,
    }
}

/// Yêu cầu dịch một câu phụ đề. `context`: các câu ngay trước (bản gốc), không dịch lại.
pub fn request(text: &str, source: Option<&str>, target: &str, context: &[String]) -> ChatRequest {
    let from = source.map(language_name).map(|s| format!(" from {s}")).unwrap_or_default();
    let system = format!(
        "You translate live video subtitles{from} into {}. Reply with the translation of the given line only: \
no quotes, no notes, no explanations. Keep names, numbers and tone. If the line is already in {}, \
return it unchanged.",
        language_name(target),
        language_name(target)
    );
    let mut user = String::new();
    if !context.is_empty() {
        user.push_str("Previous lines (context only, do not translate):\n");
        for c in context.iter().rev().take(4).rev() {
            user.push_str("- ");
            user.push_str(c);
            user.push('\n');
        }
        user.push('\n');
    }
    user.push_str("Line to translate:\n");
    user.push_str(text);
    ChatRequest {
        system: Some(system),
        messages: vec![Message::user(user)],
        temperature: Some(0.2),
        max_tokens: Some(512),
        json: false,
    }
}

/// Bỏ phần thừa model hay thêm: ngoặc kép bao ngoài, tiền tố "Translation:".
pub fn clean(out: &str) -> String {
    let mut s = out.trim();
    for p in ["Translation:", "Bản dịch:", "Dịch:"] {
        if let Some(r) = s.strip_prefix(p) {
            s = r.trim();
        }
    }
    let s = s.trim_matches(|c| c == '"' || c == '“' || c == '”').trim();
    s.to_string()
}

/// Dịch một câu (streaming nếu có `on_token`).
pub fn translate(
    ep: &Endpoint,
    text: &str,
    source: Option<&str>,
    target: &str,
    context: &[String],
    on_token: Option<OnToken<'_>>,
) -> Result<String, AiError> {
    let out = chat(ep, &request(text, source, target, context), on_token)?;
    Ok(clean(&out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_has_context_and_target() {
        let ctx: Vec<String> = (1..=6).map(|i| format!("c{i}")).collect();
        let r = request("Hello", Some("en"), "vi", &ctx);
        assert!(r.system.as_deref().unwrap().contains("into Vietnamese"));
        assert!(r.system.as_deref().unwrap().contains("from English"));
        let u = &r.messages[0].content;
        assert!(u.contains("- c3") && u.contains("- c6") && !u.contains("- c2"));
        assert!(u.ends_with("Hello"));
    }

    #[test]
    fn clean_output() {
        assert_eq!(clean("  \"Xin chào\" "), "Xin chào");
        assert_eq!(clean("Translation: Bonjour"), "Bonjour");
        assert_eq!(clean("“Chào”"), "Chào");
    }
}
