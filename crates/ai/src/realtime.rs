//! Nhận dạng giọng nói realtime qua WebSocket (OpenAI Realtime API, phiên chỉ phiên âm).
//!
//! Giao thức (tài liệu chính thức: developers.openai.com/api/docs/guides/realtime-transcription,
//! .../realtime-websocket, API reference "Realtime client/server events"):
//! - kết nối `wss://<host>/v1/realtime?intent=transcription`, header `Authorization: Bearer <key>`;
//! - gửi `session.update` với `session.type = "transcription"`, âm thanh `audio/pcm` 24 kHz,
//!   `transcription {model, language}` và `turn_detection: server_vad` (server tự cắt câu);
//! - đẩy âm thanh bằng `input_audio_buffer.append` (PCM16 mono 24 kHz little-endian, base64);
//! - nhận `conversation.item.input_audio_transcription.delta` (chữ tạm) và `.completed` (câu chốt),
//!   `input_audio_buffer.speech_started/stopped` (mốc thời gian câu), `error`.
//!
//! Giao thức beta cũ (`OpenAI-Beta: realtime=v1` + `transcription_session.update`) vẫn chọn được qua
//! [`Protocol::Beta`] cho server tương thích OpenAI chưa theo bản chính thức.
//!
//! Một luồng nền giữ socket: gửi âm thanh từ hàng đợi, đọc sự kiện (đọc có thời hạn ngắn để không
//! chặn việc gửi). Đóng phiên = gửi khung Close, chờ luồng kết thúc (join).

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::{Message, WebSocket};

use crate::{AiError, Endpoint};

/// Tần số lấy mẫu âm thanh gửi lên (bắt buộc với `audio/pcm` / `pcm16`).
pub const RATE: u32 = 24_000;
/// Gom âm thanh thành từng gói ~100 ms trước khi gửi.
const CHUNK: usize = RATE as usize / 10;
/// Model mặc định khi chưa chọn.
pub const DEFAULT_MODEL: &str = "gpt-4o-transcribe";

/// Phiên bản giao thức.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Protocol {
    /// Bản chính thức (GA): `session.update` + `session.type = "transcription"`.
    #[default]
    Ga,
    /// Bản beta: header `OpenAI-Beta: realtime=v1` + `transcription_session.update`.
    Beta,
}

#[derive(Debug, Clone, Default)]
pub struct RealtimeOptions {
    /// Mã ngôn ngữ ISO-639-1 (None / "auto" = tự nhận).
    pub language: Option<String>,
    pub protocol: Protocol,
}

/// Sự kiện từ server (đã rút gọn).
#[derive(Debug, Clone, PartialEq)]
pub enum RtEvent {
    /// Server đã nhận cấu hình phiên.
    Ready,
    /// Bắt đầu có tiếng nói, `ms` tính từ đầu dòng âm thanh đã gửi.
    SpeechStarted { item_id: String, ms: u64 },
    /// Hết tiếng nói (server sẽ chốt câu).
    SpeechStopped { item_id: String, ms: u64 },
    /// Chữ tạm của câu `item_id` (nối dần).
    Delta { item_id: String, text: String },
    /// Câu đã chốt.
    Completed { item_id: String, text: String },
    /// Không phiên âm được câu này.
    Failed { item_id: String, message: String },
    /// Lỗi từ server (`code` VD: `invalid_api_key`, `input_audio_buffer_commit_empty`).
    Error { code: Option<String>, message: String },
    /// Kết nối đã đóng (`Some` = đóng do lỗi / server đóng bất thường).
    Closed(Option<String>),
}

