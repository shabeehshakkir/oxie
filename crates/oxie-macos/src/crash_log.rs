//! Unified crash and activity logging for Oxie.
//!
//! Writes rolling activity breadcrumbs to `~/Library/Logs/Oxie/oxie.log` and
//! crash diagnostics (Rust panics, uncaught Objective-C `NSException`s, and
//! fatal POSIX signals) to `~/Library/Logs/Oxie/crash.log`.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use objc2::msg_send;
use objc2::runtime::AnyObject;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSArray, NSString, NSURL};
use tracing_subscriber::fmt::MakeWriter;

const MAX_ACTIVITY_LOG_BYTES: u64 = 2 * 1024 * 1024;
const CRASH_PATH_CAP: usize = 512;

static CRASH_PATH_BUF: Mutex<[u8; CRASH_PATH_CAP]> = Mutex::new([0u8; CRASH_PATH_CAP]);
static mut SIGNAL_CRASH_PATH: [u8; CRASH_PATH_CAP] = [0u8; CRASH_PATH_CAP];
static SIGNAL_PATH_READY: AtomicBool = AtomicBool::new(false);
static ACTIVITY_FILE: OnceLock<Mutex<File>> = OnceLock::new();

unsafe extern "C" {
    fn NSSetUncaughtExceptionHandler(handler: Option<unsafe extern "C" fn(*mut AnyObject)>);
    fn backtrace(buffer: *mut *mut libc::c_void, size: libc::c_int) -> libc::c_int;
    fn backtrace_symbols_fd(
        buffer: *const *mut libc::c_void,
        size: libc::c_int,
        fd: libc::c_int,
    );
}

#[derive(Clone, Copy)]
struct TeeMakeWriter;

struct TeeWriter;

impl<'a> MakeWriter<'a> for TeeMakeWriter {
    type Writer = TeeWriter;

    fn make_writer(&'a self) -> Self::Writer {
        TeeWriter
    }
}

impl Write for TeeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        if let Some(mtx) = ACTIVITY_FILE.get()
            && let Ok(mut f) = mtx.lock()
        {
            let _ = f.write_all(buf);
            let _ = f.flush();
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stderr().flush();
        if let Some(mtx) = ACTIVITY_FILE.get()
            && let Ok(mut f) = mtx.lock()
        {
            let _ = f.flush();
        }
        Ok(())
    }
}

pub fn log_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Logs/Oxie"))
}

fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn append_crash_entry(entry: &str) {
    eprintln!("{entry}");
    if let Ok(buf) = CRASH_PATH_BUF.lock()
        && let Some(end) = buf.iter().position(|&b| b == 0)
        && end > 0
        && let Ok(path_str) = std::str::from_utf8(&buf[..end])
        && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path_str)
    {
        let _ = f.write_all(entry.as_bytes());
        let _ = f.flush();
    }
}

/// Format a fatal signal header into `out` without heap allocation (async-signal-safe).
pub fn format_signal_header(sig: i32, fault_addr: usize, out: &mut [u8]) -> usize {
    let mut pos = 0;
    let push_bytes = |dst: &mut [u8], p: &mut usize, s: &[u8]| {
        let avail = dst.len().saturating_sub(*p);
        let n = s.len().min(avail);
        dst[*p..*p + n].copy_from_slice(&s[..n]);
        *p += n;
    };
    let push_u64 = |dst: &mut [u8], p: &mut usize, mut v: u64, base: u64| {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut tmp = [0u8; 24];
        let mut len = 0;
        if v == 0 {
            tmp[0] = b'0';
            len = 1;
        } else {
            while v > 0 {
                tmp[len] = DIGITS[(v % base) as usize];
                v /= base;
                len += 1;
            }
        }
        while len > 0 {
            len -= 1;
            push_bytes(dst, p, &tmp[len..len + 1]);
        }
    };

    push_bytes(out, &mut pos, b"\n=== FATAL SIGNAL ");
    if sig < 0 {
        push_bytes(out, &mut pos, b"-");
        push_u64(out, &mut pos, (-(sig as i64)) as u64, 10);
    } else {
        push_u64(out, &mut pos, sig as u64, 10);
    }
    push_bytes(out, &mut pos, b" (fault_addr=0x");
    push_u64(out, &mut pos, fault_addr as u64, 16);
    push_bytes(out, &mut pos, b") ===\n");
    pos
}

unsafe extern "C" fn handle_fatal_signal(
    sig: libc::c_int,
    info: *mut libc::siginfo_t,
    _ctx: *mut libc::c_void,
) {
    let fault_addr = if info.is_null() {
        0
    } else {
        unsafe { (*info).si_addr as usize }
    };
    let mut header = [0u8; 128];
    let header_len = format_signal_header(sig, fault_addr, &mut header);
    let mut frames = [std::ptr::null_mut::<libc::c_void>(); 64];
    let frame_count = unsafe { backtrace(frames.as_mut_ptr(), frames.len() as libc::c_int) };

    // Always mirror to stderr.
    unsafe {
        libc::write(
            libc::STDERR_FILENO,
            header.as_ptr().cast(),
            header_len,
        );
        if frame_count > 0 {
            backtrace_symbols_fd(frames.as_ptr(), frame_count, libc::STDERR_FILENO);
        }
    }

    if SIGNAL_PATH_READY.load(Ordering::Acquire) {
        let path_ptr = &raw const SIGNAL_CRASH_PATH as *const libc::c_char;
        let fd = unsafe {
            libc::open(
                path_ptr,
                libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND,
                0o644,
            )
        };
        if fd >= 0 {
            unsafe {
                libc::write(fd, header.as_ptr().cast(), header_len);
                if frame_count > 0 {
                    backtrace_symbols_fd(frames.as_ptr(), frame_count, fd);
                }
                let sep = b"---\n";
                libc::write(fd, sep.as_ptr().cast(), sep.len());
                libc::close(fd);
            }
        }
    }

    // Re-raise with default disposition (SA_RESETHAND cleared our handler) so macOS logs it too.
    unsafe {
        libc::raise(sig);
    }
}

