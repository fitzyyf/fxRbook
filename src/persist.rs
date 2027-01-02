//! 持久化模型与原子 JSON 读写：应用设置、书架条目、阅读进度与书签。
//! 所有路径都基于显式传入的 data_dir，测试传临时目录，互不污染，绝不乱写用户 HOME。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::model::{BookFormat, RoleConfig};
use crate::theme::PaperTheme;
use crate::translate::TranslateSettings;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TtsMode {
    EdgeOnline,
    System,
}

impl Default for TtsMode {
    fn default() -> Self { Self::EdgeOnline }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub tts_mode: TtsMode,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default = "default_line_ratio")]
    pub line_height_ratio: f32,
    #[serde(default)]
    pub paper_theme: PaperTheme,
    #[serde(default)]
    pub pdf_text_mode: bool,
    #[serde(default = "default_true")]
    pub multi_role: bool,
    #[serde(default = "default_true")]
    pub auto_next_page: bool,
    #[serde(default = "default_speed_idx")]
    pub speed_idx: usize,
    #[serde(default)]
    pub translate: TranslateSettings,
    #[serde(default)]
    pub role_voices: HashMap<String, RoleConfig>,
    #[serde(default = "default_true")]
    pub show_right_panel: bool,
    #[serde(default)]
    pub show_left_toc: bool,
    #[serde(default)]
    pub update_include_preview: bool,
    #[serde(default)]
    pub focus_mode: u8, // 0=关闭，1=周边淡化，2=背景高亮
    #[serde(default)]
    pub library_list_view: bool,
    #[serde(default)]
    pub recent_searches: Vec<String>,
    #[serde(default = "default_ad_filter_on")]
    pub ad_filter_enabled: bool,
    #[serde(default)]
    pub ad_custom_words: Vec<String>,
    #[serde(default)]
    pub read_layout_mode: u8,
    #[serde(default)]
    pub inline_bilingual: bool,
    #[serde(default = "default_ad_filter_on")]
    pub pdf_reflow: bool,
    #[serde(default)]
    pub font_family: String,
}

fn default_font_size() -> f32 {
    18.0
}
fn default_line_ratio() -> f32 {
    1.75
}
fn default_true() -> bool {
    true
}
fn default_speed_idx() -> usize {
    1
}

pub const SPEED_OPTIONS: [(f32, &str); 5] = [
    (0.8, "0.8×"),
    (1.0, "1.0×"),
    (1.25, "1.25×"),
    (1.5, "1.5×"),
    (2.0, "2.0×"),
];

fn default_ad_filter_on() -> bool { true }

impl Default for Settings {
    fn default() -> Self {
        Self {
            tts_mode: TtsMode::default(),
            font_size: default_font_size(),
            line_height_ratio: default_line_ratio(),
            paper_theme: PaperTheme::WarmPaper,
            pdf_text_mode: false,
            multi_role: default_true(),
            auto_next_page: default_true(),
            speed_idx: default_speed_idx(),
            translate: TranslateSettings::default(),
            role_voices: HashMap::new(),
            show_right_panel: true,
            show_left_toc: false,
            update_include_preview: false,
            focus_mode: 0,
            library_list_view: false,
            recent_searches: Vec::new(),
            ad_filter_enabled: true,
            ad_custom_words: Vec::new(),
            read_layout_mode: 0,
            inline_bilingual: false,
            pdf_reflow: true,
            font_family: String::new(),
        }
    }
}

