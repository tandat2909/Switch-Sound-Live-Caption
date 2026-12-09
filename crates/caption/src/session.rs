//! Một phiên phụ đề cho một luồng: thu âm -> nhận dạng -> (dịch) -> sự kiện cho giao diện.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use switch_sound_core::{t, AudioBackend, Backend};

use crate::asr::{AsrEvent, Transcriber};
use crate::capture::{Capture, CaptureEvent, SOURCE_GONE};
use crate::download;
use crate::models::{self, pick_translation};
use crate::transcript::{Line, Transcript};
use crate::translate;

#[derive(Debug, Clone)]
pub enum Status {
    Downloading { what: String, percent: u32 },
    LoadingModel,
    Listening { device: String },
    SourceGone,
    Error(String),
}

#[derive(Debug, Clone)]
pub enum SessionEvent {
    Status(Status),
    /// Câu đang nói dở.
    Partial(String),
    /// Câu mới đã chốt, ở vị trí `index` trong bản ghi. `translating`: đã gửi đi dịch.
    Line { index: usize, line: Line, translating: bool },
    /// Bản dịch (hoặc thông báo lỗi dịch) cho câu `index`.
    Translation { index: usize, text: String, failed: bool },
}

pub type EventSink = Arc<dyn Fn(SessionEvent) + Send + Sync>;

enum Control {
    SetModel(String),
    SetTranslate(Option<String>),
    /// Thu từ luồng khác (cùng nguồn, VD: tab trình duyệt chuyển bài tạo luồng mới).
    SetStream(u32),
    Stop,
}

pub struct Session {
    ctl: Sender<Control>,
    handle: Option<JoinHandle<()>>,
    transcript: Arc<Mutex<Transcript>>,
}

/// Chỉ tải một model tại một thời điểm (nhiều cửa sổ cùng cần một model).
static DOWNLOAD_LOCK: Mutex<()> = Mutex::new(());

impl Session {
    pub fn start(stream: u32, title: String, model: String, translate_to: Option<String>, sink: EventSink) -> Session {
        let (ctl, rx) = mpsc::channel();
        let transcript = Arc::new(Mutex::new(Transcript::new(title)));
        let tr = transcript.clone();
        let handle = std::thread::Builder::new()
            .name(format!("caption-{stream}"))
            .spawn(move || Worker { stream, model, translate_to, sink, transcript: tr, ctl: rx, pending_model: None }.run())
            .expect("tạo luồng phụ đề");
        Session { ctl, handle: Some(handle), transcript }
    }

    pub fn set_model(&self, m: String) {
        let _ = self.ctl.send(Control::SetModel(m));
    }

    pub fn set_translate(&self, tgt: Option<String>) {
        let _ = self.ctl.send(Control::SetTranslate(tgt));
    }

    pub fn transcript(&self) -> Transcript {
        self.transcript.lock().unwrap().clone()
    }

    pub fn clear(&self) {
        self.transcript.lock().unwrap().lines.clear();
    }

    /// Chuyển sang thu luồng `stream` (giữ nguyên bản ghi và model).
    pub fn set_stream(&self, stream: u32) {
        let _ = self.ctl.send(Control::SetStream(stream));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.ctl.send(Control::Stop);
        if let Some(h) = self.handle.take() {
            // Không chờ: luồng có thể đang tải model; nó sẽ tự thoát khi xong bước hiện tại.
            drop(h);
        }
    }
}

struct Worker {
    /// Đổi model nhận được lúc đang chờ nguồn: nạp khi thu lại.
    pending_model: Option<String>,
    stream: u32,
    model: String,
    translate_to: Option<String>,
    sink: EventSink,
    transcript: Arc<Mutex<Transcript>>,
    ctl: Receiver<Control>,
}

/// Thiết bị luồng đang phát ra: (monitor source, tên thiết bị). None = luồng không còn.
fn locate(stream: u32) -> Option<(String, String)> {
    let mut be = Backend::connect("switch-sound-caption").ok()?;
    let s = be.streams().ok()?.into_iter().find(|s| s.index == stream)?;
    let d = be.devices().ok()?.into_iter().find(|d| d.index == s.device_index)?;
    let label = if d.is_combo() { t!("nhiều thiết bị") } else { d.short_label() };
    Some((d.monitor_source, label))
}

impl Worker {
    fn emit(&self, e: SessionEvent) {
        (self.sink)(e);
    }

    fn status(&self, s: Status) {
        self.emit(SessionEvent::Status(s));
    }

