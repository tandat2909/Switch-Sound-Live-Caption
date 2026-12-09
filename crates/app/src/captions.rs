//! Cửa sổ phụ đề: mỗi phòng (`rooms`) một cửa sổ và một phiên nhận dạng riêng.
//!
//! Phòng là thực thể lâu dài của một nguồn nội dung (tab / ứng dụng); luồng âm thanh chỉ là đầu vào
//! tạm thời. Mọi việc gán luồng cho phòng đi qua `rooms::Manager`; file này chỉ thực thi các
//! `Action` (đổi đầu vào của phiên) và hiển thị.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use slint::{Color, ComponentHandle, Model, ModelRc, SharedString, VecModel};
use switch_sound_caption::models::{self as catalog, TRANSLATE_TARGETS};
use switch_sound_caption::session::{Session, SessionEvent, Status};
use switch_sound_caption::transcript::clock;
use switch_sound_core::{t, CaptionStyle, Config};

use crate::commands::SharedConfig;
use crate::rooms::{Action, Manager, RoomId, StreamInfo};
use crate::window_kind::{create_as, WinKind};
use crate::{AppData, AppWindow, CaptionLine, CaptionOverlay, CaptionWindow, CcSource};

struct Entry {
    window: CaptionWindow,
    session: Session,
    overlay: Option<Overlay>,
    /// Câu vừa chốt (cho phụ đề nổi).
    last_final: String,
    last_index: Option<usize>,
    /// Số dòng cũ đã bỏ khỏi giao diện (chỉ giữ MAX_UI_LINES dòng cuối; bản ghi đầy đủ vẫn ở Session).
    dropped: usize,
    /// Phiên trong lịch sử (SQLite), tạo khi có câu đầu tiên; xoá phụ đề thì sang phiên mới.
    hist: Option<i64>,
}

/// Số dòng phụ đề tối đa giữ trong cửa sổ, để phiên chạy nhiều giờ không làm RAM / giao diện phình ra.
/// Sao chép / lưu file vẫn dùng bản ghi đầy đủ của Session.
const MAX_UI_LINES: usize = 500;

/// Phụ đề nổi: khung chữ không viền, luôn nằm trên, kéo thả được.
struct Overlay {
    window: CaptionOverlay,
    last_update: std::time::Instant,
    _idle: slint::Timer,
}

/// Im lặng quá lâu thì xoá chữ trên phụ đề nổi (như Live Caption).
const OVERLAY_IDLE: std::time::Duration = std::time::Duration::from_secs(7);

/// Một luồng đang phát, kèm tên hiển thị (cho danh sách chọn nguồn của phòng).
#[derive(Clone)]
struct Live {
    info: StreamInfo,
    name: String,
}

thread_local! {
    /// phòng -> cửa sổ + phiên.
    static OPEN: RefCell<HashMap<RoomId, Entry>> = RefCell::new(HashMap::new());
    /// Input Manager: nơi duy nhất gán luồng cho phòng.
    static ROOMS: RefCell<Manager> = RefCell::new(Manager::default());
    /// Các luồng đang phát ở lần cập nhật gần nhất.
    static LIVE: RefCell<Vec<Live>> = const { RefCell::new(Vec::new()) };
    /// Giữ clipboard sống: trên X11 nội dung do chính tiến trình phục vụ.
    static CLIPBOARD: RefCell<Option<arboard::Clipboard>> = const { RefCell::new(None) };
}

/// Chép chữ vào clipboard (giữ clipboard sống vì trên X11 nội dung do chính tiến trình phục vụ).
pub fn copy_text(text: String) -> bool {
    CLIPBOARD.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_none() {
            *c = arboard::Clipboard::new().ok();
        }
        c.as_mut().map(|c| c.set_text(text).is_ok()).unwrap_or(false)
    })
}

/// Tên nguồn và bản ghi phụ đề hiện tại của luồng (nếu cửa sổ phụ đề đang mở).
pub fn transcript_of(stream: u32) -> Option<(String, switch_sound_caption::transcript::Transcript)> {
    OPEN.with(|o| {
        o.borrow().get(&stream).map(|e| (e.window.get_source_name().to_string(), e.session.transcript()))
    })
}

