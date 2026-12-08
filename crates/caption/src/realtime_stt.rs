//! Nhận dạng giọng nói realtime qua AI API (OpenAI Realtime, WebSocket).
//!
//! Âm thanh được đẩy liên tục lên server; server tự cắt câu (server VAD), trả chữ tạm (delta) và
//! câu chốt (completed). Mốc thời gian câu lấy theo đồng hồ âm thanh của mình: vị trí mẫu khi
//! server báo bắt đầu / hết tiếng nói (`audio_start_ms` / `audio_end_ms` tính từ đầu kết nối).
//!
//! Mất kết nối: báo một dòng lỗi dễ đọc rồi tự kết nối lại (chờ tăng dần 2 s → 30 s); âm thanh
//! trong lúc mất kết nối bị bỏ qua nhưng đồng hồ vẫn chạy đúng.

use std::time::{Duration, Instant, SystemTime};

use switch_sound_ai::realtime::{needs_manual_commit, RealtimeOptions, RealtimeStt, RtEvent};
use switch_sound_ai::{AiError, Endpoint};
use switch_sound_core::t;

use crate::asr::{tidy, AsrEvent};
use crate::SAMPLE_RATE;

/// Mở một kết nối mới (thay được trong test).
pub type Connector = Box<dyn FnMut() -> Result<Box<dyn RealtimeStt>, AiError> + Send>;

/// Model không có server VAD: tự chốt câu sau khoảng lặng này…
const MANUAL_SILENCE: Duration = Duration::from_millis(700);
/// …hoặc khi nói liền quá lâu.
const MANUAL_MAX: Duration = Duration::from_secs(15);
const SILENCE_RMS: f32 = 0.01;

#[derive(Default)]
struct Item {
    text: String,
    start: Option<SystemTime>,
    end: Option<SystemTime>,
}

pub struct RealtimeEngine {
    connect: Connector,
    conn: Option<Box<dyn RealtimeStt>>,
    /// Thời điểm thử kết nối lại; số lần lỗi liên tiếp.
    retry_at: Option<Instant>,
    failures: u32,
    /// Câu đang nhận dạng, theo thứ tự server báo.
    items: Vec<(String, Item)>,
    /// Đồng hồ âm thanh: `base` ứng với mẫu thứ `base_at`; `fed` = tổng số mẫu đã nhận.
    base: SystemTime,
    base_at: u64,
    fed: u64,
    /// Mẫu đầu tiên của kết nối hiện tại (mốc của `audio_start_ms`).
    conn_at: u64,
    /// Model không có server VAD: client tự chốt câu theo năng lượng âm thanh.
    manual: bool,
    voiced: u64,
    silent: u64,
}

impl RealtimeEngine {
    pub fn new(endpoint: Endpoint, lang: Option<String>) -> Result<Self, String> {
        let manual = needs_manual_commit(&endpoint.model);
        let opts = RealtimeOptions { language: lang, ..Default::default() };
        let connect: Connector = Box::new(move || switch_sound_ai::realtime(&endpoint, SAMPLE_RATE, &opts));
        Self::with_connector(connect, manual)
    }

    /// Kết nối ngay; lỗi lần đầu (sai key, sai địa chỉ…) trả về để hiện trạng thái lỗi.
    pub fn with_connector(mut connect: Connector, manual: bool) -> Result<Self, String> {
        let conn = connect().map_err(|e| t!("Không kết nối được nhận dạng realtime: {}", e))?;
        Ok(Self {
            connect,
            conn: Some(conn),
            retry_at: None,
            failures: 0,
            items: Vec::new(),
            base: SystemTime::now(),
            base_at: 0,
            fed: 0,
            conn_at: 0,
            manual,
            voiced: 0,
            silent: 0,
        })
    }

    pub fn set_base(&mut self, t: SystemTime) {
        self.base = t;
        self.base_at = self.fed;
    }

    fn time_at(&self, sample: u64) -> SystemTime {
        let d = Duration::from_secs_f64(sample.saturating_sub(self.base_at) as f64 / SAMPLE_RATE as f64);
        if sample >= self.base_at {
            self.base + d
        } else {
            self.base
        }
    }

    /// Thời điểm của mốc `ms` (tính từ đầu kết nối hiện tại).
    fn time_ms(&self, ms: u64) -> SystemTime {
        self.time_at(self.conn_at + ms * SAMPLE_RATE as u64 / 1000)
    }

