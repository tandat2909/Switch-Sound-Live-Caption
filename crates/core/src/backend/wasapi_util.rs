//! Phần thuần (không gọi Windows API) của backend WASAPI, tách riêng để chạy test trên Linux:
//! cấp số index ổn định, ghép phiên âm thanh thành luồng, đặt tên ứng dụng, phân loại thiết bị.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::model::DeviceKind;

/// Cấp số `u32` ổn định cho chuỗi định danh (id endpoint, id phiên âm thanh).
///
/// WASAPI định danh bằng chuỗi, còn phần còn lại của app dùng số `u32` như index của
/// PulseAudio. Cùng một chuỗi luôn nhận cùng một số trong suốt đời tiến trình (mọi kết nối
/// backend dùng chung một bảng), nên luồng phụ đề, watcher và worker hiểu cùng một index.
#[derive(Debug)]
pub struct IdMap {
    by_key: HashMap<String, (u32, Instant)>,
    by_index: HashMap<u32, String>,
    next: u32,
}

impl Default for IdMap {
    fn default() -> Self {
        Self::new()
    }
}

impl IdMap {
    pub fn new() -> Self {
        // Bắt đầu từ 1: một số chỗ coi 0 là "chưa có".
        Self { by_key: HashMap::new(), by_index: HashMap::new(), next: 1 }
    }

    /// Index của `key` (cấp mới nếu chưa có); ghi nhận lần gặp gần nhất là `now`.
    pub fn index_of(&mut self, key: &str, now: Instant) -> u32 {
        if let Some((i, seen)) = self.by_key.get_mut(key) {
            *seen = now;
            return *i;
        }
        let i = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        self.by_key.insert(key.to_string(), (i, now));
        self.by_index.insert(i, key.to_string());
        i
    }

    pub fn key_of(&self, index: u32) -> Option<&str> {
        self.by_index.get(&index).map(String::as_str)
    }

    /// Bỏ các chuỗi không gặp lại trong khoảng `keep` (để bảng không lớn dần mãi).
    pub fn prune(&mut self, keep: Duration, now: Instant) {
        let by_index = &mut self.by_index;
        self.by_key.retain(|_, (i, seen)| {
            let alive = now.saturating_duration_since(*seen) <= keep;
            if !alive {
                by_index.remove(i);
            }
            alive
        });
    }

    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }
}

/// Khoá của luồng từ id phiên (`IAudioSessionControl2::GetSessionInstanceIdentifier`).
///
/// Id phiên có dạng `{endpoint}|{đường dẫn exe}%b{guid nhóm}|{n}%b{pid}`. Phần đầu là
/// thiết bị đang phát, nên khi app được chuyển sang thiết bị khác thì phiên mới có id khác.
/// Bỏ phần thiết bị để luồng giữ nguyên index khi đổi thiết bị (watcher thấy "luồng chuyển
/// thiết bị" thay vì "luồng mất + luồng mới").
pub fn stream_key(instance_id: &str) -> &str {
    match instance_id.split_once('|') {
        Some((_, rest)) if !rest.is_empty() => rest,
        _ => instance_id,
    }
}

/// Một phiên âm thanh, đủ thông tin để ghép thành luồng.
#[derive(Debug, Clone)]
pub struct SessionRef<'a> {
    pub instance: &'a str,
    /// Index thiết bị (endpoint) chứa phiên.
    pub device: u32,
    /// Phiên đang phát (AudioSessionStateActive).
    pub active: bool,
}

/// Một luồng hiển thị cho người dùng = một nhóm phiên.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Khoá để cấp index luồng.
    pub key: String,
    /// Phiên đại diện (lấy thiết bị, âm lượng, trạng thái).
    pub rep: usize,
    /// Mọi phiên thuộc luồng (đặt âm lượng / tắt tiếng cho tất cả).
    pub members: Vec<usize>,
}

