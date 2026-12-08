use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use switch_sound_core::{routing, select, AudioBackend, Backend, Device, Event, Stream, Watcher};

/// Chuyển nguồn phát âm thanh cho từng ứng dụng (Bluetooth / loa máy / HDMI ...).
#[derive(Parser)]
#[command(name = "switch-sound", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Liệt kê thiết bị phát và ứng dụng đang phát (mặc định)
    List {
        /// Xuất JSON (dùng cho script / UI)
        #[arg(long)]
        json: bool,
    },
    /// Chuyển ứng dụng sang thiết bị khác.
    /// VD: `move chrome bt`, `move 294 loa`, `move all speaker`
    Move {
        /// Số luồng, tên ứng dụng (một phần), hoặc `all`
        stream: String,
        /// Số thiết bị, `bt`, `loa`, `hdmi`, `usb`, `default` hoặc một phần tên.
        /// Nhiều thiết bị cùng lúc: `bt+loa`
        device: String,
    },
    /// Đặt thiết bị phát mặc định cho hệ thống
    Default {
        device: String,
        /// Chuyển luôn mọi luồng đang phát sang thiết bị này
        #[arg(long)]
        move_all: bool,
    },
    /// Đặt âm lượng (0-150%) cho ứng dụng
    Volume { stream: String, percent: u32 },
    /// Đổi cổng của thiết bị. VD: `port loa headphones`, `port loa speaker`
    Port {
        device: String,
        /// Tên cổng hoặc một phần tên (speaker, headphones ...)
        port: String,
    },
    /// Theo dõi sự kiện trực tiếp: cắm/rút tai nghe, Bluetooth kết nối/ngắt, app mới phát...
    Watch,
    /// Tắt tiếng / bật tiếng ứng dụng: on | off | toggle
    Mute {
        stream: String,
        #[arg(default_value = "toggle")]
        mode: String,
    },
}