    fn now_audio(&self) -> SystemTime {
        self.time_at(self.fed)
    }

    fn item(&mut self, id: &str) -> &mut Item {
        if let Some(i) = self.items.iter().position(|(k, _)| k == id) {
            return &mut self.items[i].1;
        }
        self.items.push((id.to_string(), Item::default()));
        &mut self.items.last_mut().unwrap().1
    }

    fn partial_text(&self) -> String {
        tidy(&self.items.iter().map(|(_, i)| i.text.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" "))
    }

    fn error_line(&self, msg: String) -> AsrEvent {
        let now = self.now_audio();
        AsrEvent::Final { text: msg, lang: None, start: now, end: now }
    }

    fn lost(&mut self, reason: String, out: &mut Vec<AsrEvent>) {
        if let Some(mut c) = self.conn.take() {
            c.close();
        }
        self.items.clear();
        self.failures += 1;
        let wait = Duration::from_secs((2u64 << (self.failures - 1).min(4)).min(30));
        self.retry_at = Some(Instant::now() + wait);
        // Chỉ báo lần đầu của mỗi đợt mất kết nối, tránh lặp dòng lỗi.
        if self.failures == 1 {
            out.push(self.error_line(t!("[mất kết nối nhận dạng realtime: {} — đang kết nối lại]", reason)));
        }
        out.push(AsrEvent::Partial(String::new()));
    }

    fn handle(&mut self, ev: RtEvent, out: &mut Vec<AsrEvent>) {
        match ev {
            RtEvent::Ready => self.failures = 0,
            RtEvent::SpeechStarted { item_id, ms } => {
                let t = self.time_ms(ms);
                self.item(&item_id).start = Some(t);
            }
            RtEvent::SpeechStopped { item_id, ms } => {
                let t = self.time_ms(ms);
                self.item(&item_id).end = Some(t);
            }
            RtEvent::Delta { item_id, text } => {
                if self.items.iter().all(|(k, _)| *k != item_id) {
                    // Chưa có speech_started (server không gửi): ước lượng bắt đầu từ lúc này.
                    let t = self.now_audio();
                    self.item(&item_id).start = Some(t);
                }
                self.item(&item_id).text.push_str(&text);
                out.push(AsrEvent::Partial(self.partial_text()));
            }
            RtEvent::Completed { item_id, text } => {
                let item = match self.items.iter().position(|(k, _)| *k == item_id) {
                    Some(i) => self.items.remove(i).1,
                    None => Item::default(),
                };
                let text = tidy(&text);
                if !text.is_empty() {
                    let end = item.end.unwrap_or_else(|| self.now_audio());
                    let start = item.start.unwrap_or(end).min(end);
                    out.push(AsrEvent::Final { text, lang: None, start, end });
                }
                if !self.items.is_empty() {
                    out.push(AsrEvent::Partial(self.partial_text()));
                }
            }
            RtEvent::Failed { item_id, message } => {
                self.items.retain(|(k, _)| *k != item_id);
                out.push(self.error_line(t!("[lỗi nhận dạng qua API: {}]", message)));
            }
            RtEvent::Error { code, message } => {
                // Chốt câu khi bộ đệm trống (server VAD đã chốt trước) không phải lỗi thật.
                if code.as_deref() != Some("input_audio_buffer_commit_empty") {
                    out.push(self.error_line(t!("[lỗi nhận dạng qua API: {}]", message)));
                }
            }
            RtEvent::Closed(Some(reason)) => self.lost(reason, out),
            RtEvent::Closed(None) => self.lost(t!("kết nối đã đóng"), out),
        }
    }

    /// Sự kiện mới từ server (gọi cả khi không có âm thanh để chữ không bị đứng).
    pub fn poll(&mut self) -> Vec<AsrEvent> {
        let mut out = Vec::new();
        if self.conn.is_none() && self.retry_at.is_some_and(|t| Instant::now() >= t) {
            match (self.connect)() {
                Ok(c) => {
                    self.conn = Some(c);
                    self.conn_at = self.fed;
                    self.retry_at = None;
                    self.voiced = 0;
                    self.silent = 0;
                }
                Err(e) => {
                    let reason = e.to_string();
                    self.lost(reason, &mut out);
                }
            }
        }
        let evs = self.conn.as_mut().map(|c| c.poll()).unwrap_or_default();
        for ev in evs {
            self.handle(ev, &mut out);
        }
        out
    }

