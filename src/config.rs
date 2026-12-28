//! Configuration management for UziDrive (supports multiple independent drives).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/root"))
}

pub fn config_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("uzidrive");
    }
    home_dir().join(".config").join("uzidrive")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("UZIDRIVE_DATA_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("uzidrive");
    }
    home_dir().join(".local").join("share").join("uzidrive")
}

pub fn web_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("UZIDRIVE_WEB_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    let installed = data_dir().join("web");
    if installed.is_dir() {
        return installed;
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local = cwd.join("client").join("dist");
        if local.is_dir() {
            return local;
        }
    }
    installed
}

pub fn icons_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("UZIDRIVE_ICONS_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    let installed = data_dir().join("icons");
    if installed.is_dir() {
        return installed;
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local = cwd.join("icons");
        if local.is_dir() {
            return local;
        }
    }
    installed
}

pub fn runtime_dir() -> PathBuf {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let uid = unsafe { libc::getuid() };
            format!("/run/user/{uid}")
        });
    let path = PathBuf::from(base).join("uzidrive");
    let _ = fs::create_dir_all(&path);
    path
}

pub fn slugify_drive_id(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = true;
    for ch in name.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "drive".to_string()
    } else {
        slug
    }
}

fn default_id() -> String {
    "external".to_string()
}
fn default_name() -> String {
    "External HDD".to_string()
}
fn default_disk_by_id() -> String {
    "/dev/disk/by-id/usb-YOUR_DRIVE_ID-0:0".to_string()
}
fn default_crypto_part_suffix() -> String {
    "-part2".to_string()
}
fn default_crypto_uuid() -> String {
    "00000000-0000-0000-0000-000000000000".to_string()
}
fn default_mapper_name() -> String {
    "YOUR_MAPPER_NAME".to_string()
}
fn default_mountpoint() -> String {
    "/mnt/External".to_string()
}
fn default_usb3_port() -> String {
    "2-0:1.0/usb2-port1".to_string()
}
fn default_usb2_port() -> String {
    "1-0:1.0/usb1-port3".to_string()
}
fn default_root_hub_bus() -> String {
    "002".to_string()
}
fn default_port_helper() -> String {
    "/usr/local/sbin/uzidrive-usb-port".to_string()
}
fn default_wake_timeout_sec() -> u64 {
    20
}
fn default_mount_timeout_sec() -> u64 {
    12
}
fn default_busy_wait_timeout_sec() -> u64 {
    300
}
fn default_busy_poll_interval_sec() -> f64 {
    1.5
}
fn default_true() -> bool {
    true
}
fn default_version() -> u32 {
    2
}
fn default_web_host() -> String {
    "0.0.0.0".to_string()
}
fn default_web_port() -> u16 {
    8001
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DriveKind {
    #[default]
    External,
    Internal,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DriveConfig {
    #[serde(default = "default_id")]
    pub id: String,
    #[serde(default = "default_name")]
    pub name: String,
    #[serde(default)]
    pub kind: DriveKind,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_in_tray: Option<bool>,
    #[serde(default = "default_disk_by_id")]
    pub disk_by_id: String,
    #[serde(default = "default_crypto_part_suffix")]
    pub crypto_part_suffix: String,
    #[serde(default = "default_crypto_uuid")]
    pub crypto_uuid: String,
    #[serde(default = "default_mapper_name")]
    pub mapper_name: String,
    #[serde(default = "default_mountpoint")]
    pub mountpoint: String,
    #[serde(default = "default_usb3_port")]
    pub usb3_port: String,
    #[serde(default = "default_usb2_port")]
    pub usb2_port: String,
    #[serde(default = "default_root_hub_bus")]
    pub root_hub_bus: String,
    #[serde(default = "default_port_helper")]
    pub port_helper: String,
    #[serde(default = "default_wake_timeout_sec")]
    pub wake_timeout_sec: u64,
    #[serde(default = "default_mount_timeout_sec")]
    pub mount_timeout_sec: u64,
    #[serde(default = "default_busy_wait_timeout_sec")]
    pub busy_wait_timeout_sec: u64,
    #[serde(default = "default_busy_poll_interval_sec")]
    pub busy_poll_interval_sec: f64,
    #[serde(default = "default_true")]
    pub notifications: bool,
}

impl Default for DriveConfig {
    fn default() -> Self {
        Self {
            id: default_id(),
            name: default_name(),
            kind: DriveKind::External,
            read_only: false,
            show_in_tray: None,
            disk_by_id: default_disk_by_id(),
            crypto_part_suffix: default_crypto_part_suffix(),
            crypto_uuid: default_crypto_uuid(),
            mapper_name: default_mapper_name(),
            mountpoint: default_mountpoint(),
            usb3_port: default_usb3_port(),
            usb2_port: default_usb2_port(),
            root_hub_bus: default_root_hub_bus(),
            port_helper: default_port_helper(),
            wake_timeout_sec: default_wake_timeout_sec(),
            mount_timeout_sec: default_mount_timeout_sec(),
            busy_wait_timeout_sec: default_busy_wait_timeout_sec(),
            busy_poll_interval_sec: default_busy_poll_interval_sec(),
            notifications: true,
        }
    }
}

impl DriveConfig {
    pub fn is_internal(&self) -> bool {
        self.kind == DriveKind::Internal
    }

    pub fn is_shown_in_tray(&self) -> bool {
        self.show_in_tray.unwrap_or(!self.is_internal())
    }

    pub fn expanded_mountpoint(&self) -> String {
        let trimmed = self.mountpoint.trim();
        if trimmed == "~" {
            return home_dir().to_string_lossy().into_owned();
        }
        if let Some(rest) = trimmed.strip_prefix("~/") {
            return home_dir().join(rest).to_string_lossy().into_owned();
        }
        self.mountpoint.clone()
    }

    pub fn crypto_part_by_id(&self) -> String {
        format!("{}{}", self.disk_by_id, self.crypto_part_suffix)
    }

    pub fn mapper_path(&self) -> String {
        format!("/dev/mapper/{}", self.mapper_name)
    }

    pub fn usb3_disable_path(&self) -> PathBuf {
        PathBuf::from("/sys/bus/usb/devices")
            .join(&self.usb3_port)
            .join("disable")
    }

    #[allow(dead_code)]
    pub fn usb2_disable_path(&self) -> PathBuf {
        PathBuf::from("/sys/bus/usb/devices")
            .join(&self.usb2_port)
            .join("disable")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_true")]
    pub notifications: bool,
    #[serde(default = "default_true")]
    pub web_enabled: bool,
    #[serde(default = "default_web_host")]
    pub web_host: String,
    #[serde(default = "default_web_port")]
    pub web_port: u16,
    #[serde(default = "default_true")]
    pub tls: bool,
    #[serde(default = "default_true")]
    pub require_pin: bool,
    #[serde(default = "default_drives")]
    pub drives: Vec<DriveConfig>,
}

fn default_drives() -> Vec<DriveConfig> {
    vec![DriveConfig::default()]
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: default_version(),
            notifications: true,
            web_enabled: true,
            web_host: default_web_host(),
            web_port: default_web_port(),
            tls: true,
            require_pin: true,
            drives: default_drives(),
        }
    }
}

fn parse_drive_value(raw: &Value, fallback_notifications: bool) -> DriveConfig {
    let mut drv: DriveConfig = serde_json::from_value(raw.clone()).unwrap_or_default();
    if let Some(obj) = raw.as_object() {
        if !obj.contains_key("notifications") {
            drv.notifications = fallback_notifications;
        }
        let has_id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());
        if !has_id {
            drv.id = slugify_drive_id(&drv.name);
        }
    }
    drv
}

