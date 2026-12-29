//! Pure-Rust Linux desktop system tray icon (`org.kde.StatusNotifierItem` +
//! `com.canonical.dbusmenu` over `zbus`).
//!
//! Zero GTK / `libayatana-appindicator` runtime dependencies — works out of the box on
//! Waybar, Hyprpanel, AGS, Swaybar, KDE Plasma, COSMIC, and GNOME `AppIndicator`, and
//! automatically re-registers whenever the status bar / watcher restarts.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use overlay_core::config::{ConfigStore, HotkeysSection};
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::StateStore;
use tokio::sync::{mpsc, watch};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, interface};

use crate::ui::edit_mode::UiAction;

const SNI_OBJECT_PATH: &str = "/StatusNotifierItem";
const MENU_OBJECT_PATH: &str = "/MenuBar";
const SNW_BUS_NAME: &str = "org.kde.StatusNotifierWatcher";
const SNW_OBJECT_PATH: &str = "/StatusNotifierWatcher";
const SNW_INTERFACE: &str = "org.kde.StatusNotifierWatcher";

const MENU_ID_ROOT: i32 = 0;
const MENU_ID_SETTINGS: i32 = 1;
const MENU_ID_TOGGLE_VISIBILITY: i32 = 2;
const MENU_ID_CAPTURE_TAB: i32 = 3;
const MENU_ID_SEPARATOR: i32 = 4;
const MENU_ID_QUIT_OVERLAY: i32 = 5;
const MENU_ID_QUIT_ALL: i32 = 6;

const TRAY_ICON_SIZE: i32 = 24;

type IconPixmap = (i32, i32, Vec<u8>);
type ToolTipTuple = (String, Vec<IconPixmap>, String, String);
type MenuNodeTuple = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

/// Generates a crisp 24×24 ARGB32 (big-endian `[A, R, G, B]` per SNI spec) tactical emblem
/// icon with dark carbon disc, subtle machined rim, and War Thunder gold crosshair reticle.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn build_tray_icon_argb32() -> Vec<u8> {
    let size = usize::try_from(TRAY_ICON_SIZE).unwrap_or(24);
    let mut pixels = vec![0_u8; size * size * 4];
    let center = (size as f32 - 1.0) * 0.5;

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = dx.hypot(dy);

            let (a, r, g, b): (u8, u8, u8, u8) = if dist > 11.4 {
                (0, 0, 0, 0)
            } else if dist > 10.2 {
                // Soft anti-aliased outer edge + warm brass rim
                let cov = ((11.4 - dist) / 1.2).clamp(0.0, 1.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let alpha = (cov * 255.0).round() as u8;
                (alpha, 0xd4, 0xa8, 0x4b)
            } else {
                // Dark obsidian disc interior with gold tactical crosshair + center pip
                let on_ring = (dist - 6.6).abs() <= 0.85;
                let on_horiz_tick = dy.abs() <= 0.85 && dx.abs() >= 3.2 && dx.abs() <= 9.0;
                let on_vert_tick = dx.abs() <= 0.85 && dy.abs() >= 3.2 && dy.abs() <= 9.0;
                let on_center = dist <= 1.75;

                if on_center {
                    (255, 0xf2, 0xc9, 0x5c)
                } else if on_ring || on_horiz_tick || on_vert_tick {
                    (255, 0xd9, 0xaa, 0x45)
                } else {
                    (242, 0x13, 0x16, 0x1b)
                }
            };

            let idx = (y * size + x) * 4;
            pixels[idx] = a;
            pixels[idx + 1] = r;
            pixels[idx + 2] = g;
            pixels[idx + 3] = b;
        }
    }
    pixels
}

fn owned_str(s: &str) -> OwnedValue {
    OwnedValue::try_from(Value::from(s)).expect("string converts to OwnedValue")
}

fn owned_bool(b: bool) -> OwnedValue {
    OwnedValue::from(b)
}