impl Settings {
    pub fn speed_factor(&self) -> f32 {
        let i = self.speed_idx.min(SPEED_OPTIONS.len() - 1);
        SPEED_OPTIONS[i].0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Bookmark {
    pub page: usize,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryEntry {
    pub id: String,
    pub path: PathBuf,
    pub title: String,
    pub author: String,
    pub format: BookFormat,
    #[serde(default)]
    pub last_page: usize,
    #[serde(default)]
    pub last_chapter: usize,
    #[serde(default)]
    pub last_block_index: usize,
    #[serde(default)]
    pub last_block_offset: usize,
    #[serde(default)]
    pub total_pages: usize,
    #[serde(default)]
    pub bookmarks: Vec<Bookmark>,
    #[serde(default)]
    pub cover_png: Option<PathBuf>,
    #[serde(default)]
    pub added_at: u64,
    #[serde(default)]
    pub last_opened: u64,
}

impl LibraryEntry {
    pub fn progress_fraction(&self) -> f32 {
        if self.total_pages <= 1 {
            return 0.0;
        }
        (self.last_page.min(self.total_pages - 1) as f32) / ((self.total_pages - 1) as f32)
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn fnv1a_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

pub fn default_data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("FXRBOOK_DATA_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join("Library/Application Support/FxRbook")
}

pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建设置目录失败：{e}"))?;
    }
    let data = serde_json::to_vec_pretty(value).map_err(|e| format!("序列化失败：{e}"))?;
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    std::fs::write(&tmp, &data).map_err(|e| format!("写入临时文件失败：{e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("替换文件失败：{e}"))?;
    crate::icloud_store::record_self_write(path);
    Ok(())
}

pub fn load_json_or_default<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<T>(&s).ok())
        .unwrap_or_default()
}

pub fn save_settings(data_dir: &Path, s: &Settings) -> Result<(), String> {
    // API Key 单独写入本机 credentials.json（0600），settings.json（本地与 iCloud）绝不落 Key
    let _ = crate::credentials::save_api_key(data_dir, &s.translate.api_key);
    let mut clean = s.clone();
    clean.translate.api_key.clear();
    atomic_write_json(&crate::icloud_store::state_file_path(data_dir, "settings.json"), &clean)
}

pub fn load_settings(data_dir: &Path) -> Settings {
    let mut s: Settings = load_json_or_default(&crate::icloud_store::state_file_path(data_dir, "settings.json"));
    let cred_file = data_dir.join("credentials.json");
    let cred = crate::credentials::load_api_key(data_dir);
    if cred_file.is_file() {
        s.translate.api_key = cred;
    } else if !s.translate.api_key.trim().is_empty() {
        // 兼容旧版：把原来明文放在 settings.json 里的 Key 迁移到本机凭据文件，并从 settings.json 抹掉
        let legacy = s.translate.api_key.clone();
        let _ = crate::credentials::save_api_key(data_dir, &legacy);
        let mut clean = s.clone();
        clean.translate.api_key.clear();
        let _ = atomic_write_json(&crate::icloud_store::state_file_path(data_dir, "settings.json"), &clean);
        s.translate.api_key = legacy;
    }
    s
}

pub fn save_library(data_dir: &Path, entries: &[LibraryEntry]) -> Result<(), String> {
    let mut filtered = entries.to_vec();
    let t = crate::tombstones::load(data_dir);
    crate::tombstones::filter_library_bookmarks(&mut filtered, &t);
    crate::tombstones::filter_library_entries(&mut filtered, &t);
    atomic_write_json(&crate::icloud_store::state_file_path(data_dir, "library.json"), &filtered)
}

pub fn load_library(data_dir: &Path) -> Vec<LibraryEntry> {
    let mut entries: Vec<LibraryEntry> = load_json_or_default(&crate::icloud_store::state_file_path(data_dir, "library.json"));
    let t = crate::tombstones::load(data_dir);
    crate::tombstones::filter_library_bookmarks(&mut entries, &t);
    crate::tombstones::filter_library_entries(&mut entries, &t);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_library_roundtrip_and_partial_json() {
        let dir = std::env::temp_dir().join(format!("fxr_persist_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Settings::default();
        s.font_size = 21.5;
        s.paper_theme = PaperTheme::Night;
        s.role_voices.insert("林晚".to_string(), RoleConfig {
            speaker: "林晚".into(), voice_id: "v.x".into(), voice_label: "美佳".into(),
            pitch: 1.1, rate_delta: 0.02, color_index: 1,
        });
        save_settings(&dir, &s).unwrap();
        let loaded = load_settings(&dir);
        assert_eq!(loaded.font_size, 21.5);
        assert_eq!(loaded.paper_theme, PaperTheme::Night);
        assert_eq!(loaded.role_voices["林晚"].voice_id, "v.x");

        // 只有部分字段的旧 JSON 也能靠 serde default 加载
        std::fs::write(dir.join("settings.json"), "{\"font_size\": 20}").unwrap();
        let partial = load_settings(&dir);
        assert_eq!(partial.font_size, 20.0);
        assert!(partial.multi_role);
        assert_eq!(partial.paper_theme, PaperTheme::WarmPaper);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
