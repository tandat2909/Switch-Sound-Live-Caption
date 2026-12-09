//! Trang "Lịch sử": các phiên phụ đề đã ghi (SQLite, `switch_sound_caption::history`), xem dạng
//! hội thoại (câu gốc bên trái, bản dịch bên phải), tìm kiếm, xuất Markdown, xoá.
//!
//! Mọi thứ chạy trên luồng giao diện: cửa sổ phụ đề gọi `begin` / `line` / `translation` / `end`
//! khi có câu mới, trang tự cập nhật nếu đang mở đúng phiên đó.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Local};
use slint::{ComponentHandle, Model, ModelRc, VecModel, Weak};
use switch_sound_caption::history::{self, History, Message, SessionInfo};
use switch_sound_caption::transcript::Line;
use switch_sound_core::t;

use crate::commands::SharedConfig;
use crate::{AppWindow, HistMsg, HistSession};

/// Số phiên tối đa hiện trong danh sách (tìm kiếm để thấy phiên cũ hơn).
const LIST_LIMIT: usize = 300;
/// Số trang "Lịch sử" trong thanh bên.
pub const PAGE: i32 = 4;

struct State {
    ui: Weak<AppWindow>,
    config: SharedConfig,
    db: Option<History>,
    sessions: Rc<VecModel<HistSession>>,
    messages: Rc<VecModel<HistMsg>>,
    selected: Option<i64>,
    /// Ngày của tin cuối trong khung hội thoại (để chèn vạch ngày khi sang ngày mới).
    last_day: String,
    /// Phiên đang ghi (cửa sổ phụ đề còn mở).
    live: HashSet<i64>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    /// Đã hẹn làm mới danh sách (gom nhiều câu liên tiếp thành một lần truy vấn).
    static LIST_PENDING: Cell<bool> = const { Cell::new(false) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

/// Mở cơ sở dữ liệu khi cần lần đầu; lỗi thì báo trên trang.
fn db(s: &mut State) -> Option<&History> {
    if s.db.is_none() {
        match History::open_default() {
            Ok(h) => s.db = Some(h),
            Err(e) => {
                eprintln!("không mở được lịch sử: {e}");
                if let Some(ui) = s.ui.upgrade() {
                    ui.set_hist_notice(t!("Không mở được cơ sở dữ liệu lịch sử: {}", e).into());
                }
                return None;
            }
        }
    }
    s.db.as_ref()
}

fn local(ms: i64) -> DateTime<Local> {
    DateTime::<Local>::from(history::from_ms(ms))
}

fn when(ms: i64) -> String {
    let d = local(ms);
    if d.date_naive() == Local::now().date_naive() {
        t!("Hôm nay {}", d.format("%H:%M"))
    } else {
        d.format("%d/%m/%Y %H:%M").to_string()
    }
}

fn duration(s: &SessionInfo) -> String {
    let secs = (s.ended.unwrap_or(s.started) - s.started).max(0) / 1000;
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

fn session_row(s: &SessionInfo, live: bool) -> HistSession {
    HistSession {
        id: s.id as i32,
        source: s.source.as_str().into(),
        when: when(s.started).into(),
        info: t!("{} câu · {}", s.lines, duration(s)).into(),
        preview: s.preview.as_str().into(),
        live,
    }
}

fn msg_row(m: &Message, last_day: &mut String) -> HistMsg {
    let d = local(m.start);
    let day = d.format("%d/%m/%Y").to_string();
    let sep = if *last_day != day {
        *last_day = day.clone();
        day
    } else {
        String::new()
    };
    HistMsg {
        time: d.format("%H:%M:%S").to_string().into(),
        text: m.text.as_str().into(),
        translation: m.translation.clone().unwrap_or_default().into(),
        failed: m.failed,
        day: sep.into(),
    }
}

pub fn setup(ui: &AppWindow, config: SharedConfig) {
    let sessions = Rc::new(VecModel::<HistSession>::default());
    let messages = Rc::new(VecModel::<HistMsg>::default());
    ui.set_hist_sessions(ModelRc::from(sessions.clone()));
    ui.set_hist_messages(ModelRc::from(messages.clone()));
    ui.set_hist_selected(-1);
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            ui: ui.as_weak(),
            config,
            db: None,
            sessions,
            messages,
            selected: None,
            last_day: String::new(),
            live: HashSet::new(),
        })
    });

    ui.on_hist_refresh(refresh);
    ui.on_hist_search(|_| refresh_list());
    ui.on_hist_open(|id| select(Some(id as i64)));
    ui.on_hist_export(export);
    ui.on_hist_copy(copy);
    ui.on_hist_delete(delete);
    ui.on_hist_open_folder(|| {
        if let Some(dir) = with(|s| crate::settings_page::save_dir(&s.config)) {
            crate::settings_page::open_path(&dir);
        }
    });
}