fn menu_item_node(id: i32, props: HashMap<String, OwnedValue>) -> OwnedValue {
    let tuple: MenuNodeTuple = (id, props, Vec::new());
    OwnedValue::try_from(Value::from(tuple)).expect("menu tuple converts to OwnedValue")
}

fn format_tray_label_with_hotkey(base: &str, chord: Option<&str>) -> String {
    let stripped = base
        .rfind(" (")
        .filter(|_| base.ends_with(')'))
        .map_or(base, |idx| &base[..idx]);
    match chord.map(str::trim).filter(|s| !s.is_empty()) {
        Some(hk) => format!("{stripped} ({hk})"),
        None => stripped.to_owned(),
    }
}

fn build_item_props(
    id: i32,
    edit_mode: bool,
    overlay_visible: bool,
    lang: UiLanguage,
    hotkeys: &HotkeysSection,
) -> HashMap<String, OwnedValue> {
    let t = &lang.text().tray;
    let mut props = HashMap::new();
    match id {
        MENU_ID_SETTINGS => {
            let label = if edit_mode {
                t.close_settings.to_owned()
            } else {
                format_tray_label_with_hotkey(
                    t.open_settings,
                    hotkeys.display_edit_mode().as_deref(),
                )
            };
            props.insert("label".to_owned(), owned_str(&label));
            props.insert("enabled".to_owned(), owned_bool(true));
            props.insert("visible".to_owned(), owned_bool(true));
        }
        MENU_ID_TOGGLE_VISIBILITY => {
            let base = if overlay_visible {
                t.hide_overlay
            } else {
                t.show_overlay
            };
            let label =
                format_tray_label_with_hotkey(base, hotkeys.display_toggle_visibility().as_deref());
            props.insert("label".to_owned(), owned_str(&label));
            props.insert("enabled".to_owned(), owned_bool(true));
            props.insert("visible".to_owned(), owned_bool(true));
        }
        MENU_ID_CAPTURE_TAB => {
            let label = format_tray_label_with_hotkey(
                t.capture_scoreboard,
                hotkeys.display_capture_scoreboard().as_deref(),
            );
            props.insert("label".to_owned(), owned_str(&label));
            props.insert("enabled".to_owned(), owned_bool(true));
            props.insert("visible".to_owned(), owned_bool(true));
        }
        MENU_ID_SEPARATOR => {
            props.insert("type".to_owned(), owned_str("separator"));
            props.insert("visible".to_owned(), owned_bool(true));
        }
        MENU_ID_QUIT_OVERLAY => {
            let label = format_tray_label_with_hotkey(
                t.quit_overlay,
                hotkeys.display_quit_overlay().as_deref(),
            );
            props.insert("label".to_owned(), owned_str(&label));
            props.insert("enabled".to_owned(), owned_bool(true));
            props.insert("visible".to_owned(), owned_bool(true));
        }
        MENU_ID_QUIT_ALL => {
            props.insert("label".to_owned(), owned_str(t.quit_all));
            props.insert("enabled".to_owned(), owned_bool(true));
            props.insert("visible".to_owned(), owned_bool(true));
        }
        _ => {}
    }
    props
}

struct TrayDispatcher {
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    action_tx: mpsc::Sender<UiAction>,
}

impl TrayDispatcher {
    fn lang(&self) -> UiLanguage {
        let snap = self.store.load();
        self.config_store
            .load()
            .effective_language(snap.system_language)
    }
    fn toggle_settings(&self) {
        let opening = !self.store.load().edit_mode;
        self.store.update(|s| {
            s.edit_mode = opening;
            if opening {
                s.overlay_visible = true;
            }
        });
        if !opening {
            let _ = self.action_tx.try_send(UiAction::CloseEditMode);
        }
        (self.on_repaint)();
    }

    fn toggle_visibility(&self) {
        self.store.update(|s| {
            s.overlay_visible = !s.overlay_visible;
            if !s.overlay_visible {
                s.hotkey_recording = false;
                s.recording_hotkey_preview = None;
                s.recorded_hotkey_chord = None;
                s.recorded_hotkey_cancelled = false;
            }
        });
        (self.on_repaint)();
    }

