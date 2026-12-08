//! Icon trên thanh menu của macOS (crate `tray-icon`, NSStatusItem):
//! chuột trái mở / ẩn cửa sổ chính, chuột phải mở popup chuyển nhanh (`tray_popup`).
//!
//! NSStatusItem phải tạo trên luồng chính khi vòng lặp sự kiện (NSApplication) đã chạy,
//! nên việc tạo được hẹn bằng một `slint::Timer` 0 ms (chạy ở vòng lặp đầu tiên).

use std::cell::RefCell;
use std::time::Duration;

use slint::ComponentHandle;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::{tray_popup, AppWindow};

thread_local! {
    /// Giữ icon sống suốt đời app (drop là icon biến mất). Chỉ dùng trên luồng chính.
    static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
}

/// Pixmap ARGB32 (thứ tự byte A, R, G, B như StatusNotifierItem) -> RGBA.
fn argb_to_rgba(argb: &[u8]) -> Vec<u8> {
    argb.chunks_exact(4).flat_map(|p| [p[1], p[2], p[3], p[0]]).collect()
}

fn icon() -> Option<Icon> {
    // 64 px: đủ nét trên màn hình Retina (thanh menu cao 22 pt = 44 px).
    const SIZE: u32 = 64;
    let rgba = argb_to_rgba(include_bytes!("../ui/icons/tray-64.argb"));
    Icon::from_rgba(rgba, SIZE, SIZE).ok()
}

pub fn start(ui: &AppWindow) {
    let main = ui.as_weak();
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        let TrayIconEvent::Click { button, button_state: MouseButtonState::Up, position, rect, .. } = e else {
            return;
        };
        match button {
            // Chuột trái: mở / ẩn cửa sổ chính.
            MouseButton::Left => {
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
            }
            // Chuột phải: popup chuyển nhanh, ngay dưới icon trên thanh menu.
            MouseButton::Right => {
                let x = position.x as i32;
                let y = (rect.position.y + rect.size.height as f64) as i32;
                let _ = slint::invoke_from_event_loop(move || tray_popup::toggle(x, y));
            }
            _ => {}
        }
    }));

    slint::Timer::single_shot(Duration::ZERO, || {
        let mut b = TrayIconBuilder::new()
            .with_tooltip("Switch Sound")
            // Logo màu (không phải ảnh mẫu đơn sắc của macOS).
            .with_icon_as_template(false)
            .with_menu_on_left_click(false);
        if let Some(i) = icon() {
            b = b.with_icon(i);
        }
        match b.build() {
            Ok(t) => TRAY.with(|c| *c.borrow_mut() = Some(t)),
            Err(e) => eprintln!("không tạo được icon thanh menu: {e}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argb_order() {
        assert_eq!(argb_to_rgba(&[0xff, 1, 2, 3, 0x80, 4, 5, 6]), vec![1, 2, 3, 0xff, 4, 5, 6, 0x80]);
    }
}
