//! Icon khay cho hệ điều hành chưa hỗ trợ (macOS): chưa làm (Linux: `tray.rs`, Windows: `tray_win.rs`).
//!
//! TODO: làm icon khay bằng crate `tray-icon` (chuột trái mở / ẩn cửa sổ chính,
//! chuột phải mở `tray_popup::toggle(x, y)` như trên Linux).

use crate::AppWindow;

pub fn start(_ui: &AppWindow) {
    eprintln!("icon khay chưa hỗ trợ trên hệ điều hành này");
}