pub fn load_app_config() -> AppConfig {
    load_app_config_from(&config_path())
}

pub fn load_app_config_from(path: &Path) -> AppConfig {
    if !path.exists() {
        let app_cfg = AppConfig::default();
        let _ = save_app_config_to(&app_cfg, path);
        return app_cfg;
    }

    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return AppConfig::default(),
    };

    let raw: Value = match serde_json::from_str(&content) {
        Ok(v) => v,
        Err(_) => return AppConfig::default(),
    };

    let Some(obj) = raw.as_object() else {
        return AppConfig::default();
    };

    // v2 multi-drive schema
    if let Some(arr) = obj.get("drives").and_then(|v| v.as_array())
        && !arr.is_empty()
    {
        let global_notif = obj
            .get("notifications")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let web_enabled = obj
            .get("web_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let web_host = obj
            .get("web_host")
            .and_then(|v| v.as_str())
            .unwrap_or("0.0.0.0")
            .to_string();
        let web_port = obj
            .get("web_port")
            .and_then(|v| v.as_u64())
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or(8001);
        let tls = obj.get("tls").and_then(|v| v.as_bool()).unwrap_or(true);
        let require_pin = obj
            .get("require_pin")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let version = obj
            .get("version")
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(2);

        let mut drives: Vec<DriveConfig> = arr
            .iter()
            .filter(|v| v.is_object())
            .map(|v| parse_drive_value(v, global_notif))
            .collect();
        if drives.is_empty() {
            drives.push(DriveConfig {
                notifications: global_notif,
                ..DriveConfig::default()
            });
        }
        return AppConfig {
            version,
            notifications: global_notif,
            web_enabled,
            web_host,
            web_port,
            tls,
            require_pin,
            drives,
        };
    }

    // Legacy v1 single-drive schema -> wrap seamlessly in AppConfig
    let drive = parse_drive_value(&raw, true);
    AppConfig {
        version: 2,
        notifications: drive.notifications,
        web_enabled: true,
        web_host: default_web_host(),
        web_port: default_web_port(),
        tls: true,
        require_pin: true,
        drives: vec![drive],
    }
}

