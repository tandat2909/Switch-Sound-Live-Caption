//! Phòng phụ đề (Room): thực thể lâu dài cho một nguồn nội dung (tab trình duyệt hoặc ứng dụng).
//! Luồng âm thanh (stream) chỉ là đầu vào tạm thời của phòng: xuất hiện, mất, đổi bất cứ lúc nào.
//!
//! Module này là Input Manager + Matcher, thuần logic (không đụng âm thanh / giao diện):
//! - nơi DUY NHẤT gán luồng cho phòng; một luồng chỉ thuộc một phòng;
//! - phòng đang có luồng sống thì không bao giờ tự đổi / tự nhận thêm luồng;
//! - phòng mất luồng mới tự nhận luồng mới, và chỉ khi bằng chứng rõ:
//!   cùng ứng dụng, xuất hiện quanh / sau lúc mất, chưa thuộc phòng nào, và
//!   (trùng trackid của phòng, là phòng duy nhất có trackid đó) hoặc (ứng viên duy nhất cho phòng
//!   chờ duy nhất của ứng dụng đó);
//! - mơ hồ thì phòng chờ, người dùng chọn nguồn bằng tay (`attach_manual`); luồng người dùng đã
//!   gỡ / chuyển đi khỏi phòng thì phòng đó không tự nhận lại.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

pub type RoomId = u32;

/// Luồng mới xuất hiện sớm hơn lúc phòng mất luồng tối đa bấy lâu vẫn được coi là "kế nhiệm"
/// (trình duyệt có thể tạo luồng mới trước khi đóng luồng cũ).
const HANDOFF_BEFORE: Duration = Duration::from_secs(5);

/// Một luồng đang phát.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamInfo {
    pub index: u32,
    /// Khoá ứng dụng (`app_key`): "google chrome", "spotify"…
    pub app: String,
    /// trackid MPRIS của tab mà luồng được ghép (nếu có). Chỉ là bằng chứng, có thể sai.
    pub track: Option<String>,
}

#[derive(Debug)]
struct Room {
    app: String,
    /// Danh tính tab (trackid) của phòng, lấy từ luồng lúc luồng còn sống.
    track: Option<String>,
    input: Option<u32>,
    /// Lúc phòng mất luồng (đang chờ).
    lost_at: Option<Instant>,
    /// Luồng người dùng đã gỡ / chuyển khỏi phòng: không tự nhận lại.
    rejected: HashSet<u32>,
}