fn translate_options() -> Vec<SharedString> {
    std::iter::once(SharedString::from(t!("Không dịch")))
        .chain(TRANSLATE_TARGETS.iter().map(|(_, n)| SharedString::from(*n)))
        .collect()
}

fn translate_code(index: i32) -> Option<String> {
    (index > 0).then(|| TRANSLATE_TARGETS.get(index as usize - 1).map(|(c, _)| c.to_string())).flatten()
}

fn translate_index(code: Option<&str>) -> i32 {
    code.and_then(|c| TRANSLATE_TARGETS.iter().position(|(k, _)| *k == c))
        .map(|i| i as i32 + 1)
        .unwrap_or(0)
}

/// Người dùng bấm CC trên một luồng: mở cửa sổ của phòng đang giữ luồng đó, chưa có thì tạo phòng mới.
/// Tên / màu lấy từ hàng ứng dụng tương ứng.
pub fn open_for(apps: &ModelRc<AppData>, stream: i32, config: &SharedConfig) {
    if std::env::var_os("SWITCH_SOUND_DEBUG").is_some() {
        eprintln!("open_caption_for({stream}), {} hàng", apps.row_count());
    }
    let Some(a) = apps.iter().find(|a| a.stream == stream) else { return };
    let index = stream as u32;
    let info = LIVE
        .with(|l| l.borrow().iter().find(|x| x.info.index == index).map(|x| x.info.clone()))
        .unwrap_or_else(|| StreamInfo { index, app: a.key.to_string(), track: crate::media::track_of(index) });
    let (room, created) = ROOMS.with(|m| m.borrow_mut().open(&info, Instant::now()));
    if !created {
        with(room, |e| {
            let _ = e.window.show();
        });
        return;
    }
    debug(|| format!("phòng {room}: tạo từ luồng {index} ({})", info.app));
    if !open(room, index, &a.name, &a.initial, a.tint, config) {
        ROOMS.with(|m| m.borrow_mut().close(room));
        return;
    }
    refresh_sources();
}

fn debug(msg: impl FnOnce() -> String) {
    if std::env::var_os("SWITCH_SOUND_DEBUG").is_some() {
        eprintln!("{}", msg());
    }
}

/// Gọi mỗi khi danh sách luồng đổi: Input Manager quyết định, ở đây chỉ thực thi.
pub fn sync_rooms(streams: &[switch_sound_core::Stream], apps: &ModelRc<AppData>) {
    let live: Vec<Live> = streams
        .iter()
        .map(|s| Live {
            info: StreamInfo { index: s.index, app: switch_sound_core::app_key(s), track: crate::media::track_of(s.index) },
            name: apps
                .iter()
                .find(|a| a.stream == s.index as i32)
                .map(|a| a.name.to_string())
                .unwrap_or_else(|| s.app_name.clone()),
        })
        .collect();
    let infos: Vec<StreamInfo> = live.iter().map(|l| l.info.clone()).collect();
    LIVE.with(|l| *l.borrow_mut() = live);
    let actions = ROOMS.with(|m| m.borrow_mut().sync(&infos, Instant::now()));
    execute(actions);
    refresh_sources();
}

/// Thực thi quyết định của Input Manager: đổi đầu vào của phiên (model, bản ghi giữ nguyên).
fn execute(actions: Vec<Action>) {
    OPEN.with(|o| {
        let o = o.borrow();
        for a in actions {
            match a {
                Action::Attach { room, stream, reason } => {
                    debug(|| format!("phòng {room}: nhận luồng {stream} ({reason})"));
                    if let Some(e) = o.get(&room) {
                        e.session.set_input(Some(stream));
                    }
                }
                Action::Detach { room, stream, reason } => {
                    debug(|| format!("phòng {room}: thôi thu luồng {stream} ({reason})"));
                    if let Some(e) = o.get(&room) {
                        e.session.set_input(None);
                    }
                }
            }
        }
    });
}

