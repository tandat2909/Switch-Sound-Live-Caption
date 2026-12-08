//! Switch Sound – giao diện Slint.
//!
//! Luồng:
//! - UI (luồng chính): chỉ hiển thị và gửi lệnh qua channel.
//! - watcher: chờ sự kiện từ PipeWire, tự áp quy tắc, đẩy trạng thái mới lên UI.
//! - worker: thực hiện lệnh của người dùng (chuyển thiết bị, âm lượng, ghim...).

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::cell::Cell;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use std::time::Duration;

use slint::{Color, Model, ModelRc, SharedString, VecModel, Weak};
use switch_sound_core::{
    app_key, engine, routing, Backend, Config, Device, DeviceKind, PortKind, Stream, Watcher,
};

mod captions;
mod models_page;
mod sni;

slint::include_modules!();

/// Kết nối D-Bus của icon khay (giữ sống suốt đời app).
static TRAY: OnceLock<zbus::blocking::Connection> = OnceLock::new();

#[derive(Clone, Copy, PartialEq)]
pub enum WinKind {
    Normal,
    Popup,
    Overlay,
}

thread_local! {
    static NEXT_KIND: Cell<WinKind> = const { Cell::new(WinKind::Normal) };
}

/// Tạo một cửa sổ Slint với kiểu cửa sổ X11 đặc biệt (xem hook trong `main`).
pub fn create_as<T>(kind: WinKind, f: impl FnOnce() -> T) -> T {
    NEXT_KIND.with(|k| k.set(kind));
    let r = f();
    NEXT_KIND.with(|k| k.set(WinKind::Normal));
    r
}
const POPUP_WIDTH: f32 = 360.0;

thread_local! {
    static POPUP: std::cell::RefCell<Option<TrayPopup>> = const { std::cell::RefCell::new(None) };
    /// Lúc popup bị ẩn do mất focus: bấm chuột phải lần nữa ngay sau đó là để đóng, không mở lại.
    static POPUP_HIDDEN_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Popup đã thực sự nhận focus chưa (X11 gửi một Focused(false) ngay khi vừa hiện).
    static POPUP_FOCUSED: Cell<bool> = const { Cell::new(false) };
    /// Chuột đang nằm trong popup.
    static POPUP_HOVER: Cell<bool> = const { Cell::new(false) };
}

const CLIENT: &str = "switch-sound-gui";

enum Cmd {
    Select { stream: u32, device: String, multi: bool },
    StreamVolume { stream: u32, percent: u32 },
    StreamMute { stream: u32 },
    TogglePin { app: String, stream: u32 },
    ToggleFallback,
    SetDefault { device: String },
    DeviceVolume { device: String, percent: u32 },
    DeviceMute { device: String },
    RemoveRule { app: String },
    // Điều khiển chung cho cả nhóm luồng của một ứng dụng
    SelectGroup { app: String, device: String, multi: bool },
    GroupVolume { app: String, percent: u32 },
    GroupMute { app: String },
}

/// Trạng thái gửi từ luồng nền lên UI (chỉ dữ liệu thuần, Send được).
struct Snapshot {
    devices: Vec<Device>,
    streams: Vec<Stream>,
    config: Config,
}

pub type SharedConfig = Arc<Mutex<Config>>;

