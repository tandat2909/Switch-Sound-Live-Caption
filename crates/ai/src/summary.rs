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

/// Tóm tắt phụ đề thành Markdown theo kiểu `preset`. `user_request`: yêu cầu riêng (có thể trống).
/// Phiên dài: ghi chú từng đoạn trước rồi viết kết quả trên các ghi chú (map-reduce).
pub fn summarize_markdown(ep: &Endpoint, lines: &[Line], preset: Preset, user_request: &str, answer_lang: &str) -> Result<String, AiError> {
    if lines.is_empty() {
        return Ok(String::new());
    }
    let parts = chunks(lines);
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
    let system = format!(
        "You work on transcripts of live captions (speech recognised automatically, may contain errors). {} \
Write in {answer_lang}. Use only Markdown: `## ` headings, paragraphs, `- ` bullets, `1. ` numbered items, `- [ ] ` to-dos. \
No tables, no code blocks, no bold markers. Do not invent facts that are not in the transcript. No preamble.",
        preset.instruction()
    );
    let mut user = String::new();
    if !user_request.trim().is_empty() {
        user.push_str("User request (follow it; it takes priority over the default format): ");
        user.push_str(user_request.trim());
        user.push_str("\n\n");
    }
    user.push_str("Transcript:\n");
    user.push_str(&material);
    let req = ChatRequest { system: Some(system), messages: vec![Message::user(user)], temperature: Some(0.3), max_tokens: Some(2500), json: false };
    let out = chat(ep, &req, None)?;
    Ok(strip_fence(out.trim()).to_string())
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
