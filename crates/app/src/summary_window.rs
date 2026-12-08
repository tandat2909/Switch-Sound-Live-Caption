//! Cửa sổ tóm tắt phụ đề bằng AI: checklist / việc cần làm / quyết định / đề xuất.

use std::cell::RefCell;
use std::collections::HashMap;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use switch_sound_ai::summary::{self, MarkdownLabels, Summary};
use switch_sound_caption::transcript::clock;
use switch_sound_core::i18n::{self, Lang};
use switch_sound_core::t;

use crate::commands::SharedConfig;
use crate::{SummaryItem, SummaryWindow};

struct Open {
    window: SummaryWindow,
    /// Kết quả gần nhất (để xuất Markdown và tick checklist).
    result: Option<Summary>,
}

thread_local! {
    static CONFIG: RefCell<Option<SharedConfig>> = const { RefCell::new(None) };
    static WINDOWS: RefCell<HashMap<u32, Open>> = RefCell::new(HashMap::new());
}

pub fn init(config: SharedConfig) {
    CONFIG.with(|c| *c.borrow_mut() = Some(config));
}

fn config() -> Option<SharedConfig> {
    CONFIG.with(|c| c.borrow().clone())
}

fn kind_label(kind: &str) -> String {
    match kind {
        "meeting" => t!("Cuộc họp"),
        "lecture" => t!("Bài giảng"),
        "tutorial" => t!("Hướng dẫn"),
        "news" => t!("Tin tức"),
        "podcast" => t!("Podcast"),
        _ => t!("Khác"),
    }
}

fn labels() -> (String, String, String, String, String) {
    (t!("Tóm tắt phụ đề"), t!("Việc cần làm"), t!("Quyết định"), t!("Câu hỏi còn mở"), t!("Đề xuất"))
}

fn markdown(s: &Summary, done: &[bool]) -> String {
    let (a, b, c, d, e) = labels();
    let md = summary::to_markdown(s, &MarkdownLabels { default_title: &a, checklist: &b, decisions: &c, open_questions: &d, suggestions: &e });
    // Đánh dấu các mục đã tick.
    let mut i = 0;
    md.lines()
        .map(|l| {
            if let Some(rest) = l.strip_prefix("- [ ] ") {
                let ticked = done.get(i).copied().unwrap_or(false);
                i += 1;
                if ticked { format!("- [x] {rest}") } else { l.to_string() }
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn show_result(w: &SummaryWindow, s: &Summary) {
    w.set_kind_label(if s.kind.is_empty() { SharedString::default() } else { kind_label(&s.kind).into() });
    w.set_title_text(s.title.as_str().into());
    w.set_summary(s.summary.as_str().into());
    let items: Vec<SummaryItem> = s
        .checklist
        .iter()
        .map(|it| {
            let mut meta = Vec::new();
            if let Some(o) = it.owner.as_deref().filter(|x| !x.is_empty()) {
                meta.push(o.to_string());
            }
            if let Some(d) = it.due.as_deref().filter(|x| !x.is_empty()) {
                meta.push(d.to_string());
            }
            if let Some(t) = it.time.as_deref().filter(|x| !x.is_empty()) {
                meta.push(format!("[{t}]"));
            }
            SummaryItem { text: it.text.as_str().into(), meta: meta.join(" · ").into(), done: false }
        })
        .collect();
    w.set_checklist(ModelRc::new(VecModel::from(items)));
    let list = |v: &[String]| ModelRc::new(VecModel::from(v.iter().map(|x| SharedString::from(x.as_str())).collect::<Vec<_>>()));
    w.set_decisions(list(&s.decisions));
    w.set_questions(list(&s.open_questions));
    w.set_suggestions(list(&s.suggestions));
}

fn done_flags(w: &SummaryWindow) -> Vec<bool> {
    w.get_checklist().iter().map(|i| i.done).collect()
}

fn run(stream: u32) {
    let Some(cfg) = config() else { return };
    let Some(w) = WINDOWS.with(|m| m.borrow().get(&stream).map(|o| o.window.clone_strong())) else { return };
    let snapshot = cfg.lock().unwrap().clone();
    let Some(id) = snapshot.ai.summary_with.clone() else {
        w.set_error(true);
        w.set_status(t!("Chưa chọn AI để tóm tắt: vào Cài đặt > AI API > \"Dùng AI cho\".").into());
        return;
    };
    let Some(ep) = crate::ai_page::endpoint(&snapshot, &id, false, false) else {
        w.set_error(true);
        w.set_status(t!("Nhà cung cấp AI chưa được cấu hình.").into());
        return;
    };
    let Some((_, tr)) = crate::captions::transcript_of(stream) else {
        w.set_error(true);
        w.set_status(t!("Cửa sổ phụ đề của nguồn này đã đóng.").into());
        return;
    };
    if tr.lines.is_empty() {
        w.set_error(true);
        w.set_status(t!("Chưa có câu phụ đề nào để tóm tắt.").into());
        return;
    }
    let lines: Vec<summary::Line> = tr.lines.iter().map(|l| summary::Line { time: clock(l.start), text: l.text.clone() }).collect();
    let json_mode = switch_sound_ai::by_id(&id).is_some_and(|i| i.caps.json);
    let request = w.get_request().to_string();
    let answer_lang = if i18n::lang() == Lang::En { "English" } else { "Vietnamese" };
    w.set_busy(true);
    w.set_error(false);
    w.set_status(t!("Đang gửi {} câu phụ đề tới AI…", lines.len()).into());
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let r = summary::summarize(&ep, &lines, &request, answer_lang, json_mode);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            w.set_busy(false);
            match r {
                Ok(s) => {
                    w.set_error(false);
                    w.set_status(SharedString::default());
                    show_result(&w, &s);
                    WINDOWS.with(|m| {
                        if let Some(o) = m.borrow_mut().get_mut(&stream) {
                            o.result = Some(s);
                        }
                    });
                }
                Err(e) => {
                    w.set_error(true);
                    w.set_status(e.to_string().into());
                }
            }
        });
    });
}