fn main() {
    if let Err(e) = run() {
        eprintln!("Lỗi: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let mut be = Backend::connect("switch-sound")?;

    match cli.cmd.unwrap_or(Cmd::List { json: false }) {
        Cmd::List { json } => {
            let devices = be.devices()?;
            let streams = be.streams()?;
            if json {
                let v = serde_json::json!({ "devices": devices, "streams": streams });
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                print_list(&devices, &streams);
            }
        }
        Cmd::Move { stream, device } => {
            let devices = be.devices()?;
            let streams = be.streams()?;
            // Nhiều thiết bị: `bt+loa` hoặc `bt,usb`
            let mut targets = Vec::new();
            for q in device.split(['+', ',']).filter(|q| !q.trim().is_empty()) {
                let d = select::find_device(&devices, q)?;
                if !targets.contains(&d.name) {
                    targets.push(d.name.clone());
                }
            }
            let found = select::find_streams(&streams, &stream)?;
            routing::apply(&mut be, &found, &targets)?;
            routing::cleanup_combos(&mut be)?;
            let labels: Vec<String> = targets
                .iter()
                .filter_map(|t| devices.iter().find(|d| &d.name == t))
                .map(|d| format!("{} {}", d.output_icon(), d.short_label()))
                .collect();
            for s in found {
                println!("→ #{} {}: {}", s.index, s.display_name(), labels.join(" + "));
            }
        }
        Cmd::Default { device, move_all } => {
            let devices = be.devices()?;
            let target = select::find_device(&devices, &device)?;
            be.set_default_device(&target.name)?;
            println!("Thiết bị mặc định: {} {}", target.kind.icon(), target.description);
            if move_all {
                for s in be.streams()? {
                    if s.device_index != target.index {
                        be.move_stream(s.index, target.index)?;
                        println!("→ #{} {}", s.index, s.display_name());
                    }
                }
            }
        }
        Cmd::Port { device, port } => {
            let devices = be.devices()?;
            let target = select::find_device(&devices, &device)?;
            let q = port.to_lowercase();
            let p = target
                .ports
                .iter()
                .find(|p| p.name.to_lowercase().contains(&q) || p.description.to_lowercase().contains(&q))
                .ok_or_else(|| anyhow::anyhow!("thiết bị '{}' không có cổng '{port}'", target.description))?;
            be.set_device_port(target.index, &p.name)?;
            println!("{}: dùng cổng {}", target.description, p.description);
        }
        Cmd::Watch => {
            let mut w = Watcher::new(&mut be)?;
            println!("Đang theo dõi... (Ctrl+C để thoát)");
            loop {
                for e in w.next(&mut be)? {
                    println!("{}", describe(&e, w.devices()));
                }
            }
        }
        Cmd::Volume { stream, percent } => {
            let streams = be.streams()?;
            for s in select::find_streams(&streams, &stream)? {
                be.set_stream_volume(s, percent)?;
                println!("#{} {}: {}%", s.index, s.display_name(), percent.min(150));
            }
        }
        Cmd::Mute { stream, mode } => {
            let streams = be.streams()?;
            for s in select::find_streams(&streams, &stream)? {
                let mute = match mode.as_str() {
                    "on" => true,
                    "off" => false,
                    "toggle" => !s.muted,
                    other => bail!("chế độ '{other}' không hợp lệ (on | off | toggle)"),
                };
                be.set_stream_mute(s.index, mute)?;
                println!("#{} {}: {}", s.index, s.display_name(), if mute { "đã tắt tiếng" } else { "có tiếng" });
            }
        }
    }
    Ok(())
}

fn print_list(devices: &[Device], streams: &[Stream]) {
    println!("THIẾT BỊ PHÁT");
    for d in devices.iter().filter(|d| !d.is_combo()) {
        println!(
            "  {} #{:<4} {:<10} {}{}{}  [{}%{}]",
            if d.is_default { "*" } else { " " },
            d.index,
            d.output_label(),
            d.output_icon(),
            " ",
            d.description,
            d.volume_percent,
            if d.muted { ", tắt tiếng" } else { "" },
        );
        if d.ports.len() > 1 {
            for p in &d.ports {
                let active = d.active_port.as_deref() == Some(p.name.as_str());
                let state = match p.plugged {
                    Some(true) => "đã cắm",
                    Some(false) => "chưa cắm",
                    None => "",
                };
                println!(
                    "            ↳ {:<12} {}{}",
                    p.description,
                    state,
                    if active { "  ◀ đang dùng" } else { "" }
                );
            }
        }
    }
    println!("  (* = mặc định)\n");

    println!("ỨNG DỤNG ĐANG PHÁT");
    if streams.is_empty() {
        println!("  (không có)");
    }
    for s in streams {
        let dev = devices.iter().find(|d| d.index == s.device_index);
        let dev_label = dev
            .map(|d| {
                if d.is_combo() {
                    d.combo_members
                        .iter()
                        .filter_map(|m| devices.iter().find(|x| &x.name == m))
                        .map(|x| format!("{} {}", x.output_icon(), x.short_label()))
                        .collect::<Vec<_>>()
                        .join(" + ")
                } else {
                    format!("{} {}", d.output_icon(), d.output_label())
                }
            })
            .unwrap_or_else(|| format!("#{}", s.device_index));
        let mut flags = Vec::new();
        if s.muted {
            flags.push("tắt tiếng");
        }
        if s.corked {
            flags.push("tạm dừng");
        }
        println!(
            "  #{:<5} {:<24} → {:<20} {:>3}%{}{}",
            s.index,
            truncate(s.display_name(), 24),
            dev_label,
            s.volume_percent,
            if flags.is_empty() { String::new() } else { format!("  ({})", flags.join(", ")) },
            s.media_name.as_deref().filter(|m| !m.is_empty() && *m != "Playback")
                .map(|m| format!("  «{}»", truncate(m, 40))).unwrap_or_default(),
        );
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let t: String = s.chars().take(max - 1).collect();
        format!("{t}…")
    }
}

fn describe(e: &Event, devices: &[Device]) -> String {
    let dev_name = |idx: u32| {
        devices
            .iter()
            .find(|d| d.index == idx)
            .map(|d| format!("{} {}", d.output_icon(), d.description))
            .unwrap_or_else(|| format!("#{idx}"))
    };
    match e {
        Event::HeadphonesPlugged(d) => format!("🎧 Đã CẮM tai nghe dây vào {}", d.description),
        Event::HeadphonesUnplugged(d) => format!("🔊 Đã RÚT tai nghe dây khỏi {}", d.description),
        Event::DeviceAdded(d) => format!("➕ Thiết bị mới: {} {} ({})", d.kind.icon(), d.description, d.kind.label()),
        Event::DeviceRemoved(d) => format!("➖ Mất thiết bị: {} {} ({})", d.kind.icon(), d.description, d.kind.label()),
        Event::DefaultChanged(d) => format!("⭐ Thiết bị mặc định: {}", d.description),
        Event::StreamAdded(s) => format!("▶ {} bắt đầu phát → {}", s.display_name(), dev_name(s.device_index)),
        Event::StreamRemoved(s) => format!("■ {} ngừng phát", s.display_name()),
        Event::StreamMoved { stream, from } => format!(
            "⇄ {}: {} → {}",
            stream.display_name(),
            dev_name(*from),
            dev_name(stream.device_index)
        ),
    }
}

