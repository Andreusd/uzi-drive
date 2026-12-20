//! Native Linux system tray indicator (StatusNotifierItem + DBusMenu) in pure Rust via `zbus`.

use crate::auth::AuthManager;
use crate::config::{AppConfig, DriveConfig, config_path, load_app_config, project_root};
use crate::controller::{
    DriveState, DriveStatus, get_status, power_off, power_on, request_cancel, send_notification,
};
use crate::keyring::{has_passphrase, prompt_passphrase_gui, store_passphrase};
use futures_util::StreamExt;
use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime};
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc};
use tracing::{debug, info, warn};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, StructureBuilder, Value};
use zbus::{Connection, MatchRule, MessageStream, interface};

const POLL_ACTIVE_SEC: u64 = 2;
const POLL_MOUNTED_SEC: u64 = 5;
const POLL_IDLE_SEC: u64 = 15;

// Fixed non-overlapping DBusMenu item IDs (prevents GNOME AppIndicator separator collision)
const ID_APP_HEADER: i32 = 10;
const ID_SEP_FOOTER: i32 = 9000;
const ID_UTIL_WEB_TOGGLE: i32 = 9004;
const ID_UTIL_WEB: i32 = 9005;
const ID_UTIL_PIN: i32 = 9006;
const ID_UTIL_RESET_PIN: i32 = 9007;
const ID_SEP_UTIL: i32 = 9009;
const ID_UTIL_LOGS: i32 = 9010;
const ID_UTIL_CFG: i32 = 9011;
const ID_UTIL_AUTOSTART: i32 = 9012;
const ID_UTIL_RESTART: i32 = 9013;
const ID_UTIL_STOP: i32 = 9014;

const OFF_SEP: i32 = 0;
const OFF_DRIVE: i32 = 5;
const OFF_STATUS: i32 = 10;
const OFF_BUSY: i32 = 11;
const OFF_ACT_ON: i32 = 20;
const OFF_ACT_UNLOCK: i32 = 21;
const OFF_ACT_OFF: i32 = 22;
const OFF_ACT_OPEN: i32 = 23;
const OFF_ACT_CANCEL: i32 = 24;
const OFF_ACT_PROGRESS: i32 = 25;
const OFF_ACT_CLEAN_OFF: i32 = 26;
const OFF_ACT_CLEAN_ON: i32 = 27;
const OFF_ACT_PW: i32 = 28;

#[derive(Clone)]
enum TrayAction {
    TurnOn(DriveConfig),
    TurnOff(DriveConfig),
    Cancel(DriveConfig),
    OpenMountpoint(String),
    SavePassword(DriveConfig),
    ToggleWeb,
    OpenWebUi,
    CopyPin,
    ResetPin,
    OpenLogs,
    OpenConfig,
    ToggleAutostart,
    RestartService,
    StopService,
}

#[derive(Clone)]
struct MenuItemSpec {
    id: i32,
    is_separator: bool,
    label: String,
    enabled: bool,
    toggle_checked: Option<bool>,
}

struct TrayShared {
    app_cfg: AppConfig,
    last_statuses: HashMap<String, DriveStatus>,
    keyring_saved: HashMap<String, bool>,
    icon_name: String,
    title: String,
    icons_dir: String,
    web_toggleable: bool,
    web_enabled: bool,
    tls_enabled: bool,
    require_pin: bool,
    current_pin: String,
    autostart_enabled: bool,
    revision: u32,
    menu_items: Vec<MenuItemSpec>,
    callbacks: HashMap<i32, TrayAction>,
}

impl TrayShared {
    fn new(
        app_cfg: AppConfig,
        icons_dir: String,
        web_toggleable: bool,
        web_enabled: bool,
        tls_enabled: bool,
        require_pin: bool,
        current_pin: String,
    ) -> Self {
        let mut s = Self {
            app_cfg,
            last_statuses: HashMap::new(),
            keyring_saved: HashMap::new(),
            icon_name: "uzidrive-off".to_string(),
            title: "UziDrive: Checking...".to_string(),
            icons_dir,
            web_toggleable,
            web_enabled,
            tls_enabled,
            require_pin,
            current_pin,
            autostart_enabled: is_linux_autostart_enabled(),
            revision: 1,
            menu_items: Vec::new(),
            callbacks: HashMap::new(),
        };
        s.rebuild_menu();
        s
    }