/// Ghép các phiên thành luồng.
///
/// Mỗi app (khoá [`stream_key`]) có thể có phiên trên nhiều thiết bị: phiên cũ "không hoạt
/// động" còn lại trên thiết bị trước khi chuyển. Quy tắc:
/// - không quá một phiên đang phát: một luồng, đại diện là phiên đang phát (hoặc phiên đầu
///   tiên theo index thiết bị nếu tất cả đang dừng);
/// - nhiều phiên cùng đang phát trên các thiết bị khác nhau (app tự phát ra nhiều thiết bị):
///   phiên đầu tiên giữ khoá chung, các phiên còn lại thành luồng riêng với khoá là id phiên đầy đủ.
pub fn group_sessions(sessions: &[SessionRef]) -> Vec<Group> {
    let mut buckets: Vec<(&str, Vec<usize>)> = Vec::new();
    for (i, s) in sessions.iter().enumerate() {
        let k = stream_key(s.instance);
        match buckets.iter_mut().find(|(bk, _)| *bk == k) {
            Some((_, v)) => v.push(i),
            None => buckets.push((k, vec![i])),
        }
    }

    let mut out = Vec::new();
    for (key, mut idx) in buckets {
        idx.sort_by_key(|&i| (sessions[i].device, i));
        let active: Vec<usize> = idx.iter().copied().filter(|&i| sessions[i].active).collect();
        match active.as_slice() {
            [] | [_] => {
                let rep = active.first().copied().unwrap_or(idx[0]);
                out.push(Group { key: key.to_string(), rep, members: idx });
            }
            [first, rest @ ..] => {
                let members: Vec<usize> =
                    idx.iter().copied().filter(|i| !rest.contains(i)).collect();
                out.push(Group { key: key.to_string(), rep: *first, members });
                for &i in rest {
                    out.push(Group { key: sessions[i].instance.to_string(), rep: i, members: vec![i] });
                }
            }
        }
    }
    out
}

/// Tên file của đường dẫn exe (`C:\...\chrome.exe` -> `chrome.exe`).
pub fn exe_file_name(path: &str) -> Option<&str> {
    let name = path.rsplit(['\\', '/']).next()?;
    (!name.is_empty()).then_some(name)
}

/// Tên hiển thị của luồng: tên phiên do app đặt; nếu trống hoặc là chuỗi tài nguyên
/// (`@%SystemRoot%\...`), dùng tên exe bỏ đuôi `.exe`.
pub fn app_name(display_name: &str, exe_path: Option<&str>) -> String {
    let d = display_name.trim();
    if !d.is_empty() && !d.starts_with('@') {
        return d.to_string();
    }
    let Some(file) = exe_path.and_then(exe_file_name) else { return String::new() };
    match file.len().checked_sub(4) {
        Some(n) if file[n..].eq_ignore_ascii_case(".exe") => file[..n].to_string(),
        _ => file.to_string(),
    }
}

/// `EndpointFormFactor` (mmdeviceapi.h).
pub mod form_factor {
    pub const REMOTE_NETWORK_DEVICE: u32 = 0;
    pub const SPEAKERS: u32 = 1;
    pub const LINE_LEVEL: u32 = 2;
    pub const HEADPHONES: u32 = 3;
    pub const MICROPHONE: u32 = 4;
    pub const HEADSET: u32 = 5;
    pub const HANDSET: u32 = 6;
    pub const UNKNOWN_DIGITAL_PASSTHROUGH: u32 = 7;
    pub const SPDIF: u32 = 8;
    pub const DIGITAL_AUDIO_DISPLAY_DEVICE: u32 = 9;
}

/// Phân loại thiết bị Windows theo bus (`PKEY_Device_EnumeratorName`: `BTHENUM`, `USB`,
/// `HDAUDIO`...), kiểu đầu ra (`PKEY_AudioEndpoint_FormFactor`) và tên hiển thị.
/// Trả về (loại, có phải tai nghe / headset cắm dây).
pub fn classify_endpoint(friendly: &str, enumerator: &str, form: Option<u32>) -> (DeviceKind, bool) {
    let e = enumerator.to_ascii_uppercase();
    let n = friendly.to_ascii_lowercase();
    let headphones = matches!(form, Some(form_factor::HEADPHONES | form_factor::HEADSET));
    if e.starts_with("BTH") || n.contains("bluetooth") {
        return (DeviceKind::Bluetooth, false);
    }
    if form == Some(form_factor::DIGITAL_AUDIO_DISPLAY_DEVICE)
        || n.contains("hdmi")
        || n.contains("displayport")
    {
        return (DeviceKind::Hdmi, false);
    }
    if e == "USB" || n.contains("usb") {
        return (DeviceKind::Usb, false);
    }
    // Thiết bị ảo (VB-Cable, Voicemeeter...) không phải loa máy: không được chọn làm
    // thiết bị dự phòng khi Bluetooth ngắt.
    if e == "ROOT" || ["cable", "voicemeeter", "virtual"].iter().any(|v| n.contains(v)) {
        return (DeviceKind::Other, false);
    }
    if matches!(e.as_str(), "HDAUDIO" | "INTELAUDIO" | "PCI" | "ACP" | "AMDAUDIO") {
        // Jack tai nghe trên card âm thanh trong máy: loa máy với cổng "tai nghe".
        return (DeviceKind::Speaker, headphones);
    }
    (DeviceKind::Other, false)
}

