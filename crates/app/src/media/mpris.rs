//! Cài đặt MPRIS (D-Bus) cho Linux, xem tài liệu của module cha.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use switch_sound_core::{routing, AudioBackend, Backend, Config, Device, Stream};
use zbus::zvariant::{OwnedValue, Value};

use super::{Meta, TrackInfo};

/// Luồng xuất hiện cách lúc tab đổi trạng thái tối đa bấy nhiêu thì coi là của tab đó.
const MATCH_WINDOW: Duration = Duration::from_secs(4);
const POLL: Duration = Duration::from_secs(1);
/// Quên các tab không gặp lại sau ngần này ngày.
const KEEP_DAYS: u64 = 30;

struct Player {
    pid: u32,
    trackid: String,
    playing: bool,
    meta: Meta,
    /// Lần cuối tab đang phát đổi (trackid / bài / trạng thái).
    changed_at: Instant,
}

/// Thiết bị đã nhớ cho một tab (lưu ra đĩa).
#[derive(Clone, Serialize, Deserialize)]
struct TabRule {
    targets: Vec<String>,
    #[serde(default)]
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    /// Giây kể từ epoch, để dọn bản ghi cũ.
    updated: u64,
}

#[derive(Default)]
struct State {
    players: HashMap<String, Player>,
    /// luồng -> trackid
    assign: HashMap<u32, String>,
    first_seen: HashMap<u32, Instant>,
    /// Thông tin bài gần nhất của mỗi tab (tab không còn hiện trên MPRIS vẫn giữ tên bài).
    metas: HashMap<String, Meta>,
    rules: HashMap<String, TabRule>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State { rules: load_rules(), ..Default::default() }))
}

/// Bỏ thông tin bài của các tab không còn trình phát nào báo và không còn luồng nào ghép,
/// để bảng `metas` không lớn dần theo số tab đã mở trong suốt thời gian app chạy.
fn prune_metas(st: &mut State) {
    let keep: HashSet<String> = st
        .players
        .values()
        .map(|p| p.trackid.clone())
        .chain(st.assign.values().cloned())
        .collect();
    st.metas.retain(|t, _| keep.contains(t));
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn rules_path() -> PathBuf {
    Config::path().with_file_name("tabs.json")
}

fn load_rules() -> HashMap<String, TabRule> {
    let mut rules: HashMap<String, TabRule> = std::fs::read_to_string(rules_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let cutoff = now_secs().saturating_sub(KEEP_DAYS * 86_400);
    rules.retain(|_, r| r.updated >= cutoff);
    rules
}

fn save_rules(rules: &HashMap<String, TabRule>) {
    let p = rules_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match serde_json::to_string_pretty(rules) {
        Ok(s) => {
            if let Err(e) = std::fs::write(&p, s) {
                eprintln!("không lưu được {}: {e}", p.display());
            }
        }
        Err(e) => eprintln!("tabs.json: {e}"),
    }
}

// ---------------------------------------------------------------------------
// Đọc MPRIS qua D-Bus
// ---------------------------------------------------------------------------

fn value_text(v: &Value) -> Option<String> {
    match v {
        Value::Str(s) => Some(s.as_str().to_string()),
        Value::ObjectPath(p) => Some(p.as_str().to_string()),
        Value::Value(inner) => value_text(inner),
        Value::Array(a) => {
            let parts: Vec<String> = a.inner().iter().filter_map(value_text).collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        _ => None,
    }
}

fn text(props: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    props.get(key).and_then(|v| value_text(v)).filter(|s| !s.is_empty())
}

struct Snapshot {
    pid: u32,
    trackid: String,
    playing: bool,
    meta: Meta,
}

fn read_player(conn: &zbus::blocking::Connection, name: &str) -> Option<Snapshot> {
    let pid: u32 = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetConnectionUnixProcessID",
            &(name,),
        )
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    let props: HashMap<String, OwnedValue> = conn
        .call_method(
            Some(name),
            "/org/mpris/MediaPlayer2",
            Some("org.freedesktop.DBus.Properties"),
            "GetAll",
            &("org.mpris.MediaPlayer2.Player",),
        )
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    let status = text(&props, "PlaybackStatus").unwrap_or_default();
    let md: HashMap<String, OwnedValue> = props
        .get("Metadata")
        .and_then(|v| HashMap::<String, OwnedValue>::try_from(v.try_clone().ok()?).ok())
        .unwrap_or_default();
    let trackid = text(&md, "mpris:trackid")?;
    let art = text(&md, "mpris:artUrl")
        .and_then(|u| u.strip_prefix("file://").map(PathBuf::from))
        .filter(|p| p.is_file());
    Some(Snapshot {
        pid,
        trackid,
        playing: status == "Playing",
        meta: Meta {
            title: text(&md, "xesam:title").unwrap_or_default(),
            artist: text(&md, "xesam:artist").unwrap_or_default(),
            album: text(&md, "xesam:album").unwrap_or_default(),
            art,
            url: text(&md, "xesam:url"),
        },
    })
}

fn list_players(conn: &zbus::blocking::Connection) -> Vec<String> {
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "ListNames",
        &(),
    )
    .ok()
    .and_then(|m| m.body().deserialize::<Vec<String>>().ok())
    .unwrap_or_default()
    .into_iter()
    .filter(|n| n.starts_with("org.mpris.MediaPlayer2."))
    .collect()
}

/// Theo dõi MPRIS ở luồng nền; gọi `changed` mỗi khi có tab / bài / trạng thái mới.
pub fn start(changed: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let Ok(conn) = zbus::blocking::Connection::session() else {
            eprintln!("MPRIS: không kết nối được D-Bus phiên");
            return;
        };
        loop {
            if poll_once(&conn) {
                changed();
            }
            std::thread::sleep(POLL);
        }
    });
}