    fn rebuild_menu(&mut self) {
        let mut items: Vec<MenuItemSpec> = Vec::new();
        let mut callbacks: HashMap<i32, TrayAction> = HashMap::new();

        let mut add = |id: i32,
                       is_separator: bool,
                       label: String,
                       enabled: bool,
                       action: Option<TrayAction>| {
            if let Some(ref act) = action {
                callbacks.insert(id, act.clone());
            }
            items.push(MenuItemSpec {
                id,
                is_separator,
                label,
                enabled,
                toggle_checked: None,
            });
        };

        // 1. Header
        add(
            ID_APP_HEADER,
            false,
            "💾 UziDrive - External Drive Control".to_string(),
            false,
            None,
        );

        // 2. Per-drive sections (only drives configured to appear in the system tray)
        for (idx, drv) in self
            .app_cfg
            .drives
            .iter()
            .filter(|d| d.is_shown_in_tray())
            .enumerate()
        {
            let base = (idx as i32 + 1) * 100;
            let st = self.last_statuses.get(&drv.id);
            let op = st.and_then(|s| s.operation.as_ref());

            add(base + OFF_SEP, true, String::new(), true, None);
            add(base + OFF_DRIVE, false, format!("💿 {}", drv.name), false, None);

            // Live status line
            if let Some(op) = op {
                let msg = if !op.message.is_empty() {
                    op.message.as_str()
                } else {
                    op.action.as_str()
                };
                add(base + OFF_STATUS, false, format!("    ⏳ {msg}"), false, None);
            } else if let Some(st) = st {
                let line = match st.state {
                    DriveState::Mounted => {
                        if let (Some(free), Some(total)) = (st.free_gb, st.total_gb) {
                            format!("🟢 ON — {free:.0} GB free / {total:.0} GB")
                        } else {
                            "🟢 ON & Mounted".to_string()
                        }
                    }
                    DriveState::Unlocked => "🟡 ON (Unlocked, Not Mounted)".to_string(),
                    DriveState::Locked => "🟡 Connected (Locked)".to_string(),
                    DriveState::Off => "⚫ OFF (USB Port Disabled)".to_string(),
                    DriveState::Disconnected => "⚪ Unplugged / Disconnected".to_string(),
                    DriveState::Stale => "🔴 Stale Mount (Needs Cleanup)".to_string(),
                };
                add(base + OFF_STATUS, false, format!("    {line}"), false, None);

                if st.state == DriveState::Mounted && !st.busy_processes.is_empty() {
                    let apps: BTreeSet<&str> = st
                        .busy_processes
                        .iter()
                        .map(|b| b.label.as_str())
                        .collect();
                    let joined = apps.into_iter().collect::<Vec<_>>().join(", ");
                    add(
                        base + OFF_BUSY,
                        false,
                        format!("    ⚠️ In use by: {joined}"),
                        false,
                        None,
                    );
                }
            }

            // Actions for this drive
            if let Some(op) = op {
                if op.action == "waiting_busy" {
                    add(
                        base + OFF_ACT_CANCEL,
                        false,
                        "    ❌ Cancel Power-Off".to_string(),
                        true,
                        Some(TrayAction::Cancel(drv.clone())),
                    );
                } else {
                    add(
                        base + OFF_ACT_PROGRESS,
                        false,
                        "    ⏳ Operation in progress...".to_string(),
                        false,
                        None,
                    );
                }
            } else if let Some(st) = st {
                match st.state {
                    DriveState::Off | DriveState::Disconnected => {
                        add(
                            base + OFF_ACT_ON,
                            false,
                            "    ⚡ Turn ON & Mount Drive".to_string(),
                            true,
                            Some(TrayAction::TurnOn(drv.clone())),
                        );
                    }
                    DriveState::Locked | DriveState::Unlocked => {
                        add(
                            base + OFF_ACT_UNLOCK,
                            false,
                            "    🔓 Unlock & Mount Drive".to_string(),
                            true,
                            Some(TrayAction::TurnOn(drv.clone())),
                        );
                        add(
                            base + OFF_ACT_OFF,
                            false,
                            "    ⏻ Power OFF Drive".to_string(),
                            true,
                            Some(TrayAction::TurnOff(drv.clone())),
                        );
                    }
                    DriveState::Mounted => {
                        add(
                            base + OFF_ACT_OFF,
                            false,
                            "    ⏻ Power OFF Drive".to_string(),
                            true,
                            Some(TrayAction::TurnOff(drv.clone())),
                        );
                        let mnt = if !st.mountpoint.is_empty() {
                            st.mountpoint.clone()
                        } else {
                            drv.mountpoint.clone()
                        };
                        add(
                            base + OFF_ACT_OPEN,
                            false,
                            format!("    📂 Open {mnt}"),
                            true,
                            Some(TrayAction::OpenMountpoint(mnt)),
                        );
                    }
                    DriveState::Stale => {
                        add(
                            base + OFF_ACT_CLEAN_OFF,
                            false,
                            "    🧹 Clean Stale Mount & Power OFF".to_string(),
                            true,
                            Some(TrayAction::TurnOff(drv.clone())),
                        );
                        add(
                            base + OFF_ACT_CLEAN_ON,
                            false,
                            "    ⚡ Clean & Turn ON Drive".to_string(),
                            true,
                            Some(TrayAction::TurnOn(drv.clone())),
                        );
                    }
                }
            }

            if !self.keyring_saved.get(&drv.id).copied().unwrap_or(false) {
                add(
                    base + OFF_ACT_PW,
                    false,
                    "    🔑 Save BitLocker Password to Keyring".to_string(),
                    true,
                    Some(TrayAction::SavePassword(drv.clone())),
                );
            }
        }

        // 3. Web UI & Pairing section
        add(ID_SEP_FOOTER, true, String::new(), true, None);
        if self.web_toggleable {
            add(
                ID_UTIL_WEB_TOGGLE,
                false,
                "🌐 Web Interface".to_string(),
                true,
                Some(TrayAction::ToggleWeb),
            );
        }
        if self.web_enabled {
            add(
                ID_UTIL_WEB,
                false,
                "↗️ Open UziDrive Web".to_string(),
                true,
                Some(TrayAction::OpenWebUi),
            );
            if self.require_pin && !self.current_pin.is_empty() {
                add(
                    ID_UTIL_PIN,
                    false,
                    format!("🔑 Pairing PIN: {} (Copy)", self.current_pin),
                    true,
                    Some(TrayAction::CopyPin),
                );
                add(
                    ID_UTIL_RESET_PIN,
                    false,
                    "♻️ Reset Pairing PIN".to_string(),
                    true,
                    Some(TrayAction::ResetPin),
                );
            }
        }

        // 4. Utility & Service footer
        add(ID_SEP_UTIL, true, String::new(), true, None);
        add(
            ID_UTIL_LOGS,
            false,
            "📋 View Live Logs (Terminal)".to_string(),
            true,
            Some(TrayAction::OpenLogs),
        );
        add(
            ID_UTIL_CFG,
            false,
            "⚙️ Edit Configuration".to_string(),
            true,
            Some(TrayAction::OpenConfig),
        );
        add(
            ID_UTIL_AUTOSTART,
            false,
            "🚀 Start with Linux".to_string(),
            true,
            Some(TrayAction::ToggleAutostart),
        );
        add(
            ID_UTIL_RESTART,
            false,
            "🔄 Restart Service".to_string(),
            true,
            Some(TrayAction::RestartService),
        );
        add(
            ID_UTIL_STOP,
            false,
            "⏹️ Stop Service".to_string(),
            true,
            Some(TrayAction::StopService),
        );
        if let Some(it) = items.iter_mut().find(|m| m.id == ID_UTIL_WEB_TOGGLE) {
            it.toggle_checked = Some(self.web_enabled);
        }
        if let Some(it) = items.iter_mut().find(|m| m.id == ID_UTIL_AUTOSTART) {
            it.toggle_checked = Some(self.autostart_enabled);
        }

        self.menu_items = items;
        self.callbacks = callbacks;
    }
}

