//! PhotoCraft's inputs to the framework's UI font stack (`craft::ui::fonts::UiFonts`).
//!
//! The stack orders the craft-fonts faces by UI language, and `OnDemandFonts` reads an installed
//! system font the first time a visible character of a script has no glyph. What stays here is
//! what only PhotoCraft knows: which craft-fonts faces this build embeds
//! ([`photocraft_text::craft_fonts`], empty without `CRAFT_FONTS_DIR`; the web build embeds none),
//! and the OS locale.
//!
//! PhotoCraft's baseline for shared Han and kana is the craft manifest's first Japanese face
//! (Shippori Mincho): [`craft_faces`] passes the manifest in order, and the stack keeps that order
//! while neither the UI language nor the OS locale names a Han script. An explicit ja/ko/zh
//! preference puts its own script's face first.

#[cfg(target_env = "ohos")]
use std::path::Path;
#[cfg(any(target_env = "ohos", test))]
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(target_env = "ohos")]
use std::sync::OnceLock;

#[cfg(any(target_env = "ohos", test))]
use craft::i18n::Han;
use craft::ui::fonts::{EmbeddedFace, FontCandidates, OnDemandFonts, SystemCandidates, han_for_locale};
#[cfg(any(target_env = "ohos", test))]
use craft::ui::fonts::{FontRef, SEMIBOLD, Stack};
#[cfg(any(target_env = "ohos", test))]
use egui::FontData;
use photocraft_text::craft_fonts::{self, CraftFont};

/// Upper bound for reading a single system font file on HarmonyOS (matches `craft-libs`).
#[cfg(target_env = "ohos")]
const MAX_OHOS_FONT_BYTES: u64 = 128 << 20;

/// HarmonyOS system CJK font candidates ordered by the effective Han preference.
#[cfg(any(target_env = "ohos", test))]
pub(crate) fn ohos_cjk_candidates(han: Option<Han>) -> [(&'static str, &'static str); 4] {
    match han {
        Some(Han::Traditional | Han::HongKong) => [
            ("ohos-cjk-tc", "/system/fonts/HarmonyOS_Sans_TC.ttf"),
            ("ohos-cjk-sc", "/system/fonts/HarmonyOS_Sans_SC.ttf"),
            ("ohos-cjk-noto", "/system/fonts/NotoSansCJK-Regular.ttc"),
            ("ohos-sans", "/system/fonts/HarmonyOS_Sans.ttf"),
        ],
        _ => [
            ("ohos-cjk-sc", "/system/fonts/HarmonyOS_Sans_SC.ttf"),
            ("ohos-cjk-tc", "/system/fonts/HarmonyOS_Sans_TC.ttf"),
            ("ohos-cjk-noto", "/system/fonts/NotoSansCJK-Regular.ttc"),
            ("ohos-sans", "/system/fonts/HarmonyOS_Sans.ttf"),
        ],
    }
}

