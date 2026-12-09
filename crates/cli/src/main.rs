use anyhow::{bail, Result};
use clap::{Command, CommandFactory, FromArgMatches, Parser, Subcommand};
use switch_sound_core::{i18n, routing, select, t, AudioBackend, Backend, Config, Device, Event, Stream, Watcher};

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
    let setting = Config::load().language.filter(|l| !l.is_empty()).unwrap_or_else(|| "vi".into());
    i18n::set_lang(i18n::resolve(&setting, sys_locale::get_locale().as_deref()));
    if let Err(e) = run() {
        eprintln!("{}", t!("Lỗi: {}", format!("{e:#}")));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let matches = localize(Cli::command()).get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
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
            hold_routes(targets.len() > 1);
        }
        Cmd::Default { device, move_all } => {
            let devices = be.devices()?;
            let target = select::find_device(&devices, &device)?;
            be.set_default_device(&target.name)?;
            println!("{}", t!("Thiết bị mặc định: {} {}", target.kind.icon(), target.description));
            if move_all {
                for s in be.streams()? {
                    if s.device_index != target.index {
                        be.move_stream(s.index, target.index)?;
                        println!("→ #{} {}", s.index, s.display_name());
                    }
                }
                hold_routes(false);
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
                .ok_or_else(|| anyhow::anyhow!(t!("thiết bị '{}' không có cổng '{}'", target.description, port)))?;
            be.set_device_port(target.index, &p.name)?;
            println!("{}", t!("{}: dùng cổng {}", target.description, p.description));
        }
        Cmd::Watch => {
            let mut w = Watcher::new(&mut be)?;
            println!("{}", t!("Đang theo dõi... (Ctrl+C để thoát)"));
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
            // macOS: âm lượng từng ứng dụng đi qua process tap của tiến trình này (xem hold_routes).
            #[cfg(target_os = "macos")]
            if percent != 100 {
                hold_routes(false);
            }
        }
        Cmd::Mute { stream, mode } => {
            #[cfg(target_os = "macos")]
            let mut held = false;
            let streams = be.streams()?;
            for s in select::find_streams(&streams, &stream)? {
                let mute = match mode.as_str() {
                    "on" => true,
                    "off" => false,
                    "toggle" => !s.muted,
                    other => bail!(t!("chế độ '{}' không hợp lệ (on | off | toggle)", other)),
                };
                be.set_stream_mute(s.index, mute)?;
                println!("#{} {}: {}", s.index, s.display_name(), if mute { t!("đã tắt tiếng") } else { t!("có tiếng") });
                #[cfg(target_os = "macos")]
                {
                    held |= mute;
                }
            }
            #[cfg(target_os = "macos")]
            if held {
                hold_routes(false);
            }
        }
    }
    Ok(())
}

/// macOS: chuyển ứng dụng / chỉnh âm lượng từng ứng dụng bằng process tap chỉ có hiệu lực khi tiến trình
/// tạo ra nó còn chạy (thoát thì macOS gỡ tap, ứng dụng về thiết bị và âm lượng của nó), nên lệnh giữ
/// chạy tới khi Ctrl+C.
#[cfg(target_os = "macos")]
fn hold_routes(_multi: bool) {
    println!(
        "{}",
        t!("macOS: giữ lệnh này chạy để giữ chuyển âm thanh / âm lượng (Ctrl+C để dừng). Dùng app Switch Sound thì app tự giữ, không cần lệnh này.")
    );
    loop {
        std::thread::park();
    }
}

