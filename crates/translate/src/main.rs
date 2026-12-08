//! switch-sound-translate: tiến trình dịch chạy hoàn toàn trên máy.
//!
//! Giao thức: mỗi dòng stdin là một yêu cầu JSON, mỗi dòng stdout là một kết quả JSON.
//!   → {"id": 1, "text": "Hello world", "src": "en", "tgt": "vi"}
//!   ← {"id": 1, "text": "Xin chào thế giới", "ms": 120}
//!   ← {"id": 1, "error": "..."}
//!
//! Model (thư mục `--models`, mặc định ~/.local/share/switch-sound/models/translate):
//!   opus-mt-<src>-<tgt>/  (Marian, dịch thẳng, nhanh)  – ưu tiên nếu có
//!   m2m100-418m/          (M2M100, ~100 ngôn ngữ)       – dùng cho các cặp còn lại
//!
//! Chế độ đo: `switch-sound-translate --bench en vi < câu.txt`

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use ct2rs::{ComputeType, Config, Translator};
use serde::{Deserialize, Serialize};
use switch_sound_core::{i18n, t};

#[derive(Deserialize)]
struct RegEntry {
    dir: PathBuf,
    kind: String,
    src: Option<String>,
    tgt: Option<String>,
}

#[derive(Deserialize)]
struct Request {
    id: u64,
    text: String,
    src: String,
    tgt: String,
}

#[derive(Serialize)]
struct Response {
    id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    ms: u128,
}

enum Engine {
    /// Marian: một model cho đúng một cặp ngôn ngữ.
    Pair(Translator<ct2rs::tokenizers::auto::Tokenizer>),
    /// M2M100: cần token ngôn ngữ nguồn/đích.
    Multi(Translator<ct2rs::tokenizers::auto::Tokenizer>),
}

struct Engines {
    dir: PathBuf,
    threads: usize,
    loaded: HashMap<String, Engine>,
}

impl Engines {
    fn config(&self) -> Config {
        Config {
            compute_type: ComputeType::INT8,
            num_threads_per_replica: self.threads,
            ..Default::default()
        }
    }

    /// Chọn model cho cặp src -> tgt theo danh mục registry.json (app ghi ra):
    /// ưu tiên model cặp riêng đã cài, rồi model đa ngôn ngữ. Không có danh mục thì dùng tên thư mục cũ.
    fn resolve(&self, src: &str, tgt: &str) -> Option<(PathBuf, bool)> {
        let installed = |d: &Path| d.join("model.bin").exists() && d.join("source.spm").exists();
        if let Ok(text) = std::fs::read_to_string(self.dir.join("registry.json")) {
            if let Ok(list) = serde_json::from_str::<Vec<RegEntry>>(&text) {
                let pair = list.iter().find(|e| {
                    e.kind == "pair" && e.src.as_deref() == Some(src) && e.tgt.as_deref() == Some(tgt) && installed(&e.dir)
                });
                if let Some(e) = pair {
                    return Some((e.dir.clone(), true));
                }
                if let Some(e) = list.iter().find(|e| e.kind == "m2m100" && installed(&e.dir)) {
                    return Some((e.dir.clone(), false));
                }
                return None;
            }
        }
        let pair = self.dir.join(format!("opus-mt-{src}-{tgt}"));
        if installed(&pair) {
            return Some((pair, true));
        }
        let multi = self.dir.join("m2m100-418m");
        installed(&multi).then_some((multi, false))
    }

    /// Nạp (một lần) model phù hợp cho cặp src -> tgt.
    fn get(&mut self, src: &str, tgt: &str) -> Result<&Engine> {
        let Some((path, is_pair)) = self.resolve(src, tgt) else {
            bail!(t!("chưa có model dịch {} → {}", src, tgt));
        };
        let key = path.to_string_lossy().into_owned();
        if !self.loaded.contains_key(&key) {
            let t = Translator::new(&path, &self.config())
                .with_context(|| t!("nạp model {}", path.display()))?;
            let e = if is_pair { Engine::Pair(t) } else { Engine::Multi(t) };
            self.loaded.insert(key.clone(), e);
        }
        Ok(&self.loaded[&key])
    }

