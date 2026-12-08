//! Tải model về máy (một lần), có báo tiến độ. Ghi vào thư mục tạm rồi đổi tên khi xong,
//! nên tải dở / mất mạng không để lại model hỏng.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::models::{is_speech_dir, SpeechEntry, Source, TranslationEntry};
use switch_sound_core::t;

/// Báo tiến độ: (đã tải, tổng) tính theo byte; tổng = 0 nếu không biết.
pub type Progress<'a> = &'a mut dyn FnMut(u64, u64);

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().user_agent("switch-sound").build()
}

struct Counting<'a, R> {
    inner: R,
    done: u64,
    total: u64,
    progress: Progress<'a>,
}

impl<R: Read> Read for Counting<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.done += n as u64;
        (self.progress)(self.done, self.total);
        Ok(n)
    }
}

fn get(url: &str) -> Result<(Box<dyn Read + Send + Sync>, u64), String> {
    let resp = agent().get(url).call().map_err(|e| t!("tải {}: {}", url, e))?;
    let total = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
    Ok((resp.into_reader(), total))
}

fn tmp_for(dest: &Path) -> PathBuf {
    dest.with_extension("download")
}

/// Tìm thư mục model trong cây vừa giải nén (gói thường có một thư mục con).
fn find_dir(root: &Path, ok: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    if ok(root) {
        return Some(root.to_path_buf());
    }
    for e in fs::read_dir(root).ok()?.flatten() {
        if e.path().is_dir() {
            if let Some(p) = find_dir(&e.path(), ok) {
                return Some(p);
            }
        }
    }
    None
}

/// Tải gói .tar.bz2 / .tar.gz / .tgz, giải nén, rồi chuyển thư mục model vào `dest`.
fn archive(url: &str, dest: &Path, ok: &dyn Fn(&Path) -> bool, progress: Progress) -> Result<(), String> {
    let tmp = tmp_for(dest);
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let (reader, total) = get(url)?;
    let counting = Counting { inner: reader, done: 0, total, progress };
    let lower = url.to_lowercase();
    let unpacked = if lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") {
        tar::Archive::new(bzip2::read::BzDecoder::new(counting)).unpack(&tmp)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        tar::Archive::new(flate2::read::GzDecoder::new(counting)).unpack(&tmp)
    } else if lower.ends_with(".tar") {
        tar::Archive::new(counting).unpack(&tmp)
    } else {
        return Err(t!("chỉ hỗ trợ gói .tar.bz2, .tar.gz hoặc .tar"));
    };
    unpacked.map_err(|e| t!("giải nén: {}", e))?;
    let found = find_dir(&tmp, ok).ok_or_else(|| t!("gói tải về không chứa model hợp lệ"))?;
    let _ = fs::remove_dir_all(dest);
    fs::create_dir_all(dest.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
    fs::rename(&found, dest).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&tmp);
    Ok(())
}

/// Tải từng file của một repo Hugging Face vào `dest`.
fn hf(repo: &str, files: &[String], dest: &Path, size_hint: u64, progress: Progress) -> Result<(), String> {
    let tmp = tmp_for(dest);
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let mut done = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    for f in files {
        let (mut r, _) = get(&format!("https://huggingface.co/{repo}/resolve/main/{f}"))?;
        // File trong thư mục con của repo (VD: "int8/encoder.int8.onnx") được lưu thẳng vào thư mục model.
        let name = Path::new(f).file_name().map(|n| n.to_os_string()).unwrap_or_else(|| f.into());
        let mut out = fs::File::create(tmp.join(name)).map_err(|e| e.to_string())?;
        loop {
            let n = r.read(&mut buf).map_err(|e| t!("tải {}: {}", f, e))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            done += n as u64;
            progress(done.min(size_hint.max(done)), size_hint.max(done));
        }
    }
    let _ = fs::remove_dir_all(dest);
    fs::rename(&tmp, dest).map_err(|e| e.to_string())
}

/// M2M100 / các model sentencepiece một file: tạo source.spm / target.spm.
fn ensure_spm(dir: &Path) -> Result<(), String> {
    if dir.join("source.spm").exists() {
        return Ok(());
    }
    for name in ["sentencepiece.bpe.model", "spiece.model", "sentencepiece.model"] {
        let p = dir.join(name);
        if p.exists() {
            fs::copy(&p, dir.join("source.spm")).map_err(|e| e.to_string())?;
            fs::copy(&p, dir.join("target.spm")).map_err(|e| e.to_string())?;
            return Ok(());
        }
    }
    Ok(())
}

