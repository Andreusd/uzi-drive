//! GNOME Keyring (Secret Service) integration for UziDrive BitLocker auto-unlock.
//!
//! Uses `oo7` (pure-Rust D-Bus Secret Service client) with transparent fallback
//! to `secret-tool` when needed. Never logs or prints passphrases.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub const KEYRING_SERVICE: &str = "uzidrive";

pub fn session_dbus_env() -> Option<String> {
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        && !addr.is_empty()
    {
        return Some(addr);
    }
    let uid = unsafe { libc::getuid() };
    let bus_path = format!("/run/user/{uid}/bus");
    if Path::new(&bus_path).exists() {
        Some(format!("unix:path={bus_path}"))
    } else {
        None
    }
}

fn candidate_attrs(crypto_uuid: &str) -> [Vec<(&'static str, &str)>; 3] {
    [
        vec![("service", KEYRING_SERVICE), ("uuid", crypto_uuid)],
        vec![("gvfs-luks-uuid", crypto_uuid)],
        vec![("uuid", crypto_uuid)],
    ]
}

async fn oo7_lookup(attrs: &[(&str, &str)]) -> Result<Option<String>, oo7::Error> {
    let service = oo7::dbus::Service::new().await?;
    let collection = service.default_collection().await?;
    if collection.is_locked().await? {
        let _ = collection.unlock(None).await;
    }
    let map: HashMap<&str, &str> = attrs.iter().copied().collect();
    let items = collection.search_items(&map).await?;
    for item in items {
        if item.is_locked().await.unwrap_or(false) {
            let _ = item.unlock(None).await;
        }
        if let Ok(secret) = item.secret().await {
            let text = String::from_utf8_lossy(secret.as_bytes())
                .trim_end_matches(['\r', '\n'])
                .to_string();
            if !text.is_empty() {
                return Ok(Some(text));
            }
        }
    }
    Ok(None)
}

async fn oo7_exists(attrs: &[(&str, &str)]) -> Result<bool, oo7::Error> {
    let service = oo7::dbus::Service::new().await?;
    let collection = service.default_collection().await?;
    let map: HashMap<&str, &str> = attrs.iter().copied().collect();
    let items = collection.search_items(&map).await?;
    Ok(!items.is_empty())
}

fn secret_tool_lookup(attrs: &[(&str, &str)]) -> Option<String> {
    let mut cmd = Command::new("secret-tool");
    cmd.arg("lookup");
    for (k, v) in attrs {
        cmd.arg(k).arg(v);
    }
    if let Some(bus) = session_dbus_env() {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", bus);
    }
    let out = cmd.output().ok()?;
    if out.status.success() {
        let text = String::from_utf8_lossy(&out.stdout)
            .trim_end_matches(['\r', '\n'])
            .to_string();
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

/// Look up the BitLocker passphrase in GNOME Keyring via D-Bus (`oo7`),
/// falling back to `secret-tool` if D-Bus Secret Service returns an error.
pub async fn get_passphrase(crypto_uuid: &str) -> Option<String> {
    for attrs in candidate_attrs(crypto_uuid) {
        match oo7_lookup(&attrs).await {
            Ok(Some(secret)) => return Some(secret),
            Ok(None) => continue,
            Err(_) => {
                if let Some(secret) = secret_tool_lookup(&attrs) {
                    return Some(secret);
                }
            }
        }
    }
    None
}

/// Check whether a passphrase for this drive exists in GNOME Keyring without
/// necessarily decrypting/copying the secret bytes when `oo7` is available.
pub async fn has_passphrase(crypto_uuid: &str) -> bool {
    for attrs in candidate_attrs(crypto_uuid) {
        match oo7_exists(&attrs).await {
            Ok(true) => return true,
            Ok(false) => continue,
            Err(_) => {
                if secret_tool_lookup(&attrs).is_some() {
                    return true;
                }
            }
        }
    }
    false
}

/// Store the BitLocker passphrase in GNOME Keyring (login keyring).
pub async fn store_passphrase(
    crypto_uuid: &str,
    drive_name: &str,
    passphrase: &str,
) -> Result<(), String> {
    if passphrase.is_empty() {
        return Err("Passphrase cannot be empty.".to_string());
    }

    let label = format!("UziDrive BitLocker ({drive_name})");

    // Try native Secret Service via oo7 first
    let oo7_res: Result<(), oo7::Error> = async {
        let service = oo7::dbus::Service::new().await?;
        let collection = service.default_collection().await?;
        if collection.is_locked().await? {
            collection.unlock(None).await?;
        }
        let mut attrs = HashMap::new();
        attrs.insert("service", KEYRING_SERVICE);
        attrs.insert("uuid", crypto_uuid);
        collection
            .create_item(&label, &attrs, oo7::Secret::text(passphrase), true, None)
            .await?;
        Ok(())
    }
    .await;

    if oo7_res.is_ok() {
        return Ok(());
    }

    // Fallback: secret-tool CLI
    let mut cmd = Command::new("secret-tool");
    cmd.args([
        "store",
        &format!("--label={label}"),
        "service",
        KEYRING_SERVICE,
        "uuid",
        crypto_uuid,
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    if let Some(bus) = session_dbus_env() {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", bus);
    }

    let mut child = cmd
        .spawn()
        .map_err(|_| "secret-tool is not installed (install libsecret).".to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(passphrase.as_bytes())
            .map_err(|e| format!("Failed writing passphrase to secret-tool: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("secret-tool failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!(
            "Failed to store passphrase in GNOME Keyring: {}",
            if err.is_empty() {
                "unknown secret-tool error"
            } else {
                &err
            }
        ));
    }
    Ok(())
}

/// Remove UziDrive's stored passphrase from GNOME Keyring.
pub async fn clear_passphrase(crypto_uuid: &str) -> bool {
    let oo7_res: Result<bool, oo7::Error> = async {
        let service = oo7::dbus::Service::new().await?;
        let collection = service.default_collection().await?;
        let mut attrs = HashMap::new();
        attrs.insert("service", KEYRING_SERVICE);
        attrs.insert("uuid", crypto_uuid);
        let items = collection.search_items(&attrs).await?;
        if items.is_empty() {
            return Ok(false);
        }
        for item in items {
            let _ = item.delete(None).await;
        }
        Ok(true)
    }
    .await;

    if let Ok(deleted) = oo7_res {
        return deleted;
    }

    let mut cmd = Command::new("secret-tool");
    cmd.args(["clear", "service", KEYRING_SERVICE, "uuid", crypto_uuid]);
    if let Some(bus) = session_dbus_env() {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", bus);
    }
    cmd.output().map(|o| o.status.success()).unwrap_or(false)
}

/// Prompt for the BitLocker passphrase using a native desktop dialog (`zenity` or `kdialog`).
pub fn prompt_passphrase_gui(drive_name: &str) -> Option<String> {
    let bus = session_dbus_env();

    let mut cmd = Command::new("zenity");
    cmd.args([
        "--password",
        &format!("--title=UziDrive — Unlock {drive_name}"),
    ]);
    if let Some(ref b) = bus {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", b);
    }
    if let Ok(out) = cmd.output() {
        if out.status.success() {
            let pw = String::from_utf8_lossy(&out.stdout)
                .trim_end_matches(['\r', '\n'])
                .to_string();
            if !pw.is_empty() {
                return Some(pw);
            }
        }
        return None;
    }

    let mut kcmd = Command::new("kdialog");
    kcmd.args([
        "--password",
        &format!("Enter BitLocker passphrase for {drive_name}:"),
        "--title",
        &format!("UziDrive — Unlock {drive_name}"),
    ]);
    if let Some(ref b) = bus {
        kcmd.env("DBUS_SESSION_BUS_ADDRESS", b);
    }
    if let Ok(out) = kcmd.output()
        && out.status.success()
    {
        let pw = String::from_utf8_lossy(&out.stdout)
            .trim_end_matches(['\r', '\n'])
            .to_string();
        if !pw.is_empty() {
            return Some(pw);
        }
    }

    None
}
