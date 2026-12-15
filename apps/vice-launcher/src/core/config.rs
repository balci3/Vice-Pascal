use anyhow::{Context, Result};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::hardware::ProfileTier;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfilePreset {
    Auto,
    Vram10Plus,
    Vram8,
    Custom,
}

impl ProfilePreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Otomatik (VRAM'e göre)",
            Self::Vram10Plus => "10–11 GB+ (GTX 1080 Ti)",
            Self::Vram8 => "8 GB (GTX 1070 / 1080)",
            Self::Custom => "Özel",
        }
    }

    pub fn from_str_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "vram10plus" | "10gb" | "10-11gb" => Self::Vram10Plus,
            "vram8" | "8gb" => Self::Vram8,
            "custom" => Self::Custom,
            _ => Self::Auto,
        }
    }

    pub fn as_str_key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Vram10Plus => "vram10plus",
            Self::Vram8 => "vram8",
            Self::Custom => "custom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineBinary {
    Standard,
    Optimized,
}

impl EngineBinary {
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Standard => "larp.exe",
            Self::Optimized => "larp-opt.exe",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standart (bin\\larp.exe)",
            Self::Optimized => "Optimize (bin\\larp-opt.exe)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemePreference {
    System,
    Dark,
    Light,
}

impl ThemePreference {
    pub fn as_str_key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn from_str_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "dark" => Self::Dark,
            "light" => Self::Light,
            _ => Self::System,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LauncherPaths {
    pub root_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub data_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub options_ini: PathBuf,
}

impl LauncherPaths {
    pub fn detect() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        // If running inside target/debug or target/release during dev, walk up to workspace root if `.larp-root` exists.
        let root_dir = Self::resolve_root_dir(&exe_dir);
        let is_source_tree = root_dir.join(".larp-root").exists();

        let runtime_dir = if is_source_tree {
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| root_dir.clone())
                .join("VicePascal-Larp")
        } else {
            root_dir.clone()
        };

        Self {
            bin_dir: root_dir.join("bin"),
            cache_dir: runtime_dir.join("cache"),
            data_dir: runtime_dir.join("data"),
            logs_dir: runtime_dir.join("logs"),
            options_ini: runtime_dir.join("options.ini"),
            root_dir,
            runtime_dir,
        }
    }

    fn resolve_root_dir(start: &Path) -> PathBuf {
        let mut cur = Some(start);
        for _ in 0..4 {
            if let Some(dir) = cur {
                if dir.join("bin").join("larp.exe").exists() || dir.join(".larp-root").exists() {
                    return dir.to_path_buf();
                }
                cur = dir.parent();
            }
        }
        start.to_path_buf()
    }

    pub fn engine_exe_path(&self, engine: EngineBinary) -> PathBuf {
        self.bin_dir.join(engine.file_name())
    }

    pub fn has_opt_engine(&self) -> bool {
        self.bin_dir.join("larp-opt.exe").exists()
    }

    pub fn play_log_path(&self) -> PathBuf {
        self.logs_dir.join("play.log")
    }

    pub fn read_local_version(&self) -> Option<String> {
        for candidate in ["version.txt", "BUILD.txt"] {
            let path = self.root_dir.join(candidate);
            if let Ok(content) = fs::read_to_string(&path) {
                let trimmed = content.lines().next().unwrap_or("").trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone)]
pub struct ForbiddenIssue {
    pub key: String,
    pub bad_value: String,
    pub safe_value: &'static str,
    pub reason: &'static str,
}

#[derive(Debug, Clone)]
pub struct LauncherSettings {
    pub game_dir: String,
    pub profile: ProfilePreset,
    pub engine_binary: EngineBinary,
    pub theme: ThemePreference,
    pub resolution: String,
    pub upscaler_scale: String,
    pub frame_rate: u32,
    pub stream_budget: u32,
    pub mesh_ring_mb: u32,
    pub texture_upload_mb: u32,
    pub exposure: f32,
    pub shadow_lift: f32,
    pub display_mode: String,
    pub tex_dist_scale: String,
    pub aniso_min: u32,
    pub hitch_ms: u32,
    pub stall_ms: u32,
    pub safe_mode: bool,
    pub extra_raw: HashMap<String, String>,
    pub forbidden_issues: Vec<ForbiddenIssue>,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            game_dir: String::new(),
            profile: ProfilePreset::Auto,
            engine_binary: EngineBinary::Standard,
            theme: ThemePreference::System,
            resolution: "1664x936".to_string(),
            upscaler_scale: "0.667".to_string(),
            frame_rate: 30,
            stream_budget: 2600,
            mesh_ring_mb: 1024,
            texture_upload_mb: 192,
            exposure: 0.25,
            shadow_lift: 0.35,
            display_mode: "borderless".to_string(),
            tex_dist_scale: "1.0".to_string(),
            aniso_min: 8,
            hitch_ms: 150,
            stall_ms: 150,
            safe_mode: false,
            extra_raw: HashMap::new(),
            forbidden_issues: Vec::new(),
        }
    }
}