unsafe extern "C" fn handle_uncaught_ns_exception(exc: *mut AnyObject) {
    let ts = unix_timestamp();
    if exc.is_null() {
        append_crash_entry(&format!("[{ts}] UNCAUGHT NSException: (null)\n---\n"));
        return;
    }
    let name: Option<objc2::rc::Retained<NSString>> = unsafe { msg_send![exc, name] };
    let reason: Option<objc2::rc::Retained<NSString>> = unsafe { msg_send![exc, reason] };
    let symbols: Option<objc2::rc::Retained<NSArray<NSString>>> =
        unsafe { msg_send![exc, callStackSymbols] };

    let mut msg = format!(
        "[{ts}] UNCAUGHT NSException {}: {}\n",
        name.as_deref().map_or("unknown".to_string(), NSString::to_string),
        reason
            .as_deref()
            .map_or("(no reason)".to_string(), NSString::to_string),
    );
    if let Some(syms) = symbols {
        for (i, line) in syms.iter().enumerate() {
            msg.push_str(&format!("  {i:2}: {line}\n"));
        }
    }
    msg.push_str("---\n");
    append_crash_entry(&msg);
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let ts = unix_timestamp();
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let bt = std::backtrace::Backtrace::force_capture();
        let entry = format!(
            "[{ts}] RUST PANIC on thread '{thread_name}' at {loc}: {info}\n{bt}\n---\n"
        );
        append_crash_entry(&entry);
    }));
}

fn install_signal_handlers() {
    let signals = [
        libc::SIGSEGV,
        libc::SIGBUS,
        libc::SIGABRT,
        libc::SIGILL,
        libc::SIGFPE,
        libc::SIGTRAP,
    ];
    for sig in signals {
        let mut sa: libc::sigaction = unsafe { std::mem::zeroed() };
        sa.sa_flags = libc::SA_SIGINFO | libc::SA_RESETHAND;
        sa.sa_sigaction = handle_fatal_signal as *const () as usize;
        unsafe {
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
}

/// Initialize rolling activity logging (`oxie.log`) and unified crash capture (`crash.log`).
pub fn init_logging() {
    if let Some(dir) = log_dir() {
        let _ = fs::create_dir_all(&dir);

        // Configure crash log path before installing handlers.
        let crash_path = dir.join("crash.log");
        let crash_bytes = crash_path.to_string_lossy().into_owned().into_bytes();
        if crash_bytes.len() < CRASH_PATH_CAP {
            if let Ok(mut buf) = CRASH_PATH_BUF.lock() {
                buf.fill(0);
                buf[..crash_bytes.len()].copy_from_slice(&crash_bytes);
            }
            unsafe {
                let dst = &raw mut SIGNAL_CRASH_PATH as *mut u8;
                std::ptr::write_bytes(dst, 0, CRASH_PATH_CAP);
                std::ptr::copy_nonoverlapping(crash_bytes.as_ptr(), dst, crash_bytes.len());
            }
            SIGNAL_PATH_READY.store(true, Ordering::Release);
        }

        // Rotate activity log if it grew beyond 2 MiB.
        let activity_path = dir.join("oxie.log");
        if let Ok(meta) = fs::metadata(&activity_path)
            && meta.len() > MAX_ACTIVITY_LOG_BYTES
        {
            let _ = fs::rename(&activity_path, dir.join("oxie.prev.log"));
        }
        if let Ok(file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&activity_path)
        {
            let _ = ACTIVITY_FILE.set(Mutex::new(file));
        }
    }

    install_panic_hook();
    unsafe {
        NSSetUncaughtExceptionHandler(Some(handle_uncaught_ns_exception));
    }
    install_signal_handlers();

    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_ansi(false)
        .with_writer(TeeMakeWriter)
        .try_init();

    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().to_string())
        .collect();
    tracing::info!(
        "=== Oxie {} started (pid={}) args={:?} ===",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        args
    );
}

pub fn reveal_logs_in_finder() {
    let Some(dir) = log_dir() else {
        return;
    };
    let _ = fs::create_dir_all(&dir);
    let url = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
    NSWorkspace::sharedWorkspace().openURL(&url);
}

#[cfg(test)]
mod tests {
    use super::format_signal_header;

    #[test]
    fn formats_signal_header_without_allocation() {
        let mut buf = [0u8; 128];
        let len = format_signal_header(11, 0xdead_beef, &mut buf);
        let text = std::str::from_utf8(&buf[..len]).expect("valid utf8");
        assert!(text.contains("FATAL SIGNAL 11"));
        assert!(text.contains("0xdeadbeef"));
    }
}
