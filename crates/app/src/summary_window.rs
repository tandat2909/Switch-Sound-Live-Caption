//! Cửa sổ tóm tắt phụ đề bằng AI, dạng trò chuyện: mỗi yêu cầu (kiểu + yêu cầu riêng) là một tin,
//! AI trả lời bằng Markdown (xem / sửa / tick việc cần làm / sao chép / lưu .md / tạo lại).
//! Bảng "Phụ đề gốc" là ngữ cảnh của cuộc trò chuyện: tìm, sửa từng câu, xoá dòng nhiễu.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use switch_sound_ai::session::ChatSession;
use switch_sound_ai::summary::{self, Block, Preset, Turn};
use switch_sound_caption::transcript::clock;
use switch_sound_core::i18n::{self, Lang};
use switch_sound_core::t;

use crate::commands::SharedConfig;
use crate::{CapLine, MdBlock, SumMsg, SummaryWindow};

/// Một câu phụ đề làm ngữ cảnh: (giờ, nội dung).
type Cap = (String, String);

struct Msg {
    user: bool,
    preset: Preset,
    /// Tin người dùng: yêu cầu riêng. Tin AI: thông báo lỗi (nếu có).
    text: String,
    loading: bool,
    error: bool,
    md: String,
    /// Bản AI viết (để "Về bản AI viết").
    orig: String,
    editing: bool,
    draft: String,
    copied: bool,
    footer: String,
}