    /// Tải model nhận dạng nếu chưa có, rồi nạp.
    fn transcriber(&self, model: &str) -> Result<Transcriber, String> {
        let entry = models::speech(model).ok_or_else(|| t!("không có model '{}'", model))?;
        if !entry.is_installed() {
            let _g = DOWNLOAD_LOCK.lock().unwrap();
            let what = format!("model {} ({} MB)", entry.label, entry.size_mb);
            let mut last = u32::MAX;
            download::speech(&entry, &mut |done, total| {
                let pct = if total > 0 { (done * 100 / total) as u32 } else { 0 };
                if pct != last {
                    last = pct;
                    self.status(Status::Downloading { what: what.clone(), percent: pct });
                }
            })?;
        }
        if entry.engine == models::Engine::Whisper && !models::vad_path().exists() {
            let _g = DOWNLOAD_LOCK.lock().unwrap();
            download::file(models::VAD_URL, &models::vad_path())?;
        }
        if entry.engine() == models::Engine::ZipformerOffline && !models::silero_onnx_path().exists() {
            let _g = DOWNLOAD_LOCK.lock().unwrap();
            download::file(models::SILERO_ONNX_URL, &models::silero_onnx_path())?;
        }
        self.status(Status::LoadingModel);
        Transcriber::new(model)
    }

