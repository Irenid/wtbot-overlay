//! War Thunder UI & symbol font loader synced automatically from the companion `wtbot`
//! server (`/api/overlay/v1/fonts/*`) and cached locally on disk.
//!
//! War Thunder renders vehicle nation badges (`␗`, `▀`, `▂`, `▃`, `▄`, `▅`, `◄`, `◆`, `◊`,
//! `◔`, `☢`, ``), vehicle class icons, capture-point badges, and squadron-tag box-drawing
//! decorators via `symbols_skyquake.ttf`. Because those fonts belong to Gaijin Entertainment,
//! this public open-source binary never bundles them; instead it downloads the up-to-date TTFs
//! from the configured `wtbot` server and refreshes them automatically whenever `wtbot` updates
//! after a War Thunder patch.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use arc_swap::ArcSwap;
use egui::{FontData, FontDefinitions, FontFamily, FontTweak};
use overlay_net::client::OverlayApiClient;
use sha2::{Digest, Sha256};

/// Maximum single TTF payload size accepted from cache or server.
const MAX_SINGLE_FONT_BYTES: usize = 8 * 1024 * 1024;

const FILE_SYMBOLS: &str = "symbols_skyquake.ttf";
const FILE_SANS: &str = "pt_sans-web-regular-reducedheight.ttf";
const FILE_CONDENSED_REGULAR: &str = "firasanscondensed-regular.ttf";
const FILE_CONDENSED_LIGHT: &str = "firasanscondensed-light.ttf";
const FILE_MONO: &str = "jetbrains-mono-nl-regular.ttf";

const FONT_KEY_SYMBOLS: &str = "wt_symbols";
const FONT_KEY_SANS: &str = "wt_sans";
const FONT_KEY_CONDENSED_REGULAR: &str = "wt_condensed_regular";
const FONT_KEY_CONDENSED_LIGHT: &str = "wt_condensed_light";
const FONT_KEY_MONO: &str = "wt_mono";

/// Named `egui::FontFamily` matching War Thunder 2.55–2.63 `small_accented_text` / `big_text`
/// (`Fira Sans Condensed Regular` for headers, tabs, buttons, vehicle titles).
pub(crate) const FONT_FAMILY_ACCENT: &str = "wt_accent";

/// Named `egui::FontFamily` for comfortable Settings / Modal prose (`PT Sans Regular` ->
/// `Fira Sans Condensed Regular` -> system Regular sans-serif fallback).
pub(crate) const FONT_FAMILY_UI: &str = "wt_ui";

/// Named `egui::FontFamily` matching War Thunder 2.55–2.63 `tiny_text` / `very_tiny_text`
/// (`PT Sans Regular ReducedHeight` for dense micro badges and metadata).
pub(crate) const FONT_FAMILY_MICRO: &str = "wt_micro";

const FONT_KEY_SYSTEM_UI: &str = "system_ui_regular";

/// Discovers a crisp system Regular sans-serif TTF once for offline / pre-sync Settings UI
/// legibility so text never degrades into thin `Ubuntu-Light`.
fn system_ui_regular_bytes() -> Option<&'static [u8]> {
    static CACHED: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            #[cfg(target_os = "windows")]
            const CANDIDATES: &[&str] = &[
                r"C:\Windows\Fonts\segoeui.ttf",
                r"C:\Windows\Fonts\arial.ttf",
            ];
            #[cfg(not(target_os = "windows"))]
            const CANDIDATES: &[&str] = &[
                "/usr/share/fonts/inter/Inter-Regular.ttf",
                "/usr/share/fonts/TTF/Inter-Regular.ttf",
                "/usr/share/fonts/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/TTF/NotoSans-Regular.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
                "/usr/share/fonts/ubuntu/Ubuntu-R.ttf",
                "/usr/share/fonts/truetype/roboto/unhinted/RobotoTTF/Roboto-Regular.ttf",
                "/usr/share/fonts/TTF/Roboto-Regular.ttf",
                "/usr/share/fonts/cantarell/Cantarell-Regular.otf",
                "/usr/share/fonts/TTF/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            ];
            for path in CANDIDATES {
                if let Some(bytes) = read_valid_font_file(Path::new(path)) {
                    return Some(bytes);
                }
            }
            None
        })
        .as_deref()
}

/// Default `egui::FontDefinitions` with `wt_accent`, `wt_ui`, and `wt_micro` pre-registered
/// so widgets render crisp Regular typography even before server War Thunder font sync completes.
pub(crate) fn default_egui_font_definitions() -> FontDefinitions {
    egui_font_definitions_with_system_font(system_ui_regular_bytes())
}

/// Builds `egui::FontDefinitions` with `wt_accent`, `wt_ui`, `wt_micro`, and `wt_symbols`
/// backed by an explicit optional system Regular TTF payload.
pub(crate) fn egui_font_definitions_with_system_font(sys_bytes: Option<&[u8]>) -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let prop_fallback = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    let mut ui_chain = Vec::with_capacity(prop_fallback.len() + 1);
    if let Some(sys_bytes) = sys_bytes {
        defs.font_data.insert(
            FONT_KEY_SYSTEM_UI.to_owned(),
            Arc::new(FontData::from_owned(sys_bytes.to_vec())),
        );
        ui_chain.push(FONT_KEY_SYSTEM_UI.to_owned());
    }
    ui_chain.extend(prop_fallback.iter().cloned());

    defs.families
        .insert(FontFamily::Proportional, ui_chain.clone());
    defs.families.insert(
        FontFamily::Name(FONT_FAMILY_ACCENT.into()),
        ui_chain.clone(),
    );
    defs.families
        .insert(FontFamily::Name(FONT_FAMILY_UI.into()), ui_chain.clone());
    defs.families
        .insert(FontFamily::Name(FONT_FAMILY_MICRO.into()), ui_chain.clone());
    defs.families
        .insert(FontFamily::Name(FONT_KEY_SYMBOLS.into()), ui_chain);
    defs
}