/// Nhận dạng realtime: đẩy âm thanh, lấy sự kiện, đóng.
pub trait RealtimeStt: Send {
    /// Đẩy âm thanh f32 mono 16 kHz (được chuyển sang PCM16 24 kHz).
    fn send(&mut self, samples: &[f32]);
    /// Gửi nốt âm thanh đang gom và yêu cầu server chốt câu đang nói (dùng khi nguồn dừng).
    fn commit(&mut self);
    /// Các sự kiện mới (không chặn).
    fn poll(&mut self) -> Vec<RtEvent>;
    /// Chờ một sự kiện tối đa `timeout`.
    fn recv_timeout(&mut self, timeout: Duration) -> Option<RtEvent>;
    /// Đóng kết nối và chờ luồng nền kết thúc.
    fn close(&mut self);
}

// ---------- âm thanh ----------

/// Đổi tần số lấy mẫu theo kiểu nội suy tuyến tính, giữ trạng thái giữa các lần gọi.
#[derive(Debug, Clone)]
pub struct Resampler {
    from: u64,
    to: u64,
    /// Mẫu vào chưa dùng hết; `buf[0]` là mẫu thứ `base` của cả dòng.
    buf: Vec<f32>,
    base: u64,
    /// Số mẫu ra đã tạo.
    out_n: u64,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self { from: from as u64, to: to as u64, buf: Vec::new(), base: 0, out_n: 0 }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.from == self.to {
            out.extend_from_slice(input);
            return;
        }
        self.buf.extend_from_slice(input);
        loop {
            // Vị trí mẫu ra trong dòng vào: out_n * from / to.
            let num = self.out_n * self.from;
            let i = num / self.to;
            let frac = (num % self.to) as f32 / self.to as f32;
            let k = (i - self.base) as usize;
            if k + 1 >= self.buf.len() {
                break;
            }
            let (a, b) = (self.buf[k], self.buf[k + 1]);
            out.push(a + (b - a) * frac);
            self.out_n += 1;
        }
        let next = (self.out_n * self.from / self.to).saturating_sub(self.base) as usize;
        let drop = next.min(self.buf.len());
        self.buf.drain(..drop);
        self.base += drop as u64;
    }
}