/// Trang đang mở trên màn hình.
fn visible(s: &State) -> bool {
    s.ui.upgrade().map(|ui| ui.get_page() == PAGE && ui.window().is_visible()).unwrap_or(false)
}

/// Làm mới cả danh sách và phiên đang xem (khi mở trang).
pub fn refresh() {
    refresh_list();
    let sel = with(|s| s.selected).flatten();
    select(sel);
}

fn refresh_list() {
    with(|s| {
        let Some(ui) = s.ui.upgrade() else { return };
        let q = ui.get_hist_query().to_string();
        let live = s.live.clone();
        let Some(db) = db(s) else { return };
        match db.sessions(&q, LIST_LIMIT) {
            Ok(list) => {
                let rows: Vec<HistSession> = list.iter().map(|i| session_row(i, live.contains(&i.id))).collect();
                s.sessions.set_vec(rows);
                ui.set_hist_total(list.len() as i32);
            }
            Err(e) => ui.set_hist_notice(t!("Không đọc được lịch sử: {}", e).into()),
        }
    });
}

/// Hẹn làm mới danh sách sau 400 ms (nhiều câu đến liền nhau chỉ truy vấn một lần).
fn schedule_list() {
    if LIST_PENDING.with(|p| p.replace(true)) {
        return;
    }
    slint::Timer::single_shot(Duration::from_millis(400), || {
        LIST_PENDING.with(|p| p.set(false));
        if with(|s| visible(s)).unwrap_or(false) {
            refresh_list();
        }
    });
}

/// Mở phiên `id` trong khung hội thoại (None: bỏ chọn).
fn select(id: Option<i64>) {
    with(|s| {
        let Some(ui) = s.ui.upgrade() else { return };
        ui.set_hist_notice("".into());
        let info = match id {
            Some(id) => db(s).and_then(|db| db.session(id).ok().flatten()),
            None => None,
        };
        let Some(info) = info else {
            s.selected = None;
            s.messages.set_vec(Vec::new());
            ui.set_hist_selected(-1);
            ui.set_hist_title("".into());
            ui.set_hist_subtitle("".into());
            return;
        };
        let msgs = db(s).and_then(|db| db.messages(info.id).ok()).unwrap_or_default();
        let mut last_day = String::new();
        let rows: Vec<HistMsg> = msgs.iter().map(|m| msg_row(m, &mut last_day)).collect();
        s.last_day = last_day;
        s.messages.set_vec(rows);
        s.selected = Some(info.id);
        ui.set_hist_selected(info.id as i32);
        ui.set_hist_live(s.live.contains(&info.id));
        ui.set_hist_title(info.source.as_str().into());
        ui.set_hist_subtitle(subtitle(&info).into());
        ui.set_hist_count(ui.get_hist_count() + 1);
    });
}

fn subtitle(i: &SessionInfo) -> String {
    let mut parts = vec![local(i.started).format("%d/%m/%Y %H:%M").to_string(), t!("{} câu", i.lines), duration(i)];
    if !i.model.is_empty() {
        parts.push(i.model.clone());
    }
    if let Some(tl) = &i.translate_to {
        parts.push(t!("dịch sang {}", tl));
    }
    parts.join(" · ")
}

fn current(s: &mut State) -> Option<(SessionInfo, Vec<Message>)> {
    let id = s.selected?;
    let db = db(s)?;
    let info = db.session(id).ok().flatten()?;
    let msgs = db.messages(id).ok()?;
    Some((info, msgs))
}

