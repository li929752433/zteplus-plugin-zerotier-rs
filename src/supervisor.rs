use crate::settings::{load_settings, save_settings, write_local_conf, Settings};
use crate::ztcli::{lan_cidr, parse_zt_networks, run_zt_cli, zt_ipv4_cidrs, ZTInfo, ZTNetwork};
use serde::Serialize;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Write};
use std::net::TcpStream;
use std::os::unix::process::CommandExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct Options {
    pub listen: String,
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub lan_ip: String,
    pub lan_bridge: String,
    pub pkg_dir: PathBuf,
    pub zt_bin_override: Option<PathBuf>,
    pub hooks: bool,
}

#[derive(Clone, Serialize)]
pub struct StatusSnapshot {
    pub controller: &'static str,
    pub running: bool,
    pub ready: bool,
    pub address: String,
    pub online: bool,
    pub version: String,
    #[serde(rename = "interface")]
    pub interface: String,
    pub policy_active: bool,
    pub networks: Vec<ZTNetwork>,
    pub peer_count: usize,
    pub settings: Settings,
    pub last_error: String,
    pub hint: String,
    pub updated_at: String,
}

impl StatusSnapshot {
    fn initial(s: Settings) -> Self {
        Self {
            controller: "rust",
            running: false,
            ready: false,
            address: String::new(),
            online: false,
            version: String::new(),
            interface: String::new(),
            policy_active: false,
            networks: Vec::new(),
            peer_count: 0,
            settings: s,
            last_error: String::new(),
            hint: String::new(),
            updated_at: now_rfc3339(),
        }
    }
}

pub struct App {
    pub settings: Settings,
    pub status: StatusSnapshot,
}

pub struct Shared {
    pub inner: Mutex<App>,
}

impl Shared {
    pub fn with_data_dir(data_dir: &Path) -> (Arc<Self>, Option<String>) {
        let (s, warn) = load_settings(data_dir);
        if warn.is_none() && !crate::settings::settings_path(data_dir).exists() {
            let _ = save_settings(data_dir, &s);
        }
        let mut st = StatusSnapshot::initial(s.clone());
        if let Some(ref w) = warn {
            st.last_error = w.clone();
        }
        (Arc::new(Self { inner: Mutex::new(App { settings: s, status: st }) }), warn)
    }

    pub fn update_status(&self, f: impl FnOnce(&mut StatusSnapshot)) {
        if let Ok(mut g) = self.inner.lock() {
            let cur_settings = g.settings.clone();
            f(&mut g.status);
            g.status.settings = cur_settings;
        }
    }

    pub fn settings(&self) -> Settings {
        self.inner.lock().map(|g| g.settings.clone()).unwrap_or_default()
    }

    pub fn update_settings(&self, data_dir: &Path, next: Settings) -> Result<Settings, String> {
        let clean = next.validated()?;
        save_settings(data_dir, &clean)?;
        if let Ok(mut g) = self.inner.lock() {
            g.settings = clean.clone();
            g.status.settings = clean.clone();
        }
        Ok(clean)
    }
}

#[allow(deprecated)]
fn now_rfc3339() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as libc::time_t;
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::gmtime_r(&secs, &mut tm).is_null() {
            return String::new();
        }
        let mut buf = [0u8; 32];
        let n = libc::strftime(buf.as_mut_ptr() as *mut libc::c_char, buf.len(), b"%Y-%m-%dT%H:%M:%SZ\0".as_ptr() as *const libc::c_char, &tm);
        String::from_utf8_lossy(&buf[..n]).to_string()
    }
}

fn log(msg: &str) {
    eprintln!("zerotier-ctl: {msg}");
}

