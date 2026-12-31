# wtbot-overlay

Fast, cross-platform (Windows & Linux) external desktop overlay for **War
Thunder** squadron battles, built in **Rust** (`egui` + `wgpu`).

Combines two complementary layers in a single lightweight binary (~25–40 MiB
RAM, <1% CPU):

1. **Local telemetry HUD (WTRTI-style, 10–30 Hz):** reads War Thunder's
   official local web API (`http://127.0.0.1:8111`) directly on localhost for
   speed, altitude, G-load, engine temperatures, fuel, timers, and alerts—never
   sent to any remote server.
2. **Squadron battle companion (Porofessor-style, synced across up to 8
   teammates):** connects to a compatible `/api/overlay/v1/*` server to share
   opponent team forecasts, live kill-feed vehicle confirmations, opening
   positions, and a compact ally status bar—governed by server-enforced
   Discord-role RBAC and live squadron roster checks.

## Key Features

- **Atomic HUD Studio Constructor (`Alt+O -> HUD Studio`):** splits the entire
  gameplay HUD into 36 atomic widgets and hierarchical `Group` containers
  (`Free` / `Vertical` / `Horizontal` / `Grid`) inside a **malleable floating
  workspace** (draggable, resizable, foldable panels positioned inward so all 4
  screen edges stay unobstructed, Auto-Dodge around selected widgets, auto-ghost
  fade while dragging/resizing, `Tab` Clean Canvas / hold `Space` peek, live UI
  opacity slider, 1-click edge snap), magnetic edge/center/gap snapping,
  9-point screen anchoring, per-element & cascading per-group styling (text
  color, 4/8-way outline, drop shadow, solid or 2D rotated linear-gradient
  background, per-element/group opacity), a compiled formula +
  cross-field/cross-widget (`@id`) multi-stop color gradient engine (`Oklab` /
  `LinearRgb` / `Hsv` / `Step`), and **unlimited custom reusable templates &
  profiles** saved in `hud_layout.json` with per-vehicle auto-switching.
- **Tabbed Control Center (`Alt+O`):** organized into 5 clean tabs
  (`General`, `HUD & Layout`, `Battle & Audio`, `Display`, `Updates`), plus a
  3-tab `--windowed` 2nd-monitor workspace (`Battle`, `Hangar & Setup`,
  `Telemetry & Feed`).
- **Automatic War Thunder monitor anchoring & Wayland fractional scaling:**
  strictly identifies real War Thunder windows (rejecting browsers, Discord,
  Steam, and launchers), supports `wp_fractional_scale_v1` + `wp_viewporter`
  for crisp 1:1 native rendering on fractional-scaled monitors (e.g. `1.25x`
  Hyprland/KDE), and dynamically anchors the overlay onto War Thunder's active
  monitor/viewport across Windows, Linux X11, and Linux Wayland (Hyprland,
  Sway, Niri, KDE), plus a live display picker in Settings.
- **Auto-launch with War Thunder (`--watch-game`), System Tray & CLI controls:**
  optional zero-GPU background watcher (Windows `HKCU\...\Run`, Linux
  `systemd --user` + XDG autostart) that detects **all** War Thunder clients
  (Steam, Gaijin Launcher, Proton, Gamescope, Wine/Lutris, Flatpak, direct
  `aces`/`aces.exe`), launches and auto-closes cleanly with the game, exposes
  a zero-GTK Linux system tray (`StatusNotifierItem`), supports global
  `Alt+Shift+Q` quit, and offers `--settings`, `--toggle`, `--quit`, and
  `--quit-all` CLI flags.
- **Multi-language UI (English & Russian, extensible i18n):** instant runtime
  language switching under `Alt+O -> General -> Interface` (`Auto` OS locale
  detection, `English`, `Русский`) or via `--lang en|ru|auto`, decoupled from
  War Thunder's local kill-feed parser locale (`[war_thunder].locale`), with
  offline Cyrillic font fallback, localized Linux tray & Wayland shortcuts, and
  HTTP `Accept-Language` negotiation for companion servers.
- **Signed automatic updates:** checks GitHub Releases on startup and
  periodically (default every 15 minutes), verifies Ed25519 + SHA-256,
  never restarts mid-battle, and automatically relaunches into the new version.

## Anti-Cheat & Safety Model

- **100% external process:** no DLL injection, no game memory reading/writing,
  no unsigned Vulkan/DirectX hooks, and no synthetic keyboard/mouse input.
- Uses only War Thunder's official `127.0.0.1:8111` endpoint and standard OS
  window/capture APIs (Win32, X11 `XShm`, Wayland `grim` / XDG Portal).
- Never asks for Gaijin passwords, 2FA codes, or session cookies.

## Platform Support

| Platform / Session | Overlay Mode | `Tab` Capture Backend |
|---|---|---|
| **Windows 10 / 11** | Win32 transparent layered click-through (Borderless & Windowed, auto-snaps to WT) | Win32 `HWND` capture |
| **Linux X11** | ARGB transparent + `XShape` click-through (auto-snaps to WT) | `XShmGetImage` (`Window ID`) |
| **Linux Wayland** (KDE Plasma, Hyprland, Sway, Niri, Labwc, COSMIC, Gamescope) | Native `wlr-layer-shell` (`Layer::Overlay`, live monitor re-anchoring) | Hyprland/Sway `grim` / XDG Portal |
| **Linux GNOME Wayland** / 2nd monitor | `--windowed` companion workspace, `--no-overlay`, or Gamescope | XDG Portal |

## Workspace Layout

- `crates/overlay-core` — pure OS-independent domain types, config, RBAC
  capability flags, `127.0.0.1:8111` decoders/match detector, and fast local
  scoreboard verification (`#![forbid(unsafe_code)]`).
- `crates/overlay-net` — async HTTP/SSE client, Discord OAuth2 / link-code / WT
  IRC verification flows, `/hudmsg` deduplication, and Ed25519-signed in-app
  self-updater (`#![forbid(unsafe_code)]`).
- `crates/overlay-app` — desktop binary (`egui` + `wgpu` HUD, Win32/X11/Wayland
  overlay hosts, universal game watcher & OS autostart, native screen capture).

## Quick Start (Development)

```bash
cp config.example.toml config.toml
cargo test --workspace
cargo run -p wtbot-overlay -- --help
```

## Releases & Auto-Update

Prebuilt single binaries for Windows (`.exe`) and Linux are published on GitHub
Releases with an Ed25519-signed `manifest.json`. Background GitHub checks stay
paused until you confirm your update preference (`Auto-install`, `Notify only`,
or `Manual only`) on first launch, and can be disabled entirely via
`--disable-updater`, `WTBOT_OVERLAY_NO_UPDATER=1`, or
`cargo build --no-default-features`.

## Privacy & Diagnostics

- **Local-first by default:** `127.0.0.1:8111` flight/ground telemetry never
  leaves your PC; OS `HOSTNAME`/`COMPUTERNAME` is never sent.
- **Anonymous opt-in crash reports:** defaults to **Ask first** with an exact
  JSON preview before anything is sent (zero auth headers, zero tokens, zero
  usernames/paths/IPs, zero memory dumps).
- See [PRIVACY.md](PRIVACY.md) for the complete network destination table and
  data deletion controls.

## License

Licensed under the [AGPL-3.0-or-later](LICENSE).
