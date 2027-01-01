use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub networks: Vec<String>,
    pub primary_port: u16,
    pub allow_managed: bool,
    pub allow_global: bool,
    pub allow_default: bool,
    pub allow_dns: bool,
    pub lan_masquerade: bool,
    pub lan_access_masq: bool,
    pub policy_routing: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            networks: Vec::new(),
            primary_port: 9993,
            allow_managed: true,
            allow_global: false,
            allow_default: false,
            allow_dns: false,
            lan_masquerade: false,
            lan_access_masq: true,
            policy_routing: true,
        }
    }
}

impl Settings {
    pub fn validated(&self) -> Result<Settings, String> {
        let mut out = self.clone();
        if out.primary_port == 0 {
            out.primary_port = 9993;
        }
        if out.primary_port < 1024 {
            return Err("端口需在 1024–65535 之间".to_string());
        }
        let mut seen = HashSet::new();
        let mut list = Vec::new();
        for raw in &self.networks {
            let id = raw.trim().to_lowercase();
            if id.is_empty() {
                continue;
            }
            if id.len() != 16 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!("网络 ID 格式无效（需 16 位十六进制）：{:?}", raw));
            }
            if seen.insert(id.clone()) {
                list.push(id);
            }
        }
        if list.len() > 16 {
            return Err("最多支持 16 个网络".to_string());
        }
        out.networks = list;
        Ok(out)
    }

    pub fn hook_flags(&self) -> String {
        format!(
            "policy={},lan_masq={},lan_access_masq={}",
            self.policy_routing, self.lan_masquerade, self.lan_access_masq
        )
    }
}

pub fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("settings.json")
}

pub fn load_settings(data_dir: &Path) -> (Settings, Option<String>) {
    let p = settings_path(data_dir);
    match fs::read(&p) {
        Ok(b) => match serde_json::from_slice::<Settings>(&b) {
            Ok(s) => match s.validated() {
                Ok(v) => (v, None),
                Err(e) => (Settings::default(), Some(format!("配置校验失败，使用默认配置: {e}"))),
            },
            Err(e) => (Settings::default(), Some(format!("配置解析失败，使用默认配置: {e}"))),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Settings::default(), None),
        Err(e) => (Settings::default(), Some(format!("读取配置失败: {e}"))),
    }
}

pub fn save_settings(data_dir: &Path, s: &Settings) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("创建目录失败: {e}"))?;
    let _ = fs::set_permissions(data_dir, fs::Permissions::from_mode(0o700));
    let b = serde_json::to_vec_pretty(s).map_err(|e| format!("序列化失败: {e}"))?;
    write_atomic_0600(&settings_path(data_dir), &b).map_err(|e| format!("写入配置失败: {e}"))
}

fn write_atomic_0600(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    fs::rename(&tmp, path)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalConf {
    settings: LocalConfSettings,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalConfSettings {
    primary_port: u16,
    port_mapping_enabled: bool,
    allow_managed: bool,
    allow_global: bool,
    allow_default: bool,
    #[serde(rename = "allowDNS")]
    allow_dns: bool,
}

pub fn render_local_conf(s: &Settings) -> Vec<u8> {
    let cfg = LocalConf {
        settings: LocalConfSettings {
            primary_port: s.primary_port,
            port_mapping_enabled: true,
            allow_managed: s.allow_managed,
            allow_global: s.allow_global,
            allow_default: s.allow_default,
            allow_dns: s.allow_dns,
        },
    };
    let mut b = serde_json::to_vec_pretty(&cfg).unwrap_or_default();
    b.push(b'\n');
    b
}

pub fn write_local_conf(home: &Path, s: &Settings) -> std::io::Result<bool> {
    fs::create_dir_all(home)?;
    let b = render_local_conf(s);
    let p = home.join("local.conf");
    if let Ok(old) = fs::read(&p) {
        if old == b {
            return Ok(false);
        }
    }
    write_atomic_0600(&p, &b)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_safe_for_router() {
        let s = Settings::default();
        assert!(s.networks.is_empty());
        assert!(s.allow_managed);
        assert!(!s.allow_default);
        assert!(!s.allow_global);
        assert!(!s.allow_dns);
        assert_eq!(s.primary_port, 9993);
    }

    #[test]
    fn validation_normalizes_and_rejects_bad_ids() {
        let mut s = Settings {
            networks: vec![" 8056C2E21C000001 ".into(), "8056c2e21c000001".into(), "".into()],
            ..Default::default()
        };
        let v = s.validated().unwrap();
        assert_eq!(v.networks, vec!["8056c2e21c000001".to_string()]);
        s.networks = vec!["nothex".into()];
        assert!(s.validated().is_err());
        s.networks = (0u32..17).map(|i| format!("{i:016x}")).collect();
        assert!(s.validated().is_err());
        s.networks = vec![];
        s.primary_port = 80;
        assert!(s.validated().is_err());
    }

    #[test]
    fn local_conf_keys_match_zerotier_schema() {
        let s = Settings::default();
        let b = render_local_conf(&s);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        let st = &v["settings"];
        assert_eq!(st["primaryPort"], 9993);
        assert_eq!(st["allowManaged"], true);
        assert_eq!(st["allowDNS"], false);
        assert_eq!(st["portMappingEnabled"], true);
    }
}
