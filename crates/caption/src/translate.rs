//! Client tới tiến trình dịch `switch-sound-translate` (chạy riêng vì CTranslate2/sentencepiece
//! và sherpa-onnx không liên kết chung được). Một tiến trình dùng chung cho mọi cửa sổ phụ đề.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Deserialize;
use switch_sound_core::{i18n, t};

type Callback = Box<dyn FnOnce(Result<String, String>) + Send>;

struct Inner {
    child: Child,
    stdin: ChildStdin,
}

pub struct Translator {
    inner: Mutex<Option<Inner>>,
    pending: Arc<Mutex<HashMap<u64, Callback>>>,
    next_id: AtomicU64,
}

#[derive(Deserialize)]
struct Resp {
    id: u64,
    text: Option<String>,
    error: Option<String>,
}

/// Tìm binary cạnh file chạy hiện tại (gói .deb: /usr/bin), rồi tới PATH.
fn binary() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let p = exe.with_file_name(format!("switch-sound-translate{}", std::env::consts::EXE_SUFFIX));
        if p.exists() {
            return p;
        }
    }
    PathBuf::from("switch-sound-translate")
}

pub fn global() -> &'static Translator {
    static T: OnceLock<Translator> = OnceLock::new();
    T.get_or_init(|| Translator {
        inner: Mutex::new(None),
        pending: Arc::new(Mutex::new(HashMap::new())),
        next_id: AtomicU64::new(1),
    })
}

impl Translator {
    fn ensure_started(&self, guard: &mut Option<Inner>) -> Result<(), String> {
        if let Some(inner) = guard.as_mut() {
            if inner.child.try_wait().map(|s| s.is_none()).unwrap_or(false) {
                return Ok(());
            }
        }
        let mut child = crate::no_console(&mut Command::new(binary()))
            .env(i18n::ENV_LANG, i18n::code(i18n::lang()))
            .arg("--models")
            .arg(crate::models::translate_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| t!("không chạy được switch-sound-translate: {}", e))?;
        let stdin = child.stdin.take().ok_or("stdin")?;
        let stdout = child.stdout.take().ok_or("stdout")?;
        let pending = self.pending.clone();
        std::thread::Builder::new()
            .name("translate-reader".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    let Ok(r) = serde_json::from_str::<Resp>(&line) else { continue };
                    let cb = pending.lock().unwrap().remove(&r.id);
                    if let Some(cb) = cb {
                        cb(match (r.text, r.error) {
                            (Some(t), _) => Ok(t),
                            (None, e) => Err(e.unwrap_or_else(|| t!("lỗi dịch"))),
                        });
                    }
                }
                // Tiến trình dịch thoát: báo lỗi cho các yêu cầu còn chờ.
                for (_, cb) in pending.lock().unwrap().drain() {
                    cb(Err(t!("tiến trình dịch đã dừng")));
                }
            })
            .map_err(|e| e.to_string())?;
        *guard = Some(Inner { child, stdin });
        Ok(())
    }

    /// Gửi yêu cầu dịch; `done` được gọi (ở luồng khác) khi có kết quả.
    pub fn translate(&self, text: &str, src: &str, tgt: &str, done: impl FnOnce(Result<String, String>) + Send + 'static) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = serde_json::json!({ "id": id, "text": text, "src": src, "tgt": tgt }).to_string();
        let mut guard = self.inner.lock().unwrap();
        if let Err(e) = self.ensure_started(&mut guard) {
            drop(guard);
            done(Err(e));
            return;
        }
        self.pending.lock().unwrap().insert(id, Box::new(done));
        let ok = guard
            .as_mut()
            .map(|i| writeln!(i.stdin, "{req}").and_then(|_| i.stdin.flush()).is_ok())
            .unwrap_or(false);
        if !ok {
            *guard = None;
            if let Some(cb) = self.pending.lock().unwrap().remove(&id) {
                cb(Err(t!("không gửi được yêu cầu dịch")));
            }
        }
    }
}

impl Drop for Translator {
    fn drop(&mut self) {
        if let Some(mut i) = self.inner.lock().unwrap().take() {
            let _ = i.child.kill();
        }
    }
}