/// Âm lượng WASAPI (0.0–1.0) -> phần trăm.
pub fn scalar_to_percent(v: f32) -> u32 {
    (v.clamp(0.0, 1.0) * 100.0).round() as u32
}

/// Phần trăm -> âm lượng WASAPI. Windows không khuếch đại quá 100%.
pub fn percent_to_scalar(p: u32) -> f32 {
    p.min(100) as f32 / 100.0
}

/// Token đầu và cuối của đường dẫn giao diện thiết bị phát (mmdeviceapi / devpkey):
/// `\\?\SWD#MMDEVAPI#{id endpoint}#{e6327cad-dcec-4949-ae8a-991e976a79d2}`.
const MMDEVAPI_TOKEN: &str = r"\\?\SWD#MMDEVAPI#";
/// `DEVINTERFACE_AUDIO_RENDER`.
const DEVINTERFACE_AUDIO_RENDER: &str = "#{e6327cad-dcec-4949-ae8a-991e976a79d2}";

/// Id thiết bị theo dạng `IAudioPolicyConfigFactory::SetPersistedDefaultAudioEndpoint`
/// cần (đường dẫn giao diện đầy đủ, không phải id endpoint ngắn của IMMDevice).
pub fn persisted_device_id(endpoint_id: &str) -> String {
    format!("{MMDEVAPI_TOKEN}{endpoint_id}{DEVINTERFACE_AUDIO_RENDER}")
}