/// Đọc mọi trình phát một lượt; trả về true nếu có gì đổi.
fn poll_once(conn: &zbus::blocking::Connection) -> bool {
    let names = list_players(conn);
    let snaps: Vec<(String, Snapshot)> =
        names.into_iter().filter_map(|n| read_player(conn, &n).map(|s| (n, s))).collect();

    let mut st = state().lock().unwrap();
    let mut changed = false;
    let alive: HashSet<&String> = snaps.iter().map(|(n, _)| n).collect();
    let before = st.players.len();
    st.players.retain(|n, _| alive.contains(n));
    changed |= st.players.len() != before;

    for (name, s) in snaps {
        st.metas.insert(s.trackid.clone(), s.meta.clone());
        match st.players.get_mut(&name) {
            Some(p) if p.trackid == s.trackid && p.playing == s.playing && p.meta == s.meta => {}
            Some(p) => {
                p.pid = s.pid;
                p.trackid = s.trackid;
                p.playing = s.playing;
                p.meta = s.meta;
                p.changed_at = Instant::now();
                changed = true;
            }
            None => {
                st.players.insert(
                    name,
                    Player { pid: s.pid, trackid: s.trackid, playing: s.playing, meta: s.meta, changed_at: Instant::now() },
                );
                changed = true;
            }
        }
    }
    prune_metas(&mut st);
    changed
}

// ---------------------------------------------------------------------------
// Ghép luồng <-> tab, áp thiết bị đã nhớ
// ---------------------------------------------------------------------------

fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // pid (comm) state ppid ... ; comm có thể chứa dấu cách nên tách sau dấu ')' cuối.
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

fn belongs(stream: &Stream, player_pid: u32) -> bool {
    match stream.pid {
        Some(p) if p == player_pid => true,
        Some(p) => parent_pid(p) == Some(player_pid),
        None => false,
    }
}

fn abs_diff(a: Instant, b: Instant) -> Duration {
    if a > b { a - b } else { b - a }
}