fn export() {
    with(|s| {
        let Some(ui) = s.ui.upgrade() else { return };
        let Some((info, msgs)) = current(s) else { return };
        if msgs.is_empty() {
            ui.set_hist_notice(t!("Phiên này chưa có câu nào").into());
            return;
        }
        let dir = crate::settings_page::save_dir(&s.config);
        let path = dir.join(history::file_name(&info));
        let res = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, history::to_markdown(&info, &msgs)));
        let msg = match res {
            Ok(()) => t!("Đã xuất {}", path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()),
            Err(e) => t!("Không lưu được: {}", e),
        };
        ui.set_hist_notice(msg.into());
    });
}

fn copy() {
    let md = with(|s| current(s).map(|(i, m)| history::to_markdown(&i, &m))).flatten();
    let Some(md) = md else { return };
    let ok = crate::captions::copy_text(md);
    with(|s| {
        if let Some(ui) = s.ui.upgrade() {
            ui.set_hist_notice(
                if ok { t!("Đã sao chép phiên (Markdown)") } else { t!("Không truy cập được clipboard") }.into(),
            );
        }
    });
}

fn delete() {
    let done = with(|s| {
        let id = s.selected?;
        if s.live.contains(&id) {
            return None;
        }
        db(s)?.delete_session(id).ok()
    })
    .flatten();
    if done.is_some() {
        select(None);
        refresh_list();
    }
}

// ---------------------------------------------------------------------------
// Ghi từ cửa sổ phụ đề
// ---------------------------------------------------------------------------

/// Tạo phiên mới khi cửa sổ phụ đề có câu đầu tiên. Trả về id phiên.
pub fn begin(source: &str, model: &str, translate_to: Option<&str>, started: SystemTime) -> Option<i64> {
    let id = with(|s| {
        let id = db(s)?.start_session(source, model, translate_to, started).map_err(|e| eprintln!("lịch sử: {e}")).ok()?;
        s.live.insert(id);
        Some(id)
    })
    .flatten();
    if id.is_some() {
        schedule_list();
    }
    id
}

/// Câu `idx` của phiên vừa chốt.
pub fn line(session: i64, idx: usize, l: &Line) {
    with(|s| {
        let Some(db) = db(s) else { return };
        if let Err(e) = db.add_line(session, idx, l) {
            eprintln!("lịch sử: {e}");
            return;
        }
        if s.selected == Some(session) {
            let m = Message {
                idx: idx as i64,
                start: history::to_ms(l.start),
                end: history::to_ms(l.end),
                lang: l.lang.clone(),
                text: l.text.clone(),
                translation: None,
                failed: false,
            };
            if idx < s.messages.row_count() {
                // Câu chốt lại: giữ vạch ngày cũ.
                let mut row = s.messages.row_data(idx).unwrap_or_default();
                row.text = m.text.as_str().into();
                row.time = local(m.start).format("%H:%M:%S").to_string().into();
                s.messages.set_row_data(idx, row);
            } else {
                let row = msg_row(&m, &mut s.last_day);
                s.messages.push(row);
            }
            if let Some(ui) = s.ui.upgrade() {
                ui.set_hist_count(ui.get_hist_count() + 1);
            }
        }
    });
    schedule_list();
}

/// Bản dịch (hoặc lỗi dịch) cho câu `idx`.
pub fn translation(session: i64, idx: usize, text: &str, failed: bool) {
    with(|s| {
        let Some(db) = db(s) else { return };
        if let Err(e) = db.set_translation(session, idx, text, failed) {
            eprintln!("lịch sử: {e}");
            return;
        }
        if s.selected == Some(session) {
            if let Some(mut row) = s.messages.row_data(idx) {
                row.translation = text.into();
                row.failed = failed;
                s.messages.set_row_data(idx, row);
                if let Some(ui) = s.ui.upgrade() {
                    ui.set_hist_count(ui.get_hist_count() + 1);
                }
            }
        }
    });
}

/// Đổi ngôn ngữ dịch giữa phiên.
pub fn translate_to(session: i64, code: Option<&str>) {
    with(|s| {
        if let Some(db) = db(s) {
            let _ = db.set_translate_to(session, code);
        }
    });
}

/// Phiên kết thúc (đóng cửa sổ phụ đề hoặc xoá phụ đề để bắt đầu phiên mới).
pub fn end(session: i64) {
    with(|s| {
        s.live.remove(&session);
        if s.selected == Some(session) {
            if let Some(ui) = s.ui.upgrade() {
                ui.set_hist_live(false);
            }
        }
    });
    schedule_list();
}