/// f32 -> PCM16 little-endian -> base64.
pub fn pcm16_base64(samples: &[f32]) -> String {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

// ---------- giao thức ----------

/// Địa chỉ WebSocket từ `base_url` (http -> ws, https -> wss).
pub fn ws_url(base_url: &str) -> String {
    let b = base_url.trim().trim_end_matches('/');
    let b = if let Some(r) = b.strip_prefix("https://") {
        format!("wss://{r}")
    } else if let Some(r) = b.strip_prefix("http://") {
        format!("ws://{r}")
    } else if b.starts_with("ws://") || b.starts_with("wss://") {
        b.to_string()
    } else {
        format!("wss://{b}")
    };
    format!("{b}/realtime?intent=transcription")
}

/// Model cần client tự chốt câu (không hỗ trợ `server_vad`).
pub fn needs_manual_commit(model: &str) -> bool {
    model.contains("live-transcribe") || model.contains("realtime-whisper")
}

fn lang_of(opts: &RealtimeOptions) -> Option<&str> {
    opts.language.as_deref().filter(|l| !l.is_empty() && *l != "auto")
}

/// Sự kiện cấu hình phiên.
pub fn session_update(model: &str, opts: &RealtimeOptions) -> Value {
    let model = if model.is_empty() { DEFAULT_MODEL } else { model };
    let manual = needs_manual_commit(model);
    let vad = json!({"type": "server_vad", "threshold": 0.5, "prefix_padding_ms": 300, "silence_duration_ms": 500});
    let mut tr = json!({"model": model});
    if let Some(l) = lang_of(opts) {
        if manual {
            tr["languages"] = json!([l]);
        } else {
            tr["language"] = json!(l);
        }
    }
    match opts.protocol {
        Protocol::Ga => json!({
            "type": "session.update",
            "session": {
                "type": "transcription",
                "audio": {"input": {
                    "format": {"type": "audio/pcm", "rate": RATE},
                    "transcription": tr,
                    "turn_detection": if manual { Value::Null } else { vad },
                }},
            },
        }),
        Protocol::Beta => json!({
            "type": "transcription_session.update",
            "session": {
                "input_audio_format": "pcm16",
                "input_audio_transcription": tr,
                "turn_detection": if manual { Value::Null } else { vad },
            },
        }),
    }
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// Đọc một sự kiện server. Sự kiện không quan tâm -> None.
pub fn parse_event(v: &Value) -> Option<RtEvent> {
    let ty = v["type"].as_str()?;
    Some(match ty {
        "session.created" | "session.updated" | "transcription_session.created" | "transcription_session.updated" => {
            if ty.ends_with("updated") {
                RtEvent::Ready
            } else {
                return None;
            }
        }
        "input_audio_buffer.speech_started" => {
            RtEvent::SpeechStarted { item_id: s(v, "item_id"), ms: v["audio_start_ms"].as_u64().unwrap_or(0) }
        }
        "input_audio_buffer.speech_stopped" => {
            RtEvent::SpeechStopped { item_id: s(v, "item_id"), ms: v["audio_end_ms"].as_u64().unwrap_or(0) }
        }
        "conversation.item.input_audio_transcription.delta" => {
            RtEvent::Delta { item_id: s(v, "item_id"), text: s(v, "delta") }
        }
        "conversation.item.input_audio_transcription.completed" => {
            RtEvent::Completed { item_id: s(v, "item_id"), text: s(v, "transcript") }
        }
        "conversation.item.input_audio_transcription.failed" => {
            let e = &v["error"];
            let message = e["message"].as_str().or_else(|| e.as_str()).unwrap_or("transcription failed").to_string();
            RtEvent::Failed { item_id: s(v, "item_id"), message }
        }
        "error" => {
            let e = &v["error"];
            let message = e["message"].as_str().or_else(|| e.as_str()).unwrap_or("error").to_string();
            let code = e["code"].as_str().or_else(|| e["type"].as_str()).map(str::to_string);
            RtEvent::Error { code, message }
        }
        _ => return None,
    })
}

// ---------- kết nối ----------

/// TCP thường hoặc TLS (rustls, không cần OpenSSL).
enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => s.get_ref(),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, AiError> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    // Chọn rõ ring (như ureq) để không phụ thuộc provider mặc định của tiến trình.
    #[allow(deprecated)]
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| AiError::Network(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

fn ws_err(e: tungstenite::Error) -> AiError {
    match e {
        tungstenite::Error::Http(resp) => {
            let status = resp.status().as_u16();
            let body = resp.body().as_ref().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
            AiError::Http { status, body }
        }
        tungstenite::Error::Io(e) => AiError::Network(e.to_string()),
        e => AiError::Network(e.to_string()),
    }
}

fn would_block(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut))
}

fn connect_ws(ep: &Endpoint, url: &str, protocol: Protocol) -> Result<WebSocket<Stream>, AiError> {
    let mut req = url.into_client_request().map_err(ws_err)?;
    let uri = req.uri().clone();
    let host = uri.host().ok_or_else(|| AiError::Network(format!("URL không hợp lệ: {url}")))?.to_string();
    let tls = uri.scheme_str() == Some("wss");
    let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
    let headers = req.headers_mut();
    let hv = |s: &str| HeaderValue::from_str(s).map_err(|e| AiError::Network(e.to_string()));
    if let Some(k) = ep.api_key.as_deref().filter(|k| !k.is_empty()) {
        headers.insert("Authorization", hv(&format!("Bearer {k}"))?);
    }
    if protocol == Protocol::Beta {
        headers.insert("OpenAI-Beta", hv("realtime=v1")?);
    }
    headers.insert("User-Agent", hv(concat!("switch-sound/", env!("CARGO_PKG_VERSION")))?);
    for (k, v) in &ep.extra_headers {
        if let Ok(name) = tungstenite::http::HeaderName::from_bytes(k.as_bytes()) {
            headers.insert(name, hv(v)?);
        }
    }

    let addr = (host.as_str(), port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| AiError::Network(format!("không phân giải được {host}")))?;
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(10))?;
    tcp.set_nodelay(true)?;
    // Bắt tay chặn (có thời hạn), sau đó đọc có thời hạn ngắn để luồng nền xen kẽ gửi / nhận.
    tcp.set_read_timeout(Some(Duration::from_secs(15)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(15)))?;
    let stream = if tls {
        let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|e| AiError::Network(e.to_string()))?;
        let conn = rustls::ClientConnection::new(tls_config()?, name).map_err(|e| AiError::Network(e.to_string()))?;
        Stream::Tls(Box::new(rustls::StreamOwned::new(conn, tcp)))
    } else {
        Stream::Plain(tcp)
    };
    let (ws, _) = tungstenite::client(req, stream).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(e) => ws_err(e),
        tungstenite::HandshakeError::Interrupted(_) => AiError::Network("handshake interrupted".into()),
    })?;
    ws.get_ref().tcp().set_read_timeout(Some(Duration::from_millis(20)))?;
    Ok(ws)
}