/// Cập nhật danh sách nguồn và tên nguồn trên mọi cửa sổ phụ đề.
fn refresh_sources() {
    let live = LIVE.with(|l| l.borrow().clone());
    OPEN.with(|o| {
        ROOMS.with(|m| {
            let m = m.borrow();
            for (room, e) in o.borrow().iter() {
                let input = m.input(*room);
                let rows: Vec<CcSource> = live
                    .iter()
                    .map(|l| CcSource {
                        stream: l.info.index as i32,
                        name: l.name.as_str().into(),
                        current: input == Some(l.info.index),
                        other_room: m.room_of(l.info.index).is_some_and(|r| r != *room),
                    })
                    .collect();
                e.window.set_sources(ModelRc::new(VecModel::from(rows)));
                e.window.set_waiting(input.is_none());
                // Tên phòng theo nguồn đang thu (tab đổi bài thì tên đổi theo); đang chờ thì giữ tên cũ.
                if let Some(l) = input.and_then(|i| live.iter().find(|l| l.info.index == i)) {
                    if e.window.get_source_name() != l.name.as_str() {
                        e.window.set_source_name(l.name.as_str().into());
                        if let Some(ov) = e.overlay.as_ref() {
                            ov.window.set_source_name(l.name.as_str().into());
                        }
                    }
                }
            }
        });
    });
}

/// Kiểm thử: SWITCH_SOUND_AUTO_CAPTION="Tên app 1,Tên app 2" tự mở phụ đề cho các luồng trùng tên
/// (đi đúng đường của nút CC). Mỗi luồng chỉ mở một lần.
pub fn auto_open(ui: &AppWindow) {
    thread_local! {
        static DONE: RefCell<std::collections::HashSet<i32>> = Default::default();
        static CFG: RefCell<Option<SharedConfig>> = const { RefCell::new(None) };
    }
    let Ok(names) = std::env::var("SWITCH_SOUND_AUTO_CAPTION") else { return };
    let names: Vec<String> = names.split(',').map(|n| n.trim().to_lowercase()).collect();
    let cfg = CFG.with(|c| c.borrow_mut().get_or_insert_with(|| Arc::new(Mutex::new(Config::load()))).clone());
    let apps = ui.get_apps();
    for a in apps.iter() {
        // Theo tên hiển thị hoặc tên ứng dụng (tab trình duyệt hiển thị tên bài).
        let hit = names.iter().any(|n| a.name.to_lowercase().starts_with(n.as_str()) || a.key.starts_with(n.as_str()));
        if hit && DONE.with(|d| d.borrow_mut().insert(a.stream)) {
            open_for(&apps, a.stream, &cfg);
            if std::env::var_os("SWITCH_SOUND_AUTO_OVERLAY").is_some() {
                if let Some(room) = ROOMS.with(|m| m.borrow().room_of(a.stream as u32)) {
                    toggle_overlay(room);
                }
            }
        }
    }
}

