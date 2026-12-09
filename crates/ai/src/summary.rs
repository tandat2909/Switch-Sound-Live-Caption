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

/// Kiểu kết quả người dùng chọn trong cửa sổ tóm tắt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// AI tự chọn cách trình bày theo nội dung.
    Auto,
    /// Checklist việc cần làm.
    Actions,
    /// Các bước làm theo, đánh số.
    Steps,
    /// Gạch đầu dòng ý chính.
    Points,
    /// Email ngắn gửi đồng nghiệp.
    Email,
}

impl Preset {
    pub fn id(self) -> &'static str {
        match self {
            Preset::Auto => "auto",
            Preset::Actions => "action",
            Preset::Steps => "steps",
            Preset::Points => "points",
            Preset::Email => "email",
        }
    }

    pub fn from_id(id: &str) -> Preset {
        match id {
            "action" => Preset::Actions,
            "steps" => Preset::Steps,
            "points" => Preset::Points,
            "email" => Preset::Email,
            _ => Preset::Auto,
        }
    }

    fn instruction(self) -> &'static str {
        match self {
            Preset::Auto => "Detect what kind of content it is (meeting, lecture, tutorial, news, podcast, music, other) and \
choose the most useful format: start with `## ` heading(s); a short summary paragraph; then key points as `- ` bullets, \
action items as `- [ ] ` checklist items (who, what, deadline) when there are tasks, numbered steps `1. ` for instructions.",
            Preset::Actions => "List every task, commitment, follow-up and deadline mentioned, as a Markdown checklist: \
a `## ` heading, then one `- [ ] ` item per task (include who and the deadline when mentioned). If there are none, say so in one sentence.",
            Preset::Steps => "Write the procedure or how-to described in the captions as numbered steps: a `## ` heading, \
then `1. `, `2. `… one action per step.",
            Preset::Points => "Write a short bullet summary: a `## ` heading, then 3-8 `- ` bullets with the key points, facts and numbers.",
            Preset::Email => "Write a short email to a colleague summarizing the content: first line `Subject: …`, then a greeting, \
two or three short paragraphs, and a sign-off. Plain paragraphs, no headings.",
        }
    }
}

/// Ghi chú dài của phụ đề (phiên dài) hoặc chính phụ đề: phần "tài liệu" AI đọc.
/// `cache`: (dấu vân tay phụ đề, kết quả) lần trước — phụ đề không đổi thì không gọi AI lại.
pub fn material(ep: &Endpoint, lines: &[Line], cache: &mut Option<(u64, String)>) -> Result<String, AiError> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for l in lines {
        l.time.hash(&mut h);
        l.text.hash(&mut h);
    }
    let key = h.finish();
    if let Some((k, m)) = cache.as_ref() {
        if *k == key {
            return Ok(m.clone());
        }
    }
    let parts = chunks(lines);
    let m = if parts.len() <= 1 {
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
    *cache = Some((key, m.clone()));
    Ok(m)
}

/// Hướng dẫn hệ thống của cuộc trò chuyện tóm tắt (cố định, để thread / bộ đệm giữ được).
pub fn chat_system(answer_lang: &str) -> String {
    format!(
        "You help the user work with a transcript of live captions (speech recognised automatically, may contain errors). \
The first user message holds the transcript. Each user turn names an output format and may add a request; later turns can \
refer to your earlier answers (rewrite, shorten, translate, continue). Write in {answer_lang} unless the user asks otherwise. \
Use only Markdown: `## ` headings, paragraphs, `- ` bullets, `1. ` numbered items, `- [ ] ` to-dos. No tables, no code blocks, \
no bold markers. Do not invent facts that are not in the transcript. No preamble. If the request cannot be done (for example \
creating a file), say so briefly and offer the closest thing you can write."
    )
}

/// Một lượt hỏi–đáp đã có trong cửa sổ.
#[derive(Debug, Clone)]
pub struct Turn {
    pub preset: Preset,
    pub request: String,
    /// Câu trả lời đang hiện (đã gồm phần người dùng sửa / tick).
    pub answer: String,
}

fn turn_text(preset: Preset, request: &str) -> String {
    let req = request.trim();
    if req.is_empty() {
        format!("Format: {}", preset.instruction())
    } else {
        format!("Format: {}\nRequest: {req}", preset.instruction())
    }
}

/// Lịch sử tối đa (ký tự, không tính phụ đề) gửi kèm; quá thì bỏ các lượt cũ nhất.
pub const HISTORY_CHARS: usize = 20_000;

/// Dựng cuộc hội thoại: tin đầu chứa phụ đề + lượt đầu, sau đó các cặp hỏi–đáp, cuối là yêu cầu mới.
/// Trả về các tin và số lượt cũ thực sự được giữ.
pub fn chat_messages(material: &str, history: &[Turn], preset: Preset, request: &str) -> (Vec<Message>, usize) {
    let mut keep = history.len();
    let size = |t: &Turn| t.answer.len() + t.request.len() + 200;
    let mut total: usize = history.iter().map(size).sum();
    let mut start = 0;
    while total > HISTORY_CHARS && start < history.len() {
        total -= size(&history[start]);
        start += 1;
        keep -= 1;
    }
    let kept = &history[start..];
    let mut msgs = Vec::new();
    let head = format!("Transcript:\n{material}\n\n---\n");
    let mut turns: Vec<(String, Option<&str>)> = kept.iter().map(|t| (turn_text(t.preset, &t.request), Some(t.answer.as_str()))).collect();
    turns.push((turn_text(preset, request), None));
    for (i, (q, a)) in turns.into_iter().enumerate() {
        msgs.push(Message::user(if i == 0 { format!("{head}{q}") } else { q }));
        if let Some(a) = a {
            msgs.push(Message::assistant(a));
        }
    }
    (msgs, keep)
}