fn main() -> Result<(), slint::PlatformError> {
    // Popup khay: kiểu cửa sổ "utility" để không hiện thành mục riêng trên thanh tác vụ.
    slint::BackendSelector::new()
        .backend_name("winit".into())
        // Slint gọi hook khi tạo component (trước khi có tiêu đề), nên dùng cờ NEXT_KIND
        // đặt ngay trước lúc tạo để biết đang tạo loại cửa sổ nào.
        .with_winit_window_attributes_hook(|attrs| {
            use slint::winit_030::winit::platform::x11::{WindowAttributesExtX11, WindowType};
            match NEXT_KIND.with(|k| k.replace(WinKind::Normal)) {
                WinKind::Popup => attrs.with_x11_window_type(vec![WindowType::Utility]),
                // Phụ đề nổi: không qua trình quản lý cửa sổ -> nằm trên cả video toàn màn hình,
                // không hiện trên thanh tác vụ, không lấy focus.
                WinKind::Overlay => attrs.with_override_redirect(true).with_x11_window_type(vec![WindowType::Notification]),
                WinKind::Normal => attrs,
            }
        })
        .select()?;

    let ui = AppWindow::new()?;
    ui.set_devices(ModelRc::new(VecModel::<DeviceData>::default()));
    ui.set_apps(ModelRc::new(VecModel::<AppData>::default()));
    ui.set_rules(ModelRc::new(VecModel::<RuleData>::default()));
    ui.set_groups(ModelRc::new(VecModel::<AppGroup>::default()));

    let config: SharedConfig = Arc::new(Mutex::new(Config::load()));
    switch_sound_caption::models::migrate_old_layout();
    models_page::setup(&ui, config.clone());
    ui.set_fallback(config.lock().unwrap().fallback_to_speaker);

    let (tx, rx) = mpsc::channel::<Cmd>();
    let tx_tray = tx.clone();
    wire_callbacks(&ui, tx);

    setup_popup(&ui, tx_tray, config.clone())?;
    let cfg = config.clone();
    let w = ui.as_weak();
    ui.on_open_caption(move |stream| {
        if let Some(ui) = w.upgrade() {
            open_caption_for(&ui.get_apps(), stream, &cfg);
        }
    });
    start_tray(&ui);
    spawn_watcher(ui.as_weak(), config.clone());
    spawn_worker(ui.as_weak(), config, rx);

    // Đóng cửa sổ = ẩn xuống khay; thoát hẳn bằng menu "Thoát" trên icon khay.
    ui.window().on_close_requested(|| slint::CloseRequestResponse::HideWindow);
    // Kiểm thử: mở thẳng một trang (0 Ứng dụng, 1 Thiết bị, 2 Quy tắc, 3 Mô hình AI).
    if let Some(p) = std::env::var("SWITCH_SOUND_PAGE").ok().and_then(|v| v.parse().ok()) {
        ui.set_page(p);
    }
    let hidden = std::env::args().any(|a| a == "--hidden");
    if !hidden {
        ui.show()?;
    }
    slint::run_event_loop_until_quit()
}

/// Mở cửa sổ phụ đề cho luồng, lấy tên / màu từ hàng ứng dụng tương ứng.
fn open_caption_for(apps: &ModelRc<AppData>, stream: i32, config: &SharedConfig) {
    if std::env::var_os("SWITCH_SOUND_DEBUG").is_some() {
        eprintln!("open_caption_for({stream}), {} hàng", apps.row_count());
    }
    if let Some(a) = apps.iter().find(|a| a.stream == stream) {
        captions::open(stream as u32, &a.name, &a.initial, a.tint, config);
    }
}

fn setup_popup(ui: &AppWindow, tx: Sender<Cmd>, config: SharedConfig) -> Result<(), slint::PlatformError> {
    let popup = create_as(WinKind::Popup, TrayPopup::new)?;
    // Dùng chung model với cửa sổ chính: cập nhật một lần, hai nơi cùng thấy.
    popup.set_devices(ui.get_devices());
    popup.set_apps(ui.get_apps());

    let t = tx.clone();
    popup.on_select_device(move |stream, device| {
        let _ = t.send(Cmd::Select { stream: stream as u32, device: device.into(), multi: false });
    });
    popup.on_set_default(move |device| {
        let _ = tx.send(Cmd::SetDefault { device: device.into() });
    });
    let main = ui.as_weak();
    let pw = popup.as_weak();
    popup.on_open_main(move || {
        if let Some(p) = pw.upgrade() {
            let _ = p.hide();
        }
        if let Some(m) = main.upgrade() {
            let _ = m.show();
        }
    });
    let pw = popup.as_weak();
    popup.on_dismiss(move || {
        if let Some(p) = pw.upgrade() {
            let _ = p.hide();
        }
    });
    let pw = popup.as_weak();
    popup.on_open_caption(move |stream| {
        if let Some(p) = pw.upgrade() {
            let _ = p.hide();
            open_caption_for(&p.get_apps(), stream, &config);
        }
    });
    popup.on_quit_app(|| {
        let _ = slint::quit_event_loop();
    });

    POPUP.with(|p| *p.borrow_mut() = Some(popup));
    Ok(())
}