fn item_props_map(spec: &MenuItemSpec) -> HashMap<String, OwnedValue> {
    let mut map = HashMap::new();
    if spec.is_separator {
        map.insert("type".to_string(), OwnedValue::from(zbus::zvariant::Str::from("separator")));
        map.insert("label".to_string(), OwnedValue::from(zbus::zvariant::Str::from("")));
        map.insert("visible".to_string(), OwnedValue::from(true));
    } else {
        map.insert("type".to_string(), OwnedValue::from(zbus::zvariant::Str::from("standard")));
        map.insert(
            "label".to_string(),
            OwnedValue::from(zbus::zvariant::Str::from(spec.label.clone())),
        );
        map.insert("enabled".to_string(), OwnedValue::from(spec.enabled));
        map.insert("visible".to_string(), OwnedValue::from(true));
        if let Some(checked) = spec.toggle_checked {
            map.insert(
                "toggle-type".to_string(),
                OwnedValue::from(zbus::zvariant::Str::from("checkmark")),
            );
            map.insert(
                "toggle-state".to_string(),
                OwnedValue::from(if checked { 1i32 } else { 0i32 }),
            );
        }
    }
    map
}

fn item_node_as_variant(spec: &MenuItemSpec) -> OwnedValue {
    let props = item_props_map(spec);
    let empty_children: Vec<OwnedValue> = Vec::new();
    let structure = StructureBuilder::new()
        .add_field(spec.id)
        .add_field(props)
        .add_field(empty_children)
        .build()
        .expect("valid dbusmenu item struct");
    OwnedValue::try_from(Value::Structure(structure)).expect("valid OwnedValue")
}

// --- org.kde.StatusNotifierItem interface ---

struct StatusNotifierItem {
    shared: Arc<StdMutex<TrayShared>>,
    action_tx: mpsc::UnboundedSender<TrayAction>,
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifierItem {
    #[zbus(property)]
    fn category(&self) -> &'static str {
        "Hardware"
    }