    /// Model không có server VAD: chốt câu sau khoảng lặng hoặc khi nói quá lâu.
    fn manual_commit(&mut self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
        let n = samples.len() as u64;
        if rms >= SILENCE_RMS {
            self.voiced += n;
            self.silent = 0;
        } else if self.voiced > 0 {
            self.silent += n;
        }
        let rate = SAMPLE_RATE as u64;
        let long_silence = self.silent * 1000 / rate >= MANUAL_SILENCE.as_millis() as u64;
        let too_long = self.voiced * 1000 / rate >= MANUAL_MAX.as_millis() as u64;
        if self.voiced > 0 && (long_silence || too_long) {
            if let Some(c) = self.conn.as_mut() {
                c.commit();
            }
            self.voiced = 0;
            self.silent = 0;
        }
    }

    pub fn accept(&mut self, samples: &[f32]) -> Vec<AsrEvent> {
        if let Some(c) = self.conn.as_mut() {
            c.send(samples);
        }
        self.fed += samples.len() as u64;
        if self.manual {
            self.manual_commit(samples);
        }
        self.poll()
    }

    /// Nguồn dừng: chốt câu đang nói, chờ kết quả (tối đa 8 s), gộp thành một câu.
    pub fn flush(&mut self) -> Option<AsrEvent> {
        let mut out = Vec::new();
        out.extend(self.poll());
        if let Some(c) = self.conn.as_mut() {
            c.commit();
            self.voiced = 0;
            self.silent = 0;
            let started = Instant::now();
            let deadline = started + Duration::from_secs(8);
            loop {
                let now = Instant::now();
                // Chờ ít nhất 0.5 s để server kịp báo câu vừa chốt.
                if now >= deadline || (self.items.is_empty() && now >= started + Duration::from_millis(500)) {
                    break;
                }
                let Some(c) = self.conn.as_mut() else { break };
                if let Some(ev) = c.recv_timeout(Duration::from_millis(100)) {
                    let closed = matches!(ev, RtEvent::Closed(_));
                    self.handle(ev, &mut out);
                    if closed {
                        break;
                    }
                }
            }
        }
        // Câu còn dở (server chưa trả completed): giữ phần chữ tạm.
        let rest = self.partial_text();
        if !rest.is_empty() {
            let start = self.items.iter().find_map(|(_, i)| i.start).unwrap_or_else(|| self.now_audio());
            out.push(AsrEvent::Final { text: rest, lang: None, start, end: self.now_audio() });
        }
        self.items.clear();
        let mut texts = Vec::new();
        let (mut first, mut last) = (None, None);
        for ev in out {
            if let AsrEvent::Final { text, start, end, .. } = ev {
                if !text.is_empty() {
                    first.get_or_insert(start);
                    last = Some(end);
                    texts.push(text);
                }
            }
        }
        Some(AsrEvent::Final { text: texts.join(" "), lang: None, start: first?, end: last? })
    }
}

