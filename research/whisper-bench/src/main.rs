//! whisper-bench <model.bin> <cpu|gpu> <lang> <file.wav>...
use std::time::Instant;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

fn read(path: &str) -> Vec<f32> {
    let mut r = hound::WavReader::open(path).unwrap();
    let spec = r.spec();
    let s: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => r.samples::<i16>().map(|x| x.unwrap() as f32 / 32768.0).collect(),
        hound::SampleFormat::Float => r.samples::<f32>().map(|x| x.unwrap()).collect(),
    };
    let mono: Vec<f32> = s.chunks(spec.channels as usize).map(|c| c[0]).collect();
    if spec.sample_rate == 16000 { return mono; }
    let ratio = spec.sample_rate as f32 / 16000.0;
    (0..(mono.len() as f32 / ratio) as usize).map(|i| mono[(i as f32 * ratio) as usize]).collect()
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let gpu = a[2] == "gpu";
    let mut p = WhisperContextParameters::default();
    p.use_gpu(gpu);
    let t = Instant::now();
    let ctx = WhisperContext::new_with_params(&a[1], p).expect("nạp model");
    println!("nạp model ({}): {:.2}s", if gpu { "GPU Vulkan" } else { "CPU" }, t.elapsed().as_secs_f32());
    let mut st = ctx.create_state().unwrap();
    for f in &a[4..] {
        let audio = read(f);
        let dur = audio.len() as f32 / 16000.0;
        let mut fp = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        fp.set_language(Some(&a[3]));
        fp.set_n_threads(4);
        fp.set_print_progress(false);
        fp.set_print_realtime(false);
        fp.set_print_timestamps(false);
        let t = Instant::now();
        st.full(fp, &audio).unwrap();
        let el = t.elapsed().as_secs_f32();
        let text: String = (0..st.full_n_segments()).filter_map(|i| st.get_segment(i)).map(|s| s.to_string()).collect();
        println!("  {}: {:.1}s âm thanh, {:.2}s, RTF {:.3}\n    → {}", f.rsplit('/').next().unwrap(), dur, el, el / dur, text.trim());
    }
}