impl LauncherSettings {
    pub fn apply_tier_defaults(&mut self, tier: ProfileTier) {
        match tier {
            ProfileTier::Vram10Plus => {
                self.mesh_ring_mb = 1024;
                self.texture_upload_mb = 192;
                self.resolution = "1664x936".to_string();
                self.upscaler_scale = "0.667".to_string();
                self.frame_rate = 30;
                self.stream_budget = 2600;
            }
            ProfileTier::Vram8 => {
                self.mesh_ring_mb = 512;
                self.texture_upload_mb = 128;
                self.resolution = "1280x720".to_string();
                self.upscaler_scale = "0.667".to_string();
                self.frame_rate = 30;
                self.stream_budget = 2000;
            }
        }
    }

    pub fn effective_tier(&self, detected: ProfileTier) -> ProfileTier {
        match self.profile {
            ProfilePreset::Auto => detected,
            ProfilePreset::Vram10Plus => ProfileTier::Vram10Plus,
            ProfilePreset::Vram8 => ProfileTier::Vram8,
            ProfilePreset::Custom => detected,
        }
    }

    pub fn is_game_dir_valid(&self) -> bool {
        if self.game_dir.trim().is_empty() {
            return false;
        }
        Path::new(self.game_dir.trim())
            .join("game_scarlett_master.exe")
            .exists()
    }

    pub fn load_or_default(paths: &LauncherPaths, detected_tier: ProfileTier) -> Self {
        let mut settings = Self::default();
        settings.apply_tier_defaults(detected_tier);

        if let Ok(raw) = fs::read_to_string(&paths.options_ini) {
            settings.parse_ini_content(&raw, detected_tier);
        } else {
            // Fallback to game-dir.txt if present
            let game_dir_txt = paths.runtime_dir.join("game-dir.txt");
            if let Ok(gd) = fs::read_to_string(game_dir_txt) {
                let trimmed = gd.trim();
                if !trimmed.is_empty() {
                    settings.game_dir = trimmed.to_string();
                }
            }
        }

        if !paths.has_opt_engine() {
            settings.engine_binary = EngineBinary::Standard;
        }

        settings
    }

    pub fn parse_ini_content(&mut self, content: &str, detected_tier: ProfileTier) {
        let mut map = HashMap::new();
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') || trimmed.starts_with('[') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                map.insert(k.trim().to_string(), v.trim().to_string());
            }
        }

        self.forbidden_issues = validate_forbidden_map(&map);

        if let Some(v) = map.remove("game_dir") {
            self.game_dir = v;
        }
        if let Some(v) = map.remove("profile") {
            self.profile = ProfilePreset::from_str_key(&v);
        }
        if let Some(v) = map.remove("engine_binary") {
            self.engine_binary = if v.eq_ignore_ascii_case("larp-opt.exe") {
                EngineBinary::Optimized
            } else {
                EngineBinary::Standard
            };
        }
        if let Some(v) = map.remove("launcher_theme") {
            self.theme = ThemePreference::from_str_key(&v);
        }

        if self.profile != ProfilePreset::Custom {
            self.apply_tier_defaults(self.effective_tier(detected_tier));
        }

