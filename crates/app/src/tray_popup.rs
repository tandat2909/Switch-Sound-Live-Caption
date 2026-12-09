//! Popup chuyển nhanh mở từ icon khay (chuột phải).

use std::cell::{Cell, RefCell};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model};

use crate::captions;
use crate::commands::{Cmd, SharedConfig};
use crate::window_kind::{create_as, WinKind};
use crate::{AppWindow, TrayPopup};

const POPUP_WIDTH: f32 = 360.0;

thread_local! {
    static POPUP: RefCell<Option<TrayPopup>> = const { RefCell::new(None) };
    /// Lúc popup bị ẩn do mất focus: bấm chuột phải lần nữa ngay sau đó là để đóng, không mở lại.
    static POPUP_HIDDEN_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Popup đã thực sự nhận focus chưa (X11 gửi một Focused(false) ngay khi vừa hiện).
    static POPUP_FOCUSED: Cell<bool> = const { Cell::new(false) };
    /// Chuột đang nằm trong popup.
    static POPUP_HOVER: Cell<bool> = const { Cell::new(false) };
}

/// Khả năng của backend -> popup khay (global riêng của cửa sổ popup).
pub fn apply_caps(caps: switch_sound_core::Caps) {
    POPUP.with(|p| {
        if let Some(p) = p.borrow().as_ref() {
            let g = p.global::<crate::PlatformCaps>();
            g.set_multi_device(caps.multi_device);
            g.set_stream_capture(caps.per_stream_capture);
            g.set_set_default(caps.set_default);
            g.set_stream_volume(caps.stream_volume);
        }
    });
}

pub fn setup(ui: &AppWindow, tx: Sender<Cmd>, config: SharedConfig) -> Result<(), slint::PlatformError> {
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
            captions::open_for(&p.get_apps(), stream, &config);
        }
    });
    popup.on_quit_app(|| {
        let _ = slint::quit_event_loop();
    });

    POPUP.with(|p| *p.borrow_mut() = Some(popup));
    Ok(())
}

fn hide_and_remember(p: &TrayPopup) {
    let _ = p.hide();
    POPUP_HIDDEN_AT.with(|t| t.set(Some(Instant::now())));
}

/// Mở popup cạnh vị trí bấm (x, y) trên icon khay; đang mở thì đóng.
pub fn toggle(x: i32, y: i32) {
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
            // Không ghi sự kiện di chuột / vẽ lại: chúng làm ngập log gỡ lỗi.
            if std::env::var_os("SWITCH_SOUND_DEBUG").is_some()
                && !matches!(ev, WindowEvent::CursorMoved { .. } | WindowEvent::RedrawRequested | WindowEvent::Moved(_))
            {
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
                                    hide_and_remember(p);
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
