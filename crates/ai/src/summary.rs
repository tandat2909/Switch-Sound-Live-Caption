//! Tóm tắt phụ đề thành checklist / việc cần làm / đề xuất.
//!
//! - Model tự nhận diện loại nội dung (cuộc họp, bài giảng, tin tức…) rồi chọn cách trình bày.
//! - Người dùng có thể đưa yêu cầu riêng ("liệt kê các deadline", "viết email tóm tắt"…).
//! - Phiên dài: chia đoạn, ghi chú từng đoạn rồi gộp (map-reduce) để không vượt ngữ cảnh model.
//! - Kết quả JSON có cấu trúc; model không trả JSON chuẩn thì giữ phần chữ làm tóm tắt.

use serde::{Deserialize, Serialize};

use crate::{chat, AiError, ChatRequest, Endpoint, Message};

/// Một dòng phụ đề: mốc thời gian (VD "00:12:05") + nội dung.
#[derive(Debug, Clone)]
pub struct Line {
    pub time: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Item {
    pub text: String,
    /// Người phụ trách (nếu được nhắc).
    pub owner: Option<String>,
    /// Hạn chót (nếu được nhắc), giữ nguyên cách nói.
    pub due: Option<String>,
    /// Mốc thời gian trong phụ đề nơi mục này được nhắc tới.
    pub time: Option<String>,
}

/// Kết quả tóm tắt.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Summary {
    /// meeting | lecture | tutorial | news | podcast | other
    pub kind: String,
    pub title: String,
    pub summary: String,
    /// Checklist: việc cần làm / các bước làm theo.
    pub checklist: Vec<Item>,
    pub decisions: Vec<String>,
    pub open_questions: Vec<String>,
    /// Đề xuất cho người dùng ("bạn có muốn…").
    pub suggestions: Vec<String>,
}

/// Mỗi đoạn gửi đi tối đa bấy nhiêu ký tự phụ đề.
const CHUNK_CHARS: usize = 12_000;

fn transcript_text(lines: &[Line]) -> String {
    lines.iter().map(|l| format!("[{}] {}", l.time, l.text)).collect::<Vec<_>>().join("\n")
}

