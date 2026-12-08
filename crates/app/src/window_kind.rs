//! Kiểu cửa sổ X11 cho từng loại cửa sổ Slint (thường / popup khay / phụ đề nổi).

use std::cell::Cell;

#[derive(Clone, Copy, PartialEq)]
pub enum WinKind {
    Normal,
    Popup,
    Overlay,
}

thread_local! {
    static NEXT_KIND: Cell<WinKind> = const { Cell::new(WinKind::Normal) };
}

/// Tạo một cửa sổ Slint với kiểu cửa sổ X11 đặc biệt (xem `select_backend`).
pub fn create_as<T>(kind: WinKind, f: impl FnOnce() -> T) -> T {
    NEXT_KIND.with(|k| k.set(kind));
    let r = f();
    NEXT_KIND.with(|k| k.set(WinKind::Normal));
    r
}

/// Chọn backend winit và gắn hook đặt kiểu cửa sổ.
pub fn select_backend() -> Result<(), slint::PlatformError> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        // Slint gọi hook khi tạo component (trước khi có tiêu đề), nên dùng cờ NEXT_KIND
        // đặt ngay trước lúc tạo để biết đang tạo loại cửa sổ nào.
        .with_winit_window_attributes_hook(|attrs| {
            use slint::winit_030::winit::platform::x11::{WindowAttributesExtX11, WindowType};
            match NEXT_KIND.with(|k| k.replace(WinKind::Normal)) {
                // Popup khay: kiểu "utility" để không hiện thành mục riêng trên thanh tác vụ.
                WinKind::Popup => attrs.with_x11_window_type(vec![WindowType::Utility]),
                // Phụ đề nổi: không qua trình quản lý cửa sổ -> nằm trên cả video toàn màn hình,
                // không hiện trên thanh tác vụ, không lấy focus.
                WinKind::Overlay => attrs.with_override_redirect(true).with_x11_window_type(vec![WindowType::Notification]),
                WinKind::Normal => attrs,
            }
        })
        .select()
}