/// Mở popup cạnh vị trí bấm (x, y) trên icon khay; đang mở thì đóng.
fn toggle_popup(x: i32, y: i32) {
    use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};

    POPUP.with(|p| {
        let p = p.borrow();
        let Some(popup) = p.as_ref() else { return };
        let win = popup.window();

        if std::env::var_os("SWITCH_SOUND_DEBUG").is_some() {
            eprintln!("toggle_popup({x},{y}) visible={}", win.is_visible());
        }
        if win.is_visible() {
            POPUP_FOCUSED.with(|f| f.set(false));
            let _ = popup.hide();
            return;
        }
        let just_hidden = POPUP_HIDDEN_AT
            .with(|t| t.get())
            .is_some_and(|t| t.elapsed() < Duration::from_millis(350));
        if just_hidden {
            return;
        }

        // Ước lượng chiều cao theo số luồng (khớp bố cục trong TrayPopup).
        let n = popup.get_apps().row_count();
        let list = if n == 0 { 18.0 } else { n.min(5) as f32 * 62.0 - 6.0 };
        let h = 258.0 + list;
        let scale = win.scale_factor();
        let (w_px, h_px) = ((POPUP_WIDTH * scale) as i32, (h * scale) as i32);

        // Căn mép phải popup gần icon; panel ở dưới thì mở lên trên, ở trên thì mở xuống.
        let px = (x - w_px + (40.0 * scale) as i32).max(0);
        let py = if y > h_px + 20 { y - h_px - (12.0 * scale) as i32 } else { y + (12.0 * scale) as i32 };
        win.set_position(slint::PhysicalPosition::new(px, py));

        POPUP_FOCUSED.with(|f| f.set(false));
        POPUP_HOVER.with(|h| h.set(false));
        let _ = popup.show();
        win.set_position(slint::PhysicalPosition::new(px, py));
        win.with_winit_window(|w| w.focus_window());
        popup.invoke_focus_popup();

        // Bấm ra ngoài (mất focus) thì tự đóng.
        win.on_winit_window_event(|w, ev| {
            if std::env::var_os("SWITCH_SOUND_DEBUG").is_some() {
                eprintln!("popup event: {ev:?}");
            }
            match ev {
                WindowEvent::Focused(true) => POPUP_FOCUSED.with(|f| f.set(true)),
                WindowEvent::CursorEntered { .. } => POPUP_HOVER.with(|h| h.set(true)),
                // Chuột rời popup một lúc mà không quay lại: tự đóng
                // (dự phòng khi trình quản lý cửa sổ không trao focus cho popup).
                WindowEvent::CursorLeft { .. } => {
                    POPUP_HOVER.with(|h| h.set(false));
                    slint::Timer::single_shot(Duration::from_millis(900), || {
                        if POPUP_HOVER.with(|h| h.get()) {
                            return;
                        }
                        POPUP.with(|p| {
                            if let Some(p) = p.borrow().as_ref() {
                                if p.window().is_visible() {
                                    let _ = p.hide();
                                    POPUP_HIDDEN_AT.with(|t| t.set(Some(Instant::now())));
                                }
                            }
                        });
                    });
                }
                // Chỉ đóng khi đã có focus rồi mới mất (người dùng bấm ra ngoài).
                WindowEvent::Focused(false) if POPUP_FOCUSED.with(|f| f.get()) => {
                    POPUP_FOCUSED.with(|f| f.set(false));
                    let _ = w.hide();
                    POPUP_HIDDEN_AT.with(|t| t.set(Some(Instant::now())));
                }
                _ => {}
            }
            EventResult::Propagate
        });
    });
}

fn start_tray(ui: &AppWindow) {
    let main = ui.as_weak();
    let item = sni::Item {
        // Chuột trái: mở / ẩn cửa sổ chính.
        on_activate: Box::new(move |_, _| {
            let w = main.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = w.upgrade() {
                    if ui.window().is_visible() {
                        let _ = ui.hide();
                    } else {
                        let _ = ui.show();
                    }
                }
            });
        }),
        // Chuột phải: popup chuyển nhanh.
        on_context_menu: Box::new(|x, y| {
            let _ = slint::invoke_from_event_loop(move || toggle_popup(x, y));
        }),
        pixmap: sni::logo_pixmap(),
    };
    match sni::register(item) {
        Ok(conn) => {
            let _ = TRAY.set(conn);
        }
        Err(e) => eprintln!("không tạo được icon khay: {e}"),
    }
}