pub fn prepare_kernel(opts: &Options) -> Result<PathBuf, String> {
    let cache_dir = opts.runtime_dir.join("cache");
    fs::create_dir_all(&cache_dir).map_err(|e| format!("创建内核缓存目录失败: {e}"))?;
    let dest = cache_dir.join("zerotier-one");
    let marker = cache_dir.join("zerotier-one.marker");

    if let Some(custom) = &opts.zt_bin_override {
        if !custom.exists() {
            return Err(format!("指定的内核路径不存在: {}", custom.display()));
        }
        return Ok(custom.clone());
    }

    let xz_path = opts.pkg_dir.join("bin/zerotier-one.xz");
    if xz_path.exists() {
        let src_meta = fs::metadata(&xz_path).map_err(|e| format!("读取 zerotier-one.xz 信息失败: {e}"))?;
        let sig = format!("xz:{}", src_meta.len());
        if marker.exists() && fs::read_to_string(&marker).map(|s| s.trim() == sig).unwrap_or(false) {
            if fs::metadata(&dest).map(|m| m.len() > 1024).unwrap_or(false) {
                let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o755));
                return Ok(dest);
            }
        }
        let f = File::open(&xz_path).map_err(|e| format!("打开 zerotier-one.xz 失败: {e}"))?;
        let mut reader = BufReader::new(f);
        let tmp = cache_dir.join("zerotier-one.tmp");
        {
            let mut out = File::create(&tmp).map_err(|e| format!("创建临时内核文件失败: {e}"))?;
            lzma_rs::xz_decompress(&mut reader, &mut out).map_err(|e| format!("解压 ZeroTier 内核失败: {e}"))?;
            out.flush().map_err(|e| format!("写入内核失败: {e}"))?;
        }
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755)).map_err(|e| format!("chmod 失败: {e}"))?;
        fs::rename(&tmp, &dest).map_err(|e| format!("替换内核文件失败: {e}"))?;
        let _ = fs::write(&marker, format!("{sig}\n"));
        log(&format!("ZeroTier 内核已解压到 tmpfs: {}", dest.display()));
        return Ok(dest);
    }

    let plain = opts.pkg_dir.join("bin/zerotier-one");
    if plain.exists() {
        fs::copy(&plain, &dest).map_err(|e| format!("暂存内核到 tmpfs 失败: {e}"))?;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o755)).map_err(|e| format!("chmod 失败: {e}"))?;
        return Ok(dest);
    }

    Err("插件包中未找到 bin/zerotier-one.xz 内核".to_string())
}

struct ChildGuard {
    child: Child,
    pgid: libc::pid_t,
}

impl ChildGuard {
    fn stop(&mut self) {
        unsafe {
            libc::kill(-self.pgid, libc::SIGTERM);
            libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(80));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        unsafe {
            libc::kill(-self.pgid, libc::SIGKILL);
        }
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

fn spawn_kernel(kernel: &Path, port: u16, home: &Path) -> Result<ChildGuard, String> {
    let mut cmd = Command::new(kernel);
    cmd.arg(format!("-p{port}"))
        .arg(home)
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0);
            Ok(())
        });
    }
    let child = cmd.spawn().map_err(|e| format!("启动 ZeroTier 内核失败: {e}"))?;
    let pid = child.id() as libc::pid_t;
    Ok(ChildGuard { child, pgid: pid })
}

fn run_hook(opts: &Options, name: &str) {
    if !opts.hooks {
        return;
    }
    let script = opts.pkg_dir.join("scripts").join(name);
    if !script.exists() {
        return;
    }
    let mut cmd = Command::new("sh");
    cmd.arg(&script)
        .current_dir(&opts.pkg_dir)
        .env("RPKG_RUNTIME_DIR", &opts.runtime_dir)
        .env("RPKG_LAN_BRIDGE", &opts.lan_bridge)
        .env("RPKG_LAN_IP", &opts.lan_ip)
        .env("RPKG_PKG_DIR", &opts.pkg_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match cmd.spawn() {
        Ok(mut child) => {
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                match child.try_wait() {
                    Ok(Some(st)) => {
                        if !st.success() {
                            log(&format!("hook {name} exited {st}"));
                        }
                        break;
                    }
                    Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(60)),
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        log(&format!("hook {name} timed out"));
                        break;
                    }
                }
            }
        }
        Err(e) => log(&format!("hook {name} spawn failed: {e}")),
    }
}

fn write_net_env(opts: &Options, s: &Settings, dev: &str, nets: &[ZTNetwork]) {
    let content = format!(
        "DEV={dev}\nLAN_CIDR={}\nLAN_MASQ={}\nLAN_ACCESS_MASQ={}\nZT_CIDRS={}\nPOLICY={}\n",
        lan_cidr(&opts.lan_ip),
        if s.lan_masquerade { "1" } else { "0" },
        if s.lan_access_masq { "1" } else { "0" },
        zt_ipv4_cidrs(nets),
        if s.policy_routing { "1" } else { "0" },
    );
    let p = opts.runtime_dir.join("net.env");
    let tmp = opts.runtime_dir.join("net.env.tmp");
    if fs::write(&tmp, content).is_ok() {
        let _ = fs::rename(&tmp, &p);
    }
}