        if let Some(v) = map.remove("resolution").or_else(|| map.remove("LARP_RESOLUTION"))
            && !v.is_empty() {
                self.resolution = v;
            }
        if let Some(v) = map.remove("LARP_UPSCALER_SCALE")
            && !v.is_empty() {
                self.upscaler_scale = v;
            }
        if let Some(v) = map.remove("frame_rate").or_else(|| map.remove("LARP_FRAME_RATE"))
            && let Ok(n) = v.parse::<u32>() {
                self.frame_rate = n.clamp(20, 120);
            }
        if let Some(v) = map.remove("stream_budget")
            && let Ok(n) = v.parse::<u32>() {
                self.stream_budget = n.clamp(512, 8192);
            }
        if let Some(v) = map.remove("LARP_MESH_EMUL_RING_MB")
            && let Ok(n) = v.parse::<u32>() {
                self.mesh_ring_mb = n.clamp(128, 2048);
            }
        if let Some(v) = map.remove("LARP_TEXTURE_UPLOAD_MB")
            && let Ok(n) = v.parse::<u32>() {
                self.texture_upload_mb = n.clamp(32, 512);
            }
        if let Some(v) = map.remove("LARP_EXPOSURE")
            && let Ok(n) = v.parse::<f32>() {
                self.exposure = n.clamp(0.0, 2.0);
            }
        if let Some(v) = map.remove("LARP_SHADOW_LIFT")
            && let Ok(n) = v.parse::<f32>() {
                self.shadow_lift = n.clamp(0.0, 1.0);
            }
        if let Some(v) = map.remove("LARP_DISPLAY_MODE")
            && (v == "borderless" || v == "windowed") {
                self.display_mode = v;
            }
        if let Some(v) = map.remove("LARP_TEX_DIST_SCALE")
            && !v.is_empty() {
                self.tex_dist_scale = v;
            }
        if let Some(v) = map.remove("LARP_ANISO_MIN")
            && let Ok(n) = v.parse::<u32>() {
                self.aniso_min = n.min(16);
            }
        if let Some(v) = map.remove("LARP_HITCH_MS")
            && let Ok(n) = v.parse::<u32>() {
                self.hitch_ms = n;
            }
        if let Some(v) = map.remove("LARP_STALL_MS")
            && let Ok(n) = v.parse::<u32>() {
                self.stall_ms = n;
            }