fn wire_callbacks(ui: &AppWindow, tx: Sender<Cmd>) {
    let t = tx.clone();
    ui.on_select_device(move |stream, device, multi| {
        let _ = t.send(Cmd::Select { stream: stream as u32, device: device.into(), multi });
    });
    let t = tx.clone();
    ui.on_set_stream_volume(move |stream, v| {
        let _ = t.send(Cmd::StreamVolume { stream: stream as u32, percent: v.max(0) as u32 });
    });
    let t = tx.clone();
    ui.on_toggle_stream_mute(move |stream| {
        let _ = t.send(Cmd::StreamMute { stream: stream as u32 });
    });
    let t = tx.clone();
    ui.on_toggle_pin(move |app, stream| {
        let _ = t.send(Cmd::TogglePin { app: app.into(), stream: stream as u32 });
    });
    let t = tx.clone();
    ui.on_select_group(move |app, device, multi| {
        let _ = t.send(Cmd::SelectGroup { app: app.into(), device: device.into(), multi });
    });
    let t = tx.clone();
    ui.on_set_group_volume(move |app, v| {
        let _ = t.send(Cmd::GroupVolume { app: app.into(), percent: v.max(0) as u32 });
    });
    let t = tx.clone();
    ui.on_toggle_group_mute(move |app| {
        let _ = t.send(Cmd::GroupMute { app: app.into() });
    });
    let w = ui.as_weak();
    ui.on_toggle_group(move |key| {
        let Some(ui) = w.upgrade() else { return };
        let open = EXPANDED.with(|e| {
            let mut e = e.borrow_mut();
            if !e.remove(key.as_str()) {
                e.insert(key.to_string());
                true
            } else {
                false
            }
        });
        let groups = ui.get_groups();
        if let Some(i) = groups.iter().position(|g| g.head.key == key) {
            if let Some(mut g) = groups.row_data(i) {
                g.expanded = open;
                groups.set_row_data(i, g);
            }
        }
    });
    let t = tx.clone();
    ui.on_toggle_fallback(move || {
        let _ = t.send(Cmd::ToggleFallback);
    });
    let t = tx.clone();
    ui.on_set_default(move |device| {
        let _ = t.send(Cmd::SetDefault { device: device.into() });
    });
    let t = tx.clone();
    ui.on_set_device_volume(move |device, v| {
        let _ = t.send(Cmd::DeviceVolume { device: device.into(), percent: v.max(0) as u32 });
    });
    let t = tx.clone();
    ui.on_toggle_device_mute(move |device| {
        let _ = t.send(Cmd::DeviceMute { device: device.into() });
    });
    ui.on_remove_rule(move |app| {
        let _ = tx.send(Cmd::RemoveRule { app: app.into() });
    });
}

// ---------------------------------------------------------------------------
// Luồng nền
// ---------------------------------------------------------------------------

fn spawn_watcher(ui: Weak<AppWindow>, config: SharedConfig) {
    std::thread::spawn(move || loop {
        if let Err(e) = watch_loop(&ui, &config) {
            set_status(&ui, false, format!("Mất kết nối: {e}"));
        }
        // Máy chủ âm thanh khởi động lại / mất kết nối: thử lại.
        std::thread::sleep(Duration::from_secs(2));
    });
}

fn watch_loop(ui: &Weak<AppWindow>, config: &SharedConfig) -> switch_sound_core::Result<()> {
    let mut be = Backend::connect(CLIENT)?;
    {
        let cfg = config.lock().unwrap().clone();
        engine::apply_all(&mut be, &cfg)?;
    }
    let mut watcher = Watcher::new(&mut be)?;
    push(ui, &mut be, config)?;
    loop {
        let events = watcher.next(&mut be)?;
        if events.is_empty() {
            continue;
        }
        let cfg = config.lock().unwrap().clone();
        if let Err(e) = engine::handle(&mut be, &cfg, &events) {
            eprintln!("áp quy tắc: {e}");
        }
        push(ui, &mut be, config)?;
    }
}

fn spawn_worker(ui: Weak<AppWindow>, config: SharedConfig, rx: Receiver<Cmd>) {
    std::thread::spawn(move || {
        let mut be: Option<Backend> = None;
        while let Ok(first) = rx.recv() {
            // Gom lệnh dồn dập (kéo thanh âm lượng): chỉ giữ giá trị cuối.
            let mut batch = vec![first];
            while let Ok(c) = rx.try_recv() {
                batch.push(c);
            }
            let batch = coalesce(batch);

            if be.is_none() {
                be = Backend::connect(CLIENT).ok();
            }
            let Some(b) = be.as_mut() else { continue };
            for cmd in batch {
                if let Err(e) = run_cmd(b, &config, cmd) {
                    eprintln!("lệnh lỗi: {e}");
                }
            }
            if push(&ui, b, &config).is_err() {
                be = None; // kết nối hỏng, lần sau kết nối lại
            }
        }
    });
}