fn write_status_txt(opts: &Options, st: &StatusSnapshot) {
    let state = if !st.running { "未运行" } else if st.ready { "运行中" } else { "启动中" };
    let mut s = String::new();
    s.push_str(&format!("ZeroTier 组网状态（纯 Rust 控制器）\n  服务: {state}\n"));
    if st.ready {
        s.push_str(&format!("  ZeroTier 地址: {}（在线: {}）\n", dash(&st.address), st.online));
        s.push_str(&format!("  内核版本: {}\n", dash(&st.version)));
    } else {
        s.push_str("  ZeroTier 地址: 等待本地 API 就绪…\n");
    }
    s.push_str(&format!("  接口: {}\n  策略路由: {}\n", dash(&st.interface), on_off(st.policy_active)));
    if st.networks.is_empty() {
        s.push_str("  网络: （无）\n");
    } else {
        s.push_str("  网络:\n");
        for n in &st.networks {
            let ip = if n.assigned_addresses.is_empty() { "未分配".to_string() } else { n.assigned_addresses.join(", ") };
            s.push_str(&format!("    - {}  {}  状态={}  IP={}\n", dash(&n.id), dash(&n.name), dash(&n.status), ip));
        }
    }
    if !st.hint.is_empty() {
        s.push_str(&format!("  提示: {}\n", st.hint));
    }
    if !st.last_error.is_empty() {
        s.push_str(&format!("  最近错误: {}\n", st.last_error));
    }
    let _ = fs::write(opts.runtime_dir.join("status.txt"), s);
}

fn dash(v: &str) -> &str {
    if v.is_empty() { "—" } else { v }
}

fn on_off(b: bool) -> &'static str {
    if b { "已启用" } else { "未启用" }
}

pub fn run_supervisor(opts: Options, shared: Arc<Shared>, shutdown: Arc<AtomicBool>) {
    if let Err(e) = fs::create_dir_all(&opts.runtime_dir) {
        log(&format!("create runtime dir failed: {e}"));
    }
    let home = opts.data_dir.join("zerotier-one");
    if let Err(e) = fs::create_dir_all(&home) {
        shared.update_status(|st| {
            st.last_error = format!("创建数据目录失败: {e}");
        });
        return;
    }

    let kernel = loop {
        if shutdown.load(Ordering::Relaxed) {
            return;
        }
        match prepare_kernel(&opts) {
            Ok(k) => break k,
            Err(e) => {
                shared.update_status(|st| st.last_error = e.clone());
                log(&format!("kernel prepare failed: {e}"));
                sleep_interruptible(&shutdown, Duration::from_secs(3));
            }
        }
    };

    let mut proc: Option<ChildGuard> = None;
    let mut backoff = Duration::from_secs(1);
    let mut last_start: Option<Instant> = None;
    let mut last_dev = String::new();
    let mut last_flags = String::new();
    let mut last_policy_sync = Instant::now();
    let mut join_attempts: HashMap<String, Instant> = HashMap::new();
    let mut last_summary = String::new();

    while !shutdown.load(Ordering::Relaxed) {
        let cur = shared.settings();
        match write_local_conf(&home, &cur) {
            Ok(true) if proc.is_some() && last_start.map(|t| t.elapsed() > Duration::from_secs(5)).unwrap_or(true) => {
                log("local.conf changed; restarting zerotier-one");
                if let Some(mut c) = proc.take() {
                    c.stop();
                }
                last_start = None;
            }
            Err(e) => log(&format!("write local.conf failed: {e}")),
            _ => {}
        }

        if proc.is_none() {
            let ready_to_start = match last_start {
                None => true,
                Some(t) => t.elapsed() >= backoff,
            };
            if ready_to_start {
                match spawn_kernel(&kernel, cur.primary_port, &home) {
                    Ok(c) => {
                        let pid = c.child.id();
                        log(&format!("started zerotier-one pid={pid} port={}", cur.primary_port));
                        proc = Some(c);
                        last_start = Some(Instant::now());
                        backoff = Duration::from_secs(1);
                    }
                    Err(e) => {
                        shared.update_status(|st| {
                            st.running = false;
                            st.ready = false;
                            st.last_error = e.clone();
                            st.updated_at = now_rfc3339();
                        });
                        last_start = Some(Instant::now());
                        backoff = (backoff * 2).min(Duration::from_secs(30));
                    }
                }
            }
        }

        if let Some(ref mut c) = proc {
            if !c.is_alive() {
                log("zerotier-one exited; scheduling restart");
                let _ = proc.take();
                last_start = Some(Instant::now());
                backoff = (backoff * 2).min(Duration::from_secs(30));
                if !last_dev.is_empty() {
                    run_hook(&opts, "net_down.sh");
                    last_dev.clear();
                }
                let _ = fs::remove_file(opts.runtime_dir.join("net.env"));
                shared.update_status(|st| {
                    st.running = false;
                    st.ready = false;
                    st.interface.clear();
                    st.policy_active = false;
                    st.last_error = "ZeroTier 进程退出，正在退避重启".to_string();
                    st.updated_at = now_rfc3339();
                });
            } else {
                reconcile(&opts, &shared, &home, &kernel, &cur, &mut last_dev, &mut last_flags, &mut last_policy_sync, &mut join_attempts, &mut last_summary);
            }
        }

        sleep_interruptible(&shutdown, Duration::from_millis(1500));
    }

    if let Some(mut c) = proc.take() {
        c.stop();
    }
    run_hook(&opts, "net_down.sh");
    let _ = fs::remove_file(opts.runtime_dir.join("net.env"));
    shared.update_status(|st| {
        st.running = false;
        st.updated_at = now_rfc3339();
    });
    log("supervisor stopped cleanly");
}

