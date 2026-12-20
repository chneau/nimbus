use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

use crate::doctor::Report as DoctorReport;
use crate::settings::{Paths, Settings};
use crate::update::{BUILD_COMMIT, BUILD_DATE, BUILD_TAG, VERSION};

const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BUNDLE_LOG: usize = 2 * 1024 * 1024;
const MAX_ISSUE_LOG: usize = 4096;
const ISSUE_URL: &str = "https://github.com/chneau/nimbus/issues/new";
const MAX_DISK_IMAGES: usize = 256;
const MAX_DISK_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone)]
struct Tee {
    lines: std::sync::mpsc::SyncSender<Vec<u8>>,
    dropped: Arc<AtomicU64>,
}

struct TeeWriter {
    lines: std::sync::mpsc::SyncSender<Vec<u8>>,
    dropped: Arc<AtomicU64>,
}

impl Write for TeeWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(bytes.len());
        }
        if self.lines.try_send(bytes.to_vec()).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Tee {
    type Writer = TeeWriter;

    fn make_writer(&'a self) -> Self::Writer {
        TeeWriter {
            lines: self.lines.clone(),
            dropped: self.dropped.clone(),
        }
    }
}

fn log_writer(
    lines: std::sync::mpsc::Receiver<Vec<u8>>,
    file: Arc<Mutex<Option<fs::File>>>,
    dropped: Arc<AtomicU64>,
) {
    let mut stdout = io::stdout();
    while let Ok(bytes) = lines.recv() {
        if let Some(handle) = file.lock().as_mut()
            && let Err(e) = handle.write_all(&bytes)
        {
            eprintln!("log file write failed: {e}");
        }
        if let Err(e) = stdout.write_all(&bytes) {
            eprintln!("log output failed: {e}");
        }
        let lost = dropped.swap(0, Ordering::Relaxed);
        if lost > 0 {
            let notice = format!("log queue overflowed; dropped {lost} lines\n");
            if let Some(handle) = file.lock().as_mut() {
                let _ = handle.write_all(notice.as_bytes());
            }
            let _ = stdout.write_all(notice.as_bytes());
        }
    }
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    info.payload()
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into())
}

pub fn init_logging(paths: &Paths) -> PathBuf {
    let dir = paths.logs();
    if let Err(e) = fs::create_dir_all(&dir) {
        eprintln!("cannot create log directory {}: {e}", dir.display());
    }
    let path = dir.join("nimbus.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let old = dir.join("nimbus.log.1");
        if let Err(e) = fs::rename(&path, &old) {
            eprintln!("cannot rotate log {}: {e}", path.display());
        }
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| eprintln!("cannot open log {}: {e}", path.display()))
        .ok();
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("info,wgpu_core=warn,wgpu_hal=warn,naga=warn,str0m=warn,is=warn")
    });
    let file = Arc::new(Mutex::new(file));
    let dropped = Arc::new(AtomicU64::new(0));
    let (lines, pending) = std::sync::mpsc::sync_channel(4096);
    let writer = file.clone();
    let overflow = dropped.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("log-writer".into())
        .spawn(move || log_writer(pending, writer, overflow))
    {
        eprintln!("cannot start log writer: {e}");
    }
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(Tee { lines, dropped })
        .init();
    path
}

pub fn panic_payload(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into())
}

pub fn install_panic_hook(paths: &Paths) {
    let dir = paths.logs();
    std::panic::set_hook(Box::new(move |info| {
        let message = panic_message(info);
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".into());
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_owned();
        let report = format!(
            "Nimbus panic\nthread: {thread}\nlocation: {location}\nmessage: {message}\n\n{}",
            std::backtrace::Backtrace::force_capture()
        );
        eprintln!("{report}");
        if let Err(e) = fs::create_dir_all(&dir) {
            eprintln!("cannot create crash log directory {}: {e}", dir.display());
            return;
        }
        let path = dir.join(format!("panic-{}.log", timestamp()));
        if let Err(e) = fs::write(&path, report) {
            eprintln!("cannot write crash log {}: {e}", path.display());
        } else {
            eprintln!("crash log: {}", path.display());
        }
    }));
}