        // Strip forbidden keys from extra_raw if they were fixed or will be overwritten by runtime env
        self.extra_raw = map;
    }

    pub fn fix_forbidden_issues(&mut self) {
        for issue in &self.forbidden_issues {
            self.extra_raw
                .insert(issue.key.clone(), issue.safe_value.to_string());
        }
        self.forbidden_issues.clear();
    }

    pub fn save_to_disk(&self, paths: &LauncherPaths) -> Result<()> {
        if let Some(parent) = paths.options_ini.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Klasör oluşturulamadı: {}", parent.display()))?;
        }
        let content = self.serialize_ini();
        fs::write(&paths.options_ini, content)
            .with_context(|| format!("Ayarlar kaydedilemedi: {}", paths.options_ini.display()))?;
        Ok(())
    }

    pub fn serialize_ini(&self) -> String {
        let mut lines = vec![
            "# Vice-Pascal Launcher Configuration".to_string(),
            format!("game_dir={}", self.game_dir.trim()),
            format!("profile={}", self.profile.as_str_key()),
            format!("engine_binary={}", self.engine_binary.file_name()),
            format!("launcher_theme={}", self.theme.as_str_key()),
            format!("resolution={}", self.resolution),
            format!("frame_rate={}", self.frame_rate),
            format!("stream_budget={}", self.stream_budget),
            format!("LARP_RESOLUTION={}", self.resolution),
            format!("LARP_UPSCALER_SCALE={}", self.upscaler_scale),
            format!("LARP_FRAME_RATE={}", self.frame_rate),
            format!("LARP_MESH_EMUL_RING_MB={}", self.mesh_ring_mb),
            format!("LARP_TEXTURE_UPLOAD_MB={}", self.texture_upload_mb),
            format!("LARP_EXPOSURE={:.2}", self.exposure),
            format!("LARP_SHADOW_LIFT={:.2}", self.shadow_lift),
            format!("LARP_DISPLAY_MODE={}", self.display_mode),
            format!("LARP_TEX_DIST_SCALE={}", self.tex_dist_scale),
            format!("LARP_ANISO_MIN={}", self.aniso_min),
            format!("LARP_HITCH_MS={}", self.hitch_ms),
            format!("LARP_STALL_MS={}", self.stall_ms),
        ];

        let mut extra_keys: Vec<_> = self.extra_raw.keys().cloned().collect();
        extra_keys.sort();
        for key in extra_keys {
            if let Some(val) = self.extra_raw.get(&key) {
                lines.push(format!("{key}={val}"));
            }
        }

        lines.join("\r\n") + "\r\n"
    }

    /// Builds the complete validated environment variable list for `larp.exe` (`v2.13.1+`).
    pub fn build_runtime_env(&self, paths: &LauncherPaths) -> Vec<(String, String)> {
        let mut env = vec![
            ("LARP_CACHE_DIR".into(), paths.cache_dir.to_string_lossy().into_owned()),
            ("LARP_DATA_DIR".into(), paths.data_dir.to_string_lossy().into_owned()),
            ("LARP_OWNED".into(), "1".into()),
            // Mandatory common variables (v2.13.1+)
            ("LARP_MESH_SEMANTIC".into(), "0".into()),
            ("LARP_NOMESH_INTERP".into(), "1".into()),
            ("LARP_MESH_MULTIPASS".into(), "0".into()),
            ("LARP_PIPELINE_WAIT_MS".into(), "4".into()),
            ("LARP_PIPELINE_RETRY_WAIT_MS".into(), "8".into()),
            ("LARP_ASYNC_PSO".into(), if self.safe_mode { "0" } else { "1" }.into()),
            ("LARP_SKIP_SHADOW_MESH".into(), "far".into()),
            ("LARP_HALF_SHADOW".into(), "0".into()),
            ("LARP_MESH_EMU_TIGHT_RESERVE".into(), "1".into()),
            ("LARP_MESH_EMU_KEEP_SLOTS".into(), "1".into()),
            ("LARP_MESH_EMU_DEFER_FIXED".into(), "1".into()),
            ("LARP_MESH_EMU_DEFER_PS_STORES".into(), "1".into()),
            ("LARP_MESH_EMU_MEMO".into(), "0".into()),
            ("LARP_MESH_EMU_EPOCH_SHARE".into(), "0".into()),
            ("LARP_MESH_EMUL_INDIRECT_GROUPS".into(), "512".into()),
            ("LARP_MESH_EMUL_VERTEX_PCT".into(), "85".into()),
            ("LARP_FRAME_GENERATION".into(), "0".into()),
            ("LARP_UPSCALER".into(), "fsr".into()),
            ("LARP_MAX_RESIDENT_PSOS".into(), "0".into()),
            ("LARP_PSO_IDLE_FRAMES".into(), "1800".into()),
            ("LARP_NO_VIGNETTE".into(), "0".into()),
            ("LARP_NO_DOF".into(), "0".into()),
            ("LARP_EXPOSURE".into(), format!("{:.2}", self.exposure)),
            ("LARP_EXPOSURE_SOFT".into(), "1".into()),
            ("LARP_SHADOW_LIFT".into(), format!("{:.2}", self.shadow_lift)),
            ("LARP_DISPLAY_MODE".into(), self.display_mode.clone()),
            ("LARP_TEX_DIST_SCALE".into(), self.tex_dist_scale.clone()),
            ("LARP_ANISO_MIN".into(), self.aniso_min.to_string()),
            ("LARP_HITCH_MS".into(), self.hitch_ms.to_string()),
            ("LARP_STALL_MS".into(), self.stall_ms.to_string()),
            // Profile / user settings
            ("LARP_MESH_EMUL_RING_MB".into(), self.mesh_ring_mb.to_string()),
            ("LARP_TEXTURE_UPLOAD_MB".into(), self.texture_upload_mb.to_string()),
            ("LARP_RESOLUTION".into(), if self.safe_mode { "1280x720".into() } else { self.resolution.clone() }),
            ("LARP_UPSCALER_SCALE".into(), self.upscaler_scale.clone()),
            ("LARP_FRAME_RATE".into(), if self.safe_mode { "30".into() } else { self.frame_rate.to_string() }),
        ];

        let fsr_dir = paths.bin_dir.join("fsr");
        if fsr_dir.exists() {
            env.push(("LARP_FSR_PATH".into(), fsr_dir.to_string_lossy().into_owned()));
        }
        let dlss_dir = paths.bin_dir.join("dlss");
        if dlss_dir.exists() {
            env.push(("LARP_DLSS_PATH".into(), dlss_dir.to_string_lossy().into_owned()));
        }
        let shader_replace = paths.bin_dir.join("shader-replace");
        if shader_replace.exists() {
            env.push(("LARP_SHADER_REPLACE".into(), shader_replace.to_string_lossy().into_owned()));
        }
        let bindings = paths.runtime_dir.join("bindings.ini");
        if bindings.exists() {
            env.push(("LARP_MNK_BINDINGS".into(), bindings.to_string_lossy().into_owned()));
        }

        env
    }

    pub fn precompile_env(paths: &LauncherPaths) -> Vec<(String, String)> {
        let mut env = vec![
            ("LARP_CACHE_DIR".into(), paths.cache_dir.to_string_lossy().into_owned()),
            ("LARP_DATA_DIR".into(), paths.data_dir.to_string_lossy().into_owned()),
            ("LARP_MESH_SEMANTIC".into(), "0".into()),
            ("LARP_NOMESH_INTERP".into(), "1".into()),
            ("LARP_MESH_MULTIPASS".into(), "0".into()),
            ("LARP_NO_VIGNETTE".into(), "0".into()),
            ("LARP_NO_DOF".into(), "0".into()),
        ];
        let shader_replace = paths.bin_dir.join("shader-replace");
        if shader_replace.exists() {
            env.push(("LARP_SHADER_REPLACE".into(), shader_replace.to_string_lossy().into_owned()));
        }
        env
    }
}