#[allow(clippy::too_many_arguments)]
fn reconcile(
    opts: &Options,
    shared: &Arc<Shared>,
    home: &Path,
    kernel: &Path,
    cur: &Settings,
    last_dev: &mut String,
    last_flags: &mut String,
    last_policy_sync: &mut Instant,
    join_attempts: &mut HashMap<String, Instant>,
    last_summary: &mut String,
) {
    let now = now_rfc3339();
    let info_raw = match run_zt_cli(kernel, home, Duration::from_secs(5), &["info"]) {
        Ok(b) => b,
        Err(_) => {
            shared.update_status(|st| {
                st.running = true;
                st.ready = false;
                st.networks = Vec::new();
                st.interface = last_dev.clone();
                st.hint = "等待 ZeroTier 本地 API 就绪（首次启动生成设备身份约 10–30 秒）".to_string();
                st.last_error = String::new();
                st.updated_at = now.clone();
            });
            return;
        }
    };
    let info: ZTInfo = serde_json::from_slice(&info_raw).unwrap_or_default();

    let mut nets = run_zt_cli(kernel, home, Duration::from_secs(5), &["listnetworks"])
        .map(|b| parse_zt_networks(&b))
        .unwrap_or_default();

    let have: std::collections::HashSet<String> = nets.iter().map(|n| {
        let id = if n.id.is_empty() { &n.nwid } else { &n.id };
        id.to_lowercase()
    }).collect();
    let desired: std::collections::HashSet<String> = cur.networks.iter().cloned().collect();
    let mut op_err = String::new();

    for id in &cur.networks {
        if have.contains(id) {
            continue;
        }
        if let Some(t) = join_attempts.get(id) {
            if t.elapsed() < Duration::from_secs(20) {
                continue;
            }
        }
        join_attempts.insert(id.clone(), Instant::now());
        match run_zt_cli(kernel, home, Duration::from_secs(10), &["join", id]) {
            Ok(_) => log(&format!("joined network {id}")),
            Err(e) => {
                op_err = format!("加入网络 {id} 失败: {e}");
                log(&op_err);
            }
        }
    }

    let mut leave_ids: Vec<String> = have.iter().filter(|id| !desired.contains(*id)).cloned().collect();
    leave_ids.sort();
    for id in leave_ids {
        match run_zt_cli(kernel, home, Duration::from_secs(8), &["leave", &id]) {
            Ok(_) => {
                log(&format!("left network {id}"));
                join_attempts.remove(&id);
            }
            Err(e) => op_err = format!("离开网络 {id} 失败: {e}"),
        }
    }

    if cur.networks.len() != have.len() || !cur.networks.is_empty() {
        nets = run_zt_cli(kernel, home, Duration::from_secs(5), &["listnetworks"]).map(|b| parse_zt_networks(&b)).unwrap_or(nets);
    }

    let dev = nets.iter().map(|n| n.port_device_name.as_str()).find(|s| !s.is_empty()).unwrap_or("").to_string();
    let peer_count = run_zt_cli(kernel, home, Duration::from_secs(5), &["listpeers"])
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<serde_json::Value>>(&b).ok())
        .map(|v| v.len())
        .unwrap_or(0);

    let flags = cur.hook_flags();
    if !dev.is_empty() && dev != *last_dev {
        write_net_env(opts, cur, &dev, &nets);
        if !last_dev.is_empty() {
            run_hook(opts, "net_down.sh");
        }
        run_hook(opts, "net_up.sh");
        *last_dev = dev.clone();
        *last_flags = flags.clone();
        log(&format!("zt interface up: {dev} ({flags})"));
    } else if dev.is_empty() && !last_dev.is_empty() {
        run_hook(opts, "net_down.sh");
        let _ = fs::remove_file(opts.runtime_dir.join("net.env"));
        last_dev.clear();
        *last_flags = flags.clone();
    } else if !dev.is_empty() {
        write_net_env(opts, cur, &dev, &nets);
        if flags != *last_flags {
            run_hook(opts, "net_up.sh");
            *last_flags = flags.clone();
        } else if cur.policy_routing && last_policy_sync.elapsed() >= Duration::from_secs(15) {
            run_hook(opts, "policy_sync.sh");
            *last_policy_sync = Instant::now();
        }
    }

    let hint = if cur.networks.is_empty() {
        "尚未配置网络：在上方填入 Network ID（16 位十六进制）并保存，并到 ZeroTier Central 授权".to_string()
    } else if dev.is_empty() {
        "已提交加入，等待网络配置下发并创建 zt 接口；私有网络需先在 ZeroTier Central 授权本设备".to_string()
    } else {
        String::new()
    };

    let policy_active = !dev.is_empty() && cur.policy_routing;
    shared.update_status(|st| {
        st.running = true;
        st.ready = true;
        st.address = info.address.clone();
        st.online = info.online;
        st.version = info.version.clone();
        st.interface = dev.clone();
        st.policy_active = policy_active;
        st.networks = nets.clone();
        st.peer_count = peer_count;
        st.last_error = op_err.clone();
        st.hint = hint.clone();
        st.updated_at = now.clone();
    });
    let snap = shared.inner.lock().map(|g| g.status.clone()).ok();
    if let Some(st) = snap {
        write_status_txt(opts, &st);
        let key = format!("{}|{}|{}", st.ready, st.address, st.networks.len());
        if key != *last_summary {
            *last_summary = key;
            post_summary(opts, &st);
        }
    }
}

