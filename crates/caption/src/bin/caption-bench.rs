//! Đo tốc độ / độ chính xác các model nhận dạng trên máy hiện tại.
//!   caption-bench online  <thư-mục-model> <file.wav>...   (streaming transducer)
//!   caption-bench offline <thư-mục-model> <file.wav>...   (transducer theo câu)
use std::path::Path;
use std::time::Instant;

use sherpa_onnx::*;

fn pick(dir: &Path, prefix: &str) -> Option<String> {
    let mut files: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    files.sort();
    let matches: Vec<_> = files
        .iter()
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy();
            n.starts_with(prefix) && n.ends_with(".onnx")
        })
        .collect();
    // ưu tiên bản int8 nếu có
    matches
        .iter()
        .find(|p| p.to_string_lossy().contains("int8"))
        .or(matches.first())
        .map(|p| p.to_string_lossy().into_owned())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (mode, dir) = (args[1].as_str(), Path::new(&args[2]));
    let threads: i32 = std::env::var("THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
    let tokens = Some(dir.join("tokens.txt").to_string_lossy().into_owned());
    let (enc, dec, join) = (pick(dir, "encoder"), pick(dir, "decoder"), pick(dir, "joiner"));
    println!("model: {} (threads={threads})", dir.file_name().unwrap().to_string_lossy());
    println!("  enc={:?}", enc.as_deref().map(|p| Path::new(p).file_name().unwrap().to_owned()));

    let t0 = Instant::now();
    match mode {
        "online" => {
            let mut cfg = OnlineRecognizerConfig::default();
            cfg.model_config.transducer = OnlineTransducerModelConfig { encoder: enc, decoder: dec, joiner: join };
            cfg.model_config.tokens = tokens;
            cfg.model_config.num_threads = threads;
            cfg.decoding_method = Some("greedy_search".into());
            cfg.enable_endpoint = true;
            cfg.rule1_min_trailing_silence = 2.4;
            cfg.rule2_min_trailing_silence = 0.8;
            cfg.rule3_min_utterance_length = 20.0;
            let rec = OnlineRecognizer::create(&cfg).expect("tạo recognizer");
            println!("  nạp model: {:.2}s", t0.elapsed().as_secs_f32());
            for wav in &args[3..] {
                let w = Wave::read(wav).expect("đọc wav");
                let dur = w.num_samples() as f32 / w.sample_rate() as f32;
                let s = rec.create_stream();
                let chunk = (w.sample_rate() / 10) as usize; // 100 ms
                let t = Instant::now();
                let mut first_text = None;
                let mut text = String::new();
                for (i, c) in w.samples().chunks(chunk).enumerate() {
                    s.accept_waveform(w.sample_rate(), c);
                    while rec.is_ready(&s) {
                        rec.decode(&s);
                    }
                    let r = rec.get_result(&s).map(|r| r.text).unwrap_or_default();
                    if first_text.is_none() && !r.trim().is_empty() {
                        first_text = Some((i + 1) as f32 * 0.1);
                    }
                    if rec.is_endpoint(&s) {
                        if !r.trim().is_empty() {
                            text.push_str(r.trim());
                            text.push_str(" | ");
                        }
                        rec.reset(&s);
                    }
                }
                s.accept_waveform(w.sample_rate(), &vec![0.0; (w.sample_rate() as f32 * 0.6) as usize]);
                s.input_finished();
                while rec.is_ready(&s) {
                    rec.decode(&s);
                }
                text.push_str(rec.get_result(&s).map(|r| r.text).unwrap_or_default().trim());
                let el = t.elapsed().as_secs_f32();
                println!(
                    "  {}: {:.1}s âm thanh, xử lý {:.2}s, RTF {:.3}, chữ đầu tiên sau {:.1}s\n    → {}",
                    Path::new(wav).file_name().unwrap().to_string_lossy(),
                    dur, el, el / dur, first_text.unwrap_or(-1.0), text
                );
            }
        }
        "offline" => {
            let mut cfg = OfflineRecognizerConfig::default();
            cfg.model_config.transducer = OfflineTransducerModelConfig { encoder: enc, decoder: dec, joiner: join };
            cfg.model_config.tokens = tokens;
            cfg.model_config.num_threads = threads;
            cfg.decoding_method = Some("greedy_search".into());
            let rec = OfflineRecognizer::create(&cfg).expect("tạo recognizer");
            println!("  nạp model: {:.2}s", t0.elapsed().as_secs_f32());
            for wav in &args[3..] {
                let w = Wave::read(wav).expect("đọc wav");
                let dur = w.num_samples() as f32 / w.sample_rate() as f32;
                let t = Instant::now();
                let s = rec.create_stream();
                s.accept_waveform(w.sample_rate(), w.samples());
                rec.decode(&s);
                let text = s.get_result().map(|r| r.text).unwrap_or_default();
                let el = t.elapsed().as_secs_f32();
                println!(
                    "  {}: {:.1}s âm thanh, xử lý {:.2}s, RTF {:.3}\n    → {}",
                    Path::new(wav).file_name().unwrap().to_string_lossy(),
                    dur, el, el / dur, text.trim()
                );
            }
        }
        // caption-bench live <sink-input> en|multi : thu âm thật từ một luồng và in phụ đề
        "live" => {
            use switch_sound_caption::{asr::{AsrEvent, Transcriber}, capture::{Capture, CaptureEvent}};
            let idx: u32 = args[2].parse().expect("index luồng");
            switch_sound_caption::models::migrate_old_layout();
            if let Ok(dev) = std::env::var("DEVICE") {
                switch_sound_caption::asr::set_compute(switch_sound_caption::asr::Compute { threads: 4, provider: dev, gpu_device: None });
            }
            let model = args.get(3).cloned().unwrap_or_else(|| "multi".into());
            // STT_CHAT_URL=http://127.0.0.1:8080/v1 + model "ai-api": nhận dạng qua llama.cpp server
            // (model nghe được, gửi âm thanh qua /chat/completions).
            if let Ok(url) = std::env::var("STT_CHAT_URL") {
                let endpoint = switch_sound_ai::Endpoint {
                    adapter: switch_sound_ai::Adapter::OpenAi,
                    base_url: url,
                    stt_chat: true,
                    ..Default::default()
                };
                switch_sound_caption::ai_bridge::set(switch_sound_caption::ai_bridge::Routes {
                    stt: Some(switch_sound_caption::ai_bridge::Route { name: "llama.cpp".into(), endpoint }),
                    // STT_LANG=vi: báo trước ngôn ngữ nói (như ô "Ngôn ngữ nói" trong app).
                    stt_lang: std::env::var("STT_LANG").ok(),
                    ..Default::default()
                });
            }
            use switch_sound_core::AudioBackend;
            let mut be = switch_sound_core::Backend::connect("caption-bench").expect("kết nối");
            let streams = be.streams().unwrap();
            let st = streams.iter().find(|s| s.index == idx).expect("không có luồng này");
            let dev = be.devices().unwrap().into_iter().find(|d| d.index == st.device_index).expect("thiết bị");
            println!("Thu âm luồng #{idx} ({}) từ {}", st.display_name(), dev.monitor_source);
            // Thu âm trước, nạp model sau: âm thanh trong lúc nạp nằm chờ trong channel, không bị mất.
            let (tx, rx) = std::sync::mpsc::channel();
            let _cap = Capture::start(idx, dev.monitor_source.clone(), tx);
            let cap_start = std::time::SystemTime::now();
            let mut tr = Transcriber::new(&model).expect("nạp model");
            tr.set_base(cap_start);
            println!("nạp model: {:.2}s", t0.elapsed().as_secs_f32());
            let start = Instant::now();
            let mut audio = 0usize;
            let mut dumped: Vec<f32> = Vec::new();
            let mut busy = std::time::Duration::ZERO;
            while let Ok(ev) = rx.recv() {
                match ev {
                    CaptureEvent::Audio(a) => {
                        audio += a.len();
                        dumped.extend_from_slice(&a);
                        let t = Instant::now();
                        let evs = tr.accept(&a);
                        busy += t.elapsed();
                        for e in evs {
                            match e {
                                AsrEvent::Partial(p) if !p.is_empty() => println!("  [{:5.1}s] … {p}", start.elapsed().as_secs_f32()),
                                AsrEvent::Final { text, start: s0, end: s1, .. } => println!(
                                    "  [{:5.1}s] ✔ ({:.1}s → {:.1}s) {text}",
                                    start.elapsed().as_secs_f32(),
                                    s0.duration_since(cap_start).unwrap_or_default().as_secs_f32(),
                                    s1.duration_since(cap_start).unwrap_or_default().as_secs_f32()
                                ),
                                _ => {}
                            }
                        }
                        // LIMIT=<giây>: thu đủ chừng này thì dừng (để DUMP lưu được file khi app vẫn đang phát).
                        let limit = std::env::var("LIMIT").ok().and_then(|v| v.parse::<f32>().ok());
                        if limit.is_some_and(|l| audio as f32 / 16000.0 >= l) {
                            if let Some(AsrEvent::Final { text, .. }) = tr.flush() {
                                println!("  [{:5.1}s] ✔ {text}", start.elapsed().as_secs_f32());
                            }
                            break;
                        }
                    }
                    CaptureEvent::Ended(r) => {
                        if let Some(AsrEvent::Final { text, .. }) = tr.flush() {
                            println!("  [{:5.1}s] ✔ {text}", start.elapsed().as_secs_f32());
                        }
                        println!("kết thúc: {r}");
                        break;
                    }
                }
            }
            if let Ok(path) = std::env::var("DUMP") {
                sherpa_onnx::write(&path, &dumped, 16000);
            }
            let secs = audio as f32 / 16000.0;
            println!("thu {secs:.1}s âm thanh, CPU nhận dạng {:.2}s (RTF {:.3})", busy.as_secs_f32(), busy.as_secs_f32() / secs.max(0.01));
        }
        // caption-bench whisper <id> <file.wav> : chỉ nạp Whisper (+VAD), không thu âm
        "whisper" => {
            switch_sound_caption::models::migrate_old_layout();
            if let Ok(dev) = std::env::var("DEVICE") {
                switch_sound_caption::asr::set_compute(switch_sound_caption::asr::Compute { threads: 4, provider: dev, gpu_device: None });
            }
            eprintln!("[1] tạo Transcriber");
            let mut tr = switch_sound_caption::asr::Transcriber::new(&args[2]).expect("nạp");
            eprintln!("[2] đã nạp");
            let w = Wave::read(&args[3]).expect("wav");
            for c in w.samples().chunks(1600) {
                for e in tr.accept(c) {
                    eprintln!("  ev {e:?}");
                }
            }
            eprintln!("[3] flush");
            let f = tr.flush();
            eprintln!("[4] flush -> {f:?}");
        }
        "vadonly" => {
            let cfg = VadModelConfig {
                silero_vad: SileroVadModelConfig {
                    model: Some(switch_sound_caption::models::vad_path().to_string_lossy().into_owned()),
                    threshold: 0.5, min_silence_duration: 0.5, min_speech_duration: 0.25, window_size: 512, max_speech_duration: 15.0,
                    ..Default::default()
                },
                sample_rate: 16000, num_threads: 1, ..Default::default()
            };
            eprintln!("[vad] tạo");
            let v = VoiceActivityDetector::create(&cfg, 60.0);
            eprintln!("[vad] ok = {}", v.is_some());
        }
        _ => eprintln!("mode: online | offline | live | whisper | vadonly"),
    }
}