/// Ghép luồng với tab đang phát; trả về các luồng vừa ghép mới.
fn assign(st: &mut State, streams: &[Stream]) -> Vec<(u32, String)> {
    let live: HashSet<u32> = streams.iter().map(|s| s.index).collect();
    st.assign.retain(|i, _| live.contains(i));
    st.first_seen.retain(|i, _| live.contains(i));
    prune_metas(st);
    let now = Instant::now();
    for s in streams {
        st.first_seen.entry(s.index).or_insert(now);
    }

    let mut fresh = Vec::new();
    let players: Vec<(u32, String, bool, Instant)> =
        st.players.values().map(|p| (p.pid, p.trackid.clone(), p.playing, p.changed_at)).collect();
    for (pid, trackid, playing, changed_at) in players {
        if !playing {
            continue;
        }
        let mine: Vec<&Stream> = streams.iter().filter(|s| belongs(s, pid)).collect();
        if mine.is_empty() {
            continue;
        }
        let seen = |i: u32| st.first_seen.get(&i).copied().unwrap_or(now);
        let holder = mine.iter().find(|s| st.assign.get(&s.index) == Some(&trackid)).map(|s| s.index);

        // Luồng chưa ghép xuất hiện sát lúc tab đổi trạng thái: gần như chắc là của tab đó.
        let near = mine
            .iter()
            .filter(|s| !st.assign.contains_key(&s.index))
            .filter(|s| abs_diff(seen(s.index), changed_at) <= MATCH_WINDOW)
            .min_by_key(|s| abs_diff(seen(s.index), changed_at))
            .map(|s| s.index);

        let pick = match (holder, near) {
            // Tab tạo lại luồng (F5, bài mới): luồng mới thay luồng cũ sắp đóng.
            (Some(old), Some(new)) if seen(new) > seen(old) => Some(new),
            (Some(_), _) => None,
            (None, Some(new)) => Some(new),
            (None, None) => {
                // Còn đúng một luồng chưa ghép -> của tab đang phát.
                let free: Vec<u32> =
                    mine.iter().filter(|s| !st.assign.contains_key(&s.index)).map(|s| s.index).collect();
                (free.len() == 1).then(|| free[0])
            }
        };
        if let Some(idx) = pick {
            st.assign.retain(|_, t| *t != trackid);
            st.assign.insert(idx, trackid.clone());
            fresh.push((idx, trackid));
        }
    }
    fresh
}

/// Thiết bị đã nhớ cho tab: theo trackid, nếu không có thì theo URL.
fn remembered(st: &State, trackid: &str) -> Option<Vec<String>> {
    if let Some(r) = st.rules.get(trackid) {
        return Some(r.targets.clone());
    }
    let url = st.metas.get(trackid)?.url.as_ref()?;
    st.rules.values().find(|r| r.url.as_ref() == Some(url)).map(|r| r.targets.clone())
}

/// Gọi sau mỗi lần trạng thái âm thanh hoặc MPRIS đổi (ở luồng có kết nối backend).
pub fn sync(be: &mut Backend) -> switch_sound_core::Result<()> {
    let streams = be.streams()?;
    let todo: Vec<(u32, Vec<String>)> = {
        let mut st = state().lock().unwrap();
        let fresh = assign(&mut st, &streams);
        fresh.into_iter().filter_map(|(idx, t)| remembered(&st, &t).map(|tg| (idx, tg))).collect()
    };
    if todo.is_empty() {
        return Ok(());
    }
    let devices: Vec<Device> = be.devices()?;
    let mut moved = false;
    for (idx, targets) in todo {
        let Some(s) = streams.iter().find(|s| s.index == idx) else { continue };
        // Chỉ áp các thiết bị còn kết nối.
        let online: Vec<String> =
            targets.into_iter().filter(|t| devices.iter().any(|d| &d.name == t)).collect();
        if online.is_empty() {
            continue;
        }
        let mut cur = routing::current_targets(s, &devices);
        cur.sort();
        let mut want = online.clone();
        want.sort();
        if cur != want {
            routing::apply(be, &[s], &online)?;
            moved = true;
        }
    }
    if moved {
        routing::cleanup_combos(be)?;
    }
    Ok(())
}

/// Người dùng chọn thiết bị cho luồng: nếu luồng đã ghép với tab thì nhớ cho tab đó.
pub fn remember(stream: u32, targets: &[String]) {
    let mut st = state().lock().unwrap();
    let Some(trackid) = st.assign.get(&stream).cloned() else { return };
    let meta = st.metas.get(&trackid).cloned().unwrap_or_default();
    st.rules.insert(
        trackid,
        TabRule { targets: targets.to_vec(), title: meta.title, url: meta.url, updated: now_secs() },
    );
    save_rules(&st.rules);
}