fn post_summary(_opts: &Options, st: &StatusSnapshot) {
    let (Ok(api), Ok(token)) = (std::env::var("RPKG_HOST_API"), std::env::var("RPKG_HOST_TOKEN")) else {
        return;
    };
    if api.is_empty() || token.is_empty() || !api.starts_with("http://") {
        return;
    }
    let rest = &api["http://".len()..];
    let Some(slash) = rest.find('/') else { return };
    let host_port = &rest[..slash];
    let base_path = rest[slash..].trim_end_matches('/');
    let path = format!("{base_path}/v1/summary");

    let text = if st.ready {
        format!("ZeroTier {} · 地址 {} · 网络 {} 个", if st.online { "在线" } else { "离线/重连中" }, dash(&st.address), st.networks.len())
    } else {
        format!("ZeroTier 启动中：{}", dash(&st.hint))
    };
    let body = serde_json::json!({
        "text": text.chars().take(200).collect::<String>(),
        "metrics": {
            "zerotier_address": dash(&st.address),
            "networks": st.networks.len().to_string(),
            "controller": "rust"
        }
    }).to_string();

    use std::net::ToSocketAddrs;
    let target = if host_port.contains(':') { host_port.to_string() } else { format!("{host_port}:80") };
    let Ok(addrs) = target.to_socket_addrs() else { return };
    if let Some(addr) = addrs.into_iter().next() {
        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(1500)) {
            let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
            let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
            let req = format!(
                "POST {path} HTTP/1.1\r\nHost: {host_port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(req.as_bytes());
            let _ = stream.flush();
        }
    }
}

fn sleep_interruptible(shutdown: &AtomicBool, d: Duration) {
    let start = Instant::now();
    while start.elapsed() < d && !shutdown.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(100));
    }
}