    fn trigger_capture(&self) {
        let snap = self.store.load();
        let force = snap.scout_state != ScoutState::Needed
            && snap.permissions().contains(Capability::ForceRescout);
        let _ = self.action_tx.try_send(UiAction::ManualTabCapture {
            force_refresh: force,
        });
    }

    fn handle_menu_click(&self, id: i32) {
        match id {
            MENU_ID_SETTINGS => self.toggle_settings(),
            MENU_ID_TOGGLE_VISIBILITY => self.toggle_visibility(),
            MENU_ID_CAPTURE_TAB => self.trigger_capture(),
            MENU_ID_QUIT_OVERLAY => {
                let _ = self.action_tx.try_send(UiAction::ExitOverlay);
            }
            MENU_ID_QUIT_ALL => {
                let _ = self.action_tx.try_send(UiAction::ExitOverlayAndWatcher);
            }
            _ => {}
        }
    }
}

struct StatusNotifierItem {
    dispatch: Arc<TrayDispatcher>,
    icon_pixmap: Vec<IconPixmap>,
    menu_path: OwnedObjectPath,
}

#[allow(clippy::unused_self)]
#[interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifierItem {
    #[zbus(property)]
    fn category(&self) -> &'static str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &'static str {
        "wtbot-overlay"
    }

    #[zbus(property)]
    fn title(&self) -> &'static str {
        "WTBot Overlay"
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        "Active"
    }

    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<IconPixmap> {
        self.icon_pixmap.clone()
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        self.menu_path.clone()
    }

    #[zbus(property)]
    fn tool_tip(&self) -> ToolTipTuple {
        let t = &self.dispatch.lang().text().tray;
        (
            String::new(),
            Vec::new(),
            t.title.to_owned(),
            t.tooltip.to_owned(),
        )
    }

    fn activate(&self, x: i32, y: i32) {
        let _ = (x, y);
        self.dispatch.toggle_settings();
    }

    fn secondary_activate(&self, x: i32, y: i32) {
        let _ = (x, y);
        self.dispatch.toggle_visibility();
    }

    fn context_menu(&self, x: i32, y: i32) {
        let _ = (x, y);
    }

    fn scroll(&self, delta: i32, orientation: &str) {
        let _ = (delta, orientation);
    }

    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

struct DbusMenu {
    dispatch: Arc<TrayDispatcher>,
    revision: Arc<AtomicU32>,
}

