use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    /// Sink gộp do switch-sound tạo để phát ra nhiều thiết bị cùng lúc.
    Combo,
    Bluetooth,
    Speaker,
    Hdmi,
    Usb,
    Other,
}

impl DeviceKind {
    pub fn label(self) -> &'static str {
        match self {
            DeviceKind::Combo => crate::i18n::tr("Nhiều thiết bị"),
            DeviceKind::Bluetooth => "Bluetooth",
            DeviceKind::Speaker => crate::i18n::tr("Loa máy"),
            DeviceKind::Hdmi => "HDMI",
            DeviceKind::Usb => "USB",
            DeviceKind::Other => crate::i18n::tr("Khác"),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            DeviceKind::Combo => "🔀",
            DeviceKind::Bluetooth => "🎧",
            DeviceKind::Speaker => "🔊",
            DeviceKind::Hdmi => "🖥",
            DeviceKind::Usb => "🔌",
            DeviceKind::Other => "🔈",
        }
    }

    /// Phân loại thiết bị theo tên sink và thuộc tính `device.bus`.
    pub fn classify(name: &str, bus: Option<&str>) -> Self {
        let lname = name.to_ascii_lowercase();
        if lname.starts_with(crate::routing::COMBO_PREFIX) {
            DeviceKind::Combo
        } else if bus == Some("bluetooth") || lname.starts_with("bluez_") {
            DeviceKind::Bluetooth
        } else if lname.contains("hdmi") || lname.contains("displayport") {
            DeviceKind::Hdmi
        } else if bus == Some("usb") || lname.contains("usb") {
            DeviceKind::Usb
        } else if bus == Some("pci") || lname.starts_with("alsa_output") {
            DeviceKind::Speaker
        } else {
            DeviceKind::Other
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PortKind {
    Speaker,
    Headphones,
    LineOut,
    Hdmi,
    Other,
}

impl PortKind {
    pub fn classify(name: &str) -> Self {
        let n = name.to_ascii_lowercase();
        if n.contains("headphone") || n.contains("headset") {
            PortKind::Headphones
        } else if n.contains("speaker") {
            PortKind::Speaker
        } else if n.contains("hdmi") || n.contains("iec958") {
            PortKind::Hdmi
        } else if n.contains("lineout") || n.contains("line-out") {
            PortKind::LineOut
        } else {
            PortKind::Other
        }
    }
}

/// Cổng vật lý của một thiết bị (loa trong, jack tai nghe...).
#[derive(Debug, Clone, Serialize)]
pub struct Port {
    pub name: String,
    pub description: String,
    pub kind: PortKind,
    /// `Some(true)` = đã cắm, `Some(false)` = chưa cắm, `None` = phần cứng không báo.
    pub plugged: Option<bool>,
}

/// Thiết bị phát (sink).
#[derive(Debug, Clone, Serialize)]
pub struct Device {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub kind: DeviceKind,
    pub is_default: bool,
    pub running: bool,
    pub volume_percent: u32,
    pub muted: bool,
    pub channels: u8,
    /// Nguồn "monitor" của thiết bị (để thu lại âm thanh đang phát ra).
    pub monitor_source: String,
    pub ports: Vec<Port>,
    pub active_port: Option<String>,
    /// Module đã tạo ra sink này (dùng để gỡ sink gộp).
    pub owner_module: Option<u32>,
    /// Với sink gộp: tên các thiết bị thành viên.
    pub combo_members: Vec<String>,
}

impl Device {
    /// Jack tai nghe có dây đang được cắm.
    pub fn headphones_plugged(&self) -> bool {
        self.ports
            .iter()
            .any(|p| p.kind == PortKind::Headphones && p.plugged == Some(true))
    }

    pub fn active_port_kind(&self) -> Option<PortKind> {
        let active = self.active_port.as_deref()?;
        self.ports.iter().find(|p| p.name == active).map(|p| p.kind)
    }

    /// Nhãn đầu ra thực tế: loa máy đang phát qua jack thì là "Tai nghe dây".
    pub fn output_label(&self) -> &'static str {
        if self.kind == DeviceKind::Speaker && self.active_port_kind() == Some(PortKind::Headphones) {
            crate::i18n::tr("Tai nghe dây")
        } else {
            self.kind.label()
        }
    }

    /// Khoá ngắn gọn cho UI: bt | spk | wired | usb | hdmi | combo | other.
    pub fn kind_key(&self) -> &'static str {
        match self.kind {
            DeviceKind::Speaker if self.active_port_kind() == Some(PortKind::Headphones) => "wired",
            DeviceKind::Speaker => "spk",
            DeviceKind::Bluetooth => "bt",
            DeviceKind::Usb => "usb",
            DeviceKind::Hdmi => "hdmi",
            DeviceKind::Combo => "combo",
            DeviceKind::Other => "other",
        }
    }

    /// Tên ngắn để hiển thị trên nút chọn.
    pub fn short_label(&self) -> String {
        if self.kind == DeviceKind::Speaker {
            return self.output_label().to_string();
        }
        let mut d = self.description.clone();
        for suffix in [" Analog Stereo", " Digital Stereo (IEC958)", " Digital Stereo", " Stereo", " Mono"] {
            if let Some(stripped) = d.strip_suffix(suffix) {
                d = stripped.to_string();
                break;
            }
        }
        d
    }

    pub fn is_combo(&self) -> bool {
        self.kind == DeviceKind::Combo
    }

    pub fn output_icon(&self) -> &'static str {
        if self.kind == DeviceKind::Speaker && self.active_port_kind() == Some(PortKind::Headphones) {
            "🎧"
        } else {
            self.kind.icon()
        }
    }
}

/// Luồng phát của một ứng dụng (sink-input).
#[derive(Debug, Clone, Serialize)]
pub struct Stream {
    pub index: u32,
    pub app_name: String,
    pub binary: Option<String>,
    pub pid: Option<u32>,
    pub media_name: Option<String>,
    pub icon_name: Option<String>,
    pub device_index: u32,
    pub channels: u8,
    pub volume_percent: u32,
    pub muted: bool,
    pub corked: bool,
}

impl Stream {
    /// Tên hiển thị: ưu tiên tên ứng dụng, sau đó tên tiến trình.
    pub fn display_name(&self) -> &str {
        if !self.app_name.is_empty() {
            &self.app_name
        } else {
            self.binary.as_deref().unwrap_or("?")
        }
    }
}
