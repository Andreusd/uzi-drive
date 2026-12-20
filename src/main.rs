//! UziDrive — Programmatic multi-drive USB power, BitLocker auto-unlock, Web File Explorer,
//! and native D-Bus system tray control (Rust).

mod auth;
mod config;
mod controller;
mod files;
mod keyring;
mod server;
mod tls;
mod tray;

use auth::AuthManager;
use clap::{Parser, Subcommand};
use config::{AppConfig, DriveConfig, DriveKind, config_path, load_app_config, resolve_drive};
use controller::{
    ActionResult, DriveState, DriveStatus, get_status, power_off, power_on, request_cancel,
    toggle_drive,
};
use keyring::{clear_passphrase, prompt_passphrase_gui, store_passphrase};
use serde_json::json;
use std::io::{self, Read, Write};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "uzidrive",
    version,
    about = "UziDrive — Programmatic multi-drive power & BitLocker auto-unlock control."
)]
struct Cli {
    /// Output structured JSON
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// List configured drives
    List,

    /// Show drive state, free space, and busy apps
    Status {
        /// Drive ID or name (omit to show all drives)
        drive: Option<String>,
    },

    /// Enable USB port, wake drive, unlock BitLocker, and mount
    On {
        /// Drive ID or name
        drive: Option<String>,
        /// Turn ON all configured drives
        #[arg(long)]
        all: bool,
        /// Wake USB port without unlocking BitLocker
        #[arg(long)]
        no_unlock: bool,
        /// Prompt via GUI dialog if password not in keyring
        #[arg(long)]
        gui_prompt: bool,
    },

    /// Safely unmount, lock, spin down, and disable USB port
    Off {
        /// Drive ID or name
        drive: Option<String>,
        /// Power OFF all configured drives
        #[arg(long)]
        all: bool,
        /// Return immediately with busy warning instead of waiting
        #[arg(long)]
        no_wait: bool,
        /// Max seconds to wait if drive is busy
        #[arg(long)]
        timeout: Option<u64>,
    },

    /// Toggle a drive ON or OFF
    Toggle {
        /// Drive ID or name
        drive: Option<String>,
        /// Prompt via GUI dialog if unlocking without saved password
        #[arg(long)]
        gui_prompt: bool,
    },

    /// Cancel an in-progress busy wait during power-off
    Cancel {
        /// Drive ID or name (omit to cancel all)
        drive: Option<String>,
    },

    /// Save the BitLocker passphrase in GNOME Keyring
    SetPassword {
        /// Drive ID or name
        drive: Option<String>,
        /// Save the same passphrase for all configured drives
        #[arg(long)]
        all: bool,
        /// Use graphical password dialog
        #[arg(long)]
        gui: bool,
        /// Read passphrase from stdin
        #[arg(long)]
        stdin: bool,
    },

    /// Remove saved BitLocker passphrase from GNOME Keyring
    ClearPassword {
        /// Drive ID or name
        drive: Option<String>,
    },

    /// Print path to config.json
    ConfigPath,

    /// Show current Web UI pairing PIN and HTTPS LAN URL
    Pin,

    /// Rotate pairing PIN and revoke all paired browsers/devices
    ResetPin,

    /// Launch the system tray indicator in foreground
    Tray,

    /// Run the UziDrive web server (and optional tray)
    Serve {
        /// Bind host (default from config: 0.0.0.0)
        #[arg(long)]
        host: Option<String>,
        /// Bind port (default from config: 8001)
        #[arg(long)]
        port: Option<u16>,
        /// Run web server without system tray
        #[arg(long)]
        no_tray: bool,
        /// Disable HTTPS/TLS (override config)
        #[arg(long)]
        no_tls: bool,
        /// Disable PIN authentication (override config)
        #[arg(long)]
        no_pin: bool,
    },
}

fn print_status_human(status: &DriveStatus) {
    if status.kind == DriveKind::Internal {
        let mode = if status.read_only { "Read-Only" } else { "Read/Write" };
        let icon = if status.state == DriveState::Mounted {
            format!("🟢 Internal Storage ({mode})")
        } else {
            "⚪ Internal Path Unavailable".to_string()
        };
        println!("{} [{}]: {}", status.name, status.drive_id, icon);
        println!("  Mountpoint: {}", status.mountpoint);
        if let (Some(used), Some(free), Some(total)) =
            (status.used_gb, status.free_gb, status.total_gb)
        {
            println!(
                "  Space:      {used:.1} GB used / {free:.1} GB free ({total:.1} GB total)"
            );
        }
        return;
    }

    let icon = match status.state {
        DriveState::Mounted => "🟢 ON & Mounted",
        DriveState::Unlocked => "🟡 ON (Unlocked, Not Mounted)",
        DriveState::Locked => "🟡 ON (Locked — BitLocker)",
        DriveState::Off => "⚫ OFF (USB Port Disabled)",
        DriveState::Disconnected => "⚪ Disconnected (Cable Unplugged)",
        DriveState::Stale => "🔴 Stale Mount (Needs Cleanup)",
    };
    println!("{} [{}]: {}", status.name, status.drive_id, icon);
    if let Some(ref dev) = status.disk_device {
        println!("  Device:     {dev}");
    }
    if status.state == DriveState::Mounted {
        println!("  Mountpoint: {}", status.mountpoint);
        if let (Some(used), Some(free), Some(total)) =
            (status.used_gb, status.free_gb, status.total_gb)
        {
            println!(
                "  Space:      {used:.1} GB used / {free:.1} GB free ({total:.1} GB total)"
            );
        }
        if !status.busy_processes.is_empty() {
            let apps = status
                .busy_processes
                .iter()
                .map(|b| format!("{} (PID {})", b.label, b.pid))
                .collect::<Vec<_>>()
                .join(", ");
            println!("  Busy by:    {apps}");
        } else {
            println!("  Busy by:    None (safe to power off)");
        }
    }
    println!(
        "  Keyring:    {}",
        if status.keyring_saved {
            "Saved"
        } else {
            "Not saved"
        }
    );
    if let Some(ref op) = status.operation {
        println!("  Active op:  {} — {}", op.action, op.message);
    }
}

