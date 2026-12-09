//! Windows: tên bài / ca sĩ / ảnh bìa qua SMTC (`GlobalSystemMediaTransportControlsSessionManager`,
//! Windows 10 1809+), cùng giao diện với bản MPRIS của Linux.
//!
//! Khác Linux:
//! - SMTC báo theo ứng dụng (`SourceAppUserModelId`), không có PID; luồng được ghép với phiên
//!   SMTC theo tên exe (xem [`super::smtc_match::app_matches`]). Một app có nhiều phiên SMTC
//!   (nhiều tab trình duyệt) thì lấy phiên đang phát.
//! - Không nhớ thiết bị theo tab (`remember` / `forget` không làm gì): luồng âm thanh trên
//!   Windows là theo tiến trình, cả trình duyệt chỉ có một luồng nên quy tắc theo ứng dụng đã đủ.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use switch_sound_core::{AudioBackend, Backend};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::{Buffer, DataReader, IRandomAccessStreamReference, InputStreamOptions};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

use super::smtc_match::{app_matches, art_key, image_ext};
use super::{Meta, TrackInfo};

const POLL: Duration = Duration::from_secs(1);
/// Ảnh bìa lớn hơn thế này thì bỏ qua.
const MAX_ART_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, PartialEq)]
struct Player {
    app: String,
    playing: bool,
    meta: Meta,
}

#[derive(Default)]
struct State {
    players: Vec<Player>,
    /// luồng -> thông tin bài đã ghép.
    assign: HashMap<u32, Meta>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State::default()))
}

fn lock() -> std::sync::MutexGuard<'static, State> {
    state().lock().unwrap_or_else(|e| e.into_inner())
}

fn art_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("switch-sound").join("media-art")
}

/// Lưu ảnh bìa ra file (Slint đọc ảnh theo đường dẫn). Trả về None nếu không có ảnh.
fn save_art(reference: &IRandomAccessStreamReference, key: &str) -> Option<PathBuf> {
    let stream = reference.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > MAX_ART_BYTES {
        return None;
    }
    let buf = Buffer::Create(size as u32).ok()?;
    let data = stream.ReadAsync(&buf, size as u32, InputStreamOptions::None).ok()?.join().ok()?;
    let mut bytes = vec![0u8; data.Length().ok()? as usize];
    DataReader::FromBuffer(&data).ok()?.ReadBytes(&mut bytes).ok()?;
    let dir = art_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{key}.{}", image_ext(&bytes)));
    std::fs::write(&path, &bytes).ok()?;
    Some(path)
}

fn text(r: windows::core::Result<windows::core::HSTRING>) -> String {
    r.map(|s| s.to_string()).unwrap_or_default()
}

/// Đọc một phiên SMTC; ảnh bìa lấy lại từ lần trước nếu bài không đổi.
fn read_session(s: &Session, previous: &[Player]) -> Option<Player> {
    let app = text(s.SourceAppUserModelId());
    let playing = s
        .GetPlaybackInfo()
        .and_then(|p| p.PlaybackStatus())
        .map(|st| st == Status::Playing)
        .unwrap_or(false);
    let props = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = text(props.Title());
    let artist = text(props.Artist());
    let album = text(props.AlbumTitle());
    let key = art_key(&app, &title, &artist, &album);
    let cached = previous.iter().find(|p| {
        p.app == app && p.meta.title == title && p.meta.artist == artist && p.meta.album == album
    });
    let art = match cached {
        Some(p) => p.meta.art.clone(),
        None => props.Thumbnail().ok().and_then(|r| save_art(&r, &key)),
    };
    Some(Player { app, playing, meta: Meta { title, artist, album, art, url: None } })
}

fn read_all(manager: &Manager, previous: &[Player]) -> Vec<Player> {
    let Ok(list) = manager.GetSessions() else { return Vec::new() };
    let n = list.Size().unwrap_or(0);
    (0..n)
        .filter_map(|i| list.GetAt(i).ok())
        .filter_map(|s| read_session(&s, previous))
        .collect()
}

/// Bỏ ảnh bìa của các bài không còn phiên nào.
fn prune_art(players: &[Player]) {
    let keep: HashSet<PathBuf> = players.iter().filter_map(|p| p.meta.art.clone()).collect();
    let Ok(rd) = std::fs::read_dir(art_dir()) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if !keep.contains(&p) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Theo dõi SMTC ở luồng nền; gọi `changed` mỗi khi có phiên / bài / trạng thái mới.
pub fn start(changed: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        // WinRT cần apartment; luồng này chỉ đọc nên dùng MTA. Không gọi CoUninitialize:
        // luồng sống tới khi app thoát.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let manager = match Manager::RequestAsync().and_then(|op| op.join()) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("SMTC: không mở được trình quản lý phiên media: {e}");
                return;
            }
        };
        loop {
            let previous = lock().players.clone();
            let players = read_all(&manager, &previous);
            if players != previous {
                prune_art(&players);
                lock().players = players;
                changed();
            }
            std::thread::sleep(POLL);
        }
    });
}

/// Ghép luồng với phiên SMTC (gọi sau mỗi lần trạng thái âm thanh hoặc SMTC đổi).
pub fn sync(be: &mut Backend) -> switch_sound_core::Result<()> {
    let streams = be.streams()?;
    let mut st = lock();
    let mut assign = HashMap::new();
    for s in &streams {
        let Some(bin) = s.binary.as_deref() else { continue };
        let mine: Vec<&Player> = st.players.iter().filter(|p| app_matches(&p.app, bin)).collect();
        if let Some(p) = mine.iter().find(|p| p.playing).or(mine.first()) {
            assign.insert(s.index, p.meta.clone());
        }
    }
    st.assign = assign;
    Ok(())
}

/// Windows: không nhớ thiết bị theo tab (xem tài liệu module).
pub fn remember(_stream: u32, _targets: &[String]) {}

pub fn forget(_stream: u32) {}

/// Thông tin bài của luồng (để hiển thị).
pub fn info(stream: u32) -> Option<TrackInfo> {
    let st = lock();
    let meta = st.assign.get(&stream)?.clone();
    Some(TrackInfo { meta, remembered: false })
}

pub fn track_of(_stream: u32) -> Option<String> {
    None
}

pub fn stream_of(_trackid: &str) -> Option<u32> {
    None
}