/// Ngược lại với [`persisted_device_id`].
pub fn endpoint_from_persisted(id: &str) -> Option<&str> {
    id.strip_prefix(MMDEVAPI_TOKEN)?.strip_suffix(DEVINTERFACE_AUDIO_RENDER)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EP_A: &str = "{0.0.0.00000000}.{aaaaaaaa-0000-0000-0000-000000000000}";
    const EP_B: &str = "{0.0.0.00000000}.{bbbbbbbb-0000-0000-0000-000000000000}";

    fn inst(ep: &str, exe: &str, pid: u32) -> String {
        format!(r"{ep}|\Device\HarddiskVolume3\Program Files\{exe}%b{{00000000-0000-0000-0000-000000000000}}|1%b{pid}")
    }

    #[test]
    fn id_map_is_stable_and_prunes() {
        let t0 = Instant::now();
        let mut m = IdMap::new();
        let a = m.index_of("a", t0);
        let b = m.index_of("b", t0);
        assert_ne!(a, b);
        assert!(a > 0 && b > 0);
        assert_eq!(m.index_of("a", t0), a);
        assert_eq!(m.key_of(b), Some("b"));
        let later = t0 + Duration::from_secs(100);
        m.index_of("a", later);
        m.prune(Duration::from_secs(10), later);
        assert_eq!(m.key_of(a), Some("a"));
        assert_eq!(m.key_of(b), None);
        assert_eq!(m.len(), 1);
        // Chuỗi đã bỏ gặp lại thì nhận số mới, không trùng số cũ.
        assert_ne!(m.index_of("b", later), b);
    }

    #[test]
    fn stream_key_drops_endpoint() {
        let a = inst(EP_A, "chrome.exe", 42);
        let b = inst(EP_B, "chrome.exe", 42);
        assert_eq!(stream_key(&a), stream_key(&b));
        assert_ne!(stream_key(&a), stream_key(&inst(EP_A, "chrome.exe", 43)));
        assert_eq!(stream_key("no-separator"), "no-separator");
    }

    #[test]
    fn moved_app_keeps_one_stream_on_new_device() {
        let old = inst(EP_A, "spotify.exe", 7);
        let new = inst(EP_B, "spotify.exe", 7);
        let s = [
            SessionRef { instance: &old, device: 1, active: false },
            SessionRef { instance: &new, device: 2, active: true },
        ];
        let g = group_sessions(&s);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].rep, 1);
        assert_eq!(g[0].members, vec![0, 1]);
        assert_eq!(g[0].key, stream_key(&old));
    }

    #[test]
    fn idle_app_uses_first_device() {
        let a = inst(EP_A, "x.exe", 1);
        let b = inst(EP_B, "x.exe", 1);
        let s = [
            SessionRef { instance: &b, device: 5, active: false },
            SessionRef { instance: &a, device: 3, active: false },
        ];
        let g = group_sessions(&s);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].rep, 1);
    }

    #[test]
    fn app_playing_on_two_devices_gives_two_streams() {
        let a = inst(EP_A, "discord.exe", 9);
        let b = inst(EP_B, "discord.exe", 9);
        let s = [
            SessionRef { instance: &b, device: 2, active: true },
            SessionRef { instance: &a, device: 1, active: true },
        ];
        let g = group_sessions(&s);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].rep, 1);
        assert_eq!(g[0].members, vec![1]);
        assert_eq!(g[1].key, b);
        assert_eq!(g[1].members, vec![0]);
    }

    #[test]
    fn app_names() {
        assert_eq!(app_name("Spotify", Some(r"C:\x\Spotify.exe")), "Spotify");
        assert_eq!(app_name("", Some(r"C:\Program Files\Google\Chrome\chrome.exe")), "chrome");
        assert_eq!(app_name("@%SystemRoot%\\System32\\AudioSrv.Dll,-202", Some(r"C:\a\b.EXE")), "b");
        assert_eq!(app_name("", None), "");
        assert_eq!(exe_file_name(r"C:\a\vlc.exe"), Some("vlc.exe"));
        assert_eq!(exe_file_name(r"C:\a\"), None);
    }

    #[test]
    fn classifies_endpoints() {
        use form_factor::*;
        assert_eq!(classify_endpoint("Headphones (WH-1000XM4)", "BTHENUM", Some(HEADPHONES)).0, DeviceKind::Bluetooth);
        assert_eq!(classify_endpoint("Speakers (Realtek(R) Audio)", "HDAUDIO", Some(SPEAKERS)), (DeviceKind::Speaker, false));
        assert_eq!(classify_endpoint("Headphones (Realtek(R) Audio)", "HDAUDIO", Some(HEADPHONES)), (DeviceKind::Speaker, true));
        assert_eq!(classify_endpoint("LG TV (NVIDIA High Definition Audio)", "HDAUDIO", Some(DIGITAL_AUDIO_DISPLAY_DEVICE)).0, DeviceKind::Hdmi);
        assert_eq!(classify_endpoint("Speakers (USB Audio Device)", "USB", Some(SPEAKERS)).0, DeviceKind::Usb);
        assert_eq!(classify_endpoint("CABLE Input (VB-Audio Virtual Cable)", "ROOT", Some(SPEAKERS)).0, DeviceKind::Other);
        assert_eq!(classify_endpoint("VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)", "SWD", Some(SPEAKERS)).0, DeviceKind::Other);
    }

    #[test]
    fn volume_conversion() {
        assert_eq!(scalar_to_percent(0.5), 50);
        assert_eq!(scalar_to_percent(1.7), 100);
        assert_eq!(percent_to_scalar(150), 1.0);
        for p in [0, 1, 33, 100] {
            assert_eq!(scalar_to_percent(percent_to_scalar(p)), p);
        }
    }

    #[test]
    fn persisted_id_roundtrip() {
        let id = persisted_device_id(EP_A);
        assert_eq!(id, format!(r"\\?\SWD#MMDEVAPI#{EP_A}#{{e6327cad-dcec-4949-ae8a-991e976a79d2}}"));
        assert_eq!(endpoint_from_persisted(&id), Some(EP_A));
        assert_eq!(endpoint_from_persisted("x"), None);
    }
}