fn select_targets(
    app_cfg: &AppConfig,
    drive_arg: Option<&str>,
    all_flag: bool,
) -> Result<Vec<DriveConfig>, String> {
    if all_flag {
        Ok(app_cfg
            .drives
            .iter()
            .filter(|d| !d.is_internal())
            .cloned()
            .collect())
    } else {
        Ok(vec![resolve_drive(app_cfg, drive_arg)?])
    }
}

fn output_results(results: &[ActionResult], as_json: bool) -> ExitCode {
    if as_json {
        if results.len() == 1 {
            println!(
                "{}",
                serde_json::to_string_pretty(&results[0]).unwrap_or_default()
            );
        } else {
            let payload = json!({
                "ok": results.iter().all(|r| r.ok),
                "results": results,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).unwrap_or_default()
            );
        }
    } else {
        for r in results {
            println!("{}", r.message);
        }
    }

    if results.iter().all(|r| r.ok) {
        ExitCode::SUCCESS
    } else if results.iter().any(|r| r.code == "busy") {
        ExitCode::from(2)
    } else {
        ExitCode::from(1)
    }
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let app_cfg = load_app_config();
    let as_json = cli.json;

    let emit_fn = |msg: &str| {
        if !as_json {
            println!("{msg}");
            let _ = io::stdout().flush();
        }
    };

    match cli.command {
        Commands::ConfigPath => {
            println!("{}", config_path().display());
            ExitCode::SUCCESS
        }

        Commands::Pin => {
            let auth = match AuthManager::load_or_create() {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(1);
                }
            };
            let scheme = if app_cfg.tls { "https" } else { "http" };
            let ip = server::get_lan_ip();
            let url = format!("{scheme}://{ip}:{}", app_cfg.web_port);
            let pin = auth.pin();
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "url": url,
                        "pin": pin,
                        "tls": app_cfg.tls,
                        "require_pin": app_cfg.require_pin,
                    }))
                    .unwrap_or_default()
                );
            } else {
                println!("URL: {url}");
                println!("PIN: {pin}");
            }
            ExitCode::SUCCESS
        }

        Commands::ResetPin => {
            let auth = match AuthManager::load_or_create() {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(1);
                }
            };
            let new_pin = match auth.rotate() {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(1);
                }
            };
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "pin": new_pin,
                        "message": "New pairing PIN generated. All previously paired devices have been revoked.",
                    }))
                    .unwrap_or_default()
                );
            } else {
                println!("New pairing PIN: {new_pin}");
                println!("All previously paired devices have been revoked.");
            }
            ExitCode::SUCCESS
        }

        Commands::List => {
            if as_json {
                let items: Vec<_> = app_cfg
                    .drives
                    .iter()
                    .map(|d| {
                        json!({
                            "id": d.id,
                            "name": d.name,
                            "kind": d.kind,
                            "read_only": d.read_only,
                            "show_in_tray": d.is_shown_in_tray(),
                            "mountpoint": d.expanded_mountpoint(),
                            "usb3_port": if d.is_internal() { serde_json::Value::Null } else { json!(d.usb3_port) },
                        })
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&items).unwrap_or_default()
                );
            } else {
                for d in &app_cfg.drives {
                    if d.is_internal() {
                        let mode = if d.read_only { "read-only" } else { "read/write" };
                        println!(
                            "{:<14}  {}  ({}, internal, {mode})",
                            d.id,
                            d.name,
                            d.expanded_mountpoint()
                        );
                    } else {
                        println!(
                            "{:<14}  {}  ({}, port {})",
                            d.id, d.name, d.mountpoint, d.usb3_port
                        );
                    }
                }
            }
            ExitCode::SUCCESS
        }

        Commands::Status { drive } => {
            let targets = if let Some(ref sel) = drive {
                match resolve_drive(&app_cfg, Some(sel)) {
                    Ok(d) => vec![d],
                    Err(e) => {
                        eprintln!("{e}");
                        return ExitCode::from(2);
                    }
                }
            } else {
                app_cfg.drives.clone()
            };

            let mut statuses = Vec::with_capacity(targets.len());
            for d in &targets {
                statuses.push(get_status(d, true).await);
            }

            if as_json {
                if drive.is_some() || statuses.len() == 1 {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&statuses[0]).unwrap_or_default()
                    );
                } else {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({ "drives": statuses }))
                            .unwrap_or_default()
                    );
                }
            } else {
                for (i, st) in statuses.iter().enumerate() {
                    if i > 0 {
                        println!();
                    }
                    print_status_human(st);
                }
            }
            ExitCode::SUCCESS
        }

        Commands::On {
            drive,
            all,
            no_unlock,
            gui_prompt,
        } => {
            let targets = match select_targets(&app_cfg, drive.as_deref(), all) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            };
            let mut results = Vec::with_capacity(targets.len());
            for d in &targets {
                results.push(power_on(d, !no_unlock, gui_prompt, Some(&emit_fn)).await);
            }
            output_results(&results, as_json)
        }

        Commands::Off {
            drive,
            all,
            no_wait,
            timeout,
        } => {
            let targets = match select_targets(&app_cfg, drive.as_deref(), all) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            };
            let mut results = Vec::with_capacity(targets.len());
            for d in &targets {
                results.push(power_off(d, !no_wait, timeout, Some(&emit_fn)).await);
            }
            output_results(&results, as_json)
        }

        Commands::Toggle { drive, gui_prompt } => {
            let target = match resolve_drive(&app_cfg, drive.as_deref()) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            };
            let res = toggle_drive(&target, gui_prompt, Some(&emit_fn)).await;
            output_results(&[res], as_json)
        }

        Commands::Cancel { drive } => {
            let msg = if let Some(ref sel) = drive {
                let target = match resolve_drive(&app_cfg, Some(sel)) {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("{e}");
                        return ExitCode::from(2);
                    }
                };
                request_cancel(Some(&target.id));
                format!("Cancel requested for {}.", target.name)
            } else {
                for d in &app_cfg.drives {
                    request_cancel(Some(&d.id));
                }
                request_cancel(None);
                "Cancel requested for all waiting power-off operations.".to_string()
            };

            if as_json {
                println!("{}", json!({ "ok": true, "message": msg }));
            } else {
                println!("{msg}");
            }
            ExitCode::SUCCESS
        }

        Commands::SetPassword {
            drive,
            all,
            gui,
            stdin,
        } => {
            let targets = match select_targets(&app_cfg, drive.as_deref(), all) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            };
            let label = targets
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");

            let pw = if stdin {
                let mut buf = String::new();
                let _ = io::stdin().read_to_string(&mut buf);
                buf.trim_end_matches(['\r', '\n']).to_string()
            } else if gui {
                prompt_passphrase_gui(&label).unwrap_or_default()
            } else {
                rpassword::prompt_password(format!("Enter BitLocker passphrase for {label}: "))
                    .unwrap_or_default()
            };

            if pw.is_empty() {
                eprintln!("Cancelled — no passphrase entered.");
                return ExitCode::from(1);
            }

            for d in &targets {
                if let Err(e) = store_passphrase(&d.crypto_uuid, &d.name, &pw).await {
                    eprintln!("{e}");
                    return ExitCode::from(1);
                }
                println!(
                    "Saved BitLocker passphrase for {} [{}] in GNOME Keyring (login keyring).",
                    d.name, d.id
                );
            }
            ExitCode::SUCCESS
        }

        Commands::ClearPassword { drive } => {
            let target = match resolve_drive(&app_cfg, drive.as_deref()) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            };
            let ok = clear_passphrase(&target.crypto_uuid).await;
            if ok {
                println!("Removed passphrase for {}.", target.name);
            } else {
                println!("No UziDrive passphrase found for {}.", target.name);
            }
            ExitCode::SUCCESS
        }

        Commands::Tray => {
            init_logging();
            let auth = AuthManager::load_or_create().ok().map(std::sync::Arc::new);
            if let Err(e) =
                tray::run_tray_loop(None, auth, None, app_cfg.tls, app_cfg.require_pin).await
            {
                eprintln!("Tray error: {e}");
                return ExitCode::from(1);
            }
            ExitCode::SUCCESS
        }

        Commands::Serve {
            host,
            port,
            no_tray,
            no_tls,
            no_pin,
        } => {
            init_logging();
            let env_tray = std::env::var("UZIDRIVE_ENABLE_TRAY")
                .map(|v| v != "0")
                .unwrap_or(true);
            let enable_tray = !no_tray && env_tray;
            if let Err(e) = server::run_server(host, port, enable_tray, no_tls, no_pin).await {
                eprintln!("Server error: {e}");
                return ExitCode::from(1);
            }
            ExitCode::SUCCESS
        }
    }
}