enum Cmd {
    Text(String),
    Close,
}

/// Một phiên nhận dạng realtime qua WebSocket.
pub struct RealtimeSession {
    cmd: Option<Sender<Cmd>>,
    events: Receiver<RtEvent>,
    handle: Option<JoinHandle<()>>,
    resampler: Resampler,
    in_rate: u32,
    pending: Vec<f32>,
}

impl RealtimeSession {
    /// Kết nối, gửi cấu hình phiên và chạy luồng nền. `in_rate`: tần số âm thanh đưa vào `send`.
    pub fn connect(ep: &Endpoint, in_rate: u32, opts: &RealtimeOptions) -> Result<Self, AiError> {
        let url = ws_url(&ep.base_url);
        let mut ws = connect_ws(ep, &url, opts.protocol)?;
        let update = session_update(&ep.model, opts).to_string();
        ws.send(Message::text(update)).map_err(ws_err)?;
        let (ctx, crx) = mpsc::channel::<Cmd>();
        let (etx, erx) = mpsc::channel::<RtEvent>();
        let handle = std::thread::Builder::new()
            .name("ai-realtime".into())
            .spawn(move || worker(ws, crx, etx))
            .map_err(|e| AiError::Network(e.to_string()))?;
        Ok(Self {
            cmd: Some(ctx),
            events: erx,
            handle: Some(handle),
            resampler: Resampler::new(in_rate, RATE),
            in_rate,
            pending: Vec::new(),
        })
    }

    fn push_text(&mut self, v: Value) {
        if let Some(tx) = &self.cmd {
            let _ = tx.send(Cmd::Text(v.to_string()));
        }
    }

    fn send_pending(&mut self, all: bool) {
        while self.pending.len() >= CHUNK || (all && !self.pending.is_empty()) {
            let n = self.pending.len().min(CHUNK);
            let audio = pcm16_base64(&self.pending[..n]);
            self.pending.drain(..n);
            self.push_text(json!({"type": "input_audio_buffer.append", "audio": audio}));
        }
    }

    /// Tần số âm thanh đưa vào.
    pub fn in_rate(&self) -> u32 {
        self.in_rate
    }
}

impl RealtimeStt for RealtimeSession {
    fn send(&mut self, samples: &[f32]) {
        let mut out = Vec::with_capacity(samples.len() * 3 / 2 + 2);
        self.resampler.process(samples, &mut out);
        self.pending.extend_from_slice(&out);
        self.send_pending(false);
    }

    fn commit(&mut self) {
        self.send_pending(true);
        self.push_text(json!({"type": "input_audio_buffer.commit"}));
    }

    fn poll(&mut self) -> Vec<RtEvent> {
        self.events.try_iter().collect()
    }