    /// Chữ từ nhận dạng giọng nói thường viết thường, không dấu câu: model dịch dễ lặp từ.
    /// Phạt lặp + cấm lặp cụm 3 từ + beam nhỏ cho bản dịch ổn định hơn.
    fn options() -> ct2rs::TranslationOptions<String, String> {
        ct2rs::TranslationOptions {
            beam_size: std::env::var("SS_BEAM").ok().and_then(|v| v.parse().ok()).unwrap_or(3),
            repetition_penalty: std::env::var("SS_REP").ok().and_then(|v| v.parse().ok()).unwrap_or(1.2),
            no_repeat_ngram_size: std::env::var("SS_NGRAM").ok().and_then(|v| v.parse().ok()).unwrap_or(3),
            max_decoding_length: 256,
            ..Default::default()
        }
    }

    fn translate(&mut self, text: &str, src: &str, tgt: &str) -> Result<String> {
        if src == tgt || text.trim().is_empty() {
            return Ok(text.to_string());
        }
        let prepared = prepare(text);
        let text = prepared.as_str();
        let out = match self.get(src, tgt)? {
            Engine::Pair(t) => t.translate_batch(&[text], &Self::options(), None)?,
            Engine::Multi(t) => t.translate_batch_with_source_and_target_prefix(
                &[text],
                &[vec![format!("__{src}__")]],
                &[vec![format!("__{tgt}__")]],
                &Self::options(),
                None,
            )?,
        };
        Ok(out.into_iter().next().map(|(s, _)| s).unwrap_or_default())
    }
}

/// Chữ từ nhận dạng giọng nói: viết hoa đầu câu và thêm dấu chấm cuối.
/// Model dịch được huấn luyện trên văn bản có dấu câu; thiếu dấu chấm sẽ dịch lặp từ.
fn prepare(text: &str) -> String {
    let t = text.trim();
    let mut c = t.chars();
    let mut out = match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => return String::new(),
    };
    let ends = out.chars().last().map(|ch| ".!?。！？…".contains(ch)).unwrap_or(true);
    if !ends {
        out.push('.');
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn prepare_adds_case_and_period() {
        assert_eq!(super::prepare(" hello world "), "Hello world.");
        assert_eq!(super::prepare("Done!"), "Done!");
        assert_eq!(super::prepare("xin chào"), "Xin chào.");
        assert_eq!(super::prepare(""), "");
    }
}

/// Giống `switch_sound_caption::models::translate_dir()` (Linux: ~/.local/share/switch-sound/models/translate).
fn default_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("switch-sound").join("models").join("translate")
}

fn main() -> Result<()> {
    i18n::init_from_env();
    let args: Vec<String> = std::env::args().collect();
    let mut dir = default_dir();
    let mut bench: Option<(String, String)> = None;
    let mut threads = 2;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--models" => {
                dir = PathBuf::from(&args[i + 1]);
                i += 1;
            }
            "--threads" => {
                threads = args[i + 1].parse().unwrap_or(2);
                i += 1;
            }
            "--bench" => {
                bench = Some((args[i + 1].clone(), args[i + 2].clone()));
                i += 2;
            }
            _ => {}
        }
        i += 1;
    }

    let mut engines = Engines { dir, threads, loaded: HashMap::new() };
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();

    if let Some((src, tgt)) = bench {
        for line in stdin.lock().lines().map_while(Result::ok).filter(|l| !l.trim().is_empty()) {
            let t = Instant::now();
            let r = engines.translate(&line, &src, &tgt)?;
            writeln!(out, "[{:>4} ms] {line}\n          → {r}", t.elapsed().as_millis())?;
        }
        return Ok(());
    }

    for line in stdin.lock().lines().map_while(Result::ok) {
        let resp = match serde_json::from_str::<Request>(&line) {
            Ok(req) => {
                let t = Instant::now();
                match engines.translate(&req.text, &req.src, &req.tgt) {
                    Ok(text) => Response { id: req.id, text: Some(text), error: None, ms: t.elapsed().as_millis() },
                    Err(e) => Response { id: req.id, text: None, error: Some(format!("{e:#}")), ms: 0 },
                }
            }
            Err(e) => Response { id: 0, text: None, error: Some(t!("yêu cầu không hợp lệ: {}", e)), ms: 0 },
        };
        writeln!(out, "{}", serde_json::to_string(&resp)?)?;
        out.flush()?;
    }
    Ok(())
}