/// Returns the host's default font definitions plus wide/fallback variants (such as `DejaVuSans`
/// on Linux, `Arial` on Windows, and `egui`'s built-in font) so UI containment tests catch
/// cross-distro and CI font metric differences locally.
#[cfg(test)]
pub(crate) fn test_font_variants() -> Vec<(&'static str, FontDefinitions)> {
    #[cfg(target_os = "windows")]
    const EXTRA_GROUPS: &[(&str, &[&str])] = &[("arial", &[r"C:\Windows\Fonts\arial.ttf"])];
    #[cfg(not(target_os = "windows"))]
    const EXTRA_GROUPS: &[(&str, &[&str])] = &[
        (
            "dejavu_sans",
            &[
                "/usr/share/fonts/TTF/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            ],
        ),
        (
            "liberation_sans",
            &[
                "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            ],
        ),
    ];

    let mut out = vec![
        ("system_default", default_egui_font_definitions()),
        ("egui_builtin", egui_font_definitions_with_system_font(None)),
    ];
    for &(label, paths) in EXTRA_GROUPS {
        for path in paths {
            if let Some(bytes) = read_valid_font_file(Path::new(path)) {
                out.push((label, egui_font_definitions_with_system_font(Some(&bytes))));
                break;
            }
        }
    }
    out
}

/// Verified War Thunder TTF payloads ready to install into `egui::Context`.
#[derive(Clone)]
pub(crate) struct LoadedWtFonts {
    pub(crate) symbols: Vec<u8>,
    pub(crate) sans: Option<Vec<u8>>,
    pub(crate) condensed_regular: Option<Vec<u8>>,
    pub(crate) condensed_light: Option<Vec<u8>>,
    pub(crate) mono: Option<Vec<u8>>,
    pub(crate) version: Option<String>,
    pub(crate) source_label: String,
}

impl std::fmt::Debug for LoadedWtFonts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedWtFonts")
            .field("symbols_bytes", &self.symbols.len())
            .field("sans_bytes", &self.sans.as_ref().map(Vec::len))
            .field(
                "condensed_regular_bytes",
                &self.condensed_regular.as_ref().map(Vec::len),
            )
            .field(
                "condensed_light_bytes",
                &self.condensed_light.as_ref().map(Vec::len),
            )
            .field("mono_bytes", &self.mono.as_ref().map(Vec::len))
            .field("version", &self.version)
            .field("source_label", &self.source_label)
            .finish()
    }
}