/// Tạo cửa sổ + phiên cho phòng `room`, đầu vào ban đầu là luồng `input`. false nếu không tạo được.
fn open(room: RoomId, input: u32, name: &str, initial: &str, tint: Color, config: &SharedConfig) -> bool {
    let window = match CaptionWindow::new() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("không tạo được cửa sổ phụ đề: {e}");
            return false;
        }
    };
    let (mut model, tgt) = {
        let c = config.lock().unwrap();
        (
            c.caption_model.clone().unwrap_or_else(|| catalog::DEFAULT_SPEECH.into()),
            c.caption_translate.clone(),
        )
    };
    // Mã ảo AI API theo câu / realtime: đổi sang chế độ đang chọn trong Cài đặt > AI API.
    model = catalog::resolve_speech_id(&model);
    let speech = catalog::speech_models();
    if !speech.iter().any(|m| m.id == model) {
        model = catalog::DEFAULT_SPEECH.into();
    }
    let lines = Rc::new(VecModel::<CaptionLine>::default());
    window.set_source_name(name.into());
    window.set_initial(initial.into());
    window.set_tint(tint);
    let (opts, idx) = model_options(&speech, &model);
    window.set_model_options(ModelRc::new(VecModel::from(opts)));
    window.set_model_index(idx);
    window.set_translate_options(ModelRc::new(VecModel::from(translate_options())));
    window.set_translate_index(translate_index(tgt.as_deref()));
    window.set_lines(ModelRc::from(lines.clone()));

    // Sự kiện từ luồng nền -> cập nhật cửa sổ (và phụ đề nổi) trên luồng giao diện.
    let sink = Arc::new(move |ev: SessionEvent| {
        let _ = slint::invoke_from_event_loop(move || apply_stream(room, ev));
    });
    let session = Session::start(input, name.to_string(), model.clone(), tgt, sink);

    let cfg = config.clone();
    window.on_set_model(move |i| {
        let speech = catalog::speech_models();
        let Some(m) = speech.get(i as usize) else { return };
        let id = m.id.clone();
        with(room, |e| {
            let (opts, idx) = model_options(&speech, &id);
            e.window.set_model_options(ModelRc::new(VecModel::from(opts)));
            e.window.set_model_index(idx);
            e.session.set_model(id.clone());
        });
        let mut c = cfg.lock().unwrap();
        c.caption_model = Some(id);
        let _ = c.save();
    });
    let cfg = config.clone();
    window.on_set_translate(move |i| {
        let code = translate_code(i);
        with(room, |e| {
            e.window.set_translate_index(i);
            e.session.set_translate(code.clone());
            if let Some(h) = e.hist {
                crate::history_page::translate_to(h, code.as_deref());
            }
        });
        let mut c = cfg.lock().unwrap();
        c.caption_translate = code;
        let _ = c.save();
    });
    window.on_summarize(move || crate::summary_window::open(room));
    window.on_copy_all(move || {
        with(room, |e| {
            let text = e.session.transcript().to_text();
            let ok = CLIPBOARD.with(|c| {
                let mut c = c.borrow_mut();
                if c.is_none() {
                    *c = arboard::Clipboard::new().ok();
                }
                c.as_mut().map(|c| c.set_text(text).is_ok()).unwrap_or(false)
            });
            e.window.set_notice(if ok { t!("Đã sao chép toàn bộ phụ đề") } else { t!("Không truy cập được clipboard") }.into());
        });
    });
    let cfg = config.clone();
    window.on_save(move || {
        let dir = crate::settings_page::save_dir(&cfg);
        with(room, |e| {
            let t = e.session.transcript();
            if t.lines.is_empty() {
                e.window.set_notice(t!("Chưa có câu nào để lưu").into());
                return;
            }
            let msg = match t.save(&dir) {
                Ok(p) => t!(
                    "Đã lưu {} (+ .srt)",
                    p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()
                ),
                Err(err) => t!("Không lưu được: {}", err),
            };
            e.window.set_notice(msg.into());
        });
    });
    let cfg = config.clone();
    window.on_open_folder(move || crate::settings_page::open_path(&crate::settings_page::save_dir(&cfg)));
    let l = lines.clone();
    window.on_clear(move || {
        OPEN.with(|o| {
            let mut o = o.borrow_mut();
            let Some(e) = o.get_mut(&room) else { return };
            e.session.clear();
            e.dropped = 0;
            // Bản ghi bắt đầu lại từ câu 0: phiên lịch sử mới.
            if let Some(h) = e.hist.take() {
                crate::history_page::end(h);
            }
            l.set_vec(Vec::new());
            e.window.set_line_count(0);
            e.window.set_partial("".into());
            e.window.set_notice("".into());
        });
    });
    window.on_toggle_overlay(move || toggle_overlay(room));
    // Người dùng chọn nguồn cho phòng (kể cả chuyển luồng từ phòng khác sang) hoặc gỡ nguồn.
    window.on_pick_source(move |st| {
        let st = st as u32;
        let actions = ROOMS.with(|m| m.borrow_mut().attach_manual(room, st, crate::media::track_of(st), Instant::now()));
        execute(actions);
        refresh_sources();
    });
    window.on_release_source(move || {
        let actions = ROOMS.with(|m| m.borrow_mut().detach_manual(room, Instant::now()));
        execute(actions);
        refresh_sources();
    });
    // Đóng cửa sổ = dừng phụ đề của luồng này.
    window.window().on_close_requested(move || {
        let _ = slint::invoke_from_event_loop(move || {
            let removed = OPEN.with(|o| o.borrow_mut().remove(&room));
            ROOMS.with(|m| m.borrow_mut().close(room));
            debug(|| format!("phòng {room}: đóng"));
            if let Some(h) = removed.as_ref().and_then(|e| e.hist) {
                crate::history_page::end(h);
            }
            if let Some(Some(ov)) = removed.map(|e| e.overlay) {
                let _ = ov.window.hide();
            }
        });
        slint::CloseRequestResponse::HideWindow
    });

    if let Err(e) = window.show() {
        eprintln!("không hiện được cửa sổ phụ đề: {e}");
    }
    OPEN.with(|o| {
        o.borrow_mut().insert(room, Entry {
            window,
            session,
            overlay: None,
            last_final: String::new(),
            last_index: None,
            dropped: 0,
            hist: None,
        })
    });
    true
}