fn coalesce(batch: Vec<Cmd>) -> Vec<Cmd> {
    let mut last_app_vol: HashMap<u32, usize> = HashMap::new();
    let mut last_dev_vol: HashMap<String, usize> = HashMap::new();
    for (i, c) in batch.iter().enumerate() {
        match c {
            Cmd::StreamVolume { stream, .. } => {
                last_app_vol.insert(*stream, i);
            }
            Cmd::DeviceVolume { device, .. } => {
                last_dev_vol.insert(device.clone(), i);
            }
            Cmd::GroupVolume { app, .. } => {
                last_dev_vol.insert(format!("app:{app}"), i);
            }
            _ => {}
        }
    }
    batch
        .into_iter()
        .enumerate()
        .filter(|(i, c)| match c {
            Cmd::StreamVolume { stream, .. } => last_app_vol.get(stream) == Some(i),
            Cmd::DeviceVolume { device, .. } => last_dev_vol.get(device) == Some(i),
            Cmd::GroupVolume { app, .. } => last_dev_vol.get(&format!("app:{app}")) == Some(i),
            _ => true,
        })
        .map(|(_, c)| c)
        .collect()
}

fn run_cmd(be: &mut Backend, config: &SharedConfig, cmd: Cmd) -> switch_sound_core::Result<()> {
    match cmd {
        Cmd::Select { stream, device, multi } => {
            if std::env::var_os("SWITCH_SOUND_DEBUG").is_some() {
                eprintln!("cmd select stream={stream} device={device} multi={multi}");
            }
            let devices = be.devices()?;
            let streams = be.streams()?;
            let Some(st) = streams.iter().find(|s| s.index == stream) else { return Ok(()) };

            let mut targets = routing::current_targets(st, &devices);
            if multi {
                if let Some(pos) = targets.iter().position(|t| *t == device) {
                    if targets.len() > 1 {
                        targets.remove(pos);
                    }
                } else {
                    targets.push(device);
                }
            } else {
                targets = vec![device];
            }

            routing::apply(be, &[st], &targets)?;
            routing::cleanup_combos(be)?;

            // App đã ghim: cập nhật quy tắc theo lựa chọn mới.
            let app = app_key(st);
            let mut cfg = config.lock().unwrap();
            if cfg.rule_for(&app).is_some() {
                cfg.set_rule(&app, targets);
                save(&cfg);
            }
        }
        Cmd::StreamVolume { stream, percent } => {
            if let Some(s) = be.streams()?.iter().find(|s| s.index == stream) {
                be.set_stream_volume(s, percent)?;
            }
        }
        Cmd::StreamMute { stream } => {
            if let Some(s) = be.streams()?.iter().find(|s| s.index == stream) {
                be.set_stream_mute(s.index, !s.muted)?;
            }
        }
        Cmd::TogglePin { app, stream } => {
            let devices = be.devices()?;
            let streams = be.streams()?;
            let mut cfg = config.lock().unwrap();
            if cfg.rule_for(&app).is_some() {
                cfg.remove_rule(&app);
            } else if let Some(s) = streams.iter().find(|s| s.index == stream) {
                let targets = routing::current_targets(s, &devices);
                if !targets.is_empty() {
                    cfg.set_rule(&app, targets);
                }
            }
            save(&cfg);
        }
        Cmd::ToggleFallback => {
            let mut cfg = config.lock().unwrap();
            cfg.fallback_to_speaker = !cfg.fallback_to_speaker;
            save(&cfg);
        }
        Cmd::SetDefault { device } => be.set_default_device(&device)?,
        Cmd::DeviceVolume { device, percent } => {
            if let Some(d) = be.devices()?.into_iter().find(|d| d.name == device) {
                be.set_device_volume(&d, percent)?;
            }
        }
        Cmd::DeviceMute { device } => {
            if let Some(d) = be.devices()?.into_iter().find(|d| d.name == device) {
                be.set_device_mute(d.index, !d.muted)?;
            }
        }
        Cmd::RemoveRule { app } => {
            let mut cfg = config.lock().unwrap();
            cfg.remove_rule(&app);
            save(&cfg);
        }
        Cmd::SelectGroup { app, device, multi } => {
            let devices = be.devices()?;
            let streams = be.streams()?;
            let group: Vec<&Stream> = streams.iter().filter(|s| app_key(s) == app).collect();
            let Some(first) = group.first() else { return Ok(()) };
            let mut targets = routing::current_targets(first, &devices);
            if multi {
                if let Some(pos) = targets.iter().position(|t| *t == device) {
                    if targets.len() > 1 {
                        targets.remove(pos);
                    }
                } else {
                    targets.push(device);
                }
            } else {
                targets = vec![device];
            }
            routing::apply(be, &group, &targets)?;
            routing::cleanup_combos(be)?;
            let mut cfg = config.lock().unwrap();
            if cfg.rule_for(&app).is_some() {
                cfg.set_rule(&app, targets);
                save(&cfg);
            }
        }
        Cmd::GroupVolume { app, percent } => {
            for s in be.streams()?.iter().filter(|s| app_key(s) == app) {
                be.set_stream_volume(s, percent)?;
            }
        }
        Cmd::GroupMute { app } => {
            let streams: Vec<Stream> = be.streams()?.into_iter().filter(|s| app_key(s) == app).collect();
            let mute = !streams.iter().all(|s| s.muted);
            for s in &streams {
                be.set_stream_mute(s.index, mute)?;
            }
        }
    }
    Ok(())
}