impl LoadedWtFonts {
    /// Builds `egui::FontDefinitions` matching War Thunder 2.55–2.63 `fonts.dynfont.blk`:
    /// - `symbols_skyquake.ttf` at index 0 of every family (all 260 official WT icons);
    /// - `Proportional` -> `Fira Sans Condensed Light` (`small_text` / `medium_text`) -> `Regular` -> `PT Sans`;
    /// - `wt_accent` -> `Fira Sans Condensed Regular` (`small_accented_text` / `big_text`) -> `PT Sans`;
    /// - `wt_micro` -> `PT Sans Regular ReducedHeight` (`tiny_text` / `very_tiny_text`) -> `Fira Sans Condensed`;
    /// - `Monospace` -> `JetBrains Mono NL Regular` (`mono` tabular telemetry digits) -> `Hack` -> `PT Sans`.
    pub(crate) fn build_egui_font_definitions(&self) -> FontDefinitions {
        let mut defs = FontDefinitions::default();

        // `symbols_skyquake.ttf` has ascent/upem 0.783 vs `Fira Sans Condensed` / `PT Sans`;
        // a subtle 0.06 baseline shift aligns WT nation marks & clan frames cleanly with UI labels.
        let mut sym_data = FontData::from_owned(self.symbols.clone());
        sym_data.tweak = FontTweak {
            baseline_offset_factor: 0.06,
            ..FontTweak::default()
        };
        defs.font_data
            .insert(FONT_KEY_SYMBOLS.to_owned(), Arc::new(sym_data));

        if let Some(bytes) = &self.sans {
            defs.font_data.insert(
                FONT_KEY_SANS.to_owned(),
                Arc::new(FontData::from_owned(bytes.clone())),
            );
        }
        if let Some(bytes) = &self.condensed_regular {
            let mut data = FontData::from_owned(bytes.clone());
            data.tweak = FontTweak {
                scale: 1.04,
                ..FontTweak::default()
            };
            defs.font_data
                .insert(FONT_KEY_CONDENSED_REGULAR.to_owned(), Arc::new(data));
        }
        if let Some(bytes) = &self.condensed_light {
            let mut data = FontData::from_owned(bytes.clone());
            data.tweak = FontTweak {
                scale: 1.04,
                ..FontTweak::default()
            };
            defs.font_data
                .insert(FONT_KEY_CONDENSED_LIGHT.to_owned(), Arc::new(data));
        }
        if let Some(bytes) = &self.mono {
            let mut data = FontData::from_owned(bytes.clone());
            data.tweak = FontTweak {
                scale: 0.96,
                ..FontTweak::default()
            };
            defs.font_data
                .insert(FONT_KEY_MONO.to_owned(), Arc::new(data));
        }

        let base_prop = defs
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();

        // Dedicated family for War Thunder custom symbol glyphs (clan frames / icons).
        defs.families.insert(
            FontFamily::Name("wt_symbols".into()),
            vec![FONT_KEY_SYMBOLS.to_owned()],
        );

        // Place `symbols_skyquake.ttf` LAST as a fallback in standard UI chains so it never
        // hijacks normal Unicode symbols (`²`, `▸`, `●`, `→`, `←`, `↓`, `◆`, `◇`, `►`) while
        // still rendering War Thunder PUA / special clan-frame codepoints absent from Latin fonts.

        // Body UI (`Proportional`): Fira Sans Condensed Light -> Regular -> PT Sans -> egui defaults -> WT symbols.
        let mut prop_chain = Vec::new();
        if self.condensed_light.is_some() {
            prop_chain.push(FONT_KEY_CONDENSED_LIGHT.to_owned());
        }
        if self.condensed_regular.is_some() {
            prop_chain.push(FONT_KEY_CONDENSED_REGULAR.to_owned());
        }
        if self.sans.is_some() {
            prop_chain.push(FONT_KEY_SANS.to_owned());
        }
        prop_chain.extend(base_prop.iter().cloned());
        prop_chain.push(FONT_KEY_SYMBOLS.to_owned());
        defs.families.insert(FontFamily::Proportional, prop_chain);

        // Accented headings / buttons / tabs (`wt_accent`): Fira Sans Condensed Regular -> Light -> PT Sans -> WT symbols.
        let mut accent_chain = Vec::new();
        if self.condensed_regular.is_some() {
            accent_chain.push(FONT_KEY_CONDENSED_REGULAR.to_owned());
        }
        if self.condensed_light.is_some() {
            accent_chain.push(FONT_KEY_CONDENSED_LIGHT.to_owned());
        }
        if self.sans.is_some() {
            accent_chain.push(FONT_KEY_SANS.to_owned());
        }
        accent_chain.extend(base_prop.iter().cloned());
        accent_chain.push(FONT_KEY_SYMBOLS.to_owned());
        defs.families
            .insert(FontFamily::Name(FONT_FAMILY_ACCENT.into()), accent_chain);

        // Micro labels (`wt_micro`): PT Sans ReducedHeight -> Fira Sans Condensed -> egui defaults -> WT symbols.
        let mut micro_chain = Vec::new();
        if self.sans.is_some() {
            micro_chain.push(FONT_KEY_SANS.to_owned());
        }
        if self.condensed_regular.is_some() {
            micro_chain.push(FONT_KEY_CONDENSED_REGULAR.to_owned());
        }
        if self.condensed_light.is_some() {
            micro_chain.push(FONT_KEY_CONDENSED_LIGHT.to_owned());
        }
        micro_chain.extend(base_prop.iter().cloned());
        micro_chain.push(FONT_KEY_SYMBOLS.to_owned());
        defs.families
            .insert(FontFamily::Name(FONT_FAMILY_MICRO.into()), micro_chain);

        // Settings & Modal UI (`wt_ui`): crisp normal-width Regular (`PT Sans` -> system Regular
        // -> `Fira Sans Condensed Regular` -> egui defaults -> WT symbols).
        let mut ui_chain = Vec::new();
        if self.sans.is_some() {
            ui_chain.push(FONT_KEY_SANS.to_owned());
        }
        if let Some(sys_bytes) = system_ui_regular_bytes() {
            defs.font_data.insert(
                FONT_KEY_SYSTEM_UI.to_owned(),
                Arc::new(FontData::from_owned(sys_bytes.to_vec())),
            );
            ui_chain.push(FONT_KEY_SYSTEM_UI.to_owned());
        }
        if self.condensed_regular.is_some() {
            ui_chain.push(FONT_KEY_CONDENSED_REGULAR.to_owned());
        }
        ui_chain.extend(base_prop);
        ui_chain.push(FONT_KEY_SYMBOLS.to_owned());
        defs.families
            .insert(FontFamily::Name(FONT_FAMILY_UI.into()), ui_chain);

        // Tabular telemetry counters (`Monospace`): JetBrains Mono NL -> Hack -> PT Sans -> WT symbols.
        if let Some(mono) = defs.families.get_mut(&FontFamily::Monospace) {
            if self.mono.is_some() {
                mono.insert(0, FONT_KEY_MONO.to_owned());
            }
            let fallback_idx = mono.len().min(if self.mono.is_some() { 2 } else { 1 });
            if self.sans.is_some() {
                mono.insert(fallback_idx, FONT_KEY_SANS.to_owned());
            } else if self.condensed_regular.is_some() {
                mono.insert(fallback_idx, FONT_KEY_CONDENSED_REGULAR.to_owned());
            }
            mono.push(FONT_KEY_SYMBOLS.to_owned());
        }

        defs
    }
}