/// Tên các model nhận dạng cho danh sách chọn, kèm vị trí model đang dùng.
fn model_options(speech: &[catalog::SpeechEntry], current: &str) -> (Vec<SharedString>, i32) {
    let opts = speech
        .iter()
        .map(|m| {
            let gpu = if m.engine == catalog::Engine::Whisper { " · CPU/GPU" } else { "" };
            if m.is_installed() {
                SharedString::from(format!("{}{gpu}", m.label))
            } else {
                SharedString::from(t!("{} — chưa tải ({} MB){}", m.label, m.size_mb, gpu))
            }
        })
        .collect();
    let idx = speech.iter().position(|m| m.id == current).unwrap_or(0) as i32;
    (opts, idx)
}

fn with(stream: u32, f: impl FnOnce(&Entry)) {
    OPEN.with(|o| {
        if let Some(e) = o.borrow().get(&stream) {
            f(e);
        }
    });
}

// ---------------------------------------------------------------------------
// Kiểu chữ phụ đề nổi
// ---------------------------------------------------------------------------

thread_local! {
    static STYLE_CONFIG: RefCell<Option<SharedConfig>> = const { RefCell::new(None) };
    /// Gọi khi kiểu chữ đổi từ khung phụ đề nổi (nút +/−) để trang Cài đặt cập nhật.
    static ON_STYLE: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// "#RRGGBB" -> màu; sai định dạng thì dùng `fallback`.
pub fn hex_color(s: &str, fallback: Color) -> Color {
    let h = s.trim().trim_start_matches('#');
    match (h.len(), u32::from_str_radix(h, 16)) {
        (6, Ok(v)) => Color::from_argb_encoded(0xFF00_0000 | v),
        _ => fallback,
    }
}

pub fn color_hex(c: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", c.red(), c.green(), c.blue())
}

/// Gắn cấu hình để phụ đề nổi lấy kiểu chữ; `on_change` chạy khi đổi cỡ chữ ngay trên khung.
pub fn init_style(config: SharedConfig, on_change: impl Fn() + 'static) {
    STYLE_CONFIG.with(|c| *c.borrow_mut() = Some(config));
    ON_STYLE.with(|c| *c.borrow_mut() = Some(Box::new(on_change)));
}

fn current_style() -> CaptionStyle {
    STYLE_CONFIG.with(|c| c.borrow().as_ref().map(|c| c.lock().unwrap().caption_style.clone())).unwrap_or_default()
}

fn apply_style(ov: &CaptionOverlay, st: &CaptionStyle) {
    let d = CaptionStyle::default();
    ov.set_font_size(st.font_size.clamp(9, 56) as i32);
    ov.set_font_family(st.font_family.as_str().into());
    ov.set_text_color(hex_color(&st.text_color, hex_color(&d.text_color, Color::from_rgb_u8(255, 255, 255))));
    ov.set_translation_color(hex_color(&st.translation_color, hex_color(&d.translation_color, Color::from_rgb_u8(255, 226, 122))));
    ov.set_bg_color(hex_color(&st.background, hex_color(&d.background, Color::from_rgb_u8(8, 10, 14))));
    ov.set_opacity_level(st.background_opacity.min(100) as f32 / 100.0);
    ov.set_max_lines(st.max_lines.clamp(1, 4) as i32);
}

/// Áp kiểu chữ hiện tại cho mọi phụ đề nổi đang mở.
pub fn restyle() {
    let st = current_style();
    OPEN.with(|o| {
        for e in o.borrow().values() {
            if let Some(ov) = e.overlay.as_ref() {
                apply_style(&ov.window, &st);
            }
        }
    });
}

/// Đổi cỡ chữ từ nút +/− trên khung phụ đề nổi: lưu lại và đồng bộ các khung khác.
fn save_font_size(size: i32) {
    let saved = STYLE_CONFIG.with(|c| {
        let c = c.borrow();
        let cfg = c.as_ref()?;
        let mut cfg = cfg.lock().unwrap();
        cfg.caption_style.font_size = size.clamp(9, 56) as u32;
        let _ = cfg.save();
        Some(())
    });
    if saved.is_some() {
        restyle();
        ON_STYLE.with(|f| {
            if let Some(f) = f.borrow().as_ref() {
                f();
            }
        });
    }
}

/// Vị trí `(x, y)` của cửa sổ cao `height` (pixel thật), kéo lại vào trong màn hình đang chứa nó.
fn keep_on_screen(w: &slint::Window, x: i32, y: i32, height: u32) -> slint::PhysicalPosition {
    use slint::winit_030::WinitWindowAccessor;
    let bounds = w
        .with_winit_window(|w| {
            w.current_monitor()
                .or_else(|| w.primary_monitor())
                .map(|m| (m.position().y, m.position().y + m.size().height as i32))
        })
        .flatten();
    let Some((top, bottom)) = bounds else { return slint::PhysicalPosition::new(x, y) };
    slint::PhysicalPosition::new(x, y.min(bottom - height as i32).max(top))
}

/// Bật / tắt phụ đề nổi của luồng.
pub fn toggle_overlay(stream: u32) {
    let had = OPEN.with(|o| {
        let mut o = o.borrow_mut();
        let e = o.get_mut(&stream)?;
        let had = e.overlay.take().map(|ov| {
            let _ = ov.window.hide();
        });
        e.window.set_overlay_on(false);
        had
    });
    if had.is_some() {
        return;
    }
    let Ok(ov) = create_as(WinKind::Overlay, CaptionOverlay::new) else { return };
    apply_style(&ov, &current_style());
    ov.on_font_size_changed(|size| {
        let _ = slint::invoke_from_event_loop(move || save_font_size(size));
    });

    // Lấy thông tin từ cửa sổ phụ đề: tên nguồn, đang dịch không, màn hình đang dùng.
    let monitor = OPEN.with(|o| {
        let o = o.borrow();
        let e = o.get(&stream)?;
        ov.set_source_name(e.window.get_source_name());
        ov.set_translating(e.window.get_translate_index() > 0);
        ov.set_text(e.last_final.as_str().into());
        use slint::winit_030::WinitWindowAccessor;
        e.window
            .window()
            .with_winit_window(|w| w.current_monitor().map(|m| (m.position(), m.size())))
            .flatten()
    });

    // Toạ độ mép dưới (pixel thật) để neo khung khi đổi chiều cao; None = chưa đặt vị trí lần đầu.
    // Xem phần "Neo theo mép dưới" bên dưới.
    let anchor_bottom: std::rc::Rc<std::cell::Cell<Option<i32>>> = Default::default();

    let wk = ov.as_weak();
    let anchor = anchor_bottom.clone();
    ov.on_drag_by(move |dx, dy| {
        if std::env::var_os("SWITCH_SOUND_DEBUG").is_some() {
            eprintln!("overlay drag-by {dx} {dy}");
        }
        if let Some(o) = wk.upgrade() {
            let p = o.window().position();
            let s = o.window().scale_factor();
            let y = p.y + (dy * s) as i32;
            o.window().set_position(slint::PhysicalPosition::new(p.x + (dx * s) as i32, y));
            // Kéo đi đâu thì neo mép dưới ở đó.
            if anchor.get().is_some() {
                anchor.set(Some(y + o.window().size().height as i32));
            }
        }
    });
    ov.on_close_overlay(move || {
        let _ = slint::invoke_from_event_loop(move || toggle_overlay(stream));
    });
    let wk = ov.as_weak();
    ov.on_cycle_mode(move || {
        if let Some(o) = wk.upgrade() {
            let next = match o.get_mode().as_str() {
                "both" => "original",
                "original" => "translation",
                _ => "both",
            };
            o.set_mode(next.into());
        }
    });

    // Hẹn giờ xoá chữ khi im lặng.
    let idle = slint::Timer::default();
    idle.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(1), move || {
        OPEN.with(|o| {
            if let Some(Some(ov)) = o.borrow().get(&stream).map(|e| e.overlay.as_ref()) {
                if ov.last_update.elapsed() > OVERLAY_IDLE && ov.window.get_text() != "" {
                    ov.window.set_text("".into());
                    ov.window.set_translation("".into());
                }
            }
        });
    });

    // Neo theo mép dưới: chữ nhiều lên thì khung mọc lên trên, không tràn khỏi đáy màn hình.
    // Nhớ thẳng toạ độ mép dưới (pixel thật) thay vì cộng dồn độ chênh chiều cao: trên Windows, ngay sau
    // khi hiện, Slint thu khung từ kích thước ban đầu về kích thước thật; cộng dồn thì lần thu đó đẩy cửa
    // sổ xuống dưới đáy màn hình (~500 px, không thấy phụ đề nổi đâu).
    {
        use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
        let anchor = anchor_bottom.clone();
        ov.window().on_winit_window_event(move |w, e| {
            if let (WindowEvent::Resized(size), Some(bottom)) = (e, anchor.get()) {
                let p = w.position();
                w.set_position(keep_on_screen(w, p.x, bottom - size.height as i32, size.height));
            }
            EventResult::Propagate
        });
    }
    let _ = ov.show();
    // Đặt giữa phía dưới màn hình. Cửa sổ X11 chỉ được tạo ở vòng sự kiện kế tiếp,
    // nên chờ một chút rồi mới đặt vị trí.
    let wk = ov.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(150), move || {
        use slint::winit_030::WinitWindowAccessor;
        let Some(ov) = wk.upgrade() else { return };
        let mon = monitor.or_else(|| {
            ov.window()
                .with_winit_window(|w| {
                    w.current_monitor()
                        .or_else(|| w.primary_monitor())
                        .or_else(|| w.available_monitors().next())
                        .map(|m| (m.position(), m.size()))
                })
                .flatten()
        });
        let scale = ov.window().scale_factor();
        let w = (ov.get_box_width() * scale) as i32;
        let h = ov.window().size().height as i32;
        if let Some((pos, size)) = mon {
            let x = pos.x + (size.width as i32 - w) / 2;
            // Mép dưới của khung cách đáy màn hình ~60 px (chừa thanh tác vụ).
            let bottom = pos.y + size.height as i32 - (60.0 * scale) as i32;
            ov.window().set_position(slint::PhysicalPosition::new(x.max(pos.x), (bottom - h).max(pos.y)));
            anchor_bottom.set(Some(bottom));
        }
        if std::env::var_os("SWITCH_SOUND_DEBUG").is_some() {
            eprintln!("overlay: monitor={mon:?} pos={:?}", ov.window().position());
        }
    });
    OPEN.with(|o| {
        if let Some(e) = o.borrow_mut().get_mut(&stream) {
            e.window.set_overlay_on(true);
            e.overlay = Some(Overlay { window: ov, last_update: std::time::Instant::now(), _idle: idle });
        }
    });
}