fn save(cfg: &Config) {
    if let Err(e) = cfg.save() {
        eprintln!("không lưu được cấu hình: {e}");
    }
}

fn push(ui: &Weak<AppWindow>, be: &mut Backend, config: &SharedConfig) -> switch_sound_core::Result<()> {
    let snap = Snapshot {
        devices: be.devices()?,
        streams: be.streams()?,
        config: config.lock().unwrap().clone(),
    };
    let _ = ui.upgrade_in_event_loop(move |ui| apply_snapshot(&ui, snap));
    Ok(())
}

fn set_status(ui: &Weak<AppWindow>, connected: bool, text: String) {
    let _ = ui.upgrade_in_event_loop(move |ui| {
        ui.set_connected(connected);
        ui.set_status(text.into());
    });
}

// ---------------------------------------------------------------------------
// Chuyển dữ liệu lõi -> model của Slint
// ---------------------------------------------------------------------------

fn apply_snapshot(ui: &AppWindow, snap: Snapshot) {
    let Snapshot { devices, streams, config } = snap;
    let real: Vec<&Device> = devices.iter().filter(|d| !d.is_combo()).collect();

    // Mỗi luồng một hàng; các luồng cùng ứng dụng đứng cạnh nhau.
    let mut order: Vec<String> = Vec::new();
    for s in &streams {
        let k = app_key(s);
        if !order.contains(&k) {
            order.push(k);
        }
    }
    let mut rows: Vec<(&String, usize, usize, &Stream)> = Vec::new(); // (key, thứ tự, tổng, luồng)
    for k in &order {
        let group: Vec<&Stream> = streams.iter().filter(|s| &app_key(s) == k).collect();
        let n = group.len();
        for (i, s) in group.into_iter().enumerate() {
            rows.push((k, i + 1, n, s));
        }
    }

    let mut usage: HashMap<String, i32> = HashMap::new();
    let apps: Vec<AppData> = rows
        .iter()
        .map(|(key, nth, total, st)| {
            let targets = routing::current_targets(st, &devices);
            for t in &targets {
                *usage.entry(t.clone()).or_default() += 1;
            }
            let chips: Vec<ChipData> = real
                .iter()
                .map(|d| ChipData {
                    name: d.name.as_str().into(),
                    label: d.short_label().into(),
                    kind: d.kind_key().into(),
                    selected: targets.contains(&d.name),
                })
                .collect();

            let base = st.display_name().to_string();
            let name = if *total > 1 { format!("{base}  #{nth}") } else { base.clone() };
            // Dòng phụ: tiêu đề nội dung nếu ứng dụng cung cấp (VD: tên tab Firefox), không thì tên tiến trình.
            let mut sub = st
                .media_name
                .clone()
                .filter(|m| !m.is_empty() && m != "Playback" && !m.starts_with('/'))
                .unwrap_or_else(|| st.binary.clone().unwrap_or_default());
            if *total > 1 {
                sub = format!("Luồng {nth}/{total} · {sub}");
            }
            if st.corked {
                sub.push_str(" · tạm dừng");
            }
            AppData {
                key: key.as_str().into(),
                stream: st.index as i32,
                initial: base.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
                name: name.into(),
                sub: sub.into(),
                tint: tint_for(key),
                volume: st.volume_percent as i32,
                muted: st.muted,
                pinned: config.rule_for(key).is_some(),
                multi: targets.len() > 1,
                route: targets
                    .iter()
                    .filter_map(|t| real.iter().find(|d| &d.name == t))
                    .map(|d| d.short_label())
                    .collect::<Vec<_>>()
                    .join(" + ")
                    .into(),
                first: *nth == 1,
                chips: ModelRc::new(VecModel::from(chips)),
            }
        })
        .collect();

    let devs: Vec<DeviceData> = real
        .iter()
        .map(|d| DeviceData {
            name: d.name.as_str().into(),
            label: d.description.as_str().into(),
            short: d.short_label().into(),
            kind: d.kind_key().into(),
            kind_label: d.output_label().into(),
            detail: device_detail(d).into(),
            is_default: d.is_default,
            volume: d.volume_percent as i32,
            muted: d.muted,
            count: usage.get(&d.name).copied().unwrap_or(0),
        })
        .collect();

    let rules: Vec<RuleData> = config
        .rules
        .iter()
        .map(|r| {
            let labels: Vec<String> = r
                .targets
                .iter()
                .map(|t| match real.iter().find(|d| &d.name == t) {
                    Some(d) => d.short_label(),
                    None => format!("{t} (chưa kết nối)"),
                })
                .collect();
            RuleData {
                app: r.app.as_str().into(),
                targets: labels.join(" + ").into(),
                online: r.targets.iter().all(|t| real.iter().any(|d| &d.name == t)),
            }
        })
        .collect();

    let groups = build_groups(&order, &streams, &apps, &devices, &real, &config);
    sync_groups(&ui.get_groups(), groups);
    sync(&ui.get_apps(), apps, |a| a.stream.to_string().into());
    auto_caption(ui);
    sync(&ui.get_devices(), devs, |d| d.name.clone());
    sync(&ui.get_rules(), rules, |r| r.app.clone());
    ui.set_fallback(config.fallback_to_speaker);
    ui.set_connected(true);
    let n = real.len();
    ui.set_status(format!("PipeWire · {n} thiết bị").into());
}

