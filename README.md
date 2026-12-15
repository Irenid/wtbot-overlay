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

## Anti-Cheat & Safety Model

- **100% external process:** no DLL injection, no game memory reading/writing,
  no unsigned Vulkan/DirectX hooks, and no synthetic keyboard/mouse input.
- Uses only War Thunder's official `127.0.0.1:8111` endpoint and standard OS
  window/capture APIs (Windows Graphics Capture, X11 `XShm`, Wayland PipeWire
  `ScreenCast`).
- Never asks for Gaijin passwords, 2FA codes, or session cookies.

## Platform Support

| Platform / Session | Overlay Mode | `Tab` Capture Backend |
|---|---|---|
| **Windows 10 / 11** | Win32 transparent layered click-through (Borderless Fullscreen) | Windows Graphics Capture (`HWND`) |
| **Linux X11** | ARGB transparent + `XShape` click-through | `XShmGetImage` (`Window ID`) |
| **Linux Wayland** (KDE Plasma, Hyprland, Sway, Labwc, COSMIC, Gamescope) | Native `wlr-layer-shell` (`Layer::Overlay`) | XDG Portal `ScreenCast` + PipeWire (`restore_token`) |
| **Linux GNOME Wayland** / 2nd monitor | `--no-overlay` companion mode (browser / Steam Overlay) or Gamescope | XDG Portal `ScreenCast` + PipeWire (`restore_token`) |

## Workspace Layout

- `crates/overlay-core` — pure OS-independent domain types, config, RBAC
  capability flags, `127.0.0.1:8111` decoders/match detector, and fast local
  scoreboard verification (`#![forbid(unsafe_code)]`).
- `crates/overlay-net` — async HTTP/SSE client, Discord OAuth2 / link-code / WT
  IRC verification flows, `/hudmsg` deduplication, and Ed25519-signed in-app
  self-updater (`#![forbid(unsafe_code)]`).
- `crates/overlay-app` — desktop binary (`egui` + `wgpu` HUD, Win32/X11/Wayland
  overlay hosts, native screen capture, `--no-overlay` daemon).
- `docs/` — architecture, public `/api/overlay/v1/*` protocol, platform capture
  notes, and signed auto-updater specification.

## Quick Start (Development)

```bash
cp config.example.toml config.toml
cargo test --workspace
cargo run -p wtbot-overlay -- --help
```

## Releases & Auto-Update

Prebuilt single binaries for Windows (`.exe`) and Linux (binary + `.AppImage`)
are published on GitHub Releases with an Ed25519-signed `manifest.json` so the
app can verify and update itself safely between battles.

## License

Licensed under the [AGPL-3.0-or-later](LICENSE).