    fn recv_timeout(&mut self, timeout: Duration) -> Option<RtEvent> {
        self.events.recv_timeout(timeout).ok()
    }

    fn close(&mut self) {
        if let Some(tx) = self.cmd.take() {
            let _ = tx.send(Cmd::Close);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for RealtimeSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// Luồng nền: gửi lệnh trong hàng đợi, đọc sự kiện. Kết thúc khi socket đóng hoặc có lệnh Close.
/// Luôn gửi đúng một sự kiện [`RtEvent::Closed`] trước khi kết thúc.
fn worker(mut ws: WebSocket<Stream>, cmd: Receiver<Cmd>, events: Sender<RtEvent>) {
    // Đã gửi Close (theo yêu cầu) hoặc server đã đóng: chỉ còn đọc nốt tới khi socket đóng hẳn.
    let mut closing: Option<Instant> = None;
    // Lý do đóng bất thường (server tự đóng); None = đóng theo yêu cầu.
    let mut reason: Option<String> = None;
    let finish = |events: &Sender<RtEvent>, r: Option<String>| {
        let _ = events.send(RtEvent::Closed(r));
    };
    loop {
        if closing.is_none() {
            loop {
                match cmd.try_recv() {
                    Ok(Cmd::Text(t)) => {
                        if let Err(e) = ws.send(Message::text(t)) {
                            if !would_block(&e) {
                                return finish(&events, Some(ws_err(e).to_string()));
                            }
                        }
                    }
                    Ok(Cmd::Close) | Err(TryRecvError::Disconnected) => {
                        let _ = ws.close(None);
                        closing = Some(Instant::now());
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
        } else if closing.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
            // Đầu kia không trả khung Close: đóng socket luôn.
            let _ = ws.get_ref().tcp().shutdown(std::net::Shutdown::Both);
            return finish(&events, reason);
        }

        match ws.read() {
            Ok(Message::Text(t)) => {
                if let Ok(v) = serde_json::from_str::<Value>(t.as_str()) {
                    if let Some(ev) = parse_event(&v) {
                        let _ = events.send(ev);
                    }
                }
            }
            Ok(Message::Close(frame)) => {
                if closing.is_none() {
                    // Server tự đóng; tungstenite tự trả khung Close, đọc tiếp tới khi đóng hẳn.
                    let r = frame
                        .map(|f| format!("{} {}", u16::from(f.code), f.reason.as_str()).trim().to_string())
                        .filter(|r| !r.is_empty());
                    reason = Some(r.unwrap_or_else(|| "server closed the connection".into()));
                    closing = Some(Instant::now());
                }
            }
            Ok(_) => {}
            Err(e) if would_block(&e) => {}
            Err(tungstenite::Error::ConnectionClosed) | Err(tungstenite::Error::AlreadyClosed) => {
                let r = if closing.is_some() { reason } else { Some("connection closed".into()) };
                return finish(&events, r);
            }
            Err(e) => {
                let r = if closing.is_some() { reason } else { Some(ws_err(e).to_string()) };
                return finish(&events, r);
            }
        }
    }
}

#[cfg(test)]
pub mod mock {
    //! Máy chủ WebSocket giả cho test: nhận kết nối, ghi lại header + tin nhắn, gửi sự kiện định sẵn.
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Duration;

    use tungstenite::handshake::server::{Request, Response};
    use tungstenite::Message;

    pub struct Received {
        pub path: String,
        pub headers: Vec<(String, String)>,
        pub messages: Vec<serde_json::Value>,
        /// Client đã gửi khung Close.
        pub closed: bool,
    }

    pub struct WsMock {
        pub base: String,
        rx: mpsc::Receiver<Received>,
    }

    impl WsMock {
        pub fn received(&self) -> Received {
            self.rx.recv_timeout(Duration::from_secs(10)).expect("máy chủ giả không nhận được gì")
        }
    }

    /// Sau khi nhận đủ `wait_appends` gói âm thanh, gửi lần lượt `replies`; `close_after`: server tự đóng.
    pub fn serve(wait_appends: usize, replies: Vec<serde_json::Value>, close_after: bool) -> WsMock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let Ok((s, _)) = listener.accept() else { return };
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut path = String::new();
            let mut headers = Vec::new();
            let cb = |req: &Request, resp: Response| {
                path = req.uri().to_string();
                headers = req
                    .headers()
                    .iter()
                    .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
                    .collect();
                Ok(resp)
            };
            let mut ws = tungstenite::accept_hdr(s, cb).expect("handshake");
            let mut messages = Vec::new();
            let mut appends = 0;
            let mut sent = false;
            let mut closed = false;
            loop {
                if !sent && appends >= wait_appends {
                    sent = true;
                    for r in &replies {
                        ws.send(Message::text(r.to_string())).unwrap();
                    }
                    if close_after {
                        let _ = ws.close(None);
                    }
                }
                match ws.read() {
                    Ok(Message::Text(t)) => {
                        let v: serde_json::Value = serde_json::from_str(t.as_str()).unwrap();
                        if v["type"] == "input_audio_buffer.append" {
                            appends += 1;
                        }
                        messages.push(v);
                    }
                    Ok(Message::Close(_)) => closed = !close_after,
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            let _ = tx.send(Received { path, headers, messages, closed });
        });
        WsMock { base, rx }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Adapter;

    fn ep(base: &str, model: &str) -> Endpoint {
        Endpoint {
            adapter: Adapter::OpenAi,
            base_url: base.into(),
            api_key: Some("sk-test".into()),
            model: model.into(),
            ..Default::default()
        }
    }

    #[test]
    fn url_from_base() {
        assert_eq!(ws_url("https://api.openai.com/v1"), "wss://api.openai.com/v1/realtime?intent=transcription");
        assert_eq!(ws_url("http://127.0.0.1:8000/v1/"), "ws://127.0.0.1:8000/v1/realtime?intent=transcription");
        assert_eq!(ws_url("wss://x/v1"), "wss://x/v1/realtime?intent=transcription");
    }

    #[test]
    fn resample_16k_to_24k() {
        let mut r = Resampler::new(16_000, 24_000);
        // 1 giây sóng sin 440 Hz, đưa vào từng mẩu lẻ.
        let input: Vec<f32> = (0..16_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 16_000.0).sin()).collect();
        let mut out = Vec::new();
        for c in input.chunks(333) {
            r.process(c, &mut out);
        }
        // Thiếu tối đa vài mẫu cuối (cần mẫu kế tiếp để nội suy).
        assert!((23_995..=24_000).contains(&out.len()), "len {}", out.len());
        for (j, v) in out.iter().enumerate() {
            let want = (j as f32 * 440.0 * std::f32::consts::TAU / 24_000.0).sin();
            assert!((v - want).abs() < 0.02, "mẫu {j}: {v} vs {want}");
        }
        // Liên tục giữa các lần gọi: kết quả giống hệt gọi một lần.
        let mut r2 = Resampler::new(16_000, 24_000);
        let mut out2 = Vec::new();
        r2.process(&input, &mut out2);
        assert_eq!(out, out2);
        // Cùng tần số: giữ nguyên.
        let mut same = Resampler::new(24_000, 24_000);
        let mut o = Vec::new();
        same.process(&[0.1, 0.2], &mut o);
        assert_eq!(o, vec![0.1, 0.2]);
    }

    #[test]
    fn pcm16_encoding() {
        let b = pcm16_base64(&[0.0, 1.0, -1.0, 2.0, 0.5]);
        let bytes = base64::engine::general_purpose::STANDARD.decode(b).unwrap();
        let v: Vec<i16> = bytes.chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(v, vec![0, 32767, -32767, 32767, 16384]);
    }

    #[test]
    fn session_update_shapes() {
        let o = RealtimeOptions { language: Some("vi".into()), protocol: Protocol::Ga };
        let v = session_update("gpt-4o-transcribe", &o);
        assert_eq!(v["type"], "session.update");
        assert_eq!(v["session"]["type"], "transcription");
        let inp = &v["session"]["audio"]["input"];
        assert_eq!(inp["format"]["type"], "audio/pcm");
        assert_eq!(inp["format"]["rate"], 24000);
        assert_eq!(inp["transcription"]["model"], "gpt-4o-transcribe");
        assert_eq!(inp["transcription"]["language"], "vi");
        assert_eq!(inp["turn_detection"]["type"], "server_vad");

        let b = session_update("", &RealtimeOptions { language: Some("auto".into()), protocol: Protocol::Beta });
        assert_eq!(b["type"], "transcription_session.update");
        assert_eq!(b["session"]["input_audio_format"], "pcm16");
        assert_eq!(b["session"]["input_audio_transcription"]["model"], DEFAULT_MODEL);
        assert!(b["session"]["input_audio_transcription"].get("language").is_none());

        let l = session_update("gpt-live-transcribe", &o);
        let inp = &l["session"]["audio"]["input"];
        assert!(inp["turn_detection"].is_null());
        assert_eq!(inp["transcription"]["languages"], json!(["vi"]));
    }

    #[test]
    fn events_and_errors() {
        let e = parse_event(&json!({"type":"error","error":{"type":"invalid_request_error","code":"invalid_api_key","message":"Incorrect API key"}}));
        assert_eq!(e, Some(RtEvent::Error { code: Some("invalid_api_key".into()), message: "Incorrect API key".into() }));
        let e = parse_event(&json!({"type":"error","error":{"type":"server_error","message":"boom"}}));
        assert_eq!(e, Some(RtEvent::Error { code: Some("server_error".into()), message: "boom".into() }));
        let f = parse_event(&json!({"type":"conversation.item.input_audio_transcription.failed","item_id":"i1","error":{"message":"bad audio"}}));
        assert_eq!(f, Some(RtEvent::Failed { item_id: "i1".into(), message: "bad audio".into() }));
        assert_eq!(parse_event(&json!({"type":"session.updated"})), Some(RtEvent::Ready));
        assert_eq!(parse_event(&json!({"type":"session.created"})), None);
        assert_eq!(parse_event(&json!({"type":"rate_limits.updated"})), None);
        assert_eq!(
            parse_event(&json!({"type":"input_audio_buffer.speech_started","item_id":"i2","audio_start_ms":1500})),
            Some(RtEvent::SpeechStarted { item_id: "i2".into(), ms: 1500 })
        );
    }

    fn collect_until(s: &mut RealtimeSession, done: impl Fn(&RtEvent) -> bool) -> Vec<RtEvent> {
        let mut got = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(ev) = s.recv_timeout(Duration::from_millis(100)) {
                let stop = done(&ev);
                got.push(ev);
                if stop {
                    break;
                }
            }
        }
        got
    }

    #[test]
    fn stream_with_mock_server() {
        let replies = vec![
            json!({"type":"session.updated","session":{}}),
            json!({"type":"input_audio_buffer.speech_started","item_id":"item_1","audio_start_ms":100}),
            json!({"type":"conversation.item.input_audio_transcription.delta","item_id":"item_1","content_index":0,"delta":"Xin "}),
            json!({"type":"conversation.item.input_audio_transcription.delta","item_id":"item_1","content_index":0,"delta":"chào"}),
            json!({"type":"input_audio_buffer.speech_stopped","item_id":"item_1","audio_end_ms":900}),
            json!({"type":"conversation.item.input_audio_transcription.completed","item_id":"item_1","content_index":0,"transcript":"Xin chào."}),
            json!({"type":"error","error":{"type":"invalid_request_error","code":"input_audio_buffer_commit_empty","message":"buffer too small"}}),
        ];
        let m = mock::serve(3, replies, false);
        let opts = RealtimeOptions { language: Some("vi".into()), protocol: Protocol::Ga };
        let mut s = RealtimeSession::connect(&ep(&m.base, "gpt-4o-transcribe"), 16_000, &opts).unwrap();
        // 0.25 s âm thanh 16 kHz -> 6000 mẫu 24 kHz -> 2 gói 2400 + phần dư gửi khi commit.
        let audio: Vec<f32> = (0..4000).map(|i| ((i % 100) as f32 / 100.0) - 0.5).collect();
        s.send(&audio[..1000]);
        s.send(&audio[1000..]);
        s.commit();
        let got = collect_until(&mut s, |e| matches!(e, RtEvent::Error { .. }));
        s.close();
        assert_eq!(
            got,
            vec![
                RtEvent::Ready,
                RtEvent::SpeechStarted { item_id: "item_1".into(), ms: 100 },
                RtEvent::Delta { item_id: "item_1".into(), text: "Xin ".into() },
                RtEvent::Delta { item_id: "item_1".into(), text: "chào".into() },
                RtEvent::SpeechStopped { item_id: "item_1".into(), ms: 900 },
                RtEvent::Completed { item_id: "item_1".into(), text: "Xin chào.".into() },
                RtEvent::Error { code: Some("input_audio_buffer_commit_empty".into()), message: "buffer too small".into() },
            ]
        );

        let r = m.received();
        assert_eq!(r.path, "/v1/realtime?intent=transcription");
        let h = |k: &str| r.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone());
        assert_eq!(h("authorization").as_deref(), Some("Bearer sk-test"));
        assert_eq!(h("openai-beta"), None);
        assert_eq!(r.messages[0]["type"], "session.update");
        assert_eq!(r.messages[0]["session"]["audio"]["input"]["transcription"]["language"], "vi");
        let appends: Vec<_> = r.messages.iter().filter(|m| m["type"] == "input_audio_buffer.append").collect();
        assert_eq!(appends.len(), 3);
        let total: usize = appends
            .iter()
            .map(|a| base64::engine::general_purpose::STANDARD.decode(a["audio"].as_str().unwrap()).unwrap().len() / 2)
            .sum();
        assert!((5995..=6000).contains(&total), "tổng mẫu {total}");
        assert_eq!(r.messages.last().unwrap()["type"], "input_audio_buffer.commit");
        assert!(r.closed, "client phải gửi khung Close");
    }

    #[test]
    fn beta_header_and_server_close() {
        let m = mock::serve(0, vec![json!({"type":"transcription_session.updated"})], true);
        let opts = RealtimeOptions { language: None, protocol: Protocol::Beta };
        let mut s = RealtimeSession::connect(&ep(&m.base, "whisper-1"), 16_000, &opts).unwrap();
        let got = collect_until(&mut s, |e| matches!(e, RtEvent::Closed(_)));
        assert_eq!(got.first(), Some(&RtEvent::Ready));
        assert!(matches!(got.last(), Some(RtEvent::Closed(Some(_)))), "{got:?}");
        s.close();
        let r = m.received();
        let beta = r.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("openai-beta")).map(|(_, v)| v.as_str());
        assert_eq!(beta, Some("realtime=v1"));
        assert_eq!(r.messages[0]["type"], "transcription_session.update");
    }

    #[test]
    fn handshake_http_error_maps_status() {
        // Máy chủ HTTP thường trả 401: bắt tay WebSocket thất bại với mã lỗi đọc được.
        let m = crate::http::mock::serve(401, "application/json", r#"{"error":{"message":"bad key"}}"#);
        let e = RealtimeSession::connect(&ep(&format!("{}/v1", m.base), ""), 16_000, &RealtimeOptions::default())
            .err()
            .expect("phải lỗi");
        assert!(matches!(e, AiError::Http { status: 401, .. }), "{e:?}");
        assert!(e.to_string().contains("bad key"));
    }
}
