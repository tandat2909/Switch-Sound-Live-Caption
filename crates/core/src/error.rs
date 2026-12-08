use std::fmt;

/// Lỗi của lõi điều khiển âm thanh. Nội dung hiển thị theo ngôn ngữ đang chọn
/// (xem [`crate::i18n`]), nên `Display` viết tay thay vì dùng `thiserror`.
#[derive(Debug)]
pub enum Error {
    Connect(String),
    Pulse(String),
    Cancelled,
    DeviceNotFound(String),
    AmbiguousDevice { query: String, candidates: Vec<String> },
    StreamNotFound(String),
    Failed(String),
    Unsupported(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Error::Connect(e) => crate::t!("không kết nối được máy chủ âm thanh: {}", e),
            Error::Pulse(e) => crate::t!("lỗi PulseAudio/PipeWire: {}", e),
            Error::Cancelled => crate::t!("thao tác bị huỷ"),
            Error::DeviceNotFound(q) => crate::t!("không tìm thấy thiết bị phát khớp với '{}'", q),
            Error::AmbiguousDevice { query, candidates } => {
                crate::t!("'{}' khớp nhiều thiết bị: {}", query, format!("{candidates:?}"))
            }
            Error::StreamNotFound(q) => crate::t!("không tìm thấy luồng âm thanh khớp với '{}'", q),
            Error::Failed(e) => crate::t!("thao tác thất bại: {}", e),
            Error::Unsupported(os) => {
                crate::t!("chưa hỗ trợ điều khiển âm thanh trên hệ điều hành này ({})", os)
            }
        };
        f.write_str(&s)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