pub fn validate_forbidden_map(map: &HashMap<String, String>) -> Vec<ForbiddenIssue> {
    let mut issues = Vec::new();

    if let Some(val) = map.get("LARP_UPSCALER")
        && val.eq_ignore_ascii_case("off") {
            issues.push(ForbiddenIssue {
                key: "LARP_UPSCALER".into(),
                bad_value: val.clone(),
                safe_value: "fsr",
                reason: "Oyun açılışta FSR4 assert ile çöker.",
            });
        }
    if let Some(val) = map.get("LARP_SKIP_SHADOW_MESH")
        && val == "1" {
            issues.push(ForbiddenIssue {
                key: "LARP_SKIP_SHADOW_MESH".into(),
                bad_value: val.clone(),
                safe_value: "far",
                reason: "Yakın gölge kaskadlarını atlar; saç/sakal turuncu parlar.",
            });
        }
    if let Some(val) = map.get("LARP_MESH_EMUL_INDIRECT_GROUPS")
        && val == "256" {
            issues.push(ForbiddenIssue {
                key: "LARP_MESH_EMUL_INDIRECT_GROUPS".into(),
                bad_value: val.clone(),
                safe_value: "512",
                reason: "Su ve iskelede siyah kare boşluklar oluşturur.",
            });
        }
    if let Some(val) = map.get("LARP_HALF_SHADOW")
        && val == "1" {
            issues.push(ForbiddenIssue {
                key: "LARP_HALF_SHADOW".into(),
                bad_value: val.clone(),
                safe_value: "0",
                reason: "Çift/tek karelerde 21 ms <-> 68 ms titreşim yapar.",
            });
        }
    if let Some(val) = map.get("LARP_MAX_RESIDENT_PSOS")
        && let Ok(n) = val.parse::<u32>()
            && n != 0 && n <= 4096 {
                issues.push(ForbiddenIssue {
                    key: "LARP_MAX_RESIDENT_PSOS".into(),
                    bad_value: val.clone(),
                    safe_value: "0",
                    reason: "Araba sürerken LRU PSO tahliyesi 2.0–2.5 sn donma yaratır.",
                });
            }
    if let Some(val) = map.get("LARP_MESH_EMU_MEMO")
        && val == "1" {
            issues.push(ForbiddenIssue {
                key: "LARP_MESH_EMU_MEMO".into(),
                bad_value: val.clone(),
                safe_value: "0",
                reason: "%0 isabet oranı, kare başına ~5 ms CPU yükü ekler.",
            });
        }
    if let Some(val) = map.get("LARP_MESH_EMU_EPOCH_SHARE")
        && val == "1" {
            issues.push(ForbiddenIssue {
                key: "LARP_MESH_EMU_EPOCH_SHARE".into(),
                bad_value: val.clone(),
                safe_value: "0",
                reason: "Sürücü içi null dereference (nvwgf2umx) çökmesine yol açar.",
            });
        }

    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_settings_are_detected() {
        let mut settings = LauncherSettings::default();
        let ini = "\
game_dir=D:\\Games\\Vice
LARP_UPSCALER=off
LARP_SKIP_SHADOW_MESH=1
LARP_MESH_EMUL_INDIRECT_GROUPS=256
LARP_HALF_SHADOW=1
LARP_MAX_RESIDENT_PSOS=4096
LARP_MESH_EMU_MEMO=1
LARP_MESH_EMU_EPOCH_SHARE=1
licenses=abc123
";
        settings.parse_ini_content(ini, ProfileTier::Vram10Plus);
        assert_eq!(settings.forbidden_issues.len(), 7);
        assert_eq!(settings.extra_raw.get("licenses").map(String::as_str), Some("abc123"));

        settings.fix_forbidden_issues();
        assert!(settings.forbidden_issues.is_empty());
        assert_eq!(settings.extra_raw.get("LARP_UPSCALER").map(String::as_str), Some("fsr"));
    }

    #[test]
    fn ini_roundtrip_preserves_unknown_keys() {
        let mut settings = LauncherSettings::default();
        settings.game_dir = "C:\\Games\\Scarlett".to_string();
        settings.extra_raw.insert("licenses".into(), "XYZ-999".into());
        let serialized = settings.serialize_ini();

        let mut parsed = LauncherSettings::default();
        parsed.parse_ini_content(&serialized, ProfileTier::Vram8);
        assert_eq!(parsed.game_dir, "C:\\Games\\Scarlett");
        assert_eq!(parsed.extra_raw.get("licenses").map(String::as_str), Some("XYZ-999"));
    }
}