#[allow(clippy::unused_self, clippy::needless_pass_by_value)]
#[interface(name = "com.canonical.dbusmenu")]
impl DbusMenu {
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
        Vec::new()
    }

    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        property_names: Vec<String>,
    ) -> (u32, MenuNodeTuple) {
        let _ = (recursion_depth, property_names);
        let snap = self.dispatch.store.load();
        let cfg = self.dispatch.config_store.load();
        let lang = cfg.effective_language(snap.system_language);
        let rev = self.revision.load(Ordering::Acquire);
        if parent_id != MENU_ID_ROOT {
            let props = build_item_props(
                parent_id,
                snap.edit_mode,
                snap.overlay_visible,
                lang,
                &cfg.hotkeys,
            );
            return (rev, (parent_id, props, Vec::new()));
        }

        let mut root_props = HashMap::new();
        root_props.insert("children-display".to_owned(), owned_str("submenu"));

        let children = [
            MENU_ID_SETTINGS,
            MENU_ID_TOGGLE_VISIBILITY,
            MENU_ID_CAPTURE_TAB,
            MENU_ID_SEPARATOR,
            MENU_ID_QUIT_OVERLAY,
            MENU_ID_QUIT_ALL,
        ]
        .into_iter()
        .map(|id| {
            menu_item_node(
                id,
                build_item_props(id, snap.edit_mode, snap.overlay_visible, lang, &cfg.hotkeys),
            )
        })
        .collect();

        (rev, (MENU_ID_ROOT, root_props, children))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let _ = property_names;
        let snap = self.dispatch.store.load();
        let cfg = self.dispatch.config_store.load();
        let lang = cfg.effective_language(snap.system_language);
        ids.into_iter()
            .map(|id| {
                (
                    id,
                    build_item_props(id, snap.edit_mode, snap.overlay_visible, lang, &cfg.hotkeys),
                )
            })
            .collect()
    }

    fn get_property(&self, id: i32, name: &str) -> OwnedValue {
        if id == MENU_ID_ROOT {
            return if name == "children-display" {
                owned_str("submenu")
            } else {
                owned_str("")
            };
        }
        let snap = self.dispatch.store.load();
        let cfg = self.dispatch.config_store.load();
        let lang = cfg.effective_language(snap.system_language);
        build_item_props(id, snap.edit_mode, snap.overlay_visible, lang, &cfg.hotkeys)
            .remove(name)
            .unwrap_or_else(|| owned_str(""))
    }

    fn event(&self, id: i32, event_id: &str, data: OwnedValue, timestamp: u32) {
        let _ = (data, timestamp);
        if event_id == "clicked" {
            self.dispatch.handle_menu_click(id);
        }
    }

    fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        for (id, event_id, _, _) in events {
            if event_id == "clicked" {
                self.dispatch.handle_menu_click(id);
            }
        }
        Vec::new()
    }

    fn about_to_show(&self, id: i32) -> bool {
        let _ = id;
        true
    }

    fn about_to_show_group(&self, ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (ids, Vec::new())
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
}

async fn query_watcher_owner(conn: &Connection) -> Option<String> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(SNW_BUS_NAME,),
        )
        .await
        .ok()?;
    let owner: String = reply.body().deserialize().ok()?;
    if owner.is_empty() { None } else { Some(owner) }
}

async fn register_with_watcher(conn: &Connection, service_name: &str) -> bool {
    conn.call_method(
        Some(SNW_BUS_NAME),
        SNW_OBJECT_PATH,
        Some(SNW_INTERFACE),
        "RegisterStatusNotifierItem",
        &(service_name,),
    )
    .await
    .is_ok()
}

