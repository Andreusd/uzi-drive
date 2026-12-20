//! Core drive power, BitLocker, mount, and busy-process controller for UziDrive.

use crate::config::{DriveConfig, DriveKind, runtime_dir};
use crate::keyring::{
    get_passphrase, has_passphrase, prompt_passphrase_gui, session_dbus_env, store_passphrase,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{info, warn};
use zbus::zvariant::{OwnedObjectPath, Value};

pub fn friendly_app_name(comm: &str) -> String {
    match comm {
        "nautilus" => "Files (nautilus)",
        "vlc" => "VLC",
        "mpv" => "mpv",
        "celluloid" => "Celluloid",
        "totem" => "Videos",
        "qbittorrent" | "qbittorrent-nox" => "qBittorrent",
        "Plex Media Serv" => "Plex Media Server",
        "Plex Transcoder" => "Plex Transcoder",
        "ffmpeg" => "FFmpeg",
        "bash" => "Terminal (bash)",
        "zsh" => "Terminal (zsh)",
        "fish" => "Terminal (fish)",
        "python3" => "Python",
        "rsync" => "rsync",
        "cp" => "File Copy (cp)",
        "mv" => "File Move (mv)",
        other => other,
    }
    .to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveState {
    Off,
    Disconnected,
    Locked,
    Unlocked,
    Mounted,
    Stale,
}

impl DriveState {
    pub fn as_str(&self) -> &'static str {
        match self {
            DriveState::Off => "off",
            DriveState::Disconnected => "disconnected",
            DriveState::Locked => "locked",
            DriveState::Unlocked => "unlocked",
            DriveState::Mounted => "mounted",
            DriveState::Stale => "stale",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusyProcess {
    pub pid: u32,
    pub comm: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriveOperation {
    pub drive_id: String,
    pub action: String,
    pub message: String,
    #[serde(default)]
    pub blockers: Vec<BusyProcess>,
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub updated_at: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriveStatus {
    pub state: DriveState,
    pub drive_id: String,
    pub name: String,
    #[serde(default)]
    pub kind: DriveKind,
    #[serde(default)]
    pub read_only: bool,
    pub mountpoint: String,
    pub disk_device: Option<String>,
    pub crypto_device: Option<String>,
    pub mapper_path: Option<String>,
    pub port_disabled: bool,
    pub keyring_saved: bool,
    pub total_gb: Option<f64>,
    pub used_gb: Option<f64>,
    pub free_gb: Option<f64>,
    pub busy_processes: Vec<BusyProcess>,
    pub operation: Option<DriveOperation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionResult {
    pub ok: bool,
    pub code: String,
    pub drive_id: String,
    pub message: String,
    pub blockers: Vec<BusyProcess>,
    pub status: Option<DriveStatus>,
}

fn safe_id(drive_id: Option<&str>) -> String {
    let cleaned: String = drive_id
        .unwrap_or("default")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

fn op_state_path(drive_id: Option<&str>) -> PathBuf {
    match drive_id {
        Some(id) if !id.is_empty() => runtime_dir().join(format!("op-{}.json", safe_id(Some(id)))),
        _ => runtime_dir().join("operation.json"),
    }
}

fn cancel_flag_path(drive_id: Option<&str>) -> PathBuf {
    match drive_id {
        Some(id) if !id.is_empty() => runtime_dir().join(format!("cancel-{}", safe_id(Some(id)))),
        _ => runtime_dir().join("cancel"),
    }
}

fn now_unix_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn set_operation_state(
    action: Option<&str>,
    message: &str,
    blockers: &[BusyProcess],
    drive_id: Option<&str>,
) {
    let path = op_state_path(drive_id);
    let Some(action) = action else {
        let _ = fs::remove_file(&path);
        return;
    };

    let payload = DriveOperation {
        drive_id: drive_id.unwrap_or("default").to_string(),
        action: action.to_string(),
        message: message.to_string(),
        blockers: blockers.to_vec(),
        pid: std::process::id(),
        updated_at: now_unix_secs(),
    };
    let tmp = path.with_extension("tmp");
    if let Ok(json) = serde_json::to_string(&payload)
        && fs::write(&tmp, json).is_ok()
    {
        let _ = fs::rename(&tmp, &path);
    }
}

pub fn get_operation_state(drive_id: Option<&str>) -> Option<DriveOperation> {
    let path = op_state_path(drive_id);
    if !path.exists() {
        return None;
    }
    let raw = fs::read_to_string(&path).ok()?;
    let data: DriveOperation = serde_json::from_str(&raw).ok()?;
    if data.pid > 0 {
        let alive = unsafe { libc::kill(data.pid as libc::pid_t, 0) };
        if alive != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                let _ = fs::remove_file(&path);
                return None;
            }
        }
    }
    Some(data)
}

pub fn request_cancel(drive_id: Option<&str>) {
    let _ = fs::write(cancel_flag_path(drive_id), now_unix_secs().to_string());
}

pub fn clear_cancel(drive_id: Option<&str>) {
    let _ = fs::remove_file(cancel_flag_path(drive_id));
}

pub fn is_cancel_requested(drive_id: Option<&str>) -> bool {
    if let Some(id) = drive_id
        && cancel_flag_path(Some(id)).exists()
    {
        return true;
    }
    cancel_flag_path(None).exists()
}

struct OpStateGuard {
    drive_id: String,
}

impl Drop for OpStateGuard {
    fn drop(&mut self) {
        set_operation_state(None, "", &[], Some(&self.drive_id));
    }
}

pub fn send_notification(
    cfg: &DriveConfig,
    title: &str,
    body: &str,
    urgency: &str,
    icon: &str,
) {
    if !cfg.notifications {
        return;
    }
    let Some(bus) = session_dbus_env() else {
        return;
    };
    let mut cmd = Command::new("notify-send");
    cmd.args(["-a", "UziDrive", "-u", urgency, "-i", icon, title, body])
        .env("DBUS_SESSION_BUS_ADDRESS", bus)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = cmd.spawn().and_then(|mut c| c.wait());
}

fn realpath_or_string(p: &str) -> String {
    fs::canonicalize(p)
        .map(|pb| pb.to_string_lossy().into_owned())
        .unwrap_or_else(|_| p.to_string())
}

fn unescape_proc_mount(s: &str) -> String {
    s.replace("\\040", " ")
}

/// Check /proc/mounts without touching the disk itself.
pub fn is_mounted(mountpoint: &str) -> bool {
    if mountpoint.is_empty() {
        return false;
    }
    let target = realpath_or_string(mountpoint);
    let Ok(content) = fs::read_to_string("/proc/mounts") else {
        return false;
    };
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let _src = parts.next();
        if let Some(raw_mnt) = parts.next() {
            let mnt = unescape_proc_mount(raw_mnt);
            if mnt == target || mnt == mountpoint {
                return true;
            }
        }
    }
    false
}

/// Return the active mountpoint from /proc/mounts (checking both configured path and mapper device).
pub fn find_active_mountpoint(cfg: &DriveConfig) -> Option<String> {
    let mut candidates: HashSet<String> = HashSet::new();
    let mapper = cfg.mapper_path();
    if Path::new(&mapper).exists() {
        candidates.insert(mapper.clone());
        candidates.insert(realpath_or_string(&mapper));
    }
    let target = if !cfg.mountpoint.is_empty() {
        Some(realpath_or_string(&cfg.mountpoint))
    } else {
        None
    };

    let content = fs::read_to_string("/proc/mounts").ok()?;
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let (Some(raw_src), Some(raw_mnt)) = (parts.next(), parts.next()) else {
            continue;
        };
        let src = unescape_proc_mount(raw_src);
        let mnt = unescape_proc_mount(raw_mnt);

        if let Some(ref tgt) = target
            && (&mnt == tgt || mnt == cfg.mountpoint)
        {
            return Some(mnt);
        }
        if !candidates.is_empty() {
            if candidates.contains(&src) {
                return Some(mnt);
            }
            if src.starts_with("/dev/") && Path::new(&src).exists() {
                let real_src = realpath_or_string(&src);
                if candidates.contains(&real_src) {
                    return Some(mnt);
                }
            }
        }
    }
    None
}

pub fn is_port_disabled(cfg: &DriveConfig) -> bool {
    fs::read_to_string(cfg.usb3_disable_path())
        .map(|s| s.trim() == "1")
        .unwrap_or(false)
}

pub fn resolve_disk_device(cfg: &DriveConfig) -> Option<String> {
    if Path::new(&cfg.disk_by_id).exists() {
        Some(realpath_or_string(&cfg.disk_by_id))
    } else {
        None
    }
}

pub fn resolve_crypto_device(cfg: &DriveConfig) -> Option<String> {
    let part = cfg.crypto_part_by_id();
    if Path::new(&part).exists() {
        return Some(realpath_or_string(&part));
    }
    let by_uuid = format!("/dev/disk/by-uuid/{}", cfg.crypto_uuid);
    if Path::new(&by_uuid).exists() {
        return Some(realpath_or_string(&by_uuid));
    }
    None
}

pub fn is_mapper_stale(cfg: &DriveConfig, crypto_dev: Option<&str>) -> bool {
    let mapper = cfg.mapper_path();
    if !Path::new(&mapper).exists() {
        return false;
    }
    let dm_real = realpath_or_string(&mapper);
    let Some(dm_name) = Path::new(&dm_real).file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let slaves_dir = PathBuf::from(format!("/sys/block/{dm_name}/slaves"));
    if !slaves_dir.is_dir() {
        return false;
    }
    let Ok(entries) = fs::read_dir(&slaves_dir) else {
        return false;
    };
    let slaves: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
    if slaves.is_empty() {
        return true;
    }
    let expected = crypto_dev
        .and_then(|c| Path::new(c).file_name())
        .and_then(|s| s.to_str());

    for slave in slaves {
        if !slave.exists() {
            return true;
        }
        if let Some(exp) = expected
            && slave.file_name().and_then(|s| s.to_str()) != Some(exp)
        {
            return true;
        }
    }
    false
}

/// Identify user processes currently holding files or working directories on mountpoint.
pub fn find_busy_processes(mountpoint: &str) -> Vec<BusyProcess> {
    if mountpoint.is_empty() {
        return Vec::new();
    }
    let target = realpath_or_string(mountpoint);
    let prefix = format!("{}/", target.trim_end_matches('/'));
    let my_pid = std::process::id();
    let mut found: HashMap<u32, BusyProcess> = HashMap::new();

    let mut add_pid = |pid: u32| {
        if pid == my_pid || found.contains_key(&pid) {
            return;
        }
        if let Ok(comm_raw) = fs::read_to_string(format!("/proc/{pid}/comm")) {
            let comm = comm_raw.trim().to_string();
            let label = friendly_app_name(&comm);
            found.insert(pid, BusyProcess { pid, comm, label });
        }
    };

    if let Ok(proc_entries) = fs::read_dir("/proc") {
        for entry in proc_entries.flatten() {
            let fname = entry.file_name();
            let Some(name_str) = fname.to_str() else {
                continue;
            };
            let Ok(pid) = name_str.parse::<u32>() else {
                continue;
            };
            if pid == my_pid {
                continue;
            }
            if let Ok(cwd) = fs::read_link(format!("/proc/{pid}/cwd")) {
                let cwd_s = cwd.to_string_lossy();
                if cwd_s == target || cwd_s.starts_with(&prefix) {
                    add_pid(pid);
                    continue;
                }
            }
            if let Ok(fd_entries) = fs::read_dir(format!("/proc/{pid}/fd")) {
                for fd in fd_entries.flatten() {
                    if let Ok(link) = fs::read_link(fd.path()) {
                        let link_s = link.to_string_lossy();
                        if link_s == target || link_s.starts_with(&prefix) {
                            add_pid(pid);
                            break;
                        }
                    }
                }
            }
        }
    }

    // Also run fuser -m to detect mmap'd files / system-service holds (e.g. Plex)
    if let Ok(out) = Command::new("fuser").args(["-m", &target]).output() {
        let combined = format!(
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        for token in combined.split_whitespace() {
            let digits: String = token.chars().filter(|c| c.is_ascii_digit()).collect();
            if let Ok(pid) = digits.parse::<u32>() {
                add_pid(pid);
            }
        }
    }

    let mut list: Vec<BusyProcess> = found.into_values().collect();
    list.sort_by(|a, b| {
        a.label
            .to_lowercase()
            .cmp(&b.label.to_lowercase())
            .then_with(|| a.pid.cmp(&b.pid))
    });
    list
}

fn statvfs_gb(path: &str) -> Option<(f64, f64, f64)> {
    let c_path = CString::new(path).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    let frsize = stat.f_frsize as f64;
    let gib = (1024_f64).powi(3);
    let total_gb = (((stat.f_blocks as f64) * frsize) / gib * 10.0).round() / 10.0;
    let free_gb = (((stat.f_bavail as f64) * frsize) / gib * 10.0).round() / 10.0;
    let used_gb = ((total_gb - free_gb) * 10.0).round() / 10.0;
    Some((total_gb, used_gb, free_gb))
}

/// Inspect current drive state with ZERO disk spin-up I/O.
pub async fn get_status(cfg: &DriveConfig, include_keyring: bool) -> DriveStatus {
    if cfg.is_internal() {
        let effective_mnt = cfg.expanded_mountpoint();
        let available = !effective_mnt.is_empty() && Path::new(&effective_mnt).is_dir();
        let state = if available {
            DriveState::Mounted
        } else {
            DriveState::Disconnected
        };
        let (total_gb, used_gb, free_gb) = if available {
            match statvfs_gb(&effective_mnt) {
                Some((t, u, f)) => (Some(t), Some(u), Some(f)),
                None => (None, None, None),
            }
        } else {
            (None, None, None)
        };

        return DriveStatus {
            state,
            drive_id: cfg.id.clone(),
            name: cfg.name.clone(),
            kind: cfg.kind,
            read_only: cfg.read_only,
            mountpoint: effective_mnt,
            disk_device: None,
            crypto_device: None,
            mapper_path: None,
            port_disabled: false,
            keyring_saved: false,
            total_gb,
            used_gb,
            free_gb,
            busy_processes: Vec::new(),
            operation: None,
        };
    }

    let port_disabled = is_port_disabled(cfg);
    let disk_dev = resolve_disk_device(cfg);
    let crypto_dev = resolve_crypto_device(cfg);
    let mapper = cfg.mapper_path();
    let mapper_exists = Path::new(&mapper).exists();
    let active_mnt = find_active_mountpoint(cfg);
    let mounted = active_mnt.is_some() || is_mounted(&cfg.mountpoint);
    let effective_mnt = active_mnt.unwrap_or_else(|| cfg.mountpoint.clone());
    let stale_mapper = if mapper_exists {
        is_mapper_stale(cfg, crypto_dev.as_deref())
    } else {
        false
    };

    let state = if stale_mapper {
        DriveState::Stale
    } else if disk_dev.is_none() {
        if mounted || mapper_exists {
            DriveState::Stale
        } else if port_disabled {
            DriveState::Off
        } else {
            DriveState::Disconnected
        }
    } else if mounted {
        DriveState::Mounted
    } else if mapper_exists {
        DriveState::Unlocked
    } else {
        DriveState::Locked
    };

    let (total_gb, used_gb, free_gb, busy_processes) =
        if state == DriveState::Mounted && !effective_mnt.is_empty() {
            let (t, u, f) = match statvfs_gb(&effective_mnt) {
                Some((t, u, f)) => (Some(t), Some(u), Some(f)),
                None => (None, None, None),
            };
            let mnt_clone = effective_mnt.clone();
            let busy = tokio::task::spawn_blocking(move || find_busy_processes(&mnt_clone))
                .await
                .unwrap_or_default();
            (t, u, f, busy)
        } else {
            (None, None, None, Vec::new())
        };

    let keyring_saved = if include_keyring {
        has_passphrase(&cfg.crypto_uuid).await
    } else {
        false
    };

    DriveStatus {
        state,
        drive_id: cfg.id.clone(),
        name: cfg.name.clone(),
        kind: cfg.kind,
        read_only: cfg.read_only,
        mountpoint: effective_mnt,
        disk_device: disk_dev,
        crypto_device: crypto_dev,
        mapper_path: if mapper_exists { Some(mapper) } else { None },
        port_disabled,
        keyring_saved,
        total_gb,
        used_gb,
        free_gb,
        busy_processes,
        operation: get_operation_state(Some(&cfg.id)),
    }
}

fn run_port_helper(cfg: &DriveConfig, args: &[&str]) -> (bool, String) {
    let helper = &cfg.port_helper;
    if !Path::new(helper).exists() {
        return (
            false,
            format!("Root port helper not installed at {helper}. Run scripts/install.sh once first."),
        );
    }

    let out = Command::new("sudo")
        .arg("-n")
        .arg(helper)
        .args(args)
        .output();

    match out {
        Ok(res) => {
            if res.status.success() {
                (true, String::from_utf8_lossy(&res.stdout).trim().to_string())
            } else {
                let stderr = String::from_utf8_lossy(&res.stderr).trim().to_string();
                let stdout = String::from_utf8_lossy(&res.stdout).trim().to_string();
                let err = if !stderr.is_empty() { stderr } else { stdout };
                if err.to_lowercase().contains("password is required") {
                    (
                        false,
                        "Passwordless sudo rule for uzidrive-usb-port is not installed. Run scripts/install.sh once."
                            .to_string(),
                    )
                } else if err.is_empty() {
                    (
                        false,
                        format!("Helper exited with code {:?}", res.status.code()),
                    )
                } else {
                    (false, err)
                }
            }
        }
        Err(e) => (false, format!("Failed to invoke sudo helper: {e}")),
    }
}

fn wake_usb_root_hub(cfg: &DriveConfig) {
    let hub_arg = format!("{}:001", cfg.root_hub_bus);
    let _ = Command::new("lsusb")
        .args(["-s", &hub_arg])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("lsusb")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Unlock BitLocker partition via UDisks2 D-Bus (never puts passphrase on argv or disk).
async fn unlock_via_udisks_dbus(crypto_dev: &str, passphrase: &str) -> (bool, String) {
    let Some(dev_name) = Path::new(crypto_dev).file_name().and_then(|s| s.to_str()) else {
        return (false, format!("Invalid crypto device path: {crypto_dev}"));
    };
    let obj_path = format!("/org/freedesktop/UDisks2/block_devices/{dev_name}");

    let conn = match zbus::Connection::system().await {
        Ok(c) => c,
        Err(e) => return (false, format!("System D-Bus connection failed: {e}")),
    };

    let options: HashMap<&str, Value<'_>> = HashMap::new();
    let reply = conn
        .call_method(
            Some("org.freedesktop.UDisks2"),
            obj_path.as_str(),
            Some("org.freedesktop.UDisks2.Encrypted"),
            "Unlock",
            &(passphrase, options),
        )
        .await;

    match reply {
        Ok(msg) => {
            let cleartext = msg
                .body()
                .deserialize::<OwnedObjectPath>()
                .map(|p| p.to_string())
                .unwrap_or_else(|_| "unlocked".to_string());
            (true, cleartext)
        }
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("AlreadyUnlocked") || msg.to_lowercase().contains("already unlocked") {
                (true, "already unlocked".to_string())
            } else {
                (false, msg)
            }
        }
    }
}

fn unmount_drive(cfg: &DriveConfig) -> (bool, String) {
    let active_mnt = find_active_mountpoint(cfg).or_else(|| {
        if is_mounted(&cfg.mountpoint) {
            Some(cfg.mountpoint.clone())
        } else {
            None
        }
    });
    let Some(active_mnt) = active_mnt else {
        return (true, "already unmounted".to_string());
    };

    unsafe {
        libc::sync();
    }

    // For fstab mounts under /mnt/*, prefer passwordless root helper first to avoid GNOME Polkit prompt.
    if active_mnt.starts_with("/mnt/") && Path::new(&cfg.port_helper).exists() {
        let (ok, _) = run_port_helper(cfg, &["umount", &active_mnt]);
        if ok && !is_mounted(&active_mnt) {
            return (true, "unmounted via helper".to_string());
        }
    }

    // For udisks2 mounts (/run/media/<user>/<label>) or fallback: udisksctl works cleanly without root.
    let mapper = cfg.mapper_path();
    if Path::new(&mapper).exists()
        && let Ok(out) = Command::new("udisksctl")
            .args(["unmount", "--no-user-interaction", "-b", &mapper])
            .output()
        && (out.status.success() || !is_mounted(&active_mnt))
    {
        return (true, "unmounted via udisksctl".to_string());
    }

    // Fallback: plain umount
    match Command::new("umount").arg(&active_mnt).output() {
        Ok(out) => {
            if out.status.success() || !is_mounted(&active_mnt) {
                (true, "unmounted via umount".to_string())
            } else {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                (
                    false,
                    if err.is_empty() {
                        "Failed to unmount".to_string()
                    } else {
                        err
                    },
                )
            }
        }
        Err(e) => (false, format!("Failed to invoke umount: {e}")),
    }
}

fn lock_drive(cfg: &DriveConfig, crypto_dev: Option<&str>) -> (bool, String) {
    let mapper = cfg.mapper_path();
    if !Path::new(&mapper).exists() {
        return (true, "already locked".to_string());
    }
    if let Some(cdev) = crypto_dev
        && let Ok(out) = Command::new("udisksctl")
            .args(["lock", "--no-user-interaction", "-b", cdev])
            .output()
    {
        if out.status.success() || !Path::new(&mapper).exists() {
            return (true, "locked via udisksctl".to_string());
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return (false, if !err.is_empty() { err } else { stdout });
    }
    (
        false,
        "Cannot lock BitLocker device (udisksctl unavailable or partition missing)".to_string(),
    )
}

pub async fn power_on(
    cfg: &DriveConfig,
    auto_unlock: bool,
    prompt_gui: bool,
    on_status: Option<&(dyn Fn(&str) + Send + Sync)>,
) -> ActionResult {
    if cfg.is_internal() {
        return ActionResult {
            ok: false,
            code: "not_supported".to_string(),
            drive_id: cfg.id.clone(),
            message: format!("{} is internal storage and cannot be powered on/off.", cfg.name),
            blockers: Vec::new(),
            status: Some(get_status(cfg, false).await),
        };
    }
    clear_cancel(Some(&cfg.id));
    let status = get_status(cfg, false).await;

    let emit = |msg: &str| {
        info!("[{}] {}", cfg.id, msg);
        if let Some(cb) = on_status {
            cb(msg);
        }
    };

    if status.state == DriveState::Mounted {
        let msg = format!(
            "{} is already ON and mounted at {}.",
            cfg.name, status.mountpoint
        );
        return ActionResult {
            ok: true,
            code: "already_on".to_string(),
            drive_id: cfg.id.clone(),
            message: msg,
            blockers: Vec::new(),
            status: Some(status),
        };
    }

    let _guard = OpStateGuard {
        drive_id: cfg.id.clone(),
    };
    set_operation_state(
        Some("waking"),
        &format!("Waking {}...", cfg.name),
        &[],
        Some(&cfg.id),
    );

    if status.state == DriveState::Stale {
        emit("Cleaning up stale mount/mapper from previous disconnect...");
        if cfg.mountpoint.starts_with("/mnt/") {
            let cfg_c = cfg.clone();
            let _ = tokio::task::spawn_blocking(move || {
                run_port_helper(
                    &cfg_c,
                    &["cleanup-stale", &cfg_c.mountpoint, &cfg_c.mapper_name],
                )
            })
            .await;
        }
    }

    // 1. Re-enable USB ports if disabled or drive not present
    if status.port_disabled || status.disk_device.is_none() {
        emit("Re-enabling USB ports...");
        let cfg_c = cfg.clone();
        let (ok, msg) = tokio::task::spawn_blocking(move || {
            run_port_helper(&cfg_c, &["on", &cfg_c.usb3_port, &cfg_c.usb2_port])
        })
        .await
        .unwrap_or((false, "Task join error".to_string()));

        if !ok {
            send_notification(
                cfg,
                &format!("UziDrive — {} Error", cfg.name),
                &msg,
                "critical",
                "drive-harddisk-usb",
            );
            return ActionResult {
                ok: false,
                code: "helper_error".to_string(),
                drive_id: cfg.id.clone(),
                message: msg,
                blockers: Vec::new(),
                status: Some(get_status(cfg, false).await),
            };
        }

        emit("Waking USB root hub...");
        let cfg_c = cfg.clone();
        let _ = tokio::task::spawn_blocking(move || wake_usb_root_hub(&cfg_c)).await;

        let deadline = Instant::now() + Duration::from_secs(cfg.wake_timeout_sec);
        let mut last_poke = Instant::now();
        while Instant::now() < deadline {
            if resolve_crypto_device(cfg).is_some() {
                break;
            }
            if last_poke.elapsed() >= Duration::from_millis(2500) {
                let cfg_c = cfg.clone();
                let _ = tokio::task::spawn_blocking(move || wake_usb_root_hub(&cfg_c)).await;
                last_poke = Instant::now();
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    let Some(crypto_dev) = resolve_crypto_device(cfg) else {
        let msg = format!(
            "{} did not appear within {}s. Check that the USB cable is plugged in.",
            cfg.name, cfg.wake_timeout_sec
        );
        send_notification(
            cfg,
            &format!("{} not found", cfg.name),
            &msg,
            "critical",
            "drive-harddisk-usb",
        );
        return ActionResult {
            ok: false,
            code: "wake_timeout".to_string(),
            drive_id: cfg.id.clone(),
            message: msg,
            blockers: Vec::new(),
            status: Some(get_status(cfg, false).await),
        };
    };

    // 2. Unlock BitLocker via GNOME Keyring
    let mapper = cfg.mapper_path();
    if auto_unlock && !Path::new(&mapper).exists() {
        set_operation_state(
            Some("unlocking"),
            &format!("Unlocking {}...", cfg.name),
            &[],
            Some(&cfg.id),
        );
        let mut passphrase = get_passphrase(&cfg.crypto_uuid).await;

        if passphrase.is_none() && prompt_gui {
            let name_c = cfg.name.clone();
            passphrase = tokio::task::spawn_blocking(move || prompt_passphrase_gui(&name_c))
                .await
                .unwrap_or(None);
            if let Some(ref pw) = passphrase
                && let Err(e) = store_passphrase(&cfg.crypto_uuid, &cfg.name, pw).await
            {
                warn!("Could not save passphrase to keyring: {}", e);
            }
        }

        let Some(pw) = passphrase else {
            let msg = format!(
                "{} is awake ({crypto_dev}), but no BitLocker password was found in GNOME Keyring. \
                 Save it once with 'uzidrive set-password {}' or via the tray menu.",
                cfg.name, cfg.id
            );
            send_notification(
                cfg,
                &format!("{} awake (Locked)", cfg.name),
                &msg,
                "normal",
                "drive-harddisk-usb",
            );
            return ActionResult {
                ok: false,
                code: "no_passphrase".to_string(),
                drive_id: cfg.id.clone(),
                message: msg,
                blockers: Vec::new(),
                status: Some(get_status(cfg, false).await),
            };
        };

        emit("Unlocking BitLocker volume via GNOME Keyring...");
        let (ok, unlock_msg) = unlock_via_udisks_dbus(&crypto_dev, &pw).await;
        if !ok {
            let msg = format!("Failed to unlock {}: {}", cfg.name, unlock_msg);
            send_notification(
                cfg,
                &format!("{} unlock failed", cfg.name),
                &msg,
                "critical",
                "drive-harddisk-usb",
            );
            return ActionResult {
                ok: false,
                code: "unlock_failed".to_string(),
                drive_id: cfg.id.clone(),
                message: msg,
                blockers: Vec::new(),
                status: Some(get_status(cfg, false).await),
            };
        }
    }

    // 3. Mount filesystem (supports both systemd /etc/fstab /mnt/* and udisks2 /run/media/*)
    if Path::new(&mapper).exists() && find_active_mountpoint(cfg).is_none() {
        set_operation_state(
            Some("mounting"),
            &format!("Mounting {}...", cfg.name),
            &[],
            Some(&cfg.id),
        );
        let is_fstab_mnt = cfg.mountpoint.starts_with("/mnt/");
        let mnt_label = if cfg.mountpoint.is_empty() {
            cfg.name.as_str()
        } else {
            cfg.mountpoint.as_str()
        };
        emit(&format!("Mounting {mnt_label}..."));

        if !is_fstab_mnt {
            let mapper_c = mapper.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = Command::new("udisksctl")
                    .args(["mount", "--no-user-interaction", "-b", &mapper_c])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            })
            .await;
        }

        let start = Instant::now();
        let timeout = Duration::from_secs(cfg.mount_timeout_sec);
        let mut tried_manual_mount = false;
        while start.elapsed() < timeout {
            if find_active_mountpoint(cfg).is_some() {
                break;
            }
            if !tried_manual_mount && start.elapsed() > Duration::from_secs(3) {
                tried_manual_mount = true;
                let cfg_c = cfg.clone();
                let mapper_c = mapper.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if is_fstab_mnt {
                        let _ = Command::new("mount")
                            .arg(&cfg_c.mountpoint)
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                    if find_active_mountpoint(&cfg_c).is_none() {
                        let _ = Command::new("udisksctl")
                            .args(["mount", "--no-user-interaction", "-b", &mapper_c])
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                })
                .await;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    drop(_guard);
    let final_status = get_status(cfg, false).await;
    if final_status.state == DriveState::Mounted {
        let free_txt = final_status
            .free_gb
            .map(|f| format!(" ({f:.0} GB free)"))
            .unwrap_or_default();
        let msg = format!(
            "{} is ON and mounted at {}{}.",
            cfg.name, final_status.mountpoint, free_txt
        );
        send_notification(
            cfg,
            &format!("{} Ready", cfg.name),
            &msg,
            "normal",
            "drive-harddisk-usb",
        );
        return ActionResult {
            ok: true,
            code: "mounted".to_string(),
            drive_id: cfg.id.clone(),
            message: msg,
            blockers: Vec::new(),
            status: Some(final_status),
        };
    }

    let msg = format!(
        "{} woke up (state: {}), but did not mount.",
        cfg.name,
        final_status.state.as_str()
    );
    send_notification(
        cfg,
        &format!("{} Awake", cfg.name),
        &msg,
        "normal",
        "drive-harddisk-usb",
    );
    ActionResult {
        ok: false,
        code: "not_mounted".to_string(),
        drive_id: cfg.id.clone(),
        message: msg,
        blockers: Vec::new(),
        status: Some(final_status),
    }
}

pub async fn power_off(
    cfg: &DriveConfig,
    wait_if_busy: bool,
    timeout_sec: Option<u64>,
    on_status: Option<&(dyn Fn(&str) + Send + Sync)>,
) -> ActionResult {
    if cfg.is_internal() {
        return ActionResult {
            ok: false,
            code: "not_supported".to_string(),
            drive_id: cfg.id.clone(),
            message: format!("{} is internal storage and cannot be powered on/off.", cfg.name),
            blockers: Vec::new(),
            status: Some(get_status(cfg, false).await),
        };
    }
    clear_cancel(Some(&cfg.id));
    let status = get_status(cfg, false).await;

    let emit = |msg: &str| {
        info!("[{}] {}", cfg.id, msg);
        if let Some(cb) = on_status {
            cb(msg);
        }
    };

    if status.state == DriveState::Off {
        return ActionResult {
            ok: true,
            code: "already_off".to_string(),
            drive_id: cfg.id.clone(),
            message: format!("{} is already OFF (USB port disabled).", cfg.name),
            blockers: Vec::new(),
            status: Some(status),
        };
    }

    if status.state == DriveState::Stale {
        emit("Cleaning up stale mount/mapper and disabling USB port...");
        let cfg_c = cfg.clone();
        let (ok, msg) = tokio::task::spawn_blocking(move || {
            if cfg_c.mountpoint.starts_with("/mnt/") {
                let _ = run_port_helper(
                    &cfg_c,
                    &["cleanup-stale", &cfg_c.mountpoint, &cfg_c.mapper_name],
                );
            }
            run_port_helper(&cfg_c, &["off", &cfg_c.usb3_port, &cfg_c.usb2_port])
        })
        .await
        .unwrap_or((false, "Task join error".to_string()));
        let final_st = get_status(cfg, false).await;
        return ActionResult {
            ok,
            code: if ok { "off" } else { "helper_error" }.to_string(),
            drive_id: cfg.id.clone(),
            message: if ok {
                format!("Cleaned stale mount and powered off {}.", cfg.name)
            } else {
                msg
            },
            blockers: Vec::new(),
            status: Some(final_st),
        };
    }

    let wait_limit = timeout_sec.unwrap_or(cfg.busy_wait_timeout_sec);
    let active_mnt = find_active_mountpoint(cfg).or_else(|| {
        if is_mounted(&cfg.mountpoint) {
            Some(cfg.mountpoint.clone())
        } else {
            None
        }
    });

    let _guard = OpStateGuard {
        drive_id: cfg.id.clone(),
    };

    // 1. Warn & wait if drive is busy
    if let Some(ref mnt) = active_mnt {
        let mnt_c = mnt.clone();
        let mut blockers = tokio::task::spawn_blocking(move || find_busy_processes(&mnt_c))
            .await
            .unwrap_or_default();

        if !blockers.is_empty() {
            let unique_names = |bs: &[BusyProcess]| -> String {
                let set: BTreeSet<&str> = bs.iter().map(|b| b.label.as_str()).collect();
                set.into_iter().collect::<Vec<_>>().join(", ")
            };

            let names = unique_names(&blockers);
            let warn_msg = format!(
                "{} is busy ({names}). Close them to continue powering off.",
                cfg.name
            );
            emit(&format!("WARNING: {warn_msg}"));
            send_notification(
                cfg,
                &format!("⚠️ {} is Busy", cfg.name),
                &warn_msg,
                "normal",
                "drive-harddisk-usb",
            );

            if !wait_if_busy {
                return ActionResult {
                    ok: false,
                    code: "busy".to_string(),
                    drive_id: cfg.id.clone(),
                    message: warn_msg,
                    blockers,
                    status: Some(get_status(cfg, false).await),
                };
            }

            set_operation_state(
                Some("waiting_busy"),
                &format!("Waiting for: {names}"),
                &blockers,
                Some(&cfg.id),
            );
            let deadline = Instant::now() + Duration::from_secs(wait_limit);
            let poll_dur = Duration::from_secs_f64(cfg.busy_poll_interval_sec.max(0.05));
            let mut last_names = names;

            let mut cleared = false;
            while Instant::now() < deadline {
                if is_cancel_requested(Some(&cfg.id)) {
                    clear_cancel(Some(&cfg.id));
                    let msg = format!("Power-off cancelled while waiting for {last_names}.");
                    send_notification(
                        cfg,
                        &format!("{} Power-Off Cancelled", cfg.name),
                        &msg,
                        "normal",
                        "drive-harddisk-usb",
                    );
                    return ActionResult {
                        ok: false,
                        code: "cancelled".to_string(),
                        drive_id: cfg.id.clone(),
                        message: msg,
                        blockers: Vec::new(),
                        status: Some(get_status(cfg, false).await),
                    };
                }

                let mnt_c = mnt.clone();
                blockers = tokio::task::spawn_blocking(move || find_busy_processes(&mnt_c))
                    .await
                    .unwrap_or_default();
                if blockers.is_empty() {
                    cleared = true;
                    break;
                }

                let cur_names = unique_names(&blockers);
                if cur_names != last_names {
                    last_names = cur_names.clone();
                    set_operation_state(
                        Some("waiting_busy"),
                        &format!("Waiting for: {cur_names}"),
                        &blockers,
                        Some(&cfg.id),
                    );
                    emit(&format!("Still waiting for: {cur_names}"));
                }
                tokio::time::sleep(poll_dur).await;
            }

            if !cleared {
                let msg = format!(
                    "Timed out waiting for {last_names} to release {mnt}. Drive remains ON."
                );
                send_notification(
                    cfg,
                    &format!("{} Power-Off Timed Out", cfg.name),
                    &msg,
                    "critical",
                    "drive-harddisk-usb",
                );
                return ActionResult {
                    ok: false,
                    code: "busy_timeout".to_string(),
                    drive_id: cfg.id.clone(),
                    message: msg,
                    blockers,
                    status: Some(get_status(cfg, false).await),
                };
            }
        }
    }

    // 2. Unmount cleanly
    if let Some(ref mnt) = active_mnt {
        set_operation_state(
            Some("powering_off"),
            &format!("Unmounting {}...", cfg.name),
            &[],
            Some(&cfg.id),
        );
        emit(&format!("Unmounting {mnt}..."));
        let cfg_c = cfg.clone();
        let (ok, umount_msg) = tokio::task::spawn_blocking(move || unmount_drive(&cfg_c))
            .await
            .unwrap_or((false, "Task join error".to_string()));
        if !ok {
            let mnt_c = mnt.clone();
            let blockers = tokio::task::spawn_blocking(move || find_busy_processes(&mnt_c))
                .await
                .unwrap_or_default();
            let msg = format!("Could not unmount {mnt}: {umount_msg}");
            send_notification(
                cfg,
                &format!("{} Unmount Failed", cfg.name),
                &msg,
                "critical",
                "drive-harddisk-usb",
            );
            return ActionResult {
                ok: false,
                code: "unmount_failed".to_string(),
                drive_id: cfg.id.clone(),
                message: msg,
                blockers,
                status: Some(get_status(cfg, false).await),
            };
        }
    }

    // 3. Lock BitLocker
    let crypto_dev = resolve_crypto_device(cfg);
    set_operation_state(
        Some("powering_off"),
        &format!("Locking {}...", cfg.name),
        &[],
        Some(&cfg.id),
    );
    emit("Locking BitLocker volume...");
    let cfg_c = cfg.clone();
    let crypto_c = crypto_dev.clone();
    let (ok, lock_msg) =
        tokio::task::spawn_blocking(move || lock_drive(&cfg_c, crypto_c.as_deref()))
            .await
            .unwrap_or((false, "Task join error".to_string()));
    if !ok {
        let msg = format!("Could not lock BitLocker: {lock_msg}");
        send_notification(
            cfg,
            &format!("{} Lock Failed", cfg.name),
            &msg,
            "critical",
            "drive-harddisk-usb",
        );
        return ActionResult {
            ok: false,
            code: "lock_failed".to_string(),
            drive_id: cfg.id.clone(),
            message: msg,
            blockers: Vec::new(),
            status: Some(get_status(cfg, false).await),
        };
    }

    // 4. Safe SCSI spin-down & head park via udisksctl power-off
    if let Some(disk_dev) = resolve_disk_device(cfg) {
        set_operation_state(
            Some("powering_off"),
            &format!("Spinning down {}...", cfg.name),
            &[],
            Some(&cfg.id),
        );
        emit(&format!("Spinning down platters cleanly ({disk_dev})..."));
        let disk_c = disk_dev.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(out) = Command::new("udisksctl")
                .args(["power-off", "--no-user-interaction", "-b", &disk_c])
                .output()
                && !out.status.success()
            {
                warn!(
                    "udisksctl power-off returned {:?}: {}",
                    out.status.code(),
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
        })
        .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    // 5. Disable USB ports (USB3 + USB2 companion)
    set_operation_state(
        Some("powering_off"),
        &format!("Disabling USB port for {}...", cfg.name),
        &[],
        Some(&cfg.id),
    );
    emit(&format!(
        "Disabling USB port ({} + {})...",
        cfg.usb3_port, cfg.usb2_port
    ));
    let cfg_c = cfg.clone();
    let (ok, port_msg) = tokio::task::spawn_blocking(move || {
        run_port_helper(&cfg_c, &["off", &cfg_c.usb3_port, &cfg_c.usb2_port])
    })
    .await
    .unwrap_or((false, "Task join error".to_string()));
    if !ok {
        let msg = format!("Drive spun down, but failed to disable USB port: {port_msg}");
        send_notification(
            cfg,
            &format!("{} Port Disable Failed", cfg.name),
            &msg,
            "critical",
            "drive-harddisk-usb",
        );
        return ActionResult {
            ok: false,
            code: "helper_error".to_string(),
            drive_id: cfg.id.clone(),
            message: msg,
            blockers: Vec::new(),
            status: Some(get_status(cfg, false).await),
        };
    }

    drop(_guard);
    let final_status = get_status(cfg, false).await;
    let msg = format!("{} safely spun down and USB port disabled.", cfg.name);
    send_notification(
        cfg,
        &format!("{} Powered Off", cfg.name),
        &msg,
        "normal",
        "drive-harddisk-usb",
    );
    ActionResult {
        ok: true,
        code: "off".to_string(),
        drive_id: cfg.id.clone(),
        message: msg,
        blockers: Vec::new(),
        status: Some(final_status),
    }
}

pub async fn toggle_drive(
    cfg: &DriveConfig,
    prompt_gui: bool,
    on_status: Option<&(dyn Fn(&str) + Send + Sync)>,
) -> ActionResult {
    if cfg.is_internal() {
        return ActionResult {
            ok: false,
            code: "not_supported".to_string(),
            drive_id: cfg.id.clone(),
            message: format!("{} is internal storage and cannot be toggled.", cfg.name),
            blockers: Vec::new(),
            status: Some(get_status(cfg, false).await),
        };
    }
    let status = get_status(cfg, false).await;
    match status.state {
        DriveState::Mounted | DriveState::Unlocked | DriveState::Stale => {
            power_off(cfg, true, None, on_status).await
        }
        _ => power_on(cfg, true, prompt_gui, on_status).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_flags_are_per_drive() {
        let id_a = format!("test-cancel-a-{}", std::process::id());
        let id_b = format!("test-cancel-b-{}", std::process::id());
        clear_cancel(Some(&id_a));
        clear_cancel(Some(&id_b));
        clear_cancel(None);

        request_cancel(Some(&id_a));
        assert!(is_cancel_requested(Some(&id_a)));
        assert!(!is_cancel_requested(Some(&id_b)));

        clear_cancel(Some(&id_a));
        assert!(!is_cancel_requested(Some(&id_a)));
    }

    #[test]
    fn operation_state_roundtrips_and_clears() {
        let id = format!("test-op-{}", std::process::id());
        set_operation_state(Some("waking"), "Waking drive", &[], Some(&id));
        let op = get_operation_state(Some(&id)).expect("operation should exist");
        assert_eq!(op.action, "waking");
        assert_eq!(op.message, "Waking drive");
        assert_eq!(op.pid, std::process::id());

        set_operation_state(None, "", &[], Some(&id));
        assert!(get_operation_state(Some(&id)).is_none());
    }

    #[test]
    fn friendly_names_map_known_apps() {
        assert_eq!(friendly_app_name("nautilus"), "Files (nautilus)");
        assert_eq!(friendly_app_name("vlc"), "VLC");
        assert_eq!(friendly_app_name("custom-app"), "custom-app");
    }
}