pub fn save_app_config_to(app_cfg: &AppConfig, path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut payload = app_cfg.clone();
    payload.version = 2;
    let mut json = serde_json::to_string_pretty(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    json.push('\n');
    fs::write(path, json)
}

pub fn resolve_drive(app_cfg: &AppConfig, selector: Option<&str>) -> Result<DriveConfig, String> {
    if app_cfg.drives.is_empty() {
        return Err("No drives configured in UziDrive config.".to_string());
    }

    let Some(raw_sel) = selector.map(str::trim).filter(|s| !s.is_empty()) else {
        if app_cfg.drives.len() == 1 {
            return Ok(app_cfg.drives[0].clone());
        }
        let available = app_cfg
            .drives
            .iter()
            .map(|d| format!("{} ({})", d.id, d.name))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "Multiple drives configured; specify one of: {available}, or pass --all."
        ));
    };

    let needle = raw_sel.to_lowercase();

    // 1. Exact ID match
    if let Some(d) = app_cfg.drives.iter().find(|d| d.id.to_lowercase() == needle) {
        return Ok(d.clone());
    }
    // 2. Exact name match
    if let Some(d) = app_cfg
        .drives
        .iter()
        .find(|d| d.name.to_lowercase() == needle)
    {
        return Ok(d.clone());
    }
    // 3. Unique substring match on ID or name
    let matches: Vec<&DriveConfig> = app_cfg
        .drives
        .iter()
        .filter(|d| d.id.to_lowercase().contains(&needle) || d.name.to_lowercase().contains(&needle))
        .collect();
    if matches.len() == 1 {
        return Ok(matches[0].clone());
    }
    if matches.len() > 1 {
        let names = matches
            .iter()
            .map(|d| format!("{} ({})", d.id, d.name))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("Ambiguous drive '{raw_sel}' — matches: {names}"));
    }

    let available = app_cfg
        .drives
        .iter()
        .map(|d| format!("{} ({})", d.id, d.name))
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "Unknown drive '{raw_sel}'. Configured drives: {available}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn load_creates_default_and_roundtrips() {
        let tmp = TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        let mut cfg = load_app_config_from(&cfg_path);
        assert!(cfg_path.exists());
        assert_eq!(cfg.drives[0].mountpoint, "/mnt/External");

        cfg.drives[0].name = "Custom HDD".to_string();
        save_app_config_to(&cfg, &cfg_path).unwrap();
        let reloaded = load_app_config_from(&cfg_path);
        assert_eq!(reloaded.drives[0].name, "Custom HDD");
        assert_eq!(reloaded.drives[0].usb3_port, "2-0:1.0/usb2-port1");
    }

    #[test]
    fn v1_single_drive_migrates_seamlessly() {
        let tmp = TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        fs::write(
            &cfg_path,
            r#"{"name":"Legacy Drive","mountpoint":"/mnt/Legacy","usb3_port":"2-0:1.0/usb2-port1"}"#,
        )
        .unwrap();
        let app_cfg = load_app_config_from(&cfg_path);
        assert_eq!(app_cfg.drives.len(), 1);
        assert_eq!(app_cfg.drives[0].id, "legacy-drive");
        assert_eq!(app_cfg.drives[0].mountpoint, "/mnt/Legacy");
    }

    #[test]
    fn multi_drive_roundtrip_and_resolution() {
        let tmp = TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        let d1 = DriveConfig {
            id: "drive-a".into(),
            name: "Media Archive".into(),
            mountpoint: "/mnt/Media".into(),
            ..Default::default()
        };
        let d2 = DriveConfig {
            id: "drive-b".into(),
            name: "Backup Canvio".into(),
            mountpoint: "/run/media/user/Backup".into(),
            ..Default::default()
        };
        save_app_config_to(
            &AppConfig {
                drives: vec![d1, d2],
                ..Default::default()
            },
            &cfg_path,
        )
        .unwrap();

        let loaded = load_app_config_from(&cfg_path);
        assert_eq!(loaded.drives.len(), 2);
        assert_eq!(
            resolve_drive(&loaded, Some("drive-a")).unwrap().name,
            "Media Archive"
        );
        assert_eq!(resolve_drive(&loaded, Some("canvio")).unwrap().id, "drive-b");
        assert_eq!(
            resolve_drive(&loaded, Some("Backup Canvio")).unwrap().id,
            "drive-b"
        );
        assert!(resolve_drive(&loaded, None).is_err());
        assert!(resolve_drive(&loaded, Some("drive")).is_err());
        assert!(resolve_drive(&loaded, Some("nonexistent")).is_err());
    }

    #[test]
    fn internal_drive_defaults_and_tilde_expansion() {
        let tmp = TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        fs::write(
            &cfg_path,
            r#"{
              "version": 2,
              "drives": [
                {
                  "id": "internal",
                  "name": "Internal Storage",
                  "kind": "internal",
                  "mountpoint": "~",
                  "read_only": true
                }
              ]
            }"#,
        )
        .unwrap();

        let loaded = load_app_config_from(&cfg_path);
        assert_eq!(loaded.drives.len(), 1);
        let d = &loaded.drives[0];
        assert!(d.is_internal());
        assert!(d.read_only);
        assert!(!d.is_shown_in_tray());
        assert_eq!(d.expanded_mountpoint(), home_dir().to_string_lossy());
    }
}