/// Runs the Linux `StatusNotifierItem` system tray icon on the session D-Bus until `shutdown`.
///
/// Silently no-ops if no session D-Bus or `StatusNotifierWatcher` is available (e.g. headless CI).
pub(crate) async fn run_linux_tray(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    action_tx: mpsc::Sender<UiAction>,
    mut shutdown: watch::Receiver<bool>,
) {
    let Ok(conn) = Connection::session().await else {
        return;
    };

    let Ok(menu_path) = OwnedObjectPath::try_from(MENU_OBJECT_PATH) else {
        return;
    };
    let dispatch = Arc::new(TrayDispatcher {
        config_store,
        store,
        on_repaint,
        action_tx,
    });
    let revision = Arc::new(AtomicU32::new(1));
    let sni = StatusNotifierItem {
        dispatch: dispatch.clone(),
        icon_pixmap: vec![(TRAY_ICON_SIZE, TRAY_ICON_SIZE, build_tray_icon_argb32())],
        menu_path,
    };
    let menu = DbusMenu {
        dispatch: dispatch.clone(),
        revision: revision.clone(),
    };

    if conn.object_server().at(SNI_OBJECT_PATH, sni).await.is_err() {
        return;
    }
    if conn
        .object_server()
        .at(MENU_OBJECT_PATH, menu)
        .await
        .is_err()
    {
        return;
    }

    let service_name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    if conn.request_name(service_name.as_str()).await.is_err() {
        return;
    }

    let mut registered_owner: Option<String> = None;
    let initial_snap = dispatch.store.load();
    let initial_cfg = dispatch.config_store.load();
    let mut last_menu_state = (
        initial_snap.edit_mode,
        initial_snap.overlay_visible,
        dispatch.lang(),
        initial_cfg.hotkeys.display_edit_mode(),
        initial_cfg.hotkeys.display_toggle_visibility(),
        initial_cfg.hotkeys.display_capture_scoreboard(),
        initial_cfg.hotkeys.display_quit_overlay(),
    );
    let mut poll = tokio::time::interval(Duration::from_secs(5));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut state_poll = tokio::time::interval(Duration::from_millis(500));
    state_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            _ = poll.tick() => {
                let owner = query_watcher_owner(&conn).await;
                if owner.is_some() && owner != registered_owner
                    && register_with_watcher(&conn, &service_name).await
                {
                    registered_owner = owner;
                } else if owner.is_none() {
                    registered_owner = None;
                }
            }
            _ = state_poll.tick() => {
                let snap = dispatch.store.load();
                let cfg = dispatch.config_store.load();
                let lang = dispatch.lang();
                let next_state = (
                    snap.edit_mode,
                    snap.overlay_visible,
                    lang,
                    cfg.hotkeys.display_edit_mode(),
                    cfg.hotkeys.display_toggle_visibility(),
                    cfg.hotkeys.display_capture_scoreboard(),
                    cfg.hotkeys.display_quit_overlay(),
                );
                if next_state != last_menu_state {
                    let lang_changed = next_state.2 != last_menu_state.2;
                    last_menu_state = next_state;
                    let rev = revision.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
                    if let Ok(iface) = conn
                        .object_server()
                        .interface::<_, DbusMenu>(MENU_OBJECT_PATH)
                        .await
                    {
                        let _ = DbusMenu::layout_updated(
                            iface.signal_emitter(),
                            rev,
                            MENU_ID_ROOT,
                        )
                        .await;
                    }
                    if lang_changed
                        && let Ok(iface) = conn
                            .object_server()
                            .interface::<_, StatusNotifierItem>(SNI_OBJECT_PATH)
                            .await
                    {
                        let _ = StatusNotifierItem::new_tool_tip(iface.signal_emitter()).await;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_argb32_has_valid_dimensions_transparent_corners_and_opaque_center() {
        let pixels = build_tray_icon_argb32();
        let size = usize::try_from(TRAY_ICON_SIZE).unwrap_or(24);
        assert_eq!(pixels.len(), size * size * 4);

        // Top-left corner (0, 0) must be transparent.
        assert_eq!(pixels[0], 0);

        // Center pixel (12, 12) must be opaque gold reticle pip.
        let center_idx = (12 * size + 12) * 4;
        assert_eq!(pixels[center_idx], 255);
        assert!(pixels[center_idx + 1] > 200); // R
        assert!(pixels[center_idx + 2] > 160); // G
    }

    #[test]
    fn dbus_menu_builds_dynamic_labels_for_edit_and_visibility_states() {
        let hk = HotkeysSection::default();
        for &lang in UiLanguage::ALL {
            let props_closed = build_item_props(MENU_ID_SETTINGS, false, true, lang, &hk);
            let props_open = build_item_props(MENU_ID_SETTINGS, true, false, lang, &hk);
            assert_ne!(
                format!("{:?}", props_closed.get("label")),
                format!("{:?}", props_open.get("label"))
            );

            let vis_shown = build_item_props(MENU_ID_TOGGLE_VISIBILITY, false, true, lang, &hk);
            let vis_hidden = build_item_props(MENU_ID_TOGGLE_VISIBILITY, false, false, lang, &hk);
            assert_ne!(
                format!("{:?}", vis_shown.get("label")),
                format!("{:?}", vis_hidden.get("label"))
            );
        }
        assert_ne!(
            format!(
                "{:?}",
                build_item_props(MENU_ID_QUIT_OVERLAY, false, true, UiLanguage::En, &hk)
                    .get("label")
            ),
            format!(
                "{:?}",
                build_item_props(MENU_ID_QUIT_OVERLAY, false, true, UiLanguage::Ru, &hk)
                    .get("label")
            )
        );
    }
}
