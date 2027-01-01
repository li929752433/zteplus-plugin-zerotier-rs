use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Read;
use std::net::Ipv4Addr;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZTInfo {
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default, rename = "tcpFallbackActive")]
    pub tcp_fallback: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZTRoute {
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub via: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[allow(non_snake_case)]
pub struct ZTNetwork {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub nwid: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default, rename = "type")]
    pub net_type: String,
    #[serde(default)]
    pub mac: String,
    #[serde(default, rename = "assignedAddresses")]
    pub assigned_addresses: Vec<String>,
    #[serde(default)]
    pub routes: Vec<ZTRoute>,
    #[serde(default, rename = "portDeviceName")]
    pub port_device_name: String,
    #[serde(default, rename = "allowManaged")]
    pub allow_managed: bool,
    #[serde(default, rename = "allowGlobal")]
    pub allow_global: bool,
    #[serde(default, rename = "allowDefault")]
    pub allow_default: bool,
    #[serde(default, rename = "allowDNS")]
    pub allow_dns: bool,
    #[serde(default)]
    pub bridge: bool,
}

pub fn parse_zt_networks(b: &[u8]) -> Vec<ZTNetwork> {
    let s = String::from_utf8_lossy(b);
    let t = s.trim_start();
    if t.is_empty() || !t.starts_with('[') {
        return Vec::new();
    }
    serde_json::from_slice(b).unwrap_or_default()
}

pub fn run_zt_cli(kernel: &Path, home: &Path, timeout: Duration, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(kernel);
    cmd.arg0("zerotier-cli")
        .arg("-j")
        .arg(format!("-D{}", home.display()))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0);
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| format!("启动 zerotier-cli 失败: {e}"))?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let (tx_o, rx_o) = mpsc::channel();
    let (tx_e, rx_e) = mpsc::channel();
    thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stdout.read_to_end(&mut b);
        let _ = tx_o.send(b);
    });
    thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stderr.read_to_end(&mut b);
        let _ = tx_e.send(b);
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = rx_o.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
                let err = rx_e.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
                if status.success() {
                    return Ok(out);
                }
                let msg = String::from_utf8_lossy(if err.is_empty() { &out } else { &err }).trim().to_string();
                return Err(if msg.is_empty() { format!("zerotier-cli 退出: {status}") } else { msg });
            }
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("zerotier-cli {:?} 超时 ({}s)", args, timeout.as_secs()));
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("等待 zerotier-cli 出错: {e}"));
            }
        }
    }
}

pub fn parse_ipv4_cidr(raw: &str) -> Option<String> {
    let s = raw.trim();
    let (ip_part, mask_part) = s.split_once('/')?;
    let ip: Ipv4Addr = ip_part.parse().ok()?;
    let ones: u32 = mask_part.parse().ok()?;
    if ones > 32 || ones < 8 {
        return None;
    }
    let ip_u = u32::from(ip);
    let mask = if ones == 0 { 0 } else { u32::MAX << (32 - ones) };
    let net = Ipv4Addr::from(ip_u & mask);
    Some(format!("{net}/{ones}"))
}

pub fn zt_ipv4_cidrs(nets: &[ZTNetwork]) -> String {
    let mut set = BTreeSet::new();
    for n in nets {
        for a in &n.assigned_addresses {
            if let Some(c) = parse_ipv4_cidr(a) {
                set.insert(c);
            }
        }
    }
    set.into_iter().collect::<Vec<_>>().join(",")
}

pub fn lan_cidr(ip: &str) -> String {
    match ip.trim().parse::<Ipv4Addr>() {
        Ok(v4) => {
            let o = v4.octets();
            format!("{}.{}.{}.0/24", o[0], o[1], o[2])
        }
        Err(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cidr_helpers_work() {
        assert_eq!(parse_ipv4_cidr("192.168.195.123/24").as_deref(), Some("192.168.195.0/24"));
        assert_eq!(parse_ipv4_cidr("10.1.2.3/8").as_deref(), Some("10.0.0.0/8"));
        assert_eq!(parse_ipv4_cidr("2001:db8::1/64"), None);
        assert_eq!(parse_ipv4_cidr("192.0.2.1/4"), None);
        assert_eq!(lan_cidr("192.168.21.254"), "192.168.21.0/24");
        assert_eq!(lan_cidr("bad"), "");
        let mut n = ZTNetwork::default();
        n.assigned_addresses = vec!["10.147.20.5/24".into(), "fd00::1/64".into(), "10.147.20.9/24".into()];
        assert_eq!(zt_ipv4_cidrs(&[n]), "10.147.20.0/24");
    }

    #[test]
    fn parse_networks_handles_empty_and_plain_notice() {
        assert!(parse_zt_networks(b"").is_empty());
        assert!(parse_zt_networks(b"no networks").is_empty());
        let v = parse_zt_networks(br#"[{"id":"8056c2e21c000001","name":"home","status":"OK","portDeviceName":"zt0"}]"#);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].port_device_name, "zt0");
    }
}