/// Việc phải làm với phần thu âm sau một quyết định.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Phòng thu luồng này. `reason`: vì sao (ghi log).
    Attach { room: RoomId, stream: u32, reason: &'static str },
    /// Phòng thôi thu (luồng mất, bị gỡ hoặc bị chuyển đi): sang trạng thái chờ.
    Detach { room: RoomId, stream: u32, reason: &'static str },
}

#[derive(Debug, Default)]
pub struct Manager {
    rooms: BTreeMap<RoomId, Room>,
    /// luồng -> phòng đang giữ.
    owner: HashMap<u32, RoomId>,
    first_seen: HashMap<u32, Instant>,
    next: RoomId,
}

impl Manager {
    pub fn room_of(&self, stream: u32) -> Option<RoomId> {
        self.owner.get(&stream).copied()
    }

    pub fn input(&self, room: RoomId) -> Option<u32> {
        self.rooms.get(&room)?.input
    }

    #[cfg(test)]
    pub fn waiting(&self, room: RoomId) -> bool {
        self.rooms.get(&room).is_some_and(|r| r.input.is_none())
    }

    /// Người dùng bấm CC trên một luồng: phòng đang giữ luồng đó, hoặc phòng mới.
    /// Trả về (phòng, vừa tạo mới).
    pub fn open(&mut self, s: &StreamInfo, now: Instant) -> (RoomId, bool) {
        if let Some(r) = self.room_of(s.index) {
            return (r, false);
        }
        self.next += 1;
        let id = self.next;
        self.first_seen.entry(s.index).or_insert(now);
        self.rooms.insert(
            id,
            Room { app: s.app.clone(), track: s.track.clone(), input: Some(s.index), lost_at: None, rejected: HashSet::new() },
        );
        self.owner.insert(s.index, id);
        (id, true)
    }

    /// Đóng phòng (đóng cửa sổ phụ đề): luồng của nó trở lại tự do.
    pub fn close(&mut self, room: RoomId) {
        if let Some(r) = self.rooms.remove(&room) {
            if let Some(i) = r.input {
                self.owner.remove(&i);
            }
        }
    }

    /// Người dùng chọn `stream` làm nguồn cho `room` (kể cả chuyển từ phòng khác sang).
    pub fn attach_manual(&mut self, room: RoomId, stream: u32, track: Option<String>, now: Instant) -> Vec<Action> {
        let mut out = Vec::new();
        if !self.rooms.contains_key(&room) || self.rooms[&room].input == Some(stream) {
            return out;
        }
        // Gỡ khỏi phòng đang giữ (Move Stream): phòng đó chờ, không tự nhận lại luồng này.
        if let Some(other) = self.owner.remove(&stream) {
            if let Some(o) = self.rooms.get_mut(&other) {
                o.input = None;
                o.lost_at = Some(now);
                o.rejected.insert(stream);
                out.push(Action::Detach { room: other, stream, reason: "người dùng chuyển sang phòng khác" });
            }
        }
        let r = self.rooms.get_mut(&room).expect("phòng tồn tại");
        if let Some(old) = r.input.take() {
            self.owner.remove(&old);
            r.rejected.insert(old);
            out.push(Action::Detach { room, stream: old, reason: "người dùng đổi nguồn" });
        }
        r.input = Some(stream);
        r.lost_at = None;
        r.rejected.remove(&stream);
        if track.is_some() {
            r.track = track;
        }
        self.owner.insert(stream, room);
        out.push(Action::Attach { room, stream, reason: "người dùng chọn" });
        out
    }

    /// Người dùng gỡ nguồn khỏi phòng: phòng chờ, chỉ tự nhận luồng MỚI xuất hiện sau đó.
    pub fn detach_manual(&mut self, room: RoomId, now: Instant) -> Vec<Action> {
        let Some(r) = self.rooms.get_mut(&room) else { return Vec::new() };
        let Some(stream) = r.input.take() else { return Vec::new() };
        r.lost_at = Some(now);
        r.rejected.insert(stream);
        self.owner.remove(&stream);
        vec![Action::Detach { room, stream, reason: "người dùng gỡ nguồn" }]
    }

    /// Gọi mỗi khi danh sách luồng đổi. Trả về các việc phải làm với phần thu âm.
    pub fn sync(&mut self, live: &[StreamInfo], now: Instant) -> Vec<Action> {
        let mut out = Vec::new();
        let alive: HashSet<u32> = live.iter().map(|s| s.index).collect();
        self.first_seen.retain(|i, _| alive.contains(i));
        for s in live {
            self.first_seen.entry(s.index).or_insert(now);
        }

        // 1. Luồng mất: phòng sang chờ. Luồng còn sống: cập nhật danh tính tab của phòng.
        for (id, r) in self.rooms.iter_mut() {
            r.rejected.retain(|i| alive.contains(i));
            match r.input {
                Some(i) if !alive.contains(&i) => {
                    r.input = None;
                    r.lost_at = Some(now);
                    self.owner.remove(&i);
                    out.push(Action::Detach { room: *id, stream: i, reason: "luồng đã mất" });
                }
                Some(i) => {
                    if let Some(t) = live.iter().find(|s| s.index == i).and_then(|s| s.track.clone()) {
                        r.track = Some(t);
                    }
                }
                None => {}
            }
        }

        // 2. Phòng đang chờ: tìm luồng kế nhiệm theo bằng chứng. Tính trên ảnh chụp trước khi gán.
        let waiting: Vec<RoomId> = self.rooms.iter().filter(|(_, r)| r.input.is_none()).map(|(id, _)| *id).collect();
        let mut taken: HashSet<u32> = HashSet::new();
        for id in waiting {
            let r = &self.rooms[&id];
            let Some(lost) = r.lost_at else { continue };
            let since = lost.checked_sub(HANDOFF_BEFORE).unwrap_or(lost);
            let cands: Vec<&StreamInfo> = live
                .iter()
                .filter(|s| s.app == r.app)
                .filter(|s| !self.owner.contains_key(&s.index) && !taken.contains(&s.index))
                .filter(|s| !r.rejected.contains(&s.index))
                .filter(|s| self.first_seen.get(&s.index).is_some_and(|t| *t >= since))
                .collect();
            let pick = self.pick(id, &cands);
            if let Some((stream, reason)) = pick {
                taken.insert(stream);
                out.push(Action::Attach { room: id, stream, reason });
            }
        }
        for a in &out {
            if let Action::Attach { room, stream, .. } = a {
                if let Some(r) = self.rooms.get_mut(room) {
                    r.input = Some(*stream);
                    r.lost_at = None;
                    self.owner.insert(*stream, *room);
                }
            }
        }
        out
    }

    /// Matcher: chọn luồng kế nhiệm cho phòng đang chờ, hoặc None nếu bằng chứng chưa đủ.
    fn pick(&self, id: RoomId, cands: &[&StreamInfo]) -> Option<(u32, &'static str)> {
        let r = &self.rooms[&id];
        // a) Trùng trackid của phòng, và không phòng chờ nào khác có cùng trackid.
        if let Some(track) = r.track.as_deref() {
            let same: Vec<&&StreamInfo> = cands.iter().filter(|s| s.track.as_deref() == Some(track)).collect();
            let rivals = self.rooms.iter().filter(|(o, x)| **o != id && x.input.is_none() && x.track.as_deref() == Some(track)).count();
            if same.len() == 1 && rivals == 0 {
                return Some((same[0].index, "trùng trackid của tab"));
            }
        }
        // b) Ứng viên duy nhất (không mang trackid của tab khác) cho phòng chờ duy nhất của ứng dụng.
        let free: Vec<&&StreamInfo> = cands
            .iter()
            .filter(|s| match (s.track.as_deref(), r.track.as_deref()) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            })
            .collect();
        let waiting_same_app = self.rooms.values().filter(|x| x.input.is_none() && x.lost_at.is_some() && x.app == r.app).count();
        if free.len() == 1 && cands.len() == 1 && waiting_same_app == 1 {
            return Some((free[0].index, "luồng mới duy nhất của ứng dụng"));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(index: u32, app: &str, track: Option<&str>) -> StreamInfo {
        StreamInfo { index, app: app.into(), track: track.map(str::to_string) }
    }

    fn at(t0: Instant, secs: u64) -> Instant {
        t0 + Duration::from_secs(secs)
    }

    #[test]
    fn song_change_old_gone_then_new() {
        let t0 = Instant::now();
        let mut m = Manager::default();
        let (room, new) = m.open(&s(1, "chrome", Some("tabA")), t0);
        assert!(new);
        assert_eq!(m.open(&s(1, "chrome", Some("tabA")), t0), (room, false));
        assert!(m.sync(&[s(1, "chrome", Some("tabA"))], t0).is_empty());
        // Luồng cũ mất.
        let a = m.sync(&[], at(t0, 60));
        assert_eq!(a, vec![Action::Detach { room, stream: 1, reason: "luồng đã mất" }]);
        assert!(m.waiting(room));
        // Luồng mới của cùng tab xuất hiện.
        let a = m.sync(&[s(2, "chrome", Some("tabA"))], at(t0, 61));
        assert_eq!(a, vec![Action::Attach { room, stream: 2, reason: "trùng trackid của tab" }]);
        assert_eq!(m.input(room), Some(2));
    }

    #[test]
    fn song_change_new_before_old_gone() {
        let t0 = Instant::now();
        let mut m = Manager::default();
        let (room, _) = m.open(&s(1, "chrome", None), t0);
        // Luồng mới xuất hiện khi luồng cũ còn sống: phòng không đổi gì.
        assert!(m.sync(&[s(1, "chrome", None), s(2, "chrome", None)], at(t0, 60)).is_empty());
        assert_eq!(m.input(room), Some(1));
        // 2 giây sau luồng cũ mất: nhận luồng vừa xuất hiện.
        let a = m.sync(&[s(2, "chrome", None)], at(t0, 62));
        assert_eq!(a[0], Action::Detach { room, stream: 1, reason: "luồng đã mất" });
        assert_eq!(a[1], Action::Attach { room, stream: 2, reason: "luồng mới duy nhất của ứng dụng" });
    }

    #[test]
    fn two_tabs_playing_never_swap() {
        let t0 = Instant::now();
        let mut m = Manager::default();
        let (a, _) = m.open(&s(1, "chrome", Some("tabA")), t0);
        let (b, _) = m.open(&s(2, "chrome", None), t0);
        // Matcher MPRIS ghép nhầm: luồng 2 (của phòng B) bị gắn trackid của tab A. Không ai đổi luồng.
        let live = [s(1, "chrome", Some("tabA")), s(2, "chrome", Some("tabA"))];
        assert!(m.sync(&live, at(t0, 5)).is_empty());
        assert_eq!((m.input(a), m.input(b)), (Some(1), Some(2)));
        // Luồng 1 mất: phòng A không được lấy luồng 2 (đang thuộc phòng B).
        let acts = m.sync(&[s(2, "chrome", Some("tabA"))], at(t0, 10));
        assert_eq!(acts, vec![Action::Detach { room: a, stream: 1, reason: "luồng đã mất" }]);
        assert_eq!(m.input(b), Some(2));
    }

    #[test]
    fn old_unowned_stream_is_not_a_successor() {
        let t0 = Instant::now();
        let mut m = Manager::default();
        // Luồng 9 của tab khác phát từ lâu, chưa bật CC.
        m.sync(&[s(9, "chrome", None)], t0);
        let (room, _) = m.open(&s(1, "chrome", None), at(t0, 100));
        m.sync(&[s(9, "chrome", None), s(1, "chrome", None)], at(t0, 100));
        // Luồng 1 mất (đóng tab): không nhận luồng 9 vì nó có từ lâu trước đó.
        let a = m.sync(&[s(9, "chrome", None)], at(t0, 200));
        assert_eq!(a, vec![Action::Detach { room, stream: 1, reason: "luồng đã mất" }]);
        assert!(m.waiting(room));
    }

    #[test]
    fn ambiguous_waits_then_manual_pick_and_move() {
        let t0 = Instant::now();
        let mut m = Manager::default();
        let (a, _) = m.open(&s(1, "chrome", None), t0);
        let (b, _) = m.open(&s(2, "chrome", None), t0);
        m.sync(&[s(1, "chrome", None), s(2, "chrome", None)], t0);
        // Cả hai luồng mất, một luồng mới: hai phòng cùng chờ -> không đoán.
        let acts = m.sync(&[s(3, "chrome", None)], at(t0, 10));
        assert_eq!(acts.iter().filter(|x| matches!(x, Action::Attach { .. })).count(), 0);
        // Người dùng chọn luồng 3 cho phòng B.
        let acts = m.attach_manual(b, 3, None, at(t0, 12));
        assert_eq!(acts, vec![Action::Attach { room: b, stream: 3, reason: "người dùng chọn" }]);
        // Thấy sai: chuyển luồng 3 sang phòng A (Move Stream). Phòng B chờ và không tự nhận lại luồng 3.
        let acts = m.attach_manual(a, 3, None, at(t0, 20));
        assert_eq!(acts[0], Action::Detach { room: b, stream: 3, reason: "người dùng chuyển sang phòng khác" });
        assert_eq!(acts[1], Action::Attach { room: a, stream: 3, reason: "người dùng chọn" });
        assert_eq!(m.room_of(3), Some(a));
        assert!(m.sync(&[s(3, "chrome", None)], at(t0, 21)).is_empty());
        // Luồng mới 4 xuất hiện: phòng B (đang chờ duy nhất) nhận.
        let acts = m.sync(&[s(3, "chrome", None), s(4, "chrome", None)], at(t0, 30));
        assert_eq!(acts, vec![Action::Attach { room: b, stream: 4, reason: "luồng mới duy nhất của ứng dụng" }]);
    }

    #[test]
    fn manual_detach_and_other_app_and_close() {
        let t0 = Instant::now();
        let mut m = Manager::default();
        let (room, _) = m.open(&s(1, "spotify", None), t0);
        m.sync(&[s(1, "spotify", None)], t0);
        // Gỡ tay: luồng 1 còn sống nhưng phòng không tự nhận lại.
        assert_eq!(m.detach_manual(room, at(t0, 5)), vec![Action::Detach { room, stream: 1, reason: "người dùng gỡ nguồn" }]);
        assert!(m.sync(&[s(1, "spotify", None)], at(t0, 6)).is_empty());
        // Luồng mới của ứng dụng KHÁC: không nhận.
        assert!(m.sync(&[s(1, "spotify", None), s(7, "vlc", None)], at(t0, 7)).is_empty());
        // Luồng mới mang trackid của tab khác: không nhận.
        let (r2, _) = m.open(&s(20, "chrome", Some("tabA")), at(t0, 8));
        m.sync(&[s(20, "chrome", Some("tabA"))], at(t0, 8));
        let a = m.sync(&[s(21, "chrome", Some("tabB"))], at(t0, 9));
        assert_eq!(a, vec![Action::Detach { room: r2, stream: 20, reason: "luồng đã mất" }]);
        // Đóng phòng: luồng tự do, bấm CC lại tạo phòng mới.
        m.close(r2);
        let (r3, created) = m.open(&s(21, "chrome", Some("tabB")), at(t0, 10));
        assert!(created && r3 != r2);
    }
}