/// Áp sự kiện cho cửa sổ phụ đề và phụ đề nổi của luồng.
fn apply_stream(stream: u32, ev: SessionEvent) {
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        let Some(e) = o.get_mut(&stream) else { return };
        let translating = e.window.get_translate_index() > 0;
        if let Some(ov) = e.overlay.as_mut() {
            match &ev {
                SessionEvent::Partial(p) => {
                    let t = format!("{} {}", e.last_final, p).trim().to_string();
                    if !p.is_empty() {
                        ov.window.set_text(t.into());
                        ov.last_update = std::time::Instant::now();
                    }
                }
                SessionEvent::Line { line, .. } => {
                    ov.window.set_text(line.text.as_str().into());
                    ov.window.set_translation("".into());
                    ov.last_update = std::time::Instant::now();
                }
                SessionEvent::Translation { index, text, failed } => {
                    if Some(*index) == e.last_index && !failed {
                        ov.window.set_translation(text.as_str().into());
                        ov.last_update = std::time::Instant::now();
                    }
                }
                SessionEvent::Status(_) => {}
            }
            ov.window.set_translating(translating);
        }
        if let SessionEvent::Line { index, line, .. } = &ev {
            // Câu đang nói tiếp theo sẽ nối sau câu này trên phụ đề nổi.
            e.last_final = line.text.clone();
            e.last_index = Some(*index);
            if let Some(ov) = e.overlay.as_ref() {
                ov.window.set_text(e.last_final.as_str().into());
            }
        }
        record(e, &ev);
        apply(e, ev);
    });
}