/// Bỏ nhớ thiết bị cho tab của luồng.
pub fn forget(stream: u32) {
    let mut st = state().lock().unwrap();
    let Some(trackid) = st.assign.get(&stream).cloned() else { return };
    if st.rules.remove(&trackid).is_some() {
        save_rules(&st.rules);
    }
}

/// Thông tin tab của luồng (để hiển thị).
/// trackid của tab mà luồng `stream` thuộc về.
pub fn track_of(stream: u32) -> Option<String> {
    state().lock().unwrap().assign.get(&stream).cloned()
}

/// Luồng hiện tại của tab `trackid` (mỗi tab chỉ giữ luồng ghép gần nhất).
pub fn stream_of(trackid: &str) -> Option<u32> {
    state().lock().unwrap().assign.iter().find(|(_, t)| t.as_str() == trackid).map(|(s, _)| *s)
}

pub fn info(stream: u32) -> Option<TrackInfo> {
    let st = state().lock().unwrap();
    let trackid = st.assign.get(&stream)?;
    Some(TrackInfo { meta: st.metas.get(trackid).cloned().unwrap_or_default(), remembered: st.rules.contains_key(trackid) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(index: u32, pid: u32) -> Stream {
        Stream {
            index,
            app_name: "Google Chrome".into(),
            binary: Some("chrome".into()),
            pid: Some(pid),
            media_name: Some("Playback".into()),
            icon_name: None,
            device_index: 0,
            channels: 2,
            volume_percent: 100,
            muted: false,
            corked: false,
        }
    }

    fn player(st: &mut State, trackid: &str, at: Instant) {
        st.players.insert(
            "p".into(),
            Player { pid: std::process::id(), trackid: trackid.into(), playing: true, meta: Meta::default(), changed_at: at },
        );
    }

    #[test]
    fn reload_moves_tab_to_new_stream() {
        let me = std::process::id();
        let mut st = State::default();
        let t0 = Instant::now();
        player(&mut st, "A", t0);
        // Một luồng: là của tab đang phát.
        assert_eq!(assign(&mut st, &[stream(1, me)]), vec![(1, "A".to_string())]);
        // Tab F5: luồng mới xuất hiện cùng lúc tab đổi trạng thái, luồng cũ chưa đóng.
        st.first_seen.insert(1, t0 - Duration::from_secs(60));
        player(&mut st, "A", Instant::now());
        assert_eq!(assign(&mut st, &[stream(1, me), stream(2, me)]), vec![(2, "A".to_string())]);
        assert_eq!(st.assign.get(&2).map(String::as_str), Some("A"));
        assert!(!st.assign.contains_key(&1));
    }

    #[test]
    fn metas_of_gone_tabs_are_dropped() {
        let me = std::process::id();
        let mut st = State::default();
        player(&mut st, "A", Instant::now());
        st.metas.insert("A".into(), Meta::default());
        st.metas.insert("old".into(), Meta::default());
        assign(&mut st, &[stream(1, me)]);
        assert!(st.metas.contains_key("A"));
        assert!(!st.metas.contains_key("old"));
        // Tab A không còn trên MPRIS nhưng luồng vẫn ghép: giữ tên bài.
        st.players.clear();
        assign(&mut st, &[stream(1, me)]);
        assert!(st.metas.contains_key("A"));
        // Luồng đóng: bỏ.
        assign(&mut st, &[]);
        assert!(st.metas.is_empty());
    }

    #[test]
    fn second_tab_gets_its_own_stream() {
        let me = std::process::id();
        let mut st = State::default();
        let long_ago = Instant::now() - Duration::from_secs(60);
        player(&mut st, "A", long_ago);
        assert_eq!(assign(&mut st, &[stream(1, me)]), vec![(1, "A".to_string())]);
        st.first_seen.insert(1, long_ago);
        // Tab B bắt đầu phát, tạo luồng 2.
        player(&mut st, "B", Instant::now());
        assert_eq!(assign(&mut st, &[stream(1, me), stream(2, me)]), vec![(2, "B".to_string())]);
        assert_eq!(st.assign.get(&1).map(String::as_str), Some("A"));
    }
}
