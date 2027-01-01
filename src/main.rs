mod httpd;
mod settings;
mod supervisor;
mod ztcli;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

static SIG_RECEIVED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    SIG_RECEIVED.store(true, Ordering::SeqCst);
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}

fn main() {
    let admin_port = env_or("RPKG_ADMIN_PORT", "9116");
    let mut listen = format!("127.0.0.1:{admin_port}");
    let mut data_dir = PathBuf::from(env_or("RPKG_DATA_DIR", "./data"));
    let mut runtime_dir = PathBuf::from(env_or("RPKG_RUNTIME_DIR", "/tmp/zerotier-ctl"));
    let mut lan_ip = env_or("RPKG_LAN_IP", "192.168.21.1");
    let mut lan_bridge = env_or("RPKG_LAN_BRIDGE", "br0");
    let mut pkg_dir = PathBuf::from(env_or("RPKG_PKG_DIR", "."));
    let mut zt_bin_override: Option<PathBuf> = None;
    let mut hooks = true;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-h" || a == "--help" {
            println!("zerotier-ctl (pure Rust controller for ZTEPlus ZeroTier plugin)\nUsage: zerotier-ctl [--listen IP:PORT] [--data-dir DIR] [--runtime-dir DIR] [--zt-bin PATH] [--no-hooks]");
            return;
        }
        if a == "-V" || a == "--version" {
            println!("zerotier-ctl {} (pure Rust)", env!("CARGO_PKG_VERSION"));
            return;
        }
        if a == "--no-hooks" || a == "-no-hooks" {
            hooks = false;
            i += 1;
            continue;
        }
        let opts_map: [(&str, &str); 7] = [
            ("--listen", "listen"),
            ("--data-dir", "data"),
            ("--runtime-dir", "runtime"),
            ("--lan-ip", "lanip"),
            ("--lan-bridge", "br"),
            ("--zt-bin", "ztbin"),
            ("--pkg-dir", "pkg"),
        ];
        let mut matched = false;
        for (long, kind) in opts_map {
            let short = format!("-{}", &long[2..]);
            let val: Option<String> = if a.as_str() == long || a.as_str() == short.as_str() {
                if i + 1 < args.len() {
                    i += 2;
                    Some(args[i - 1].clone())
                } else {
                    None
                }
            } else if let Some((k, v)) = a.split_once('=') {
                if k == long || k == short {
                    i += 1;
                    Some(v.to_string())
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(v) = val {
                match kind {
                    "listen" => listen = v,
                    "data" => data_dir = PathBuf::from(v),
                    "runtime" => runtime_dir = PathBuf::from(v),
                    "lanip" => lan_ip = v,
                    "br" => lan_bridge = v,
                    "ztbin" => zt_bin_override = Some(PathBuf::from(v)),
                    "pkg" => pkg_dir = PathBuf::from(v),
                    _ => {}
                }
                matched = true;
                break;
            }
        }
        if !matched {
            i += 1;
        }
    }

    unsafe {
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
    }

    let pkg_dir = pkg_dir.canonicalize().unwrap_or(pkg_dir);
    let data_dir_abs = if data_dir.is_relative() {
        std::env::current_dir().unwrap_or_default().join(&data_dir)
    } else {
        data_dir
    };

    let (shared, warn) = supervisor::Shared::with_data_dir(&data_dir_abs);
    if let Some(w) = warn {
        eprintln!("zerotier-ctl: warning: {w}");
    }
    let stop_flag = Arc::new(AtomicBool::new(false));

    let bridge_flag = stop_flag.clone();
    let bridge_thread = thread::spawn(move || {
        while !bridge_flag.load(Ordering::Relaxed) {
            if SIG_RECEIVED.load(Ordering::SeqCst) {
                bridge_flag.store(true, Ordering::Relaxed);
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
    });

    let make_opts = |l: &str| supervisor::Options {
        listen: l.to_string(),
        data_dir: data_dir_abs.clone(),
        runtime_dir: runtime_dir.clone(),
        lan_ip: lan_ip.clone(),
        lan_bridge: lan_bridge.clone(),
        pkg_dir: pkg_dir.clone(),
        zt_bin_override: zt_bin_override.clone(),
        hooks,
    };

    let sup_opts = make_opts(&listen);
    let sup_shared = shared.clone();
    let sup_stop = stop_flag.clone();
    let (done_tx, done_rx) = mpsc::channel();
    let sup_handle = thread::spawn(move || {
        supervisor::run_supervisor(sup_opts, sup_shared, sup_stop);
        let _ = done_tx.send(());
    });

    let http_res = httpd::serve(make_opts(&listen), shared, stop_flag.clone());
    if let Err(e) = &http_res {
        eprintln!("zerotier-ctl: HTTP server error: {e}");
    }

    SIG_RECEIVED.store(true, Ordering::SeqCst);
    stop_flag.store(true, Ordering::Relaxed);
    let _ = done_rx.recv_timeout(Duration::from_secs(10));
    let _ = sup_handle.join();
    stop_flag.store(true, Ordering::Relaxed);
    let _ = bridge_thread.join();
    std::process::exit(if http_res.is_ok() { 0 } else { 1 });
}