thread_local! {
    /// Nhóm đang mở rộng (theo khoá ứng dụng).
    static EXPANDED: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
}

/// Gom các hàng luồng thành nhóm theo ứng dụng; hàng đầu nhóm điều khiển chung.
fn build_groups(
    order: &[String],
    streams: &[Stream],
    rows: &[AppData],
    devices: &[Device],
    real: &[&Device],
    config: &Config,
) -> Vec<AppGroup> {
    order
        .iter()
        .filter_map(|key| {
            let members: Vec<AppData> = rows.iter().filter(|r| r.key.as_str() == key).cloned().collect();
            let first = members.first()?.clone();
            let count = members.len();
            if count == 1 {
                return Some(AppGroup {
                    head: first,
                    count: 1,
                    expanded: false,
                    mixed: false,
                    streams: ModelRc::new(VecModel::<AppData>::default()),
                });
            }
            let group_streams: Vec<&Stream> = streams.iter().filter(|s| &app_key(s) == key).collect();
            let sets: Vec<Vec<String>> = group_streams
                .iter()
                .map(|s| {
                    let mut t = routing::current_targets(s, devices);
                    t.sort();
                    t
                })
                .collect();
            let same = sets.windows(2).all(|w| w[0] == w[1]);
            let shared = if same { sets.first().cloned().unwrap_or_default() } else { Vec::new() };
            let chips: Vec<ChipData> = real
                .iter()
                .map(|d| ChipData {
                    name: d.name.as_str().into(),
                    label: d.short_label().into(),
                    kind: d.kind_key().into(),
                    selected: shared.contains(&d.name),
                })
                .collect();
            let base = group_streams[0].display_name().to_string();
            let bin = group_streams[0].binary.clone().unwrap_or_default();
            let mut head = first.clone();
            head.name = base.into();
            head.sub = format!("{count} luồng · {bin}").into();
            head.chips = ModelRc::new(VecModel::from(chips));
            head.multi = shared.len() > 1;
            head.muted = group_streams.iter().all(|s| s.muted);
            head.volume = group_streams.iter().map(|s| s.volume_percent).max().unwrap_or(100) as i32;
            head.pinned = config.rule_for(key).is_some();
            let expanded = EXPANDED.with(|e| e.borrow().contains(key));
            Some(AppGroup {
                head,
                count: count as i32,
                expanded,
                mixed: !same,
                streams: ModelRc::new(VecModel::from(members)),
            })
        })
        .collect()
}