/// Ghi câu / bản dịch vào lịch sử (SQLite). Phiên được tạo khi có câu đầu tiên.
fn record(e: &mut Entry, ev: &SessionEvent) {
    match ev {
        SessionEvent::Line { index, line, .. } => {
            if e.hist.is_none() {
                let w = &e.window;
                // Tên model (không kèm "chưa tải" / "CPU/GPU" như trong danh sách chọn).
                let model = catalog::speech_models()
                    .get(w.get_model_index().max(0) as usize)
                    .map(|m| m.label.clone())
                    .unwrap_or_default();
                let tgt = translate_code(w.get_translate_index());
                e.hist = crate::history_page::begin(&w.get_source_name(), &model, tgt.as_deref(), line.start);
            }
            if let Some(h) = e.hist {
                crate::history_page::line(h, *index, line);
            }
        }
        SessionEvent::Translation { index, text, failed } => {
            if let Some(h) = e.hist {
                crate::history_page::translation(h, *index, text, *failed);
            }
        }
        _ => {}
    }
}

fn apply(e: &mut Entry, ev: SessionEvent) {
    let win = &e.window;
    let lines = win.get_lines();
    let Some(vm) = lines.as_any().downcast_ref::<VecModel<CaptionLine>>() else { return };
    match ev {
        SessionEvent::Status(s) => {
            let (kind, text, progress) = match s {
                Status::Downloading { what, percent } => ("download", t!("Đang tải {}... {}%", what, percent), percent as i32),
                Status::LoadingModel => ("loading", t!("Đang nạp model nhận dạng..."), -1),
                Status::Listening { device } => ("listen", t!("Đang nghe · {}", device), -1),
                Status::SourceGone => ("gone", t!("Nguồn đã ngừng phát — phụ đề vẫn được giữ để sao chép / lưu"), -1),
                Status::Error(e) => ("error", t!("Lỗi: {}", e), -1),
            };
            // Model vừa tải xong: bỏ chữ "chưa tải" trong danh sách chọn.
            if kind == "listen" {
                let speech = catalog::speech_models();
                if let Some(cur) = speech.get(win.get_model_index().max(0) as usize) {
                    let (opts, _) = model_options(&speech, &cur.id);
                    win.set_model_options(ModelRc::new(VecModel::from(opts)));
                }
            }
            win.set_status_kind(kind.into());
            win.set_status_text(text.into());
            win.set_progress(progress);
        }
        SessionEvent::Partial(p) => win.set_partial(p.into()),
        SessionEvent::Line { index, line, translating } => {
            let row = CaptionLine {
                time: clock(line.start).into(),
                text: line.text.into(),
                translation: "".into(),
                pending: translating,
                failed: false,
            };
            // index là vị trí trong bản ghi đầy đủ; giao diện đã bỏ `dropped` dòng đầu.
            let Some(ui) = index.checked_sub(e.dropped) else { return };
            if ui >= vm.row_count() {
                vm.push(row);
                if vm.row_count() > MAX_UI_LINES {
                    vm.remove(0);
                    e.dropped += 1;
                }
            } else {
                vm.set_row_data(ui, row);
            }
            // Bộ đếm tăng dần để giao diện tự cuộn xuống cuối (số dòng đã đứng yên khi chạm giới hạn).
            win.set_line_count(index as i32 + 1);
        }
        SessionEvent::Translation { index, text, failed } => {
            let Some(ui) = index.checked_sub(e.dropped) else { return };
            if let Some(mut row) = vm.row_data(ui) {
                row.translation = text.into();
                row.pending = false;
                row.failed = failed;
                vm.set_row_data(ui, row);
                // Bản dịch làm câu cao thêm: cuộn lại xuống cuối.
                win.set_line_count(win.get_line_count() + 1);
            }
        }
    }
}