pub fn speech(m: &SpeechEntry, progress: Progress) -> Result<(), String> {
    if m.is_installed() {
        return Ok(());
    }
    let dest = m.path();
    match &m.source {
        Source::Local { path } => return Err(t!("thư mục {} không chứa model nhận dạng hợp lệ", path)),
        Source::Archive { url } => archive(url, &dest, &is_speech_dir, progress)?,
        Source::Hf { repo, files } => hf(repo, files, &dest, m.size_mb as u64 * 1_000_000, progress)?,
        Source::File { url } => file_progress(url, &dest, progress)?,
    }
    if m.is_installed() { Ok(()) } else { Err(t!("model nhận dạng thiếu file (cần tokens.txt, encoder/decoder/joiner .onnx)")) }
}

pub fn translation(m: &TranslationEntry, progress: Progress) -> Result<(), String> {
    if m.is_installed() {
        return Ok(());
    }
    let dest = m.path();
    let ok = |p: &Path| p.join("model.bin").exists();
    match &m.source {
        Source::Local { path } => {
            ensure_spm(Path::new(path))?;
            if !m.is_installed() {
                return Err(t!("thư mục {} không phải model CTranslate2 (cần model.bin + sentencepiece)", path));
            }
            return Ok(());
        }
        Source::Archive { url } => archive(url, &dest, &ok, progress)?,
        Source::Hf { repo, files } => hf(repo, files, &dest, m.size_mb as u64 * 1_000_000, progress)?,
        Source::File { .. } => return Err(t!("model dịch cần repo Hugging Face, gói nén hoặc thư mục")),
    }
    ensure_spm(&dest)?;
    if m.is_installed() { Ok(()) } else { Err(t!("model dịch thiếu file (cần model.bin, source.spm/target.spm)")) }
}

/// Xoá file model đã tải (không đụng tới thư mục Local của người dùng).
pub fn remove_files(source: &Source, path: &Path) -> Result<(), String> {
    if matches!(source, Source::Local { .. }) {
        return Ok(());
    }
    if path.starts_with(crate::models::models_dir()) && path.exists() {
        fs::remove_dir_all(path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Danh sách file của một repo Hugging Face (dùng khi người dùng thêm model dịch từ repo).
pub fn hf_list_files(repo: &str) -> Result<(Vec<String>, u64), String> {
    let body = agent()
        .get(&format!("https://huggingface.co/api/models/{repo}?blobs=true"))
        .call()
        .map_err(|e| t!("không đọc được repo {}: {}", repo, e))?
        .into_string()
        .map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    let mut size = 0u64;
    for s in v["siblings"].as_array().cloned().unwrap_or_default() {
        let name = s["rfilename"].as_str().unwrap_or_default().to_string();
        let keep = name == "model.bin"
            || name.ends_with(".json")
            || name.ends_with(".spm")
            || name.ends_with(".model");
        if keep && !name.contains('/') {
            size += s["size"].as_u64().unwrap_or(0);
            files.push(name);
        }
    }
    if !files.iter().any(|f| f == "model.bin") {
        return Err(t!("repo {} không có model.bin (cần model định dạng CTranslate2)", repo));
    }
    Ok((files, size))
}

/// Tải một file đơn lẻ (VD: model VAD).
pub fn file(url: &str, dest: &Path) -> Result<(), String> {
    let (mut r, _) = get(url)?;
    let tmp = dest.with_extension("download");
    fs::create_dir_all(dest.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
    let mut out = fs::File::create(&tmp).map_err(|e| e.to_string())?;
    io::copy(&mut r, &mut out).map_err(|e| e.to_string())?;
    fs::rename(&tmp, dest).map_err(|e| e.to_string())
}

/// Tải một file qua URL vào thư mục `dir` (giữ tên file), có báo tiến độ.
fn file_progress(url: &str, dir: &Path, progress: Progress) -> Result<(), String> {
    let name = url.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("model.bin");
    let name = name.split('?').next().unwrap_or(name);
    let tmp = tmp_for(dir);
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let (reader, total) = get(url)?;
    let mut counting = Counting { inner: reader, done: 0, total, progress };
    let mut out = fs::File::create(tmp.join(name)).map_err(|e| e.to_string())?;
    io::copy(&mut counting, &mut out).map_err(|e| t!("tải {}: {}", name, e))?;
    let _ = fs::remove_dir_all(dir);
    fs::rename(&tmp, dir).map_err(|e| e.to_string())
}