fn chunks(lines: &[Line]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for l in lines {
        let row = format!("[{}] {}\n", l.time, l.text);
        if !cur.is_empty() && cur.len() + row.len() > CHUNK_CHARS {
            out.push(std::mem::take(&mut cur));
        }
        cur.push_str(&row);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn system(answer_lang: &str) -> String {
    format!(
        "You analyse transcripts of live captions (speech recognised automatically, may contain errors). \
First detect what kind of content it is: meeting, lecture, tutorial, news, podcast or other. Then produce what is most \
useful for that kind: for meetings the action items (who, what, deadline), decisions and open questions; for lectures \
and tutorials the key points and the steps to follow as a checklist; for news/podcasts a point-by-point summary. \
Always add 1-3 short suggestions of what the user might want next. Write every text field in {answer_lang}. \
Use the [hh:mm:ss] timestamps from the transcript in the `time` fields. Do not invent facts that are not in the transcript. \
Reply with JSON only, matching exactly: {{\"kind\":\"meeting|lecture|tutorial|news|podcast|other\",\"title\":\"\",\"summary\":\"\",\
\"checklist\":[{{\"text\":\"\",\"owner\":null,\"due\":null,\"time\":null}}],\"decisions\":[],\"open_questions\":[],\"suggestions\":[]}}"
    )
}

/// Lấy JSON trong câu trả lời (bỏ ```json … ``` và chữ thừa xung quanh).
pub fn extract_json(s: &str) -> Option<&str> {
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    (end > start).then(|| &s[start..=end])
}

/// Đọc kết quả; không ra JSON hợp lệ thì coi toàn bộ chữ là phần tóm tắt.
pub fn parse_summary(out: &str) -> Summary {
    if let Some(j) = extract_json(out) {
        if let Ok(s) = serde_json::from_str::<Summary>(j) {
            return s;
        }
    }
    Summary { kind: "other".into(), summary: out.trim().to_string(), ..Default::default() }
}

/// Tóm tắt phụ đề. `user_request`: yêu cầu riêng của người dùng (có thể trống).
/// `answer_lang`: ngôn ngữ viết kết quả, VD "Vietnamese".
pub fn summarize(
    ep: &Endpoint,
    lines: &[Line],
    user_request: &str,
    answer_lang: &str,
    json_mode: bool,
) -> Result<Summary, AiError> {
    if lines.is_empty() {
        return Ok(Summary::default());
    }
    let parts = chunks(lines);
    // Phiên dài: ghi chú từng đoạn trước, rồi tóm tắt trên các ghi chú.
    let material = if parts.len() == 1 {
        transcript_text(lines)
    } else {
        let mut notes = Vec::new();
        for (i, p) in parts.iter().enumerate() {
            let req = ChatRequest {
                system: Some(
                    "Write dense bullet notes of this part of a caption transcript. Keep [hh:mm:ss] timestamps, \
names, numbers, tasks, deadlines and decisions. No introduction."
                        .into(),
                ),
                messages: vec![Message::user(format!("Part {}/{}:\n{p}", i + 1, parts.len()))],
                temperature: Some(0.2),
                max_tokens: Some(1500),
                json: false,
            };
            notes.push(chat(ep, &req, None)?);
        }
        format!("(Notes made from {} parts of a long transcript)\n{}", parts.len(), notes.join("\n"))
    };
    let mut user = String::new();
    if !user_request.trim().is_empty() {
        user.push_str("User request (follow it, still answer in the JSON shape; put the requested output in `summary` and/or `checklist`): ");
        user.push_str(user_request.trim());
        user.push_str("\n\n");
    }
    user.push_str("Transcript:\n");
    user.push_str(&material);
    let req = ChatRequest {
        system: Some(system(answer_lang)),
        messages: vec![Message::user(user)],
        temperature: Some(0.2),
        max_tokens: Some(2500),
        json: json_mode,
    };
    Ok(parse_summary(&chat(ep, &req, None)?))
}

/// Xuất Markdown (lưu kèm file phụ đề, sao chép).
pub fn to_markdown(s: &Summary, labels: &MarkdownLabels) -> String {
    let mut md = String::new();
    md.push_str(&format!("# {}\n\n", if s.title.is_empty() { labels.default_title } else { &s.title }));
    if !s.summary.is_empty() {
        md.push_str(&s.summary);
        md.push_str("\n\n");
    }
    let section = |md: &mut String, title: &str, items: &[String]| {
        if !items.is_empty() {
            md.push_str(&format!("## {title}\n\n"));
            for i in items {
                md.push_str(&format!("- {i}\n"));
            }
            md.push('\n');
        }
    };
    if !s.checklist.is_empty() {
        md.push_str(&format!("## {}\n\n", labels.checklist));
        for it in &s.checklist {
            let mut extra = Vec::new();
            if let Some(o) = it.owner.as_deref().filter(|x| !x.is_empty()) {
                extra.push(o.to_string());
            }
            if let Some(d) = it.due.as_deref().filter(|x| !x.is_empty()) {
                extra.push(d.to_string());
            }
            if let Some(t) = it.time.as_deref().filter(|x| !x.is_empty()) {
                extra.push(format!("[{t}]"));
            }
            let tail = if extra.is_empty() { String::new() } else { format!(" — {}", extra.join(" · ")) };
            md.push_str(&format!("- [ ] {}{tail}\n", it.text));
        }
        md.push('\n');
    }
    section(&mut md, labels.decisions, &s.decisions);
    section(&mut md, labels.open_questions, &s.open_questions);
    section(&mut md, labels.suggestions, &s.suggestions);
    md
}

/// Tiêu đề các mục khi xuất Markdown (theo ngôn ngữ giao diện).
pub struct MarkdownLabels<'a> {
    pub default_title: &'a str,
    pub checklist: &'a str,
    pub decisions: &'a str,
    pub open_questions: &'a str,
    pub suggestions: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::serve;
    use crate::Adapter;

    #[test]
    fn json_extraction_and_fallback() {
        let s = parse_summary("```json\n{\"kind\":\"meeting\",\"title\":\"Họp\",\"checklist\":[{\"text\":\"Gửi báo cáo\",\"owner\":\"An\",\"due\":\"thứ 6\"}]}\n```");
        assert_eq!(s.kind, "meeting");
        assert_eq!(s.checklist[0].owner.as_deref(), Some("An"));
        let f = parse_summary("Chỉ là chữ thường");
        assert_eq!(f.kind, "other");
        assert_eq!(f.summary, "Chỉ là chữ thường");
    }

    #[test]
    fn chunking_long_transcripts() {
        let lines: Vec<Line> = (0..2000).map(|i| Line { time: format!("00:{i:04}"), text: "x".repeat(20) }).collect();
        let c = chunks(&lines);
        assert!(c.len() > 1);
        assert!(c.iter().all(|p| p.len() <= CHUNK_CHARS));
        assert_eq!(c.iter().map(|p| p.lines().count()).sum::<usize>(), 2000);
    }

    #[test]
    fn summarize_single_part_via_mock() {
        let body = r#"{"choices":[{"message":{"content":"{\"kind\":\"lecture\",\"title\":\"T\",\"summary\":\"S\",\"checklist\":[{\"text\":\"Bước 1\",\"time\":\"00:00:05\"}],\"suggestions\":[\"Lưu lại\"]}"}}]}"#;
        let m = serve(200, "application/json", body);
        let ep = Endpoint { adapter: Adapter::OpenAi, base_url: m.base.clone(), model: "m".into(), ..Default::default() };
        let lines = vec![Line { time: "00:00:05".into(), text: "Đầu tiên mở cài đặt".into() }];
        let s = summarize(&ep, &lines, "liệt kê các bước", "Vietnamese", true).unwrap();
        assert_eq!(s.kind, "lecture");
        assert_eq!(s.checklist[0].text, "Bước 1");
        let r = m.request();
        assert!(r.contains("json_object") && r.contains("liệt kê các bước") && r.contains("[00:00:05]"));
    }

    #[test]
    fn markdown_export() {
        let s = Summary {
            title: "Họp tuần".into(),
            summary: "Tóm tắt.".into(),
            checklist: vec![Item { text: "Gửi file".into(), owner: Some("Bình".into()), due: Some("mai".into()), time: Some("00:01:02".into()) }],
            decisions: vec!["Chốt ngày".into()],
            ..Default::default()
        };
        let l = MarkdownLabels { default_title: "T", checklist: "Việc cần làm", decisions: "Quyết định", open_questions: "Q", suggestions: "Đề xuất" };
        let md = to_markdown(&s, &l);
        assert!(md.starts_with("# Họp tuần"));
        assert!(md.contains("- [ ] Gửi file — Bình · mai · [00:01:02]"));
        assert!(md.contains("## Quyết định\n\n- Chốt ngày"));
    }
}