/// Lấy Markdown sạch từ câu trả lời (bỏ khung ``` nếu có).
pub fn clean_answer(s: &str) -> String {
    strip_fence(s.trim()).to_string()
}

/// Bỏ khung ```markdown … ``` nếu model bọc kết quả.
fn strip_fence(s: &str) -> &str {
    let Some(rest) = s.strip_prefix("```") else { return s };
    let rest = rest.split_once('\n').map(|(_, r)| r).unwrap_or("");
    rest.trim_end().strip_suffix("```").unwrap_or(rest).trim()
}

/// Một khối Markdown để hiển thị.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading(String),
    Para(String),
    /// Mục danh sách: dấu ("•" hoặc "1.") + nội dung.
    Item { mark: String, text: String },
    /// Việc cần làm: `line` là số dòng trong Markdown (để tick lại đúng dòng).
    Todo { text: String, checked: bool, line: usize },
}

/// Đọc Markdown đơn giản (tiêu đề, đoạn, danh sách, to-do) thành các khối.
pub fn parse_markdown(md: &str) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    let mut para = false;
    for (idx, raw) in md.lines().enumerate() {
        let line = raw.trim_end();
        let t = line.trim_start();
        if t.is_empty() {
            para = false;
            continue;
        }
        let clean = |s: &str| s.replace("**", "").replace("__", "");
        if let Some(h) = t.strip_prefix('#') {
            let h = h.trim_start_matches('#');
            if h.starts_with(' ') {
                para = false;
                out.push(Block::Heading(clean(h.trim())));
                continue;
            }
        }
        let bullet = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("• "));
        if let Some(b) = bullet {
            para = false;
            let todo = b.strip_prefix("[ ] ").map(|x| (x, false)).or_else(|| {
                b.strip_prefix("[x] ").or_else(|| b.strip_prefix("[X] ")).map(|x| (x, true))
            });
            match todo {
                Some((text, checked)) => out.push(Block::Todo { text: clean(text), checked, line: idx }),
                None => out.push(Block::Item { mark: "•".into(), text: clean(b) }),
            }
            continue;
        }
        if let Some((num, rest)) = t.split_once(". ") {
            if !num.is_empty() && num.len() <= 3 && num.chars().all(|c| c.is_ascii_digit()) {
                para = false;
                out.push(Block::Item { mark: format!("{num}."), text: clean(rest) });
                continue;
            }
        }
        match (para, out.last_mut()) {
            (true, Some(Block::Para(p))) => {
                p.push('\n');
                p.push_str(&clean(t));
            }
            _ => {
                out.push(Block::Para(clean(t)));
                para = true;
            }
        }
    }
    out
}

/// Đảo trạng thái to-do ở dòng `line` của Markdown.
pub fn toggle_todo(md: &str, line: usize) -> String {
    md.lines()
        .enumerate()
        .map(|(i, l)| {
            if i != line {
                return l.to_string();
            }
            if l.contains("[ ]") {
                l.replacen("[ ]", "[x]", 1)
            } else if l.contains("[x]") {
                l.replacen("[x]", "[ ]", 1)
            } else {
                l.replacen("[X]", "[ ]", 1)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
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

    #[test]
    fn chat_history_first_turn_holds_transcript_and_trims() {
        let t = |a: &str| Turn { preset: Preset::Points, request: String::new(), answer: a.into() };
        let (m, keep) = chat_messages("[00:00:01] xin chào", &[t("A1"), t("A2")], Preset::Email, "ngắn thôi");
        assert_eq!(keep, 2);
        assert_eq!(m.len(), 5);
        assert!(m[0].content.starts_with("Transcript:\n[00:00:01] xin chào") && m[0].content.contains("Format:"));
        assert_eq!(m[1].content, "A1");
        assert!(m[4].content.contains("Request: ngắn thôi"));
        // Lịch sử quá dài: bỏ lượt cũ, phụ đề vẫn ở tin đầu.
        let big = "x".repeat(HISTORY_CHARS);
        let (m, keep) = chat_messages("TR", &[t(&big), t("A2")], Preset::Auto, "");
        assert_eq!(keep, 1);
        assert!(m[0].content.starts_with("Transcript:\nTR"));
        assert_eq!(m[1].content, "A2");
    }

    #[test]
    fn markdown_blocks_and_todo_toggle() {
        let md = "## Việc cần làm\n- [ ] Gửi báo cáo\n- [x] Gọi khách\n\nĐoạn một\ndòng hai\n\n1. Bước đầu\n- **Ý** chính";
        let b = parse_markdown(md);
        assert_eq!(b[0], Block::Heading("Việc cần làm".into()));
        assert_eq!(b[1], Block::Todo { text: "Gửi báo cáo".into(), checked: false, line: 1 });
        assert_eq!(b[2], Block::Todo { text: "Gọi khách".into(), checked: true, line: 2 });
        assert_eq!(b[3], Block::Para("Đoạn một\ndòng hai".into()));
        assert_eq!(b[4], Block::Item { mark: "1.".into(), text: "Bước đầu".into() });
        assert_eq!(b[5], Block::Item { mark: "•".into(), text: "Ý chính".into() });
        let t = toggle_todo(md, 1);
        assert!(t.contains("- [x] Gửi báo cáo"));
        assert!(toggle_todo(&t, 2).contains("- [ ] Gọi khách"));
        assert_eq!(strip_fence("```markdown\n## A\n```"), "## A");
        assert_eq!(Preset::from_id(Preset::Email.id()), Preset::Email);
    }
}