pub fn report_fatal(error: &str, paths: &Paths) {
    let dir = paths.logs();
    let report = format!(
        "Nimbus fatal error\nversion: {VERSION}\nbuild: {BUILD_TAG}\ncommit: {BUILD_COMMIT}\ndate: {BUILD_DATE}\nplatform: {} {}\n\n{error}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    eprintln!("{report}");
    let path = dir.join(format!("fatal-{}.log", timestamp()));
    if let Err(e) = fs::create_dir_all(&dir).and_then(|_| fs::write(&path, &report)) {
        eprintln!("cannot write fatal log {}: {e}", path.display());
    }
    show_dialog(
        "Nimbus stopped",
        &format!(
            "Nimbus encountered an unexpected error.\n\n{error}\n\nLogs: {}",
            dir.display()
        ),
    );
}

fn tail_text(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

fn controller_summary(gamepads: &[(u8, String)]) -> String {
    let pads = gamepads
        .iter()
        .map(|(slot, name)| format!("P{} {name}", slot + 1))
        .collect::<Vec<_>>()
        .join("\n");
    if pads.is_empty() { "none".into() } else { pads }
}

fn doctor_summary(report: Option<&DoctorReport>) -> String {
    let Some(report) = report else {
        return "not scanned".into();
    };
    let os = if report.os.steamos {
        format!(
            "SteamOS {} · build {} · {} channel · update {}",
            report.os.version.as_deref().unwrap_or("unknown"),
            report.os.build.as_deref().unwrap_or("unknown"),
            report.os.branch.as_deref().unwrap_or("unknown"),
            report.os.update_status.as_deref().unwrap_or("unknown")
        )
    } else {
        format!("non-SteamOS ({})", std::env::consts::OS)
    };
    let wifi = match &report.wifi.error {
        Some(error) => format!("unavailable ({error})"),
        None => format!(
            "device {} · bssid {} · pinned {} · power_save {}",
            report.wifi.device.as_deref().unwrap_or("unknown"),
            report.wifi.bssid.as_deref().unwrap_or("unknown"),
            report.wifi.pinned.as_deref().unwrap_or("none"),
            report
                .wifi
                .power_save
                .map_or("unknown".to_owned(), |on| if on { "on" } else { "off" }
                    .to_owned())
        ),
    };
    format!("os: {os}\nwifi: {wifi}")
}

fn bundle_text(
    settings: &Settings,
    renderer: &str,
    gamepads: &[(u8, String)],
    stream: &str,
    doctor: Option<&DoctorReport>,
    log: &str,
) -> String {
    let settings = serde_json::to_string_pretty(settings).unwrap_or_else(|_| "unavailable".into());
    let pads = controller_summary(gamepads);
    let doctor = doctor_summary(doctor);
    format!(
        "Nimbus diagnostics\nversion: {VERSION}\nbuild: {BUILD_TAG}\ncommit: {BUILD_COMMIT}\ndate: {BUILD_DATE}\nplatform: {} {}\nrenderer: {renderer}\ncontrollers: {pads}\n\ndoctor\n{doctor}\n\nstream\n{stream}\n\nsettings.json\n{settings}\n\nlog\n{log}\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

fn write_bundle(
    paths: &Paths,
    settings: &Settings,
    renderer: &str,
    gamepads: &[(u8, String)],
    stream: &str,
    doctor: Option<&DoctorReport>,
) -> io::Result<(PathBuf, String)> {
    let dir = paths.diagnostics();
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("nimbus-diagnostics-{}.txt", timestamp()));
    let log = fs::read(paths.logs().join("nimbus.log"))
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    let bundle = bundle_text(
        settings,
        renderer,
        gamepads,
        stream,
        doctor,
        tail_text(&log, MAX_BUNDLE_LOG),
    );
    fs::write(&path, bundle)?;
    Ok((path, log))
}

pub fn export_bundle(
    paths: &Paths,
    settings: &Settings,
    renderer: &str,
    gamepads: &[(u8, String)],
    stream: &str,
    doctor: Option<&DoctorReport>,
) -> io::Result<PathBuf> {
    write_bundle(paths, settings, renderer, gamepads, stream, doctor).map(|(path, _)| path)
}

pub fn prepare_issue(
    paths: &Paths,
    settings: &Settings,
    renderer: &str,
    gamepads: &[(u8, String)],
    stream: &str,
    doctor: Option<&DoctorReport>,
) -> io::Result<(PathBuf, String)> {
    let (path, log) = write_bundle(paths, settings, renderer, gamepads, stream, doctor)?;
    let settings_json =
        serde_json::to_string_pretty(settings).unwrap_or_else(|_| "unavailable".into());
    let title = format!(
        "Bug report: Nimbus {} on {} ({})",
        VERSION,
        std::env::consts::OS,
        BUILD_COMMIT
    );
    let body = format!(
        "## What happened\n\n<!-- Describe the bug, what you expected, and how to reproduce it. -->\n\n## Environment\n\n- Nimbus: {} · build {} · commit {} · {}\n- Platform: {} {}\n- Renderer: {}\n- Controllers:\n```text\n{}\n```\n- Stream:\n```text\n{}\n```\n- Doctor:\n```text\n{}\n```\n\n## Settings\n\n```json\n{}\n```\n\n## Recent logs\n\n<details>\n<summary>Last {} KiB of nimbus.log</summary>\n\n~~~~text\n{}\n~~~~\n\n</details>\n\nFull diagnostics bundle saved locally; attach it to this issue if possible.\n",
        VERSION,
        BUILD_TAG,
        BUILD_COMMIT,
        BUILD_DATE,
        std::env::consts::OS,
        std::env::consts::ARCH,
        renderer,
        controller_summary(gamepads),
        stream,
        doctor_summary(doctor),
        settings_json,
        MAX_ISSUE_LOG / 1024,
        tail_text(&log, MAX_ISSUE_LOG)
    );
    let Ok(mut url) = url::Url::parse(ISSUE_URL) else {
        return Ok((path, ISSUE_URL.to_owned()));
    };
    url.query_pairs_mut()
        .append_pair("title", &title)
        .append_pair("body", &body);
    Ok((path, url.to_string()))
}

pub fn prune_image_cache(dir: &std::path::Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((
                entry.path(),
                meta.len(),
                meta.modified().unwrap_or(UNIX_EPOCH),
            ))
        })
        .collect();
    let total: u64 = files.iter().map(|(_, len, _)| *len).sum();
    if files.len() <= MAX_DISK_IMAGES && total <= MAX_DISK_BYTES {
        return;
    }
    files.sort_by_key(|(_, _, modified)| *modified);
    let mut bytes = total;
    while files.len() > MAX_DISK_IMAGES.saturating_sub(32) || bytes > MAX_DISK_BYTES / 2 {
        let Some((path, len, _)) = files.first().cloned() else {
            break;
        };
        if let Err(e) = fs::remove_file(&path) {
            eprintln!("cannot prune image cache {}: {e}", path.display());
            break;
        }
        bytes = bytes.saturating_sub(len);
        files.remove(0);
    }
}

pub fn show_dialog(title: &str, message: &str) {
    #[cfg(target_os = "linux")]
    {
        for program in ["zenity", "kdialog"] {
            let mut command = Command::new(program);
            if program == "zenity" {
                command.args(["--error", "--title", title, "--text", message]);
            } else {
                command.args(["--title", title, "--error", message]);
            }
            if let Ok(mut child) = command.spawn() {
                if let Err(e) = child.wait() {
                    eprintln!("error dialog failed: {e}");
                }
                return;
            }
        }
        if let Ok(mut child) = Command::new("notify-send").args([title, message]).spawn()
            && let Err(e) = child.wait()
        {
            eprintln!("error notification failed: {e}");
        }
    }
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display dialog \"Nimbus encountered an unexpected error. See the log for details.\" with title \"{title}\" buttons {{\"Quit\"}} default button 1 with icon stop"
        );
        if let Ok(mut child) = Command::new("osascript").args(["-e", &script]).spawn()
            && let Err(e) = child.wait()
        {
            eprintln!("error dialog failed: {e}");
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (title, message);
    }
}