#[cfg(target_env = "ohos")]
fn read_bounded_font(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 || len > MAX_OHOS_FONT_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    let capacity = usize::try_from(len).ok()?;
    bytes.try_reserve_exact(capacity).ok()?;
    file.take(MAX_OHOS_FONT_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() || u64::try_from(bytes.len()).ok()? > MAX_OHOS_FONT_BYTES {
        return None;
    }
    Some(bytes)
}

/// Appends fallback font faces from `faces` to the end of all four UI font families so Latin UI
/// faces (`Inter`, `JetBrainsMono`) stay first while CJK UI text and canvas labels never render as
/// tofu. Returns the number of faces appended.
#[cfg(any(target_env = "ohos", test))]
pub(crate) fn append_fallback_faces(stack: &mut Stack, faces: &[(&str, FontData)]) -> usize {
    let families = [FontRef::proportional(), FontRef::named("medium"), FontRef::named(SEMIBOLD), FontRef::monospace()];
    let mut added = 0;
    for (name, data) in faces {
        for family in &families {
            let at = stack.chain(family).len();
            stack.insert(family, at, name, data.clone());
        }
        added += 1;
    }
    added
}

/// Loads HarmonyOS system CJK fonts once and caches them for subsequent font-stack rebuilds
/// (UI language or font-size changes).
#[cfg(target_env = "ohos")]
fn cached_ohos_cjk_faces() -> &'static [(&'static str, FontData)] {
    static FACES: OnceLock<Vec<(&'static str, FontData)>> = OnceLock::new();
    FACES.get_or_init(|| {
        let mut loaded = Vec::new();
        let mut have_harmony_cjk = false;
        for (name, path) in [
            ("ohos-cjk-sc", "/system/fonts/HarmonyOS_Sans_SC.ttf"),
            ("ohos-cjk-tc", "/system/fonts/HarmonyOS_Sans_TC.ttf"),
            ("ohos-cjk-noto", "/system/fonts/NotoSansCJK-Regular.ttc"),
            ("ohos-sans", "/system/fonts/HarmonyOS_Sans.ttf"),
        ] {
            if name == "ohos-cjk-noto" && have_harmony_cjk {
                continue;
            }
            if let Some(bytes) = read_bounded_font(Path::new(path)) {
                if matches!(name, "ohos-cjk-sc" | "ohos-cjk-tc") {
                    have_harmony_cjk = true;
                }
                loaded.push((name, FontData::from_owned(bytes)));
            }
        }
        if loaded.is_empty() {
            log::warn!("No HarmonyOS CJK fallback font found under /system/fonts");
        }
        loaded
    })
}

/// Appends cached HarmonyOS CJK fallback faces to `stack` in the order matching `ui_language` and
/// the OS locale.
#[cfg(target_env = "ohos")]
pub(crate) fn append_ohos_cjk_fallbacks(stack: &mut Stack, ui_language: &str) {
    let cached = cached_ohos_cjk_faces();
    if cached.is_empty() {
        return;
    }
    let han = han_for_locale(ui_language, os_locale());
    let ordered: Vec<(&str, FontData)> = ohos_cjk_candidates(han)
        .into_iter()
        .filter_map(|(name, _)| cached.iter().find(|(cached_name, _)| *cached_name == name).map(|(n, data)| (*n, data.clone())))
        .collect();
    append_fallback_faces(stack, &ordered);
}

#[cfg(target_env = "ohos")]
#[derive(Clone, Debug, Default)]
struct OhosFontCandidates;

#[cfg(target_env = "ohos")]
impl FontCandidates for OhosFontCandidates {
    fn files(&self, script: &str, han: Option<Han>) -> Vec<PathBuf> {
        let mut files = Vec::new();
        if matches!(script, "Hani" | "Kana" | "Hang" | "Bopo") {
            for (_, path) in ohos_cjk_candidates(han) {
                let candidate = PathBuf::from(path);
                if candidate.is_file() && !files.contains(&candidate) {
                    files.push(candidate);
                }
            }
        }
        for candidate in SystemCandidates.files(script, han) {
            if !files.contains(&candidate) {
                files.push(candidate);
            }
        }
        files
    }

    fn covers(&self, data: &[u8], c: char) -> Option<u32> {
        SystemCandidates.covers(data, c)
    }

    fn pending(&self) -> bool {
        false
    }
}

/// The craft-fonts faces `faces` holds, as the stack's embedded faces, in manifest order. A face
/// without bytes is left out. Each is installed as face 0, as a font collection's first face.
fn embedded(faces: &[CraftFont]) -> Vec<EmbeddedFace> {
    faces
        .iter()
        .filter(|face| !face.bytes.is_empty())
        .map(|face| EmbeddedFace { family: face.family, style: face.style, scripts: face.scripts, index: 0, bytes: face.bytes, role: None })
        .collect()
}

/// The craft-fonts faces this build embeds, in manifest order; empty without craft-fonts.
pub fn craft_faces() -> Vec<EmbeddedFace> {
    embedded(craft_fonts::CRAFT_FONTS)
}

/// The OS locale (`ja_JP`), which decides the Han preference when the UI language names none. `None` on the web and
/// when nothing is set; `PHOTOCRAFT_LOCALE` overrides it.
pub fn os_locale() -> Option<&'static str> {
    photocraft_text::cjk::ui_locale()
}

/// The loader that registers an installed system font the first time text needs a script no installed face covers.
/// Nothing is read on the web, whose candidates are none.
pub fn on_demand_fonts(ui_language: &str) -> OnDemandFonts {
    #[cfg(target_env = "ohos")]
    let candidates: Arc<dyn FontCandidates> = Arc::new(OhosFontCandidates);
    #[cfg(not(target_env = "ohos"))]
    let candidates: Arc<dyn FontCandidates> = Arc::new(SystemCandidates);
    OnDemandFonts::new(candidates, han_for_locale(ui_language, os_locale()))
}

/// Headless test frame pumps do not wait for `request_repaint_after`, so let the Fontconfig CJK
/// lookup finish before asserting on installed system fonts. `pub` (rather than `pub(crate)`) so
/// strict-policy integration tests can use the same wait as the unit tests.
///
/// Returns whether the lookup finished; it never panics in production. Test callers assert the
/// result (and choose their own message).
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub fn wait_for_fontconfig_cjk_scan() -> bool {
    use craft::ui::fonts::FontCandidates as _;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    // `pending` starts the lookup when none is running.
    while SystemCandidates.pending() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    !SystemCandidates.pending()
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests;