/// Như `sync`, nhưng giữ nguyên model con của nhóm để hàng con không bị tạo lại khi đang kéo.
fn sync_groups(model: &ModelRc<AppGroup>, new: Vec<AppGroup>) {
    let Some(vm) = model.as_any().downcast_ref::<VecModel<AppGroup>>() else { return };
    let same_shape = vm.row_count() == new.len()
        && new.iter().enumerate().all(|(i, n)| vm.row_data(i).map(|o| o.head.key == n.head.key).unwrap_or(false));
    if !same_shape {
        vm.set_vec(new);
        return;
    }
    for (i, mut n) in new.into_iter().enumerate() {
        let Some(old) = vm.row_data(i) else { continue };
        let fresh: Vec<AppData> = n.streams.iter().collect();
        sync(&old.streams, fresh, |a| a.stream.to_string().into());
        n.streams = old.streams.clone();
        vm.set_row_data(i, n);
    }
}

/// Cập nhật model tại chỗ khi cấu trúc không đổi, để không làm gián đoạn thao tác kéo.
fn sync<T: Clone + PartialEq + 'static>(model: &ModelRc<T>, new: Vec<T>, key: impl Fn(&T) -> SharedString) {
    let Some(vm) = model.as_any().downcast_ref::<VecModel<T>>() else { return };
    let same_shape = vm.row_count() == new.len()
        && new.iter().enumerate().all(|(i, n)| vm.row_data(i).map(|o| key(&o) == key(n)).unwrap_or(false));
    if same_shape {
        for (i, n) in new.into_iter().enumerate() {
            if vm.row_data(i).as_ref() != Some(&n) {
                vm.set_row_data(i, n);
            }
        }
    } else {
        vm.set_vec(new);
    }
}

/// Kiểm thử: SWITCH_SOUND_AUTO_CAPTION="Tên app 1,Tên app 2" tự mở phụ đề cho các luồng trùng tên
/// (đi đúng đường của nút CC). Mỗi luồng chỉ mở một lần.
fn auto_caption(ui: &AppWindow) {
    thread_local! {
        static DONE: std::cell::RefCell<std::collections::HashSet<i32>> = Default::default();
        static CFG: std::cell::RefCell<Option<SharedConfig>> = const { std::cell::RefCell::new(None) };
    }
    let Ok(names) = std::env::var("SWITCH_SOUND_AUTO_CAPTION") else { return };
    let names: Vec<String> = names.split(',').map(|n| n.trim().to_lowercase()).collect();
    let cfg = CFG.with(|c| c.borrow_mut().get_or_insert_with(|| Arc::new(Mutex::new(Config::load()))).clone());
    let apps = ui.get_apps();
    for a in apps.iter() {
        let hit = names.iter().any(|n| a.name.to_lowercase().starts_with(n.as_str()));
        if hit && DONE.with(|d| d.borrow_mut().insert(a.stream)) {
            open_caption_for(&apps, a.stream, &cfg);
            if std::env::var_os("SWITCH_SOUND_AUTO_OVERLAY").is_some() {
                captions::toggle_overlay(a.stream as u32);
            }
        }
    }
}

fn device_detail(d: &Device) -> String {
    let mut parts = vec![d.output_label().to_string()];
    if d.kind == DeviceKind::Speaker {
        if let Some(p) = d.ports.iter().find(|p| p.kind == PortKind::Headphones) {
            parts.push(match p.plugged {
                Some(true) => "Jack tai nghe: đã cắm".into(),
                Some(false) => "Jack tai nghe: chưa cắm".into(),
                None => "Jack tai nghe".into(),
            });
        }
    }
    if d.running {
        parts.push("đang phát".into());
    }
    parts.join(" · ")
}

fn tint_for(key: &str) -> Color {
    const PALETTE: [u32; 6] = [0x2A3A5C, 0x1F4A33, 0x3A3570, 0x5A3A1C, 0x4A2A3F, 0x21424A];
    let h = key.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    Color::from_argb_encoded(0xFF00_0000 | PALETTE[(h as usize) % PALETTE.len()])
}