/// Windows: chuyển một thiết bị được Windows nhớ; phát ra nhiều thiết bị (thu lại rồi phát lại)
/// chỉ chạy khi tiến trình còn sống. Chờ Enter rồi thoát bình thường để ứng dụng được trả về
/// thiết bị cũ (Ctrl+C / đóng cửa sổ thì không kịp trả về).
#[cfg(windows)]
fn hold_routes(multi: bool) {
    if !multi {
        return;
    }
    println!(
        "{}",
        t!("Windows: giữ lệnh này chạy để phát ra nhiều thiết bị; nhấn Enter để dừng (ứng dụng về thiết bị cũ). App Switch Sound đang mở thì tự giữ, không cần lệnh này.")
    );
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

#[cfg(not(any(target_os = "macos", windows)))]
fn hold_routes(_multi: bool) {}

fn print_list(devices: &[Device], streams: &[Stream]) {
    println!("{}", t!("THIẾT BỊ PHÁT"));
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
            if d.muted { t!(", tắt tiếng") } else { String::new() },
        );
        if d.ports.len() > 1 {
            for p in &d.ports {
                let active = d.active_port.as_deref() == Some(p.name.as_str());
                let state = match p.plugged {
                    Some(true) => t!("đã cắm"),
                    Some(false) => t!("chưa cắm"),
                    None => String::new(),
                };
                println!(
                    "            ↳ {:<12} {}{}",
                    p.description,
                    state,
                    if active { t!("  ◀ đang dùng") } else { String::new() }
                );
            }
        }
    }
    println!("{}\n", t!("  (* = mặc định)"));

    println!("{}", t!("ỨNG DỤNG ĐANG PHÁT"));
    if streams.is_empty() {
        println!("{}", t!("  (không có)"));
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
            flags.push(t!("tắt tiếng"));
        }
        if s.corked {
            flags.push(t!("tạm dừng"));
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
        Event::HeadphonesPlugged(d) => t!("🎧 Đã CẮM tai nghe dây vào {}", d.description),
        Event::HeadphonesUnplugged(d) => t!("🔊 Đã RÚT tai nghe dây khỏi {}", d.description),
        Event::DeviceAdded(d) => t!("➕ Thiết bị mới: {} {} ({})", d.kind.icon(), d.description, d.kind.label()),
        Event::DeviceRemoved(d) => t!("➖ Mất thiết bị: {} {} ({})", d.kind.icon(), d.description, d.kind.label()),
        Event::DefaultChanged(d) => t!("⭐ Thiết bị mặc định: {}", d.description),
        Event::StreamAdded(s) => t!("▶ {} bắt đầu phát → {}", s.display_name(), dev_name(s.device_index)),
        Event::StreamRemoved(s) => t!("■ {} ngừng phát", s.display_name()),
        Event::StreamMoved { stream, from } => format!(
            "⇄ {}: {} → {}",
            stream.display_name(),
            dev_name(*from),
            dev_name(stream.device_index)
        ),
    }
}


/// Mô tả lệnh / tham số cho `--help` theo ngôn ngữ đang chọn.
/// Chú thích `///` ở trên là bản gốc tiếng Việt (clap cần chuỗi cố định); ở đây đặt lại bằng `t!()`.
fn localize(cmd: Command) -> Command {
    cmd.about(t!("Chuyển nguồn phát âm thanh cho từng ứng dụng (Bluetooth / loa máy / HDMI ...)."))
        .mut_subcommand("list", |c| {
            c.about(t!("Liệt kê thiết bị phát và ứng dụng đang phát (mặc định)"))
                .mut_arg("json", |a| a.help(t!("Xuất JSON (dùng cho script / UI)")))
        })
        .mut_subcommand("move", |c| {
            c.about(t!("Chuyển ứng dụng sang thiết bị khác. VD: `move chrome bt`, `move 294 loa`, `move all speaker`"))
                .long_about(None)
                .mut_arg("stream", |a| a.help(t!("Số luồng, tên ứng dụng (một phần), hoặc `all`")))
                .mut_arg("device", |a| {
                    a.help(t!(
                        "Số thiết bị, `bt`, `loa`, `hdmi`, `usb`, `default` hoặc một phần tên. Nhiều thiết bị cùng lúc: `bt+loa`"
                    ))
                    .long_help(None)
                })
        })
        .mut_subcommand("default", |c| {
            c.about(t!("Đặt thiết bị phát mặc định cho hệ thống"))
                .mut_arg("move_all", |a| a.help(t!("Chuyển luôn mọi luồng đang phát sang thiết bị này")))
        })
        .mut_subcommand("volume", |c| c.about(t!("Đặt âm lượng (0-150%) cho ứng dụng (macOS: lệnh giữ chạy khi khác 100%)")))
        .mut_subcommand("port", |c| {
            c.about(t!("Đổi cổng của thiết bị. VD: `port loa headphones`, `port loa speaker`"))
                .long_about(None)
                .mut_arg("port", |a| a.help(t!("Tên cổng hoặc một phần tên (speaker, headphones ...)")))
        })
        .mut_subcommand("watch", |c| {
            c.about(t!("Theo dõi sự kiện trực tiếp: cắm/rút tai nghe, Bluetooth kết nối/ngắt, app mới phát..."))
        })
        .mut_subcommand("mute", |c| c.about(t!("Tắt tiếng / bật tiếng ứng dụng: on | off | toggle (macOS: lệnh giữ chạy khi tắt tiếng)")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localized_cli_is_valid() {
        // mut_subcommand / mut_arg panic khi tên không tồn tại: kiểm tra mọi tên còn khớp.
        localize(Cli::command()).debug_assert();
    }
}