    fn run(mut self) {
        let (atx, arx) = mpsc::channel::<CaptureEvent>();
        // Thu âm trước: âm thanh trong lúc tải/nạp model được giữ lại, không mất.
        let (monitor, device) = match locate(self.stream) {
            Some(l) => l,
            None => {
                self.status(Status::SourceGone);
                match self.wait_source() {
                    Some(l) => l,
                    None => return,
                }
            }
        };
        let mut capture = Some(Capture::start(self.stream, monitor, atx.clone()));
        let capture_started = std::time::SystemTime::now();

        let mut tr = match self.transcriber(&self.model.clone()) {
            Ok(mut t) => {
                // Âm thanh đệm trong lúc tải/nạp model được tính thời gian từ lúc bắt đầu thu.
                t.set_base(capture_started);
                t
            }
            Err(e) => {
                self.status(Status::Error(e));
                return self.idle();
            }
        };
        self.status(Status::Listening { device });

        loop {
            let ctl = match self.pending_model.take() {
                Some(m) => Ok(Control::SetModel(m)),
                None => self.ctl.try_recv(),
            };
            match ctl {
                Ok(Control::Stop) | Err(mpsc::TryRecvError::Disconnected) => return,
                Ok(Control::SetTranslate(t)) => self.translate_to = t,
                Ok(Control::SetModel(m)) if m != self.model => {
                    if let Some(ev) = tr.flush() {
                        self.on_asr(ev);
                    }
                    self.model = m.clone();
                    match self.transcriber(&m) {
                        Ok(mut t) => {
                            t.rebase_now();
                            tr = t;
                        }
                        Err(e) => {
                            self.status(Status::Error(e));
                            return self.idle();
                        }
                    }
                    if let Some((_, dev)) = locate(self.stream) {
                        self.status(Status::Listening { device: dev });
                    }
                }
                Ok(Control::SetModel(_)) => {}
                Ok(Control::SetStream(st)) if st != self.stream => {
                    if let Some(ev) = tr.flush() {
                        self.on_asr(ev);
                    }
                    drop(capture.take());
                    self.stream = st;
                    let loc = match locate(st) {
                        Some(l) => Some(l),
                        None => {
                            self.status(Status::SourceGone);
                            self.wait_source()
                        }
                    };
                    let Some((monitor, device)) = loc else { return };
                    capture = Some(Capture::start(self.stream, monitor, atx.clone()));
                    tr.rebase_now();
                    self.status(Status::Listening { device });
                }
                Ok(Control::SetStream(_)) => {}
                Err(mpsc::TryRecvError::Empty) => {}
            }

            match arx.recv_timeout(Duration::from_millis(100)) {
                Ok(CaptureEvent::Audio(a)) => {
                    for ev in tr.accept(&a) {
                        self.on_asr(ev);
                    }
                }
                Ok(CaptureEvent::Ended(reason)) => {
                    if let Some(ev) = tr.flush() {
                        self.on_asr(ev);
                    }
                    drop(capture.take()); // dừng hẳn lần thu cũ trước khi thu lại
                    // Luồng chỉ bị chuyển thiết bị: thu tiếp từ thiết bị mới.
                    match locate(self.stream) {
                        Some((monitor, device)) => {
                            capture = Some(Capture::start(self.stream, monitor, atx.clone()));
                            tr.rebase_now();
                            self.status(Status::Listening { device });
                        }
                        None => {
                            self.emit(SessionEvent::Partial(String::new()));
                            self.status(if reason == SOURCE_GONE { Status::SourceGone } else { Status::Error(reason) });
                            // Chờ nguồn quay lại (luồng mới của cùng tab), phụ đề cũ vẫn giữ.
                            let Some((monitor, device)) = self.wait_source() else { return };
                            capture = Some(Capture::start(self.stream, monitor, atx.clone()));
                            tr.rebase_now();
                            self.status(Status::Listening { device });
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    for ev in tr.poll() {
                        self.on_asr(ev);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Nguồn đã dừng: giữ bản ghi, chờ luồng mới (`SetStream`) hoặc lệnh dừng.
    /// Trả về thiết bị của luồng mới, `None` nếu phải dừng.
    fn wait_source(&mut self) -> Option<(String, String)> {
        loop {
            match self.ctl.recv() {
                Ok(Control::Stop) | Err(_) => return None,
                Ok(Control::SetTranslate(t)) => self.translate_to = t,
                Ok(Control::SetModel(m)) => self.pending_model = Some(m),
                Ok(Control::SetStream(st)) => {
                    self.stream = st;
                    if let Some(l) = locate(st) {
                        return Some(l);
                    }
                }
            }
        }
    }

    /// Nguồn đã dừng: giữ bản ghi, chờ lệnh dừng.
    fn idle(self) {
        while let Ok(c) = self.ctl.recv() {
            if let Control::Stop = c {
                return;
            }
        }
    }

    fn on_asr(&self, ev: AsrEvent) {
        match ev {
            AsrEvent::Partial(p) => self.emit(SessionEvent::Partial(p)),
            AsrEvent::Final { text, lang, start, end } => {
                // Model một ngôn ngữ > thẻ của model > đoán theo chữ viết > ngôn ngữ đầu tiên của model.
                let entry = models::speech(&self.model);
                let lang = match entry.as_ref().and_then(|e| e.single_lang().map(str::to_string)) {
                    Some(l) => l,
                    None => lang
                        .or_else(|| crate::asr::guess_lang(&text).map(str::to_string))
                        .unwrap_or_else(|| entry.map(|e| e.default_lang()).unwrap_or_else(|| "vi".into())),
                };
                let line = Line { start, end, lang: lang.clone(), text: text.clone(), translation: None };
                let index = {
                    let mut t = self.transcript.lock().unwrap();
                    t.lines.push(line.clone());
                    t.lines.len() - 1
                };
                let tgt = self.translate_to.clone().filter(|t| *t != lang);
                self.emit(SessionEvent::Partial(String::new()));
                self.emit(SessionEvent::Line { index, line, translating: tgt.is_some() });
                if let Some(tgt) = tgt {
                    self.request_translation(index, text, lang, tgt);
                }
            }
        }
    }

    fn request_translation(&self, index: usize, text: String, src: String, tgt: String) {
        // Đã chọn dịch bằng AI API: gửi câu kèm vài câu trước làm ngữ cảnh.
        if let Some(route) = crate::ai_bridge::get().translate {
            let context: Vec<String> = {
                let t = self.transcript.lock().unwrap();
                let from = index.saturating_sub(4);
                t.lines[from..index.min(t.lines.len())].iter().map(|l| l.text.clone()).collect()
            };
            let sink = self.sink.clone();
            let transcript = self.transcript.clone();
            std::thread::spawn(move || {
                let r = switch_sound_ai::translate::translate(&route.endpoint, &text, Some(&src), &tgt, &context, None);
                let (text, failed) = match r {
                    Ok(t) => {
                        if let Some(l) = transcript.lock().unwrap().lines.get_mut(index) {
                            l.translation = Some(t.clone());
                        }
                        (t, false)
                    }
                    Err(e) => (e.to_string(), true),
                };
                sink(SessionEvent::Translation { index, text, failed });
            });
            return;
        }
        let Some(m) = pick_translation(&src, &tgt, true).or_else(|| pick_translation(&src, &tgt, false)) else {
            self.emit(SessionEvent::Translation {
                index,
                text: t!("chưa có model dịch {} → {}", src, tgt),
                failed: true,
            });
            return;
        };
        if !m.is_installed() {
            let _g = DOWNLOAD_LOCK.lock().unwrap();
            let what = format!("{} ({} MB)", m.label, m.size_mb);
            let mut last = u32::MAX;
            let r = download::translation(&m, &mut |done, total| {
                let pct = if total > 0 { (done * 100 / total) as u32 } else { 0 };
                if pct != last {
                    last = pct;
                    self.status(Status::Downloading { what: what.clone(), percent: pct });
                }
            });
            if let Err(e) = r {
                self.emit(SessionEvent::Translation { index, text: e, failed: true });
                return;
            }
            if let Some((_, dev)) = locate(self.stream) {
                self.status(Status::Listening { device: dev });
            }
        }
        let sink = self.sink.clone();
        let transcript = self.transcript.clone();
        translate::global().translate(&text, &src, &tgt, move |r| {
            let (text, failed) = match r {
                Ok(t) => {
                    if let Some(l) = transcript.lock().unwrap().lines.get_mut(index) {
                        l.translation = Some(t.clone());
                    }
                    (t, false)
                }
                Err(e) => (e, true),
            };
            sink(SessionEvent::Translation { index, text, failed });
        });
    }
}
