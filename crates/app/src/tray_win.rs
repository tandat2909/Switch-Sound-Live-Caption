//! Icon khay Windows (crate `tray-icon`): chuột trái mở / ẩn cửa sổ chính, chuột phải mở
//! popup chuyển nhanh tại vị trí con trỏ (giống `tray.rs` của Linux).
//!
//! Icon được tạo trên luồng giao diện (luồng chạy vòng lặp sự kiện winit của Slint): `tray-icon`
//! dùng một cửa sổ ẩn nhận thông điệp Win32 nên cần đúng luồng có vòng lặp thông điệp.

use std::cell::RefCell;
use std::sync::Mutex;

use slint::ComponentHandle;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::{tray_popup, AppWindow};

/// Icon 32x32, ARGB (byte A, R, G, B) như icon của StatusNotifierItem.
const ICON_ARGB: &[u8] = include_bytes!("../ui/icons/tray-32.argb");
const ICON_SIZE: u32 = 32;

thread_local! {
    /// Giữ icon sống suốt đời app (drop = icon biến khỏi khay).
    static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
}

fn argb_to_rgba(argb: &[u8]) -> Vec<u8> {
    argb.chunks_exact(4).flat_map(|p| [p[1], p[2], p[3], p[0]]).collect()
}

pub fn start(ui: &AppWindow) {
    let icon = match Icon::from_rgba(argb_to_rgba(ICON_ARGB), ICON_SIZE, ICON_SIZE) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("không tạo được icon khay: {e}");
            return;
        }
    };
    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip("Switch Sound")
        .with_menu_on_left_click(false)
        .build();
    match tray {
        Ok(t) => TRAY.with(|c| *c.borrow_mut() = Some(t)),
        Err(e) => {
            eprintln!("không tạo được icon khay: {e}");
            return;
        }
    }

    let main = Mutex::new(ui.as_weak());
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        let TrayIconEvent::Click { button, button_state: MouseButtonState::Up, position, .. } = event else {
            return;
        };
        match button {
            // Chuột trái: mở / ẩn cửa sổ chính.
            MouseButton::Left => {
                let w = main.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = w.upgrade() {
                        if ui.window().is_visible() {
                            let _ = ui.hide();
                        } else {
                            let _ = ui.show();
                        }
                    }
                });
            }
            // Chuột phải: popup chuyển nhanh tại con trỏ (toạ độ màn hình, pixel thật).
            MouseButton::Right => {
                let (x, y) = (position.x.round() as i32, position.y.round() as i32);
                let _ = slint::invoke_from_event_loop(move || tray_popup::toggle(x, y));
            }
            _ => {}
        }
    }));
}