impl Drop for RealtimeEngine {
    fn drop(&mut self) {
        if let Some(mut c) = self.conn.take() {
            c.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Kết nối giả: ghi lại âm thanh / commit, trả sự kiện do test đặt sẵn.
    #[derive(Default)]
    struct Shared {
        sent: usize,
        commits: usize,
        closed: usize,
        events: Vec<RtEvent>,
        /// Sự kiện trả về sau lần commit kế tiếp.
        on_commit: Vec<RtEvent>,
    }

    struct Fake(Arc<Mutex<Shared>>);

    impl RealtimeStt for Fake {
        fn send(&mut self, s: &[f32]) {
            self.0.lock().unwrap().sent += s.len();
        }
        fn commit(&mut self) {
            let mut g = self.0.lock().unwrap();
            g.commits += 1;
            let ev = std::mem::take(&mut g.on_commit);
            g.events.extend(ev);
        }
        fn poll(&mut self) -> Vec<RtEvent> {
            std::mem::take(&mut self.0.lock().unwrap().events)
        }
        fn recv_timeout(&mut self, _: Duration) -> Option<RtEvent> {
            let mut g = self.0.lock().unwrap();
            if g.events.is_empty() {
                drop(g);
                std::thread::sleep(Duration::from_millis(10));
                None
            } else {
                Some(g.events.remove(0))
            }
        }
        fn close(&mut self) {
            self.0.lock().unwrap().closed += 1;
        }
    }

    fn engine(manual: bool) -> (RealtimeEngine, Arc<Mutex<Shared>>, Arc<Mutex<usize>>) {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let connects = Arc::new(Mutex::new(0usize));
        let (s, n) = (shared.clone(), connects.clone());
        let connect: Connector = Box::new(move || {
            *n.lock().unwrap() += 1;
            Ok(Box::new(Fake(s.clone())) as Box<dyn RealtimeStt>)
        });
        (RealtimeEngine::with_connector(connect, manual).unwrap(), shared, connects)
    }

    fn push(s: &Arc<Mutex<Shared>>, evs: Vec<RtEvent>) {
        s.lock().unwrap().events.extend(evs);
    }

    #[test]
    fn partial_then_final_with_audio_clock() {
        let (mut e, s, _) = engine(false);
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        e.set_base(t0);
        assert!(e.accept(&[0.0; 16_000]).is_empty());
        assert_eq!(s.lock().unwrap().sent, 16_000);
        push(
            &s,
            vec![
                RtEvent::Ready,
                RtEvent::SpeechStarted { item_id: "a".into(), ms: 250 },
                RtEvent::Delta { item_id: "a".into(), text: "xin ".into() },
                RtEvent::Delta { item_id: "a".into(), text: "chào".into() },
            ],
        );
        let ev = e.accept(&[0.0; 1600]);
        let partials: Vec<_> = ev.iter().filter_map(|e| if let AsrEvent::Partial(p) = e { Some(p.as_str()) } else { None }).collect();
        assert_eq!(partials, vec!["Xin", "Xin chào"]);
        push(
            &s,
            vec![
                RtEvent::SpeechStopped { item_id: "a".into(), ms: 1000 },
                RtEvent::Completed { item_id: "a".into(), text: "Xin chào.".into() },
                RtEvent::Error { code: Some("input_audio_buffer_commit_empty".into()), message: "x".into() },
            ],
        );
        let ev = e.poll();
        assert_eq!(ev.len(), 1);
        match &ev[0] {
            AsrEvent::Final { text, start, end, .. } => {
                assert_eq!(text, "Xin chào.");
                assert_eq!(*start, t0 + Duration::from_millis(250));
                assert_eq!(*end, t0 + Duration::from_millis(1000));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn errors_and_reconnect() {
        let (mut e, s, connects) = engine(false);
        push(&s, vec![RtEvent::Error { code: Some("invalid_api_key".into()), message: "bad key".into() }]);
        let ev = e.poll();
        assert!(matches!(&ev[0], AsrEvent::Final { text, .. } if text.contains("bad key")));

        push(&s, vec![RtEvent::Closed(Some("1006 abnormal".into()))]);
        let ev = e.poll();
        assert!(matches!(&ev[0], AsrEvent::Final { text, .. } if text.contains("1006 abnormal")));
        assert_eq!(s.lock().unwrap().closed, 1);
        assert!(e.conn.is_none());
        // Âm thanh lúc mất kết nối không gửi, đồng hồ vẫn chạy.
        e.accept(&[0.0; 800]);
        assert_eq!(e.fed, 800);
        // Tới giờ thử lại: kết nối mới, mốc ms tính từ mẫu hiện tại.
        e.retry_at = Some(Instant::now());
        e.poll();
        assert_eq!(*connects.lock().unwrap(), 2);
        assert!(e.conn.is_some());
        assert_eq!(e.conn_at, 800);
    }

    #[test]
    fn flush_commits_and_waits_for_final() {
        let (mut e, s, _) = engine(false);
        let t0 = SystemTime::UNIX_EPOCH;
        e.set_base(t0);
        e.accept(&[0.1; 8000]);
        push(&s, vec![RtEvent::Delta { item_id: "b".into(), text: "đang nói".into() }]);
        e.poll();
        s.lock().unwrap().on_commit = vec![RtEvent::Completed { item_id: "b".into(), text: "đang nói dở".into() }];
        match e.flush() {
            Some(AsrEvent::Final { text, end, .. }) => {
                assert_eq!(text, "Đang nói dở");
                assert_eq!(end, t0 + Duration::from_millis(500));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(s.lock().unwrap().commits, 1);
        // Không còn gì: flush không trả câu.
        assert!(e.flush().is_none());
        drop(e);
        assert_eq!(s.lock().unwrap().closed, 1);
    }

    #[test]
    fn manual_commit_after_silence() {
        let (mut e, s, _) = engine(true);
        e.accept(&[0.2; 8000]); // 0.5 s có tiếng
        e.accept(&[0.0; 8000]); // 0.5 s lặng: chưa đủ
        assert_eq!(s.lock().unwrap().commits, 0);
        e.accept(&[0.0; 4000]); // tổng 0.75 s lặng
        assert_eq!(s.lock().unwrap().commits, 1);
        e.accept(&[0.0; 32000]); // lặng tiếp: không chốt lại
        assert_eq!(s.lock().unwrap().commits, 1);
    }

    /// Từ đầu tới cuối qua WebSocket thật (máy chủ giả trên 127.0.0.1, không cần mạng / API key):
    /// RealtimeEngine -> switch_sound_ai::realtime -> server -> sự kiện -> AsrEvent.
    #[test]
    fn end_to_end_with_local_ws_server() {
        use std::net::TcpListener;
        use tungstenite::Message;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut ws = tungstenite::accept(s).unwrap();
            let mut bytes = 0usize;
            let mut update = serde_json::Value::Null;
            let mut sent = false;
            loop {
                match ws.read() {
                    Ok(Message::Text(t)) => {
                        let v: serde_json::Value = serde_json::from_str(t.as_str()).unwrap();
                        match v["type"].as_str() {
                            Some("session.update") => update = v,
                            Some("input_audio_buffer.append") => {
                                use base64::Engine as _;
                                bytes += base64::engine::general_purpose::STANDARD
                                    .decode(v["audio"].as_str().unwrap())
                                    .unwrap()
                                    .len();
                            }
                            _ => {}
                        }
                        // Sau ~0,5 s âm thanh (24 kHz PCM16 = 48000 byte/s): trả kết quả.
                        if !sent && bytes >= 24_000 {
                            sent = true;
                            for ev in [
                                serde_json::json!({"type":"session.updated"}),
                                serde_json::json!({"type":"input_audio_buffer.speech_started","item_id":"it1","audio_start_ms":200}),
                                serde_json::json!({"type":"conversation.item.input_audio_transcription.delta","item_id":"it1","delta":"một hai"}),
                                serde_json::json!({"type":"input_audio_buffer.speech_stopped","item_id":"it1","audio_end_ms":450}),
                                serde_json::json!({"type":"conversation.item.input_audio_transcription.completed","item_id":"it1","transcript":"Một hai ba."}),
                            ] {
                                ws.send(Message::text(ev.to_string())).unwrap();
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            (update, bytes)
        });

        let ep = Endpoint {
            adapter: switch_sound_ai::Adapter::OpenAi,
            base_url: format!("http://{addr}/v1"),
            model: String::new(),
            ..Default::default()
        };
        let mut e = RealtimeEngine::new(ep, Some("vi".into())).unwrap();
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(50);
        e.set_base(t0);
        let mut events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !events.iter().any(|e| matches!(e, AsrEvent::Final { .. })) {
            events.extend(e.accept(&[0.05; 1600])); // 100 ms
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(e); // đóng kết nối, luồng nền kết thúc
        let (update, bytes) = server.join().unwrap();
        assert!(events.iter().any(|e| matches!(e, AsrEvent::Partial(p) if p == "Một hai")), "{events:?}");
        let fin = events.iter().find_map(|e| match e {
            AsrEvent::Final { text, start, end, .. } => Some((text.clone(), *start, *end)),
            _ => None,
        });
        assert_eq!(fin, Some(("Một hai ba.".to_string(), t0 + Duration::from_millis(200), t0 + Duration::from_millis(450))));
        let input = &update["session"]["audio"]["input"];
        assert_eq!(input["transcription"]["model"], switch_sound_ai::realtime::DEFAULT_MODEL);
        assert_eq!(input["transcription"]["language"], "vi");
        assert!(bytes >= 24_000);
    }
}
