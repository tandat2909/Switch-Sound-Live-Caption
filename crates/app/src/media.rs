//! Media Session (MPRIS): tên bài / ca sĩ / ảnh bìa của từng tab và nhớ thiết bị theo tab.
//!
//! Trình duyệt chỉ báo qua MPRIS một tab tại một thời điểm (tab vừa phát gần nhất), với
//! `mpris:trackid` cố định suốt đời tab (kể cả khi F5 hay chuyển bài). Luồng PipeWire thì
//! không mang thông tin tab nào, còn số luồng đổi mỗi lần trang tạo lại luồng âm thanh.
//! Nên ta ghép luồng <-> trackid theo:
//! - luồng thuộc trình phát nào: PID của luồng (hoặc tiến trình cha, VD: AudioService của
//!   Chrome) trùng PID của trình phát MPRIS;
//! - thời điểm: luồng mới xuất hiện gần lúc tab trở thành tab đang phát / đổi bài;
//! - còn đúng một luồng chưa ghép thì đó là của tab đang phát.
//! Khi một luồng vừa ghép với tab đã có thiết bị nhớ, chuyển luồng đó về đúng thiết bị.
//!
//! Linux: MPRIS qua D-Bus (`mpris.rs`). Windows: SMTC (`smtc.rs`), chỉ có tên bài / ảnh bìa,
//! không nhớ thiết bị theo tab. Hệ điều hành khác: `start` không làm gì, `info` luôn trả về `None`.
//!
//! macOS cố ý không có: thông tin "Đang phát" (Now Playing) chỉ đọc được qua framework riêng
//! `MediaRemote.framework` (API không công khai; từ macOS 15.4 còn bị chặn với app không phải của
//! Apple), và nó chỉ báo một nguồn đang phát chung cho cả máy, không gắn với tiến trình / tab nào
//! nên không ghép được với luồng âm thanh như MPRIS.

use std::path::PathBuf;

#[cfg(target_os = "linux")]
mod mpris;
#[cfg(target_os = "linux")]
pub use mpris::{forget, info, remember, start, stream_of, sync, track_of};

#[cfg(windows)]
mod smtc;
#[cfg(windows)]
pub use smtc::{forget, info, remember, start, stream_of, sync, track_of};
#[cfg(any(windows, test))]
mod smtc_match;

#[cfg(all(not(target_os = "linux"), not(windows)))]
mod stub;
#[cfg(all(not(target_os = "linux"), not(windows)))]
pub use stub::{forget, info, remember, start, stream_of, sync, track_of};

/// Thông tin bài đang phát của một tab.
#[derive(Clone, Default, PartialEq)]
pub struct Meta {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art: Option<PathBuf>,
    pub url: Option<String>,
}

/// Thông tin cho giao diện về một luồng đã ghép với tab.
pub struct TrackInfo {
    pub meta: Meta,
    /// Tab này đã có thiết bị được nhớ.
    pub remembered: bool,
}