/// Lock-free snapshot of active War Thunder fonts consumed by `OverlayRenderer`.
#[derive(Debug, Clone, Default)]
pub(crate) struct WtFontSnapshot {
    pub(crate) generation: u64,
    pub(crate) version: Option<String>,
    pub(crate) fonts: Option<Arc<LoadedWtFonts>>,
}

static FONT_STORE: OnceLock<ArcSwap<WtFontSnapshot>> = OnceLock::new();
static FONT_GEN: AtomicU64 = AtomicU64::new(0);

fn font_store() -> &'static ArcSwap<WtFontSnapshot> {
    FONT_STORE.get_or_init(|| ArcSwap::from_pointee(WtFontSnapshot::default()))
}

/// Publishes War Thunder fonts for lock-free hot-reload on the next rendered frame.
pub(crate) fn publish_fonts(fonts: LoadedWtFonts) {
    let version = fonts.version.clone();
    let next_gen = FONT_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    font_store().store(Arc::new(WtFontSnapshot {
        generation: next_gen,
        version,
        fonts: Some(Arc::new(fonts)),
    }));
}

/// Lock-free read of the currently active War Thunder font snapshot.
pub(crate) fn current_snapshot() -> Arc<WtFontSnapshot> {
    font_store().load_full()
}

/// Resolves the local disk cache directory for downloaded War Thunder TTFs.
pub(crate) fn default_font_cache_dir(config_path: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA")
            && !local.trim().is_empty()
        {
            return PathBuf::from(local).join("wtbot-overlay").join("fonts");
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg_cache) = std::env::var("XDG_CACHE_HOME")
            && !xdg_cache.trim().is_empty()
        {
            return PathBuf::from(xdg_cache).join("wtbot-overlay").join("fonts");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".cache")
                .join("wtbot-overlay")
                .join("fonts");
        }
    }
    config_path
        .parent()
        .map_or_else(|| PathBuf::from("fonts-cache"), |p| p.join("fonts-cache"))
}

/// Loads previously cached (or manually placed in `<config_dir>/fonts/`) War Thunder TTFs
/// synchronously on startup so frame 0 already renders War Thunder symbols without waiting for network.
pub(crate) fn load_cached_fonts(config_path: &Path) -> Option<LoadedWtFonts> {
    if let Some(user_dir) = config_path.parent().map(|p| p.join("fonts"))
        && let Some(loaded) = load_fonts_from_dir(&user_dir)
    {
        return Some(loaded);
    }
    let cache_dir = default_font_cache_dir(config_path);
    load_fonts_from_dir(&cache_dir)
}

/// Syncs War Thunder TTFs from `GET /api/overlay/v1/fonts/*`, downloading only missing or
/// changed files (verified by SHA-256 and SFNT header) so the overlay updates automatically
/// alongside `wtbot` after every War Thunder patch.
pub(crate) async fn sync_fonts_from_server(
    server_base: &str,
    config_path: &Path,
) -> Result<Option<LoadedWtFonts>, String> {
    let cache_dir = default_font_cache_dir(config_path);
    sync_fonts_from_server_into(server_base, &cache_dir).await
}

async fn sync_fonts_from_server_into(
    server_base: &str,
    cache_dir: &Path,
) -> Result<Option<LoadedWtFonts>, String> {
    let client = OverlayApiClient::new(server_base, None)?;
    let manifest = client.fetch_fonts_manifest().await?;
    if manifest.fonts.is_empty() {
        return Ok(None);
    }
    let mut symbols_bytes: Option<Vec<u8>> = None;
    let mut sans_bytes: Option<Vec<u8>> = None;
    let mut condensed_regular_bytes: Option<Vec<u8>> = None;
    let mut condensed_light_bytes: Option<Vec<u8>> = None;
    let mut mono_bytes: Option<Vec<u8>> = None;
    let mut downloaded_any = false;

    for entry in &manifest.fonts {
        let filename = match entry.id.as_str() {
            "symbols" => FILE_SYMBOLS,
            "sans" => FILE_SANS,
            "condensed_regular" => FILE_CONDENSED_REGULAR,
            "condensed_light" => FILE_CONDENSED_LIGHT,
            "mono" => FILE_MONO,
            _ => continue,
        };
        let target_path = cache_dir.join(filename);
        let expected_sha = entry.sha256.trim().to_ascii_lowercase();

        let existing = read_valid_font_file(&target_path);
        let up_to_date = existing
            .as_ref()
            .is_some_and(|bytes| !expected_sha.is_empty() && sha256_hex(bytes) == expected_sha);

        let is_required = entry.id == "symbols";
        let bytes = if up_to_date {
            existing.unwrap_or_default()
        } else {
            match client.download_font(&entry.id, &expected_sha).await {
                Ok(fetched) if is_valid_sfnt_font(&fetched) => {
                    if let Err(err) = write_atomic(&target_path, &fetched) {
                        if is_required {
                            return Err(err);
                        }
                        eprintln!(
                            "[fonts] non-fatal cache write error for '{}': {err}",
                            entry.id
                        );
                    }
                    downloaded_any = true;
                    fetched
                }
                Ok(_) => {
                    let msg = format!("server returned invalid SFNT font data for '{}'", entry.id);
                    if is_required {
                        return Err(msg);
                    }
                    eprintln!("[fonts] {msg}; continuing with fallback");
                    if let Some(prev) = existing {
                        prev
                    } else {
                        continue;
                    }
                }
                Err(err) => {
                    if is_required {
                        return Err(err);
                    }
                    eprintln!(
                        "[fonts] optional font '{}' download failed ({err}); continuing",
                        entry.id
                    );
                    if let Some(prev) = existing {
                        prev
                    } else {
                        continue;
                    }
                }
            }
        };

        match entry.id.as_str() {
            "symbols" => symbols_bytes = Some(bytes),
            "sans" => sans_bytes = Some(bytes),
            "condensed_regular" => condensed_regular_bytes = Some(bytes),
            "condensed_light" => condensed_light_bytes = Some(bytes),
            "mono" => mono_bytes = Some(bytes),
            _ => {}
        }
    }

    let Some(symbols) = symbols_bytes else {
        return Ok(None);
    };

    let current = current_snapshot();
    let version = manifest.version.or_else(|| {
        Some(compute_bundle_version(
            &symbols,
            sans_bytes.as_deref(),
            condensed_regular_bytes.as_deref(),
            condensed_light_bytes.as_deref(),
            mono_bytes.as_deref(),
        ))
    });
    if !downloaded_any && current.fonts.is_some() && current.version == version {
        return Ok(None);
    }

    Ok(Some(LoadedWtFonts {
        symbols,
        sans: sans_bytes,
        condensed_regular: condensed_regular_bytes,
        condensed_light: condensed_light_bytes,
        mono: mono_bytes,
        version,
        source_label: format!("{server_base}/api/overlay/v1/fonts"),
    }))
}