struct Open {
    window: SummaryWindow,
    msgs: Vec<Msg>,
    /// Phụ đề đã sửa (None: dùng phụ đề đang có của cửa sổ phụ đề).
    caps: Option<Vec<Cap>>,
    /// Đang sửa: bản nháp (câu, vị trí trong phụ đề gốc).
    cap_draft: Option<Vec<(Cap, usize)>>,
    /// Dòng đang hiện trong bảng (đã lọc) -> vị trí trong bản nháp / danh sách.
    cap_shown: Vec<usize>,
    /// Phiên hội thoại với AI (thread Claude…); lấy ra khi đang gửi, trả lại khi xong.
    session: Option<ChatSession>,
    /// Ghi chú / phụ đề đã chuẩn bị (không làm lại khi phụ đề không đổi).
    material: Option<(u64, String)>,
    _tick: slint::Timer,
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

fn with<R>(stream: u32, f: impl FnOnce(&mut Open) -> R) -> Option<R> {
    WINDOWS.with(|m| m.borrow_mut().get_mut(&stream).map(f))
}

fn preset_label(p: Preset) -> String {
    match p {
        Preset::Auto => t!("Tự động"),
        Preset::Actions => t!("Việc cần làm"),
        Preset::Steps => t!("Các bước"),
        Preset::Points => t!("Ý chính"),
        Preset::Email => t!("Email"),
    }
}

/// Phụ đề hiện có của cửa sổ phụ đề.
fn live_caps(stream: u32) -> Vec<Cap> {
    crate::captions::transcript_of(stream)
        .map(|(_, tr)| tr.lines.iter().map(|l| (clock(l.start), l.text.clone())).collect())
        .unwrap_or_default()
}

/// Ngữ cảnh đang dùng: phụ đề đã sửa, nếu không thì phụ đề hiện có.
fn context(stream: u32, o: &Open) -> Vec<Cap> {
    o.caps.clone().unwrap_or_else(|| live_caps(stream))
}

fn blocks(md: &str) -> Vec<MdBlock> {
    summary::parse_markdown(md)
        .into_iter()
        .map(|b| match b {
            Block::Heading(t) => MdBlock { kind: "h".into(), text: t.into(), ..Default::default() },
            Block::Para(t) => MdBlock { kind: "p".into(), text: t.into(), ..Default::default() },
            Block::Item { mark, text } => MdBlock { kind: "li".into(), text: text.into(), mark: mark.into(), ..Default::default() },
            Block::Todo { text, checked, line } => {
                MdBlock { kind: "todo".into(), text: text.into(), checked, line: line as i32, ..Default::default() }
            }
        })
        .collect()
}

/// Dựng lại danh sách tin trên cửa sổ.
fn render(o: &Open) {
    let rows: Vec<SumMsg> = o
        .msgs
        .iter()
        .map(|m| SumMsg {
            user: m.user,
            preset: m.preset.id().into(),
            label: preset_label(m.preset).into(),
            text: m.text.as_str().into(),
            loading: m.loading,
            error: m.error,
            blocks: ModelRc::new(VecModel::from(if m.user || m.loading || m.error { Vec::new() } else { blocks(&m.md) })),
            edited: !m.user && m.md != m.orig,
            editing: m.editing,
            draft: m.draft.as_str().into(),
            copied: m.copied,
            footer: m.footer.as_str().into(),
        })
        .collect();
    o.window.set_msgs(ModelRc::new(VecModel::from(rows)));
    o.window.set_busy(o.msgs.iter().any(|m| m.loading));
}

fn bump_scroll(w: &SummaryWindow) {
    w.set_scroll_tick(w.get_scroll_tick() + 1);
}

/// Cập nhật số câu ngữ cảnh và bảng phụ đề gốc.
fn render_caps(stream: u32, o: &mut Open) {
    let w = &o.window;
    let ctx = context(stream, o);
    let live = live_caps(stream);
    w.set_cap_count(ctx.len() as i32);
    w.set_caps_edited(o.caps.as_ref().is_some_and(|c| *c != live));
    let q = w.get_cap_query().trim().to_lowercase();
    let range = time_range(&q);
    let hit = |c: &Cap| match range {
        Some((a, b)) => secs(&c.0).is_some_and(|t| a <= t && t <= b),
        None => q.is_empty() || c.1.to_lowercase().contains(&q) || c.0.starts_with(&q),
    };
    let (lines, shown): (Vec<CapLine>, Vec<usize>) = match &o.cap_draft {
        Some(d) => d
            .iter()
            .enumerate()
            .filter(|(_, (c, _))| hit(c))
            .map(|(i, (c, src))| {
                let changed = ctx.get(*src).map(|x| x.1 != c.1).unwrap_or(true);
                (CapLine { t: c.0.as_str().into(), text: c.1.as_str().into(), changed }, i)
            })
            .unzip(),
        None => ctx
            .iter()
            .enumerate()
            .filter(|(_, c)| hit(c))
            .map(|(i, c)| (CapLine { t: c.0.as_str().into(), text: c.1.as_str().into(), changed: false }, i))
            .unzip(),
    };
    w.set_cap_hits(lines.len() as i32);
    w.set_cap_lines(ModelRc::new(VecModel::from(lines)));
    o.cap_shown = shown;
    let list_len = o.cap_draft.as_ref().map(|d| d.len()).unwrap_or(ctx.len());
    let first_last = match (ctx.first(), ctx.last()) {
        (Some(a), Some(b)) => format!(" · {}–{}", a.0, b.0),
        _ => String::new(),
    };
    w.set_cap_meta(if ctx.is_empty() {
        t!("Chưa nhận được câu phụ đề nào").into()
    } else {
        t!("{} câu{}", list_len, first_last).into()
    });
    w.set_cap_editing(o.cap_draft.is_some());
    let dirty = o.cap_draft.as_ref().is_some_and(|d| d.iter().map(|(c, _)| c).ne(ctx.iter()));
    w.set_cap_dirty(dirty);
    w.set_cap_info(if dirty {
        t!("Chưa lưu · giữ {} / {} câu", list_len, ctx.len()).into()
    } else {
        t!("{} / {} câu", list_len, ctx.len()).into()
    });
}

/// "hh:mm[:ss]" -> số giây trong ngày.
fn secs(t: &str) -> Option<u32> {
    let p: Vec<&str> = t.trim().split(':').collect();
    if !(2..=3).contains(&p.len()) || p.iter().any(|x| x.is_empty() || x.len() > 2 || !x.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let n: Vec<u32> = p.iter().map(|x| x.parse().unwrap_or(0)).collect();
    if n[0] > 23 || n[1] > 59 || n.get(2).is_some_and(|s| *s > 59) {
        return None;
    }
    Some(n[0] * 3600 + n[1] * 60 + n.get(2).copied().unwrap_or(0))
}

/// Khung giờ trong ô tìm: "13:10-13:20", "13:10 – 13:20", "13:10 đến 13:20" (phút cuối tính trọn phút).
fn time_range(q: &str) -> Option<(u32, u32)> {
    let q = q.replace(" đến ", "-").replace(" to ", "-").replace('–', "-").replace('—', "-");
    let (a, b) = q.split_once('-')?;
    let (a_s, b_s) = (secs(a)?, secs(b)?);
    // "13:20" là đến hết phút 13:20.
    let b_end = if b.trim().matches(':').count() == 1 { b_s + 59 } else { b_s };
    Some((a_s.min(b_end), a_s.max(b_end)))
}

/// Gửi một yêu cầu: thêm tin người dùng + tin AI đang chờ, gọi AI ở luồng nền.
fn run(stream: u32, preset: Preset, request: String) {
    let Some(cfg) = config() else { return };
    let snapshot = cfg.lock().unwrap().clone();
    let setup = with(stream, |o| {
        o.msgs.push(Msg { user: true, preset, text: request.trim().to_string(), ..empty_msg() });
        o.msgs.push(Msg { user: false, preset, loading: true, ..empty_msg() });
        let idx = o.msgs.len() - 1;
        let lines: Vec<summary::Line> = context(stream, o).into_iter().map(|(time, text)| summary::Line { time, text }).collect();
        (idx, lines)
    });
    let Some((idx, lines)) = setup else { return };
    generate(stream, idx, preset, request, lines, &snapshot);
}

fn empty_msg() -> Msg {
    Msg {
        user: false,
        preset: Preset::Auto,
        text: String::new(),
        loading: false,
        error: false,
        md: String::new(),
        orig: String::new(),
        editing: false,
        draft: String::new(),
        copied: false,
        footer: String::new(),
    }
}

/// Gọi AI cho tin số `idx` (đang chờ) rồi điền kết quả.
fn generate(stream: u32, idx: usize, preset: Preset, request: String, lines: Vec<summary::Line>, cfg: &switch_sound_core::Config) {
    let fail = |msg: String| {
        with(stream, |o| {
            if let Some(m) = o.msgs.get_mut(idx) {
                m.loading = false;
                m.error = true;
                m.text = msg;
            }
            render(o);
            bump_scroll(&o.window);
        });
    };
    let Some(id) = cfg.ai.summary_with.clone() else {
        return fail(t!("Chưa chọn AI để tóm tắt: vào Cài đặt > AI API > \"Dùng AI cho\"."));
    };
    let Some(ep) = crate::ai_page::endpoint(cfg, &id, false, false) else {
        return fail(t!("Nhà cung cấp AI chưa được cấu hình."));
    };
    if lines.is_empty() {
        return fail(t!("Chưa có câu phụ đề nào để tóm tắt."));
    }
    let (name, _) = crate::ai_page::model_info(&ep.model);
    let footer = t!("{} · từ phụ đề", if name.is_empty() { ep.model.clone() } else { name });
    let answer_lang = if i18n::lang() == Lang::En { "English" } else { "Vietnamese" };
    // Lịch sử trước tin `idx`: các cặp (yêu cầu, câu trả lời đang hiện) đã xong, bỏ tin lỗi.
    let prep = with(stream, |o| {
        render(o);
        bump_scroll(&o.window);
        let mut turns = Vec::new();
        let upto = idx.saturating_sub(1).min(o.msgs.len());
        for w in o.msgs[..upto].windows(2) {
            let (u, b) = (&w[0], &w[1]);
            if u.user && !b.user && !b.loading && !b.error && !b.md.trim().is_empty() {
                turns.push(Turn { preset: b.preset, request: u.text.clone(), answer: b.md.clone() });
            }
        }
        (turns, o.session.take().unwrap_or_default(), o.material.take())
    });
    let Some((turns, mut session, mut material)) = prep else { return };
    std::thread::spawn(move || {
        let system = summary::chat_system(answer_lang);
        let r = summary::material(&ep, &lines, &mut material).and_then(|mat| {
            let (msgs, kept) = summary::chat_messages(&mat, &turns, preset, &request);
            session.send(&ep, &system, &msgs, 2500).map(|t| (summary::clean_answer(&t), kept))
        });
        let _ = slint::invoke_from_event_loop(move || {
            with(stream, |o| {
                o.session = Some(session);
                o.material = material;
                if let Some(m) = o.msgs.get_mut(idx) {
                    m.loading = false;
                    match r {
                        Ok((md, kept)) => {
                            m.error = false;
                            m.text.clear();
                            m.orig = md.clone();
                            m.md = md;
                            m.footer = footer;
                            o.window.set_mem_turns(kept as i32 + 1);
                        }
                        Err(e) => {
                            m.error = true;
                            m.text = e.to_string();
                        }
                    }
                }
                render(o);
                bump_scroll(&o.window);
            });
        });
    });
}

fn save_md(stream: u32, i: usize) {
    let Some(cfg) = config() else { return };
    let dir = crate::settings_page::save_dir(&cfg);
    with(stream, |o| {
        let Some(m) = o.msgs.get(i) else { return };
        let stamp = chrono::Local::now().format("%Y-%m-%d %H-%M-%S").to_string();
        let src: String = o.window.get_source_name().chars().take(60).collect();
        let name: String = format!("{} {} {stamp}.md", t!("Tóm tắt"), src.trim())
            .chars()
            .map(|c| if matches!(c, '/' | '\\' | ':' | '|' | '?' | '*' | '"' | '<' | '>') { '-' } else { c })
            .collect();
        let path = dir.join(name);
        let res = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &m.md));
        let note = match res {
            Ok(()) => t!("Đã lưu {}", path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()),
            Err(e) => t!("Không lưu được: {}", e),
        };
        let old = std::mem::replace(&mut o.msgs[i].footer, note);
        render(o);
        slint::Timer::single_shot(Duration::from_secs(4), move || {
            with(stream, |o| {
                if let Some(m) = o.msgs.get_mut(i) {
                    m.footer = old;
                }
                render(o);
            });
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
    window.set_mono_font(crate::ai_page::mono_font().into());

    let wk = window.as_weak();
    window.on_send(move || {
        let Some(w) = wk.upgrade() else { return };
        let req = w.get_prompt().to_string();
        w.set_prompt(SharedString::default());
        run(stream, Preset::from_id(&w.get_preset()), req);
    });
    window.on_run_preset(move |p| run(stream, Preset::from_id(&p), String::new()));
    // Cuộc trò chuyện mới: xoá các tin, AI quên lịch sử (phụ đề vẫn giữ).
    window.on_new_chat(move || {
        with(stream, |o| {
            if o.msgs.iter().any(|m| m.loading) {
                return;
            }
            o.msgs.clear();
            if let Some(s) = o.session.as_mut() {
                s.reset();
            }
            o.window.set_mem_turns(0);
            render(o);
        });
    });
    window.on_toggle_todo(move |i, line| {
        with(stream, |o| {
            if let Some(m) = o.msgs.get_mut(i as usize) {
                m.md = summary::toggle_todo(&m.md, line.max(0) as usize);
            }
            render(o);
        });
    });
    window.on_msg_edit(move |i| {
        with(stream, |o| {
            if let Some(m) = o.msgs.get_mut(i as usize) {
                m.editing = true;
                m.draft = m.md.clone();
            }
            render(o);
        });
    });
    // Chỉ lưu bản nháp, không dựng lại giao diện (giữ con trỏ trong ô sửa).
    window.on_msg_draft(move |i, text| {
        with(stream, |o| {
            if let Some(m) = o.msgs.get_mut(i as usize) {
                m.draft = text.to_string();
            }
        });
    });
    let save = move |i: i32| {
        with(stream, |o| {
            if let Some(m) = o.msgs.get_mut(i as usize) {
                if m.editing {
                    m.md = m.draft.clone();
                    m.editing = false;
                }
            }
            render(o);
        });
    };
    // Chờ một nhịp trước khi lưu: bộ gõ (IME, VD gõ tiếng Việt) chốt chữ đang gõ khi ô mất tiêu điểm,
    // sau cú bấm nút Lưu; lưu ngay thì mất từ cuối.
    window.on_msg_save(move |i| slint::Timer::single_shot(Duration::from_millis(80), move || save(i)));
    window.on_msg_view(move |i| slint::Timer::single_shot(Duration::from_millis(80), move || save(i)));
    window.on_msg_cancel(move |i| {
        with(stream, |o| {
            if let Some(m) = o.msgs.get_mut(i as usize) {
                m.editing = false;
                m.draft.clear();
            }
            render(o);
        });
    });
    window.on_msg_revert(move |i| {
        with(stream, |o| {
            if let Some(m) = o.msgs.get_mut(i as usize) {
                m.md = m.orig.clone();
                m.draft = m.orig.clone();
                m.editing = false;
            }
            render(o);
        });
    });
    window.on_msg_copy(move |i| {
        let md = with(stream, |o| o.msgs.get(i as usize).map(|m| m.md.clone())).flatten();
        if !md.is_some_and(crate::captions::copy_text) {
            return;
        }
        with(stream, |o| {
            if let Some(m) = o.msgs.get_mut(i as usize) {
                m.copied = true;
            }
            render(o);
        });
        slint::Timer::single_shot(Duration::from_millis(1500), move || {
            with(stream, |o| {
                if let Some(m) = o.msgs.get_mut(i as usize) {
                    m.copied = false;
                }
                render(o);
            });
        });
    });
    window.on_msg_save_md(move |i| save_md(stream, i as usize));
    window.on_msg_retry(move |i| {
        let Some(cfg) = config() else { return };
        let snapshot = cfg.lock().unwrap().clone();
        let job = with(stream, |o| {
            let i = i as usize;
            let busy = o.msgs.iter().any(|m| m.loading);
            let (preset, req) = {
                let m = o.msgs.get(i)?;
                let req = i.checked_sub(1).and_then(|u| o.msgs.get(u)).filter(|u| u.user).map(|u| u.text.clone()).unwrap_or_default();
                (m.preset, req)
            };
            if busy {
                return None;
            }
            let m = o.msgs.get_mut(i)?;
            *m = Msg { preset, loading: true, ..empty_msg() };
            let lines: Vec<summary::Line> = context(stream, o).into_iter().map(|(time, text)| summary::Line { time, text }).collect();
            Some((i, preset, req, lines))
        })
        .flatten();
        if let Some((i, preset, req, lines)) = job {
            generate(stream, i, preset, req, lines, &snapshot);
        }
    });

    // ----- Phụ đề gốc -----
    window.on_cap_search(move |_| {
        with(stream, |o| render_caps(stream, o));
    });
    window.on_cap_edit(move || {
        with(stream, |o| {
            let ctx = context(stream, o);
            if !ctx.is_empty() {
                o.cap_draft = Some(ctx.into_iter().enumerate().map(|(i, c)| (c, i)).collect());
            }
            render_caps(stream, o);
        });
    });
    let commit = move || {
        with(stream, |o| {
            if let Some(d) = o.cap_draft.take() {
                let caps: Vec<Cap> = d.into_iter().map(|(c, _)| c).collect();
                o.caps = if caps == live_caps(stream) { None } else { Some(caps) };
            }
            render_caps(stream, o);
        });
    };
    // Chờ bộ gõ chốt chữ đang gõ (xem msg_save).
    window.on_cap_view(move || slint::Timer::single_shot(Duration::from_millis(80), commit));
    window.on_cap_save(move || slint::Timer::single_shot(Duration::from_millis(80), commit));
    window.on_cap_cancel(move || {
        with(stream, |o| {
            o.cap_draft = None;
            render_caps(stream, o);
        });
    });
    window.on_cap_restore(move || {
        with(stream, |o| {
            o.caps = None;
            if o.cap_draft.is_some() {
                o.cap_draft = Some(live_caps(stream).into_iter().enumerate().map(|(i, c)| (c, i)).collect());
            }
            render_caps(stream, o);
        });
    });
    // Sửa một câu: chỉ lưu vào bản nháp (giữ con trỏ trong ô).
    window.on_cap_line(move |i, text| {
        with(stream, |o| {
            let Some(&di) = o.cap_shown.get(i as usize) else { return };
            if let Some(d) = o.cap_draft.as_mut().and_then(|d| d.get_mut(di)) {
                d.0 .1 = text.to_string();
            }
            let dirty = {
                let ctx = context(stream, o);
                o.cap_draft.as_ref().is_some_and(|d| d.iter().map(|(c, _)| c).ne(ctx.iter()))
            };
            o.window.set_cap_dirty(dirty);
        });
    });
    window.on_cap_remove(move |i| {
        with(stream, |o| {
            let Some(&di) = o.cap_shown.get(i as usize) else { return };
            if let Some(d) = o.cap_draft.as_mut() {
                if di < d.len() {
                    d.remove(di);
                }
            }
            render_caps(stream, o);
        });
    });
    window.on_cap_copy(move || {
        let text = with(stream, |o| {
            let list: Vec<Cap> = match &o.cap_draft {
                Some(d) => d.iter().map(|(c, _)| c.clone()).collect(),
                None => context(stream, o),
            };
            list.iter().map(|(t, s)| format!("{t} {s}")).collect::<Vec<_>>().join("\n")
        });
        if text.is_some_and(crate::captions::copy_text) {
            with(stream, |o| o.window.set_cap_copied(true));
            slint::Timer::single_shot(Duration::from_millis(1500), move || {
                with(stream, |o| o.window.set_cap_copied(false));
            });
        }
    });

    window.window().on_close_requested(move || {
        // Bỏ khỏi danh sách sau khi callback xong (tránh huỷ cửa sổ ngay trong callback của nó).
        let _ = slint::invoke_from_event_loop(move || {
            WINDOWS.with(|m| m.borrow_mut().remove(&stream));
        });
        slint::CloseRequestResponse::HideWindow
    });

    // Phụ đề vẫn chạy trong lúc mở cửa sổ: cập nhật số câu mỗi 2 giây (trừ khi đang sửa).
    let tick = slint::Timer::default();
    tick.start(slint::TimerMode::Repeated, Duration::from_secs(2), move || {
        with(stream, |o| {
            if o.cap_draft.is_none() && o.caps.is_none() {
                render_caps(stream, o);
            }
        });
    });
    let _ = window.show();
    let mut o = Open {
        window,
        msgs: Vec::new(),
        caps: None,
        cap_draft: None,
        cap_shown: Vec::new(),
        session: Some(ChatSession::new()),
        material: None,
        _tick: tick,
    };
    render(&o);
    render_caps(stream, &mut o);
    WINDOWS.with(|m| m.borrow_mut().insert(stream, o));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_ranges() {
        assert_eq!(secs("13:17:34"), Some(13 * 3600 + 17 * 60 + 34));
        assert_eq!(secs("13:17"), Some(13 * 3600 + 17 * 60));
        assert_eq!(secs("ask"), None);
        assert_eq!(secs("25:00"), None);
        let r = time_range("13:10-13:20").unwrap();
        assert!(r.0 == secs("13:10").unwrap() && r.1 == secs("13:20:59").unwrap());
        assert_eq!(time_range("13:10 đến 13:20"), Some(r));
        assert_eq!(time_range("13:10 – 13:20"), Some(r));
        assert_eq!(time_range("13:10:05-13:10:30"), Some((secs("13:10:05").unwrap(), secs("13:10:30").unwrap())));
        assert_eq!(time_range("well-known"), None);
    }
}
