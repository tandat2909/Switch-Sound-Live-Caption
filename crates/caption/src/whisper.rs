//! Client tới tiến trình `switch-sound-whisper` (whisper.cpp không chạy chung tiến trình với
//! sherpa-onnx được). Mỗi phiên phụ đề một tiến trình; âm thanh qua stdin, kết quả JSON qua stdout.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::asr::AsrEvent;
use crate::models::{vad_path, SpeechEntry};
use switch_sound_core::{i18n, t};

fn binary() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let p = exe.with_file_name(format!("switch-sound-whisper{}", std::env::consts::EXE_SUFFIX));
        if p.exists() {
            return p;
        }
    }
    PathBuf::from("switch-sound-whisper")
}

/// Một GPU whisper.cpp dùng được (theo `switch-sound-whisper --list-gpus`).
#[derive(Debug, Clone, PartialEq)]
pub struct WhisperGpu {
    /// Số truyền cho `--gpu-device`.
    pub index: i32,
    pub name: String,
    /// Card rời (true) hay tích hợp (false).
    pub discrete: bool,
}

/// Hỏi tiến trình Whisper các GPU nó dùng được (khởi tạo Vulkan, khoảng dưới một giây; không nạp model).
/// Lỗi / không có GPU thì trả danh sách rỗng. Gọi ở luồng nền.
pub fn list_gpus() -> Vec<WhisperGpu> {
    let mut cmd = Command::new(binary());
    crate::no_console(&mut cmd);
    cmd.arg("--list-gpus").stdin(Stdio::null()).stderr(Stdio::null());
    let Ok(out) = cmd.output() else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["t"] == "gpu")
        .filter_map(|v| {
            Some(WhisperGpu {
                index: v["index"].as_i64()? as i32,
                name: v["name"].as_str()?.to_string(),
                discrete: v["discrete"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

enum Msg {
    Ready,
    Speaking(bool),
    /// Câu đang nói dở (tiến trình nhận dạng lại phần câu dở mỗi khoảng 1 s).
    Partial(String),
    Final { text: String, lang: String, start: f64, end: f64 },
    Error(String),
}

pub struct WhisperEngine {
    child: Child,
    stdin: Option<ChildStdin>,
    inbox: Arc<Mutex<Vec<Msg>>>,
    reader: Option<std::thread::JoinHandle<()>>,
    base: SystemTime,
    /// Mốc của mẫu đầu tiên trong tiến trình hiện tại (giây trong tiến trình -> giờ thật).
    proc_base: SystemTime,
}

fn parse(line: &str) -> Option<Msg> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    Some(match v["t"].as_str()? {
        "ready" => Msg::Ready,
        "speaking" => Msg::Speaking(v["on"].as_bool().unwrap_or(false)),
        "partial" => Msg::Partial(v["text"].as_str()?.to_string()),
        "final" => Msg::Final {
            text: v["text"].as_str()?.to_string(),
            lang: v["lang"].as_str().unwrap_or_default().to_string(),
            start: v["start"].as_f64().unwrap_or(0.0),
            end: v["end"].as_f64().unwrap_or(0.0),
        },
        "error" => Msg::Error(v["msg"].as_str().map(str::to_string).unwrap_or_else(|| t!("lỗi"))),
        _ => return None,
    })
}

impl WhisperEngine {
    /// `gpu`: `None` = chạy CPU; `Some(None)` = GPU tự chọn (ưu tiên card rời); `Some(Some(i))` = GPU số `i`.
    pub fn new(entry: &SpeechEntry, gpu: Option<Option<i32>>, threads: i32) -> Result<Self, String> {
        let model = entry.whisper_file().ok_or_else(|| t!("chưa tải model {}", entry.label))?;
        let mut cmd = Command::new(binary());
        crate::no_console(&mut cmd);
        cmd.env(i18n::ENV_LANG, i18n::code(i18n::lang()));
        cmd.arg("--model").arg(&model).arg("--vad").arg(vad_path());
        cmd.arg("--threads").arg(threads.max(1).to_string());
        cmd.arg("--lang").arg(entry.single_lang().unwrap_or("auto"));
        if let Some(dev) = gpu {
            cmd.arg("--gpu");
            if let Some(i) = dev {
                cmd.arg("--gpu-device").arg(i.to_string());
            }
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(match std::env::var_os("SWITCH_SOUND_WHISPER_LOG") {
                Some(p) => std::fs::File::create(p).map(Stdio::from).unwrap_or(Stdio::null()),
                None => Stdio::null(),
            })
            .spawn()
            .map_err(|e| t!("không chạy được switch-sound-whisper: {}", e))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("stdout")?;
        let inbox: Arc<Mutex<Vec<Msg>>> = Arc::default();
        let ib = inbox.clone();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(m) = parse(&line) {
                    ib.lock().unwrap().push(m);
                }
            }
        });
        // Chờ nạp model xong (hoặc báo lỗi).
        let t = Instant::now();
        loop {
            let first = inbox.lock().unwrap().drain(..).next();
            match first {
                Some(Msg::Ready) => break,
                Some(Msg::Error(e)) => return Err(e),
                _ => {}
            }
            if let Ok(Some(st)) = child.try_wait() {
                return Err(t!("tiến trình Whisper thoát ({})", st));
            }
            if t.elapsed() > Duration::from_secs(120) {
                let _ = child.kill();
                return Err(t!("nạp Whisper quá lâu"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let now = SystemTime::now();
        Ok(Self { child, stdin, inbox, reader: Some(reader), base: now, proc_base: now })
    }

    pub fn set_base(&mut self, t: SystemTime) {
        // Tiến trình tính thời gian từ mẫu đầu tiên nó nhận; dời mốc cho khớp.
        self.base = t;
        self.proc_base = t;
    }

    fn at(&self, secs: f64) -> SystemTime {
        self.proc_base + Duration::from_secs_f64(secs.max(0.0))
    }

    fn collect(&mut self) -> Vec<AsrEvent> {
        let msgs: Vec<Msg> = self.inbox.lock().unwrap().drain(..).collect();
        msgs.into_iter()
            .filter_map(|m| match m {
                Msg::Speaking(on) => Some(AsrEvent::Partial(if on { "…".into() } else { String::new() })),
                Msg::Partial(text) => Some(AsrEvent::Partial(format!("{text} …"))),
                Msg::Final { text, lang, start, end } => Some(AsrEvent::Final {
                    text,
                    lang: (!lang.is_empty()).then_some(lang),
                    start: self.at(start),
                    end: self.at(end),
                }),
                _ => None,
            })
            .collect()
    }

    pub fn accept(&mut self, samples: &[f32]) -> Vec<AsrEvent> {
        if let Some(w) = self.stdin.as_mut() {
            let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            if w.write_all(&bytes).is_err() {
                self.stdin = None;
            }
        }
        self.collect()
    }

    /// Nguồn dừng: đóng stdin để tiến trình nhận dạng nốt phần còn lại, chờ tối đa vài giây.
    pub fn flush(&mut self) -> Option<AsrEvent> {
        self.stdin = None;
        let t = Instant::now();
        let mut exited = false;
        while t.elapsed() < Duration::from_secs(20) {
            if let Ok(Some(_)) = self.child.try_wait() {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // Đọc hết các dòng còn lại trước khi gom kết quả.
        if exited {
            if let Some(r) = self.reader.take() {
                let _ = r.join();
            }
        }
        let _ = &self.base;
        self.collect().into_iter().rev().find(|e| matches!(e, AsrEvent::Final { .. }))
    }
}

impl Drop for WhisperEngine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