/// Mở (hoặc đưa lên trước) cửa sổ tóm tắt cho luồng.
pub fn open(stream: u32) {
    if let Some(w) = WINDOWS.with(|m| m.borrow().get(&stream).map(|o| o.window.clone_strong())) {
        let _ = w.show();
        return;
    }
    let Ok(window) = SummaryWindow::new() else { return };
    let name = crate::captions::transcript_of(stream).map(|(n, _)| n).unwrap_or_default();
    window.set_source_name(name.into());
    if let Some(cfg) = config() {
        let c = cfg.lock().unwrap();
        let provider = c.ai.summary_with.as_deref().and_then(switch_sound_ai::by_id).map(|i| i.name.to_string());
        window.set_provider(provider.unwrap_or_default().into());
    }
    window.on_run(move || run(stream));
    let wk = window.as_weak();
    window.on_toggle_item(move |i| {
        let Some(w) = wk.upgrade() else { return };
        let m = w.get_checklist();
        if let Some(mut it) = m.row_data(i as usize) {
            it.done = !it.done;
            m.set_row_data(i as usize, it);
        }
    });
    let wk = window.as_weak();
    window.on_copy_md(move || {
        let Some(w) = wk.upgrade() else { return };
        let md = WINDOWS.with(|m| m.borrow().get(&stream).and_then(|o| o.result.clone())).map(|s| markdown(&s, &done_flags(&w)));
        let msg = match md {
            Some(md) => {
                if crate::captions::copy_text(md) { t!("Đã sao chép") } else { t!("Không truy cập được clipboard") }
            }
            None => t!("Chưa có kết quả tóm tắt"),
        };
        w.set_notice(msg.into());
    });
    let wk = window.as_weak();
    window.on_save_md(move || {
        let Some(w) = wk.upgrade() else { return };
        let Some(s) = WINDOWS.with(|m| m.borrow().get(&stream).and_then(|o| o.result.clone())) else {
            w.set_notice(t!("Chưa có kết quả tóm tắt").into());
            return;
        };
        let Some(cfg) = config() else { return };
        let dir = crate::settings_page::save_dir(&cfg);
        let stamp = chrono::Local::now().format("%Y-%m-%d %H-%M").to_string();
        let name: String = format!("{} {stamp}.md", t!("Tóm tắt"))
            .chars()
            .map(|c| if matches!(c, '/' | '\\' | ':') { '-' } else { c })
            .collect();
        let path = dir.join(name);
        let res = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, markdown(&s, &done_flags(&w))));
        w.set_notice(match res {
            Ok(()) => t!("Đã lưu {}", path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()),
            Err(e) => t!("Không lưu được: {}", e),
        }
        .into());
    });
    window.window().on_close_requested(move || {
        // Bỏ khỏi danh sách sau khi callback xong (tránh huỷ cửa sổ ngay trong callback của nó).
        let _ = slint::invoke_from_event_loop(move || {
            WINDOWS.with(|m| m.borrow_mut().remove(&stream));
        });
        slint::CloseRequestResponse::HideWindow
    });
    let _ = window.show();
    WINDOWS.with(|m| m.borrow_mut().insert(stream, Open { window, result: None }));
}