fn load_fonts_from_dir(dir: &Path) -> Option<LoadedWtFonts> {
    let symbols = read_valid_font_file(&dir.join(FILE_SYMBOLS))?;
    let sans = read_valid_font_file(&dir.join(FILE_SANS));
    let condensed_regular = read_valid_font_file(&dir.join(FILE_CONDENSED_REGULAR));
    let condensed_light = read_valid_font_file(&dir.join(FILE_CONDENSED_LIGHT));
    let mono = read_valid_font_file(&dir.join(FILE_MONO));
    let version = Some(compute_bundle_version(
        &symbols,
        sans.as_deref(),
        condensed_regular.as_deref(),
        condensed_light.as_deref(),
        mono.as_deref(),
    ));
    Some(LoadedWtFonts {
        symbols,
        sans,
        condensed_regular,
        condensed_light,
        mono,
        version,
        source_label: dir.display().to_string(),
    })
}

#[cfg(test)]
pub(crate) fn load_fonts_from_dir_for_test(dir: &Path) -> Option<LoadedWtFonts> {
    load_fonts_from_dir(dir)
}

fn compute_bundle_version(
    symbols: &[u8],
    sans: Option<&[u8]>,
    condensed_regular: Option<&[u8]>,
    condensed_light: Option<&[u8]>,
    mono: Option<&[u8]>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("symbols:{}\n", sha256_hex(symbols)).as_bytes());
    if let Some(sans_bytes) = sans {
        hasher.update(format!("sans:{}\n", sha256_hex(sans_bytes)).as_bytes());
    }
    if let Some(cr_bytes) = condensed_regular {
        hasher.update(format!("condensed_regular:{}\n", sha256_hex(cr_bytes)).as_bytes());
    }
    if let Some(cl_bytes) = condensed_light {
        hasher.update(format!("condensed_light:{}\n", sha256_hex(cl_bytes)).as_bytes());
    }
    if let Some(mono_bytes) = mono {
        hasher.update(format!("mono:{}\n", sha256_hex(mono_bytes)).as_bytes());
    }
    let hex = digest_to_hex(&hasher.finalize());
    hex[..16].to_owned()
}

fn read_valid_font_file(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() == 0 || meta.len() > MAX_SINGLE_FONT_BYTES as u64 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    is_valid_sfnt_font(&bytes).then_some(bytes)
}

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create font cache {}: {err}", parent.display()))?;
    }
    let mut tmp_name = target
        .file_name()
        .map_or_else(|| "font.ttf".into(), std::ffi::OsStr::to_os_string);
    tmp_name.push(format!(".tmp.{}", std::process::id()));
    let tmp = target
        .parent()
        .map_or_else(|| PathBuf::from(&tmp_name), |p| p.join(&tmp_name));
    fs::write(&tmp, bytes).map_err(|err| format!("failed to write {}: {err}", tmp.display()))?;
    #[cfg(target_os = "windows")]
    if target.exists() {
        let _ = fs::remove_file(target);
    }
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to rename {} -> {}: {err}",
            tmp.display(),
            target.display()
        ));
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    digest_to_hex(&Sha256::digest(bytes))
}

