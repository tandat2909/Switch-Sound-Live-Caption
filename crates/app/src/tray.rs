//! Icon khay hệ thống: chuột trái mở / ẩn cửa sổ chính, chuột phải mở popup chuyển nhanh.

use std::sync::OnceLock;

use slint::ComponentHandle;

use crate::{sni, tray_popup, AppWindow};

/// Kết nối D-Bus của icon khay (giữ sống suốt đời app).
static TRAY: OnceLock<zbus::blocking::Connection> = OnceLock::new();

pub fn start(ui: &AppWindow) {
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
            let _ = slint::invoke_from_event_loop(move || tray_popup::toggle(x, y));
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
