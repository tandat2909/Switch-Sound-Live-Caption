//! Icon khay hệ thống theo chuẩn StatusNotifierItem, viết tay bằng zbus.
//!
//! Cố ý KHÔNG khai báo menu D-Bus: khi đó Cinnamon (xapp-sn-watcher) không vẽ
//! menu trắng mặc định mà gửi `ContextMenu(x, y)` về app, để app tự mở popup Slint.

use zbus::blocking::{connection, Connection};

pub type Pixmap = Vec<(i32, i32, Vec<u8>)>;

pub struct Item {
    pub on_activate: Box<dyn Fn(i32, i32) + Send + Sync>,
    pub on_context_menu: Box<dyn Fn(i32, i32) + Send + Sync>,
    pub pixmap: Pixmap,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    /// Chuột trái.
    fn activate(&self, x: i32, y: i32) {
        (self.on_activate)(x, y);
    }

    /// Chuột giữa.
    fn secondary_activate(&self, x: i32, y: i32) {
        (self.on_context_menu)(x, y);
    }

    /// Chuột phải.
    fn context_menu(&self, x: i32, y: i32) {
        (self.on_context_menu)(x, y);
    }

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(property)]
    fn category(&self) -> &str {
        "Hardware"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "switch-sound"
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        "Switch Sound"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Pixmap {
        self.pixmap.clone()
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (String, Pixmap, String, String) {
        (
            String::new(),
            Vec::new(),
            "Switch Sound".into(),
            switch_sound_core::t!("Chuột trái: mở cửa sổ · Chuột phải: chuyển nhanh"),
        )
    }
}

/// Đăng ký icon với StatusNotifierWatcher. Giữ `Connection` trả về để icon còn sống.
pub fn register(item: Item) -> zbus::Result<Connection> {
    let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let conn = connection::Builder::session()?
        .name(name.as_str())?
        .serve_at("/StatusNotifierItem", item)?
        .build()?;
    conn.call_method(
        Some("org.kde.StatusNotifierWatcher"),
        "/StatusNotifierWatcher",
        Some("org.kde.StatusNotifierWatcher"),
        "RegisterStatusNotifierItem",
        &(name.as_str()),
    )?;
    Ok(conn)
}

pub fn logo_pixmap() -> Pixmap {
    const ICONS: [(i32, &[u8]); 4] = [
        (22, include_bytes!("../ui/icons/tray-22.argb")),
        (32, include_bytes!("../ui/icons/tray-32.argb")),
        (48, include_bytes!("../ui/icons/tray-48.argb")),
        (64, include_bytes!("../ui/icons/tray-64.argb")),
    ];
    ICONS.iter().map(|(n, d)| (*n, *n, d.to_vec())).collect()
}