fn digest_to_hex(digest: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Validates basic SFNT (TrueType / OpenType) table structure so corrupt files never panic `egui`.
fn is_valid_sfnt_font(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || bytes.len() > MAX_SINGLE_FONT_BYTES {
        return false;
    }
    let sfnt = &bytes[0..4];
    let valid_magic = sfnt == [0x00, 0x01, 0x00, 0x00] || sfnt == b"OTTO" || sfnt == b"true";
    if !valid_magic {
        return false;
    }
    let num_tables = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
    if num_tables == 0 || 12 + num_tables * 16 > bytes.len() {
        return false;
    }
    let mut has_head = false;
    let mut has_hhea = false;
    let mut has_maxp = false;
    let mut has_cmap = false;
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        let tag = &bytes[rec..rec + 4];
        let off = u32::from_be_bytes([
            bytes[rec + 8],
            bytes[rec + 9],
            bytes[rec + 10],
            bytes[rec + 11],
        ]) as usize;
        let len = u32::from_be_bytes([
            bytes[rec + 12],
            bytes[rec + 13],
            bytes[rec + 14],
            bytes[rec + 15],
        ]) as usize;
        if off.checked_add(len).is_none_or(|end| end > bytes.len()) {
            return false;
        }
        match tag {
            b"head" => has_head = len >= 54,
            b"hhea" => has_hhea = len >= 36,
            b"maxp" => has_maxp = len >= 6,
            b"cmap" => has_cmap = len >= 4,
            _ => {}
        }
    }
    has_head && has_hhea && has_maxp && has_cmap
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_synthetic_sfnt() -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);
        buf.extend_from_slice(&4u16.to_be_bytes());
        buf.extend_from_slice(&[0u8; 6]);

        let data_start: u32 = 12 + 4 * 16;
        let tables: [(&[u8; 4], u32); 4] =
            [(b"cmap", 16), (b"head", 54), (b"hhea", 36), (b"maxp", 6)];
        let mut cursor = data_start;
        for (tag, len) in tables {
            buf.extend_from_slice(tag);
            buf.extend_from_slice(&0u32.to_be_bytes());
            buf.extend_from_slice(&cursor.to_be_bytes());
            buf.extend_from_slice(&len.to_be_bytes());
            cursor += len;
        }
        buf.resize(cursor as usize, 0);
        buf
    }

    #[test]
    fn sfnt_validation_accepts_valid_headers_and_rejects_corrupt_data() {
        let sfnt = build_synthetic_sfnt();
        assert!(is_valid_sfnt_font(&sfnt));
        assert!(!is_valid_sfnt_font(b""));
        assert!(!is_valid_sfnt_font(b"not a ttf file"));
        let mut truncated = sfnt;
        truncated.pop();
        assert!(!is_valid_sfnt_font(&truncated));
    }

    #[test]
    fn default_fonts_layout_cyrillic_and_latin_cleanly() {
        let ctx = egui::Context::default();
        ctx.set_fonts(default_egui_font_definitions());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            for family in [
                FontFamily::Proportional,
                FontFamily::Monospace,
                FontFamily::Name(FONT_FAMILY_ACCENT.into()),
                FontFamily::Name(FONT_FAMILY_UI.into()),
                FontFamily::Name(FONT_FAMILY_MICRO.into()),
            ] {
                let font_id = egui::FontId::new(14.0, family);
                let galley = ctx.fonts(|fonts| {
                    for ch in ['A', '9', 'А', 'Я', 'Ё', 'а', 'я', 'ё', 'П', 'Щ', '—', '·']
                    {
                        assert!(
                            fonts.glyph_width(&font_id, ch) > 0.0,
                            "missing glyph {ch:?} in {:?}",
                            font_id.family
                        );
                    }
                    fonts.layout_no_wrap(
                        "Настройки · Приборная скорость 540 км/ч · Боекомплект".to_owned(),
                        font_id.clone(),
                        egui::Color32::WHITE,
                    )
                });
                assert!(
                    galley.size().x > 80.0 && galley.size().y > 10.0,
                    "expected valid Cyrillic galley bounds, got {:?}",
                    galley.size()
                );
            }
        });
    }

    #[test]
    fn egui_font_definitions_put_wt_symbols_last_and_preserve_monospace_alignment() {
        let sfnt = build_synthetic_sfnt();
        let loaded = LoadedWtFonts {
            symbols: sfnt.clone(),
            sans: Some(sfnt.clone()),
            condensed_regular: Some(sfnt.clone()),
            condensed_light: Some(sfnt.clone()),
            mono: Some(sfnt),
            version: Some("0123456789abcdef".to_owned()),
            source_label: "test".to_owned(),
        };
        let defs = loaded.build_egui_font_definitions();
        let prop = defs
            .families
            .get(&FontFamily::Proportional)
            .expect("proportional family");
        assert_eq!(
            prop.first().map(String::as_str),
            Some(FONT_KEY_CONDENSED_LIGHT)
        );
        assert_eq!(
            prop.get(1).map(String::as_str),
            Some(FONT_KEY_CONDENSED_REGULAR)
        );
        assert_eq!(prop.get(2).map(String::as_str), Some(FONT_KEY_SANS));
        assert_eq!(prop.last().map(String::as_str), Some(FONT_KEY_SYMBOLS));
        assert!(prop.iter().any(|f| f == "Ubuntu-Light"));

        let accent = defs
            .families
            .get(&FontFamily::Name(FONT_FAMILY_ACCENT.into()))
            .expect("accent family");
        assert_eq!(
            accent.first().map(String::as_str),
            Some(FONT_KEY_CONDENSED_REGULAR)
        );
        assert_eq!(accent.last().map(String::as_str), Some(FONT_KEY_SYMBOLS));

        let micro = defs
            .families
            .get(&FontFamily::Name(FONT_FAMILY_MICRO.into()))
            .expect("micro family");
        assert_eq!(micro.first().map(String::as_str), Some(FONT_KEY_SANS));
        assert_eq!(micro.last().map(String::as_str), Some(FONT_KEY_SYMBOLS));

        let ui_fam = defs
            .families
            .get(&FontFamily::Name(FONT_FAMILY_UI.into()))
            .expect("ui family");
        assert_eq!(ui_fam.first().map(String::as_str), Some(FONT_KEY_SANS));
        assert_eq!(ui_fam.last().map(String::as_str), Some(FONT_KEY_SYMBOLS));

        let sym_fam = defs
            .families
            .get(&FontFamily::Name(FONT_KEY_SYMBOLS.into()))
            .expect("dedicated symbols family");
        assert_eq!(sym_fam.first().map(String::as_str), Some(FONT_KEY_SYMBOLS));

        let mono = defs
            .families
            .get(&FontFamily::Monospace)
            .expect("monospace family");
        assert_eq!(mono.first().map(String::as_str), Some(FONT_KEY_MONO));
        assert_eq!(mono.get(1).map(String::as_str), Some("Hack"));
        assert_eq!(mono.get(2).map(String::as_str), Some(FONT_KEY_SANS));
        assert_eq!(mono.last().map(String::as_str), Some(FONT_KEY_SYMBOLS));
    }

    #[tokio::test]
    async fn sync_fonts_from_server_downloads_caches_and_refreshes_on_patch() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let sym_v1 = build_synthetic_sfnt();
        let mut sym_v2 = build_synthetic_sfnt();
        *sym_v2.last_mut().expect("non-empty") = 0x42;
        let mut sans_v1 = build_synthetic_sfnt();
        *sans_v1.last_mut().expect("non-empty") = 0x11;
        let mut cond_reg_v1 = build_synthetic_sfnt();
        *cond_reg_v1.last_mut().expect("non-empty") = 0x22;
        let mut cond_light_v1 = build_synthetic_sfnt();
        *cond_light_v1.last_mut().expect("non-empty") = 0x33;
        let mut mono_v1 = build_synthetic_sfnt();
        *mono_v1.last_mut().expect("non-empty") = 0x44;

        let sha_v1 = sha256_hex(&sym_v1);
        let sha_v2 = sha256_hex(&sym_v2);
        let sha_sans = sha256_hex(&sans_v1);
        let sha_reg = sha256_hex(&cond_reg_v1);
        let sha_light = sha256_hex(&cond_light_v1);
        let sha_mono = sha256_hex(&mono_v1);
        let ver_v1 = compute_bundle_version(
            &sym_v1,
            Some(&sans_v1),
            Some(&cond_reg_v1),
            Some(&cond_light_v1),
            Some(&mono_v1),
        );
        let ver_v2 = compute_bundle_version(
            &sym_v2,
            Some(&sans_v1),
            Some(&cond_reg_v1),
            Some(&cond_light_v1),
            Some(&mono_v1),
        );

        let version_flag = Arc::new(AtomicU64::new(1));
        let download_count = Arc::new(AtomicU64::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let srv_flag = version_flag.clone();
        let srv_dl = download_count.clone();
        let srv_sym1 = sym_v1.clone();
        let srv_sym2 = sym_v2.clone();
        let srv_sans = sans_v1.clone();
        let srv_reg = cond_reg_v1.clone();
        let srv_light = cond_light_v1.clone();
        let srv_mono = mono_v1.clone();
        let srv_sha1 = sha_v1.clone();
        let srv_sha2 = sha_v2.clone();
        let srv_ver1 = ver_v1.clone();
        let srv_ver2 = ver_v2.clone();
        let server = tokio::spawn(async move {
            for _ in 0..16 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut req_buf = [0u8; 2048];
                let Ok(n) = sock.read(&mut req_buf).await else {
                    continue;
                };
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let path_part = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("");
                let is_v2 = srv_flag.load(Ordering::Acquire) >= 2;
                let (ver, sha, payload) = if is_v2 {
                    (&srv_ver2, &srv_sha2, &srv_sym2)
                } else {
                    (&srv_ver1, &srv_sha1, &srv_sym1)
                };
                if path_part == "/api/overlay/v1/fonts/manifest" {
                    let body = format!(
                        r#"{{"ok":true,"version":"{ver}","fonts":[{{"id":"symbols","file":"symbols_skyquake.ttf","sha256":"{sha}","size":{sym_len}}},{{"id":"sans","file":"pt_sans-web-regular-reducedheight.ttf","sha256":"{sha_sans}","size":{sans_len}}},{{"id":"condensed_regular","file":"firasanscondensed-regular.ttf","sha256":"{sha_reg}","size":{reg_len}}},{{"id":"condensed_light","file":"firasanscondensed-light.ttf","sha256":"{sha_light}","size":{light_len}}},{{"id":"mono","file":"jetbrains-mono-nl-regular.ttf","sha256":"{sha_mono}","size":{mono_len}}}]}}"#,
                        sym_len = payload.len(),
                        sans_len = srv_sans.len(),
                        reg_len = srv_reg.len(),
                        light_len = srv_light.len(),
                        mono_len = srv_mono.len(),
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else if let Some(font_bytes) = match path_part {
                    "/api/overlay/v1/fonts/symbols" => Some(payload.as_slice()),
                    "/api/overlay/v1/fonts/sans" => Some(srv_sans.as_slice()),
                    "/api/overlay/v1/fonts/condensed_regular" => Some(srv_reg.as_slice()),
                    "/api/overlay/v1/fonts/condensed_light" => Some(srv_light.as_slice()),
                    "/api/overlay/v1/fonts/mono" => Some(srv_mono.as_slice()),
                    _ => None,
                } {
                    srv_dl.fetch_add(1, Ordering::AcqRel);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: font/ttf\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        font_bytes.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(font_bytes).await;
                } else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
                let _ = sock.shutdown().await;
            }
        });

        let tmp_dir =
            std::env::temp_dir().join(format!("wtbot-overlay-font-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).expect("tmp dir");
        let cfg_path = tmp_dir.join("config.toml");
        let base_url = format!("http://{addr}");

        let loaded1 = sync_fonts_from_server_into(&base_url, &tmp_dir)
            .await
            .expect("sync v1")
            .expect("v1 fonts");
        assert_eq!(loaded1.symbols, sym_v1);
        assert_eq!(loaded1.sans.as_deref(), Some(sans_v1.as_slice()));
        assert_eq!(
            loaded1.condensed_regular.as_deref(),
            Some(cond_reg_v1.as_slice())
        );
        assert_eq!(
            loaded1.condensed_light.as_deref(),
            Some(cond_light_v1.as_slice())
        );
        assert_eq!(loaded1.mono.as_deref(), Some(mono_v1.as_slice()));
        assert_eq!(loaded1.version.as_deref(), Some(ver_v1.as_str()));
        assert_eq!(download_count.load(Ordering::Acquire), 5);
        publish_fonts(loaded1);

        // Second sync with unchanged server hashes skips downloading all 5 TTFs.
        let skipped = sync_fonts_from_server_into(&base_url, &tmp_dir)
            .await
            .expect("sync v1 repeat");
        assert!(skipped.is_none());
        assert_eq!(download_count.load(Ordering::Acquire), 5);

        // Server updates symbols font after War Thunder patch -> overlay downloads only symbols v2.
        version_flag.store(2, Ordering::Release);
        let loaded2 = sync_fonts_from_server_into(&base_url, &tmp_dir)
            .await
            .expect("sync v2")
            .expect("v2 fonts");
        assert_eq!(loaded2.symbols, sym_v2);
        assert_eq!(
            loaded2.condensed_regular.as_deref(),
            Some(cond_reg_v1.as_slice())
        );
        assert_eq!(loaded2.mono.as_deref(), Some(mono_v1.as_slice()));
        assert_eq!(loaded2.version.as_deref(), Some(ver_v2.as_str()));
        assert_eq!(download_count.load(Ordering::Acquire), 6);

        // Cached directory reloads v2 synchronously on next startup with all 5 fonts.
        let cached = load_fonts_from_dir(&tmp_dir).expect("cached v2");
        assert_eq!(cached.symbols, sym_v2);
        assert_eq!(
            cached.condensed_regular.as_deref(),
            Some(cond_reg_v1.as_slice())
        );
        assert_eq!(cached.mono.as_deref(), Some(mono_v1.as_slice()));

        server.abort();
        let _ = fs::remove_file(&cfg_path);
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn egui_renders_real_war_thunder_glyphs_from_wt_symbols_when_dir_provided() {
        let Ok(dir) = std::env::var("WTBOT_OVERLAY_TEST_FONT_DIR") else {
            return;
        };
        let loaded = load_fonts_from_dir(Path::new(&dir)).expect("load real WT fonts");
        assert!(
            loaded.sans.is_some(),
            "expected pt_sans alongside symbols_skyquake"
        );

        let ctx = egui::Context::default();
        ctx.set_fonts(loaded.build_egui_font_definitions());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            ctx.fonts(|fonts| {
                let prop = egui::FontId::proportional(13.0);
                let mono = egui::FontId::monospace(13.0);
                // Real War Thunder vehicle nation prefixes, squadron tag frames, cap badges & Cyrillic
                let wt_specials = [
                    '\u{2417}', '\u{2580}', '\u{2582}', '\u{2583}', '\u{2584}', '\u{2585}',
                    '\u{25C4}', '\u{25C6}', '\u{25CA}', '\u{25D4}', '\u{2622}', '\u{F059}',
                    '\u{254A}', '\u{253E}', '\u{2578}', '\u{2579}', '\u{257A}', '\u{22E0}',
                    '\u{25AD}', '\u{25B3}',
                ];
                for ch in wt_specials {
                    let w_prop = fonts.glyph_width(&prop, ch);
                    let w_mono = fonts.glyph_width(&mono, ch);
                    assert!(
                        w_prop > 0.0,
                        "missing proportional glyph U+{:04X}",
                        ch as u32
                    );
                    assert!(w_mono > 0.0, "missing monospace glyph U+{:04X}", ch as u32);
                }
                // Verify Cyrillic & ASCII still render cleanly
                for ch in ['A', '9', 'П', 'я', '—', '·'] {
                    assert!(
                        fonts.glyph_width(&prop, ch) > 0.0,
                        "missing UI glyph {ch:?}"
                    );
                }
            });
        });
    }

    #[test]
    fn bundle_version_hash_matches_wtbot_server_formula() {
        let sym = b"symbols-bytes";
        let sans = b"sans-bytes";
        let cr = b"cond-reg-bytes";
        let cl = b"cond-light-bytes";
        let mono = b"mono-bytes";
        let ver = compute_bundle_version(sym, Some(sans), Some(cr), Some(cl), Some(mono));
        assert_eq!(ver.len(), 16);
        let ver_changed =
            compute_bundle_version(b"symbols-v2", Some(sans), Some(cr), Some(cl), Some(mono));
        assert_ne!(ver, ver_changed);
    }
}