    #[zbus(property)]
    fn id(&self) -> &'static str {
        "uzidrive"
    }

    #[zbus(property)]
    fn title(&self) -> String {
        self.shared.lock().unwrap().title.clone()
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        "Active"
    }

    #[zbus(property)]
    fn icon_name(&self) -> String {
        self.shared.lock().unwrap().icon_name.clone()
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> String {
        self.shared.lock().unwrap().icons_dir.clone()
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from("/MenuBar").expect("valid object path")
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    fn activate(&self, _x: i32, _y: i32) {
        if self.shared.lock().unwrap().web_enabled {
            let _ = self.action_tx.send(TrayAction::OpenWebUi);
        }
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_title(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}

// --- com.canonical.dbusmenu interface ---

struct DBusMenu {
    shared: Arc<StdMutex<TrayShared>>,
    action_tx: mpsc::UnboundedSender<TrayAction>,
}

type DBusMenuLayout = (u32, (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>));

#[interface(name = "com.canonical.dbusmenu")]
impl DBusMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &'static str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        vec![self.shared.lock().unwrap().icons_dir.clone()]
    }

    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> DBusMenuLayout {
        let guard = self.shared.lock().unwrap();
        let rev = guard.revision;

        if parent_id != 0 {
            let props = guard
                .menu_items
                .iter()
                .find(|m| m.id == parent_id)
                .map(item_props_map)
                .unwrap_or_default();
            return (rev, (parent_id, props, Vec::new()));
        }

        let children: Vec<OwnedValue> = guard.menu_items.iter().map(item_node_as_variant).collect();
        let mut root_props = HashMap::new();
        root_props.insert(
            "children-display".to_string(),
            OwnedValue::from(zbus::zvariant::Str::from("submenu")),
        );
        (rev, (0, root_props, children))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let guard = self.shared.lock().unwrap();
        let filter = !property_names.is_empty();
        let mut result = Vec::new();
        for id in ids {
            if let Some(spec) = guard.menu_items.iter().find(|m| m.id == id) {
                let mut props = item_props_map(spec);
                if filter {
                    props.retain(|k, _| property_names.iter().any(|p| p == k));
                }
                result.push((id, props));
            }
        }
        result
    }

    fn get_property(&self, id: i32, name: String) -> OwnedValue {
        let guard = self.shared.lock().unwrap();
        if let Some(spec) = guard.menu_items.iter().find(|m| m.id == id) {
            let mut props = item_props_map(spec);
            if let Some(val) = props.remove(&name) {
                return val;
            }
        }
        OwnedValue::from(zbus::zvariant::Str::from(""))
    }

    fn about_to_show(&self, id: i32) -> bool {
        if id == 0 {
            let live = is_linux_autostart_enabled();
            let mut guard = self.shared.lock().unwrap();
            if guard.autostart_enabled != live {
                guard.autostart_enabled = live;
                guard.revision = guard.revision.wrapping_add(1).max(1);
                guard.rebuild_menu();
                return true;
            }
        }
        false
    }

    fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) {
        if event_id == "clicked" {
            let action = self.shared.lock().unwrap().callbacks.get(&id).cloned();
            if let Some(act) = action {
                let _ = self.action_tx.send(act);
            }
        }
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
}

// --- Tray Helpers ---

fn is_linux_autostart_enabled() -> bool {
    Command::new("systemctl")
        .args(["--user", "is-enabled", "uzidrive.service"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn set_linux_autostart(enable: bool) -> bool {
    let action = if enable { "enable" } else { "disable" };
    let _ = Command::new("systemctl")
        .args(["--user", action, "uzidrive.service"])
        .status();
    is_linux_autostart_enabled()
}

fn copy_to_clipboard(text: &str) -> bool {
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    for (bin, args) in candidates {
        if let Ok(mut child) = Command::new(bin)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                if stdin.write_all(text.as_bytes()).is_ok() {
                    drop(stdin);
                    if child.wait().map(|s| s.success()).unwrap_or(false) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn notify_clipboard_pin(pin: &str) {
    let _ = Command::new("notify-send")
        .args([
            "-a",
            "UziDrive",
            "-i",
            "uzidrive-on",
            "UziDrive Pairing PIN",
            &format!("PIN {pin} copied to clipboard"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn pick_aggregate_icon_and_title(statuses: &[DriveStatus]) -> (&'static str, String) {
    if let Some(s) = statuses.iter().find(|s| s.operation.is_some()) {
        let op = s.operation.as_ref().unwrap();
        let msg = if !op.message.is_empty() {
            op.message.as_str()
        } else {
            op.action.as_str()
        };
        return ("uzidrive-busy", format!("UziDrive: {msg}"));
    }

    let stale: Vec<&DriveStatus> = statuses
        .iter()
        .filter(|s| s.state == DriveState::Stale)
        .collect();
    if !stale.is_empty() {
        let names = stale
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return ("uzidrive-error", format!("UziDrive: Stale Mount ({names})"));
    }

    let mounted: Vec<&DriveStatus> = statuses
        .iter()
        .filter(|s| s.state == DriveState::Mounted)
        .collect();
    if !mounted.is_empty() {
        if statuses.len() == 1 {
            let s = mounted[0];
            let free = s
                .free_gb
                .map(|f| format!(" ({f:.0} GB free)"))
                .unwrap_or_default();
            return ("uzidrive-on", format!("UziDrive: {} ON{free}", s.name));
        }
        let names = mounted
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return (
            "uzidrive-on",
            format!("UziDrive: {}/{} ON ({names})", mounted.len(), statuses.len()),
        );
    }

    let locked: Vec<&DriveStatus> = statuses
        .iter()
        .filter(|s| matches!(s.state, DriveState::Locked | DriveState::Unlocked))
        .collect();
    if !locked.is_empty() {
        let names = locked
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return ("uzidrive-locked", format!("UziDrive: Locked ({names})"));
    }

    if statuses.len() == 1 {
        let s = &statuses[0];
        let label = if s.state == DriveState::Disconnected {
            "Unplugged"
        } else {
            "OFF"
        };
        return ("uzidrive-off", format!("UziDrive: {} {label}", s.name));
    }

    (
        "uzidrive-off",
        format!("UziDrive: All {} drives OFF", statuses.len()),
    )
}

fn desired_poll_interval(statuses: &[DriveStatus]) -> Duration {
    if statuses.iter().any(|s| {
        s.operation.is_some()
            || matches!(
                s.state,
                DriveState::Locked | DriveState::Unlocked | DriveState::Stale
            )
    }) {
        return Duration::from_secs(POLL_ACTIVE_SEC);
    }
    if statuses.iter().any(|s| s.state == DriveState::Mounted) {
        return Duration::from_secs(POLL_MOUNTED_SEC);
    }
    Duration::from_secs(POLL_IDLE_SEC)
}

type StateSignature = (
    bool,
    String,
    Vec<(
        String,
        String,
        DriveState,
        String,
        Option<i64>,
        Vec<(u32, String)>,
        Option<String>,
        Option<String>,
        bool,
    )>,
);

async fn register_tray(conn: &Connection) {
    for watcher in [
        "org.kde.StatusNotifierWatcher",
        "org.ayatana.StatusNotifierWatcher",
    ] {
        let res = conn
            .call_method(
                Some(watcher),
                "/StatusNotifierWatcher",
                Some(watcher),
                "RegisterStatusNotifierItem",
                &("/StatusNotifierItem",),
            )
            .await;
        if res.is_ok() {
            info!("Registered UziDrive tray with {}", watcher);
            return;
        }
    }
    debug!("StatusNotifierWatcher not found; relying on AppIndicator bus discovery.");
}

async fn refresh_keyring_cache(shared: &Arc<StdMutex<TrayShared>>) {
    let drives: Vec<DriveConfig> = shared
        .lock()
        .unwrap()
        .app_cfg
        .drives
        .iter()
        .filter(|d| d.is_shown_in_tray() && !d.is_internal())
        .cloned()
        .collect();
    let mut results = Vec::with_capacity(drives.len());
    for drv in drives {
        let saved = has_passphrase(&drv.crypto_uuid).await;
        results.push((drv.id, saved));
    }
    let mut guard = shared.lock().unwrap();
    for (id, saved) in results {
        guard.keyring_saved.insert(id, saved);
    }
}

fn read_cfg_mtime() -> Option<SystemTime> {
    std::fs::metadata(config_path()).ok()?.modified().ok()
}

fn open_terminal_logs() {
    let args = ["journalctl", "--user", "-u", "uzidrive.service", "-f"];
    for term in ["ptyxis", "gnome-terminal", "xterm"] {
        let mut cmd = Command::new(term);
        if term == "xterm" {
            cmd.args(["-e", &args.join(" ")]);
        } else {
            cmd.arg("--").args(args);
        }
        if cmd
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return;
        }
    }
    let _ = Command::new("journalctl")
        .args(["--user", "-u", "uzidrive.service", "-f"])
        .spawn();
}

fn open_url_or_path(target: &str) {
    if Command::new("xdg-open")
        .arg(target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
    {
        return;
    }
    let _ = Command::new("gio")
        .args(["open", target])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

async fn refresh_tray_state(
    conn: &Connection,
    shared: &Arc<StdMutex<TrayShared>>,
    auth: &Option<Arc<AuthManager>>,
    cfg_mtime: &mut Option<SystemTime>,
    last_sig: &mut Option<StateSignature>,
    force_menu: bool,
) -> Duration {
    // Reload config.json only if mtime changed
    let cur_mtime = read_cfg_mtime();
    if cur_mtime != *cfg_mtime {
        *cfg_mtime = cur_mtime;
        let new_cfg = load_app_config();
        let ids_changed = {
            let mut guard = shared.lock().unwrap();
            let old_ids: Vec<String> = guard.app_cfg.drives.iter().map(|d| d.id.clone()).collect();
            let new_ids: Vec<String> = new_cfg.drives.iter().map(|d| d.id.clone()).collect();
            guard.app_cfg = new_cfg;
            old_ids != new_ids
        };
        if ids_changed {
            refresh_keyring_cache(shared).await;
        }
    }

    let current_pin = if let Some(a) = auth {
        a.reload_if_changed();
        a.pin()
    } else {
        String::new()
    };

    let drives: Vec<DriveConfig> = shared
        .lock()
        .unwrap()
        .app_cfg
        .drives
        .iter()
        .filter(|d| d.is_shown_in_tray())
        .cloned()
        .collect();
    let mut statuses = Vec::with_capacity(drives.len());
    let mut drive_sigs = Vec::with_capacity(drives.len());

    for drv in &drives {
        if !drv.is_internal() {
            let missing_kr = !shared.lock().unwrap().keyring_saved.contains_key(&drv.id);
            if missing_kr {
                let saved = has_passphrase(&drv.crypto_uuid).await;
                shared.lock().unwrap().keyring_saved.insert(drv.id.clone(), saved);
            }
        }
        let st = get_status(drv, false).await;
        let kr = shared
            .lock()
            .unwrap()
            .keyring_saved
            .get(&drv.id)
            .copied()
            .unwrap_or(false);

        drive_sigs.push((
            drv.id.clone(),
            drv.name.clone(),
            st.state,
            st.mountpoint.clone(),
            st.free_gb.map(|f| f.round() as i64),
            st.busy_processes
                .iter()
                .map(|b| (b.pid, b.comm.clone()))
                .collect(),
            st.operation.as_ref().map(|o| o.action.clone()),
            st.operation.as_ref().map(|o| o.message.clone()),
            kr,
        ));
        statuses.push(st);
    }

    let web_enabled = shared.lock().unwrap().web_enabled;
    let sig: StateSignature = (web_enabled, current_pin.clone(), drive_sigs);
    let (new_icon, new_title) = pick_aggregate_icon_and_title(&statuses);
    let poll_interval = desired_poll_interval(&statuses);

    let (icon_changed, title_changed, menu_changed, new_rev) = {
        let mut guard = shared.lock().unwrap();
        guard.current_pin = current_pin;
        for st in &statuses {
            guard.last_statuses.insert(st.drive_id.clone(), st.clone());
        }
        let icon_changed = guard.icon_name != new_icon;
        if icon_changed {
            guard.icon_name = new_icon.to_string();
        }
        let title_changed = guard.title != new_title;
        if title_changed {
            guard.title = new_title;
        }
        let menu_changed = force_menu || last_sig.as_ref() != Some(&sig);
        if menu_changed {
            *last_sig = Some(sig);
            guard.revision = guard.revision.wrapping_add(1).max(1);
            guard.rebuild_menu();
        }
        (icon_changed, title_changed, menu_changed, guard.revision)
    };

    if (icon_changed || title_changed)
        && let Ok(iface_ref) = conn
            .object_server()
            .interface::<_, StatusNotifierItem>("/StatusNotifierItem")
            .await
    {
        let emitter = iface_ref.signal_emitter();
        if icon_changed {
            let _ = StatusNotifierItem::new_icon(emitter).await;
        }
        if title_changed {
            let _ = StatusNotifierItem::new_title(emitter).await;
        }
    }

    if menu_changed
        && let Ok(menu_ref) = conn
            .object_server()
            .interface::<_, DBusMenu>("/MenuBar")
            .await
    {
        let _ = DBusMenu::layout_updated(menu_ref.signal_emitter(), new_rev, 0).await;
    }

    poll_interval
}

pub async fn run_tray_loop(
    external_notify: Option<Arc<Notify>>,
    auth: Option<Arc<AuthManager>>,
    web_ctrl: Option<Arc<crate::server::WebServerController>>,
    tls_enabled: bool,
    require_pin: bool,
) -> Result<(), String> {
    let conn = Connection::session()
        .await
        .map_err(|e| format!("Could not connect to D-Bus session bus: {e}"))?;

    let icons_dir = project_root()
        .join("icons")
        .to_string_lossy()
        .into_owned();
    let app_cfg = load_app_config();
    let initial_pin = auth.as_ref().map(|a| a.pin()).unwrap_or_default();
    let web_toggleable = web_ctrl.is_some();
    let initial_web_enabled = match &web_ctrl {
        Some(ctrl) => ctrl.is_running().await,
        None => app_cfg.web_enabled,
    };
    let shared = Arc::new(StdMutex::new(TrayShared::new(
        app_cfg,
        icons_dir,
        web_toggleable,
        initial_web_enabled,
        tls_enabled,
        require_pin,
        initial_pin,
    )));
    let (action_tx, mut action_rx) = mpsc::unbounded_channel::<TrayAction>();
    let wake_notify = external_notify.unwrap_or_else(|| Arc::new(Notify::new()));

    let menu = DBusMenu {
        shared: shared.clone(),
        action_tx: action_tx.clone(),
    };
    let sni = StatusNotifierItem {
        shared: shared.clone(),
        action_tx: action_tx.clone(),
    };

    conn.object_server()
        .at("/MenuBar", menu)
        .await
        .map_err(|e| format!("Failed exporting /MenuBar: {e}"))?;
    conn.object_server()
        .at("/StatusNotifierItem", sni)
        .await
        .map_err(|e| format!("Failed exporting /StatusNotifierItem: {e}"))?;

    let bus_name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    conn.request_name(bus_name.as_str())
        .await
        .map_err(|e| format!("Failed requesting D-Bus name {bus_name}: {e}"))?;

    refresh_keyring_cache(&shared).await;
    register_tray(&conn).await;

    let mut cfg_mtime = read_cfg_mtime();
    let mut last_sig: Option<StateSignature> = None;
    let mut poll_interval =
        refresh_tray_state(&conn, &shared, &auth, &mut cfg_mtime, &mut last_sig, true).await;

    // Watch StatusNotifierWatcher restarts (e.g., GNOME Shell startup / unlock)
    let watcher_conn = conn.clone();
    let watcher_shared = shared.clone();
    let watcher_wake = wake_notify.clone();
    tokio::spawn(async move {
        if let Ok(dbus_proxy) = zbus::fdo::DBusProxy::new(&watcher_conn).await
            && let Ok(mut stream) = dbus_proxy.receive_name_owner_changed().await
        {
            while let Some(sig) = stream.next().await {
                if let Ok(args) = sig.args() {
                    let name = args.name().as_str();
                    let new_owner = args.new_owner().as_ref().map(|o| o.as_str()).unwrap_or("");
                    if !new_owner.is_empty()
                        && (name == "org.kde.StatusNotifierWatcher"
                            || name == "org.ayatana.StatusNotifierWatcher")
                    {
                        info!("Detected {} startup; re-registering tray icon.", name);
                        refresh_keyring_cache(&watcher_shared).await;
                        register_tray(&watcher_conn).await;
                        watcher_wake.notify_one();
                    }
                }
            }
        }
    });

    // Watch UDisks2 block device add/remove/unlock/mount events on system bus
    let udisks_wake = wake_notify.clone();
    tokio::spawn(async move {
        if let Ok(sys_conn) = Connection::system().await {
            let rule_add = MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender("org.freedesktop.UDisks2")
                .and_then(|b| b.interface("org.freedesktop.DBus.ObjectManager"))
                .and_then(|b| b.path("/org/freedesktop/UDisks2"))
                .map(|b| b.build());

            if let Ok(rule) = rule_add
                && let Ok(mut stream) = MessageStream::for_match_rule(rule, &sys_conn, Some(32)).await
            {
                while let Some(Ok(msg)) = stream.next().await {
                    let header = msg.header();
                    let member = header.member().map(|m| m.as_str()).unwrap_or("");
                    if member == "InterfacesAdded" || member == "InterfacesRemoved" {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        udisks_wake.notify_one();
                    }
                }
            }
        }
    });

    // Action dispatcher with per-drive async locks
    let drive_locks: Arc<StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>> =
        Arc::new(StdMutex::new(HashMap::new()));
    let action_shared = shared.clone();
    let action_wake = wake_notify.clone();
    let action_auth = auth.clone();
    tokio::spawn(async move {
        while let Some(action) = action_rx.recv().await {
            match action {
                TrayAction::TurnOn(drv) => {
                    info!("Tray action: Turn ON {}", drv.id);
                    let lock = {
                        let mut m = drive_locks.lock().unwrap();
                        m.entry(drv.id.clone())
                            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                            .clone()
                    };
                    let Ok(guard) = lock.try_lock_owned() else {
                        send_notification(
                            &drv,
                            &format!("UziDrive — {} Busy", drv.name),
                            &format!("An operation is already running on {}.", drv.name),
                            "normal",
                            "drive-harddisk-usb",
                        );
                        continue;
                    };
                    let wake = action_wake.clone();
                    tokio::spawn(async move {
                        let _guard = guard;
                        let _ = power_on(&drv, true, true, None).await;
                        wake.notify_one();
                    });
                }
                TrayAction::TurnOff(drv) => {
                    info!("Tray action: Turn OFF {}", drv.id);
                    let lock = {
                        let mut m = drive_locks.lock().unwrap();
                        m.entry(drv.id.clone())
                            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                            .clone()
                    };
                    let Ok(guard) = lock.try_lock_owned() else {
                        send_notification(
                            &drv,
                            &format!("UziDrive — {} Busy", drv.name),
                            &format!("An operation is already running on {}.", drv.name),
                            "normal",
                            "drive-harddisk-usb",
                        );
                        continue;
                    };
                    let wake = action_wake.clone();
                    tokio::spawn(async move {
                        let _guard = guard;
                        let _ = power_off(&drv, true, None, None).await;
                        wake.notify_one();
                    });
                }
                TrayAction::Cancel(drv) => {
                    info!("Tray action: Cancel waiting power-off for {}", drv.id);
                    request_cancel(Some(&drv.id));
                    action_wake.notify_one();
                }
                TrayAction::OpenMountpoint(path) => {
                    if !path.is_empty() && PathBuf::from(&path).is_dir() {
                        open_url_or_path(&path);
                    }
                }
                TrayAction::SavePassword(drv) => {
                    let shared_c = action_shared.clone();
                    let wake = action_wake.clone();
                    tokio::spawn(async move {
                        let name = drv.name.clone();
                        let pw = tokio::task::spawn_blocking(move || prompt_passphrase_gui(&name))
                            .await
                            .unwrap_or(None);
                        if let Some(pw) = pw {
                            match store_passphrase(&drv.crypto_uuid, &drv.name, &pw).await {
                                Ok(()) => {
                                    shared_c
                                        .lock()
                                        .unwrap()
                                        .keyring_saved
                                        .insert(drv.id.clone(), true);
                                    send_notification(
                                        &drv,
                                        "UziDrive Keyring Updated",
                                        &format!(
                                            "Saved BitLocker password for {} in GNOME Keyring.",
                                            drv.name
                                        ),
                                        "normal",
                                        "drive-harddisk-usb",
                                    );
                                    wake.notify_one();
                                }
                                Err(e) => {
                                    warn!("Failed saving passphrase: {}", e);
                                    send_notification(
                                        &drv,
                                        &format!("UziDrive — {} Error", drv.name),
                                        &e,
                                        "critical",
                                        "drive-harddisk-usb",
                                    );
                                }
                            }
                        }
                    });
                }
                TrayAction::ToggleWeb => {
                    if let Some(ref ctrl) = web_ctrl {
                        match ctrl.toggle().await {
                            Ok(now_enabled) => {
                                action_shared.lock().unwrap().web_enabled = now_enabled;
                                action_wake.notify_one();
                            }
                            Err(e) => warn!("Failed toggling UziDrive Web UI: {e}"),
                        }
                    }
                }
                TrayAction::OpenWebUi => {
                    let (port, tls) = {
                        let g = action_shared.lock().unwrap();
                        (g.app_cfg.web_port, g.tls_enabled)
                    };
                    let scheme = if tls { "https" } else { "http" };
                    open_url_or_path(&format!("{scheme}://127.0.0.1:{port}"));
                }
                TrayAction::ResetPin => {
                    if let Some(ref a) = action_auth {
                        match a.rotate() {
                            Ok(new_pin) => {
                                info!("Pairing PIN rotated via tray: {}", new_pin);
                                let first_drv = action_shared
                                    .lock()
                                    .unwrap()
                                    .app_cfg
                                    .drives
                                    .first()
                                    .cloned();
                                if let Some(drv) = first_drv {
                                    send_notification(
                                        &drv,
                                        "UziDrive PIN Rotated",
                                        &format!(
                                            "New pairing PIN: {new_pin}. Previous sessions revoked."
                                        ),
                                        "normal",
                                        "dialog-password",
                                    );
                                }
                                action_wake.notify_one();
                            }
                            Err(e) => warn!("Failed to rotate PIN: {}", e),
                        }
                    }
                }
                TrayAction::CopyPin => {
                    let pin = action_shared.lock().unwrap().current_pin.clone();
                    if !pin.is_empty() && copy_to_clipboard(&pin) {
                        info!("Copied UziDrive Pairing PIN to clipboard");
                        notify_clipboard_pin(&pin);
                    }
                }
                TrayAction::OpenLogs => open_terminal_logs(),
                TrayAction::OpenConfig => {
                    let _ = load_app_config();
                    let p = config_path();
                    if p.exists() {
                        open_url_or_path(&p.to_string_lossy());
                    }
                }
                TrayAction::ToggleAutostart => {
                    let target = !action_shared.lock().unwrap().autostart_enabled;
                    let new_val = set_linux_autostart(target);
                    action_shared.lock().unwrap().autostart_enabled = new_val;
                    action_wake.notify_one();
                }
                TrayAction::RestartService => {
                    let _ = Command::new("systemctl")
                        .args(["--user", "restart", "uzidrive.service"])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                }
                TrayAction::StopService => {
                    let _ = Command::new("systemctl")
                        .args(["--user", "stop", "uzidrive.service"])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                }
            }
        }
    });

    info!("UziDrive native Rust D-Bus tray indicator started.");

    // Main adaptive refresh loop
    loop {
        tokio::select! {
            _ = tokio::time::sleep(poll_interval) => {
                poll_interval = refresh_tray_state(&conn, &shared, &auth, &mut cfg_mtime, &mut last_sig, false).await;
            }
            _ = wake_notify.notified() => {
                poll_interval = refresh_tray_state(&conn, &shared, &auth, &mut cfg_mtime, &mut last_sig, true).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn dbusmenu_ids_are_unique_and_non_overlapping() {
        let cfg = AppConfig {
            drives: vec![
                DriveConfig {
                    id: "d1".into(),
                    name: "Drive 1".into(),
                    ..Default::default()
                },
                DriveConfig {
                    id: "d2".into(),
                    name: "Drive 2".into(),
                    ..Default::default()
                },
                DriveConfig {
                    id: "internal".into(),
                    name: "Internal Storage".into(),
                    kind: crate::config::DriveKind::Internal,
                    read_only: true,
                    mountpoint: "~".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut shared = TrayShared::new(cfg, "/tmp".into(), true, true, true, true, "123456".into());
        shared.last_statuses.insert(
            "d1".into(),
            DriveStatus {
                state: DriveState::Mounted,
                drive_id: "d1".into(),
                name: "Drive 1".into(),
                kind: crate::config::DriveKind::External,
                read_only: false,
                mountpoint: "/mnt/D1".into(),
                disk_device: Some("/dev/sda".into()),
                crypto_device: Some("/dev/sda2".into()),
                mapper_path: Some("/dev/mapper/d1".into()),
                port_disabled: false,
                keyring_saved: true,
                total_gb: Some(4000.0),
                used_gb: Some(1500.0),
                free_gb: Some(2500.0),
                busy_processes: vec![],
                operation: None,
            },
        );
        shared.last_statuses.insert(
            "d2".into(),
            DriveStatus {
                state: DriveState::Off,
                drive_id: "d2".into(),
                name: "Drive 2".into(),
                kind: crate::config::DriveKind::External,
                read_only: false,
                mountpoint: "/mnt/D2".into(),
                disk_device: None,
                crypto_device: None,
                mapper_path: None,
                port_disabled: true,
                keyring_saved: false,
                total_gb: None,
                used_gb: None,
                free_gb: None,
                busy_processes: vec![],
                operation: None,
            },
        );
        shared.rebuild_menu();

        let ids: Vec<i32> = shared.menu_items.iter().map(|m| m.id).collect();
        let uniq: HashSet<i32> = ids.iter().copied().collect();
        assert_eq!(ids.len(), uniq.len(), "Menu item IDs must be unique");
        assert!(
            !shared
                .menu_items
                .iter()
                .any(|m| m.label.contains("Internal Storage")),
            "Internal drives must be omitted from the tray menu by default"
        );

        // Ensure every item serializes to valid D-Bus variant without panicking
        for item in &shared.menu_items {
            let _v = item_node_as_variant(item);
        }
    }
}
