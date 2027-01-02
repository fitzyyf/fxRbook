//! 应用中枢 ReaderApp（上）：书库与进度、统一页面快照、多角色演员表与实时改配、TTS 会话编排。
//! 翻译、搜索与主循环 tick 在 state_ext.rs 中以同类型 impl 实现。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};

use crate::book_session::{BookSession, PageSnapshot};
use crate::casting::{self, CastSegment, NARRATOR, TextLang, detect_language, split_sentences};
use crate::model::{BookFormat, RoleConfig};
use crate::persist::{
    Bookmark, LibraryEntry, Settings, TtsMode, fnv1a_hex, load_library, load_settings, now_secs,
    save_library, save_settings,
};
use crate::samples::ensure_sample_books;
use crate::translate::{TranslateOutcome, TranslateSettings, translate_text_detailed};
use crate::tts::{self, SpeakItem, TtsEngine, TtsSnapshot, VoiceInfo, curated_voices_from_list};
use crate::edge_tts::EdgeTtsEngine;
use crate::edge_voices;
use crate::pdf_ocr_bg::{self, OcrDone, OcrJob};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftTab {
    Toc,
    Books,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightTab {
    Companion,
    Translate,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TransKey {
    pub target_lang: String,
    pub page: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct TransSpeakMap {
    pub global_range: (usize, usize),
    pub text: String,
    pub key: TransKey,
}

#[derive(Debug, Clone)]
pub struct TransPair {
    pub source: String,
    pub translated: String,
    pub provider: String,
    pub from_cache: bool,
    pub error: Option<String>,
}

pub(crate) struct TrJob {
    pub req_id: u64,
    pub key: TransKey,
    pub text: String,
    pub source_lang: Option<String>,
    pub settings: TranslateSettings,
    pub cache_dir: PathBuf,
    pub cancel: Arc<AtomicBool>,
}

pub(crate) struct TrResult {
    pub req_id: u64,
    pub key: TransKey,
    pub source: String,
    pub outcome: Result<TranslateOutcome, String>,
}

pub(crate) fn spawn_translation_worker() -> (Sender<TrJob>, Receiver<TrResult>) {
    let (job_tx, job_rx) = unbounded::<TrJob>();
    let (res_tx, res_rx) = unbounded::<TrResult>();
    std::thread::Builder::new()
        .name("fxrbook-translate-worker".to_string())
        .spawn(move || {
            while let Ok(job) = job_rx.recv() {
                let outcome = translate_text_detailed(
                    &job.text,
                    job.source_lang.as_deref(),
                    &job.settings,
                    Some(&job.cache_dir),
                    Some(&job.cancel),
                );
                if res_tx
                    .send(TrResult { req_id: job.req_id, key: job.key, source: job.text, outcome })
                    .is_err()
                {
                    break;
                }
            }
        })
        .expect("启动翻译后台线程失败");
    (job_tx, res_rx)
}

pub const SLEEP_OPTIONS: [(u32, &str); 4] = [
    (0, "不定时"),
    (15, "15 分钟"),
    (30, "30 分钟"),
    (45, "45 分钟"),
];

#[derive(Clone)]
pub struct VoiceSnapshot {
    pub multi_role: bool,
    pub tts_mode: TtsMode,
    pub role_configs: Vec<RoleConfig>,
    pub role_voices: HashMap<String, RoleConfig>,
}

pub struct ReaderApp {
    pub data_dir: PathBuf,
    pub settings: Settings,
    pub library: Vec<LibraryEntry>,

    pub book: Option<BookSession>,
    pub page_index: usize,
    pub selected_range: Option<(usize, usize)>,
    pub show_trans_lang_picker: bool,
    pub trans_speak_map: Vec<TransSpeakMap>,
    pub trans_tts_session: bool,
    pub trans_session_page: usize,
    pub inline_page_highlight: bool,
    pub current_snap: Option<PageSnapshot>,
    pub page_segments: Vec<CastSegment>,
    pub(crate) dirty_page: bool,
    pub(crate) dirty_cast: bool,
    pub last_viewport: (f32, f32),
    pub update_state: crate::updater::UpdateUiState,
    pub(crate) update_cmd_tx: Option<std::sync::mpsc::Sender<crate::updater::UpdateCommand>>,
    pub(crate) update_event_rx: Option<std::sync::mpsc::Receiver<crate::updater::UpdateEvent>>,
    pub(crate) update_manual_check: bool,
    pub update_auto_checked: bool,
    pub(crate) update_started_at: std::time::Instant,
    pub sync_page_open: bool,
    pub ext_store: crate::external_sync::ExternalSyncStore,
    pub ext_sync_busy: bool,
    pub ext_sync_status: String,
    pub ext_source_filter: u8,
    pub ext_query: String,
    pub ext_selected_group: Option<String>,
    pub ext_show_cloud_books: bool,
    pub icloud_cfg: crate::icloud_store::CloudConfig,
    pub icloud_root_override: Option<PathBuf>,
    pub(crate) icloud_watch_sigs: std::collections::HashMap<String, (i64, u64)>,
    pub(crate) icloud_last_poll: std::time::Instant,
    pub zlib_page_open: bool,
    pub settings_page_open: bool,
    pub zlib_query: String,
    pub zlib_ext_filter: String,
    pub zlib_lang_filter: String,
    pub zlib_page_num: u32,
    pub zlib_results: Vec<crate::zlib_client::ZlibBookItem>,
    pub zlib_searching: bool,
    pub zlib_status_text: String,
    pub zlib_site: String,
    pub zlib_sites: Vec<crate::zlib_ui::ZlibSiteProbeUi>,
    pub zlib_show_sites: bool,
    pub zlib_probing_sites: bool,
    pub(crate) zlib_probed_once: bool,
    pub zlib_show_settings: bool,
    pub zlib_custom_site_buf: String,
    pub zlib_email_buf: String,
    pub zlib_password_buf: String,
    pub zlib_cookie_buf: String,
    pub zlib_logged_in: bool,
    pub zlib_login_hint: String,
    pub zlib_active_dl_href: Option<String>,
    pub zlib_dl_progress: String,
    pub zlib_dl_done_paths: std::collections::HashMap<String, PathBuf>,
    pub zlib_dl_errors: std::collections::HashMap<String, String>,
    pub(crate) zlib_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub(crate) zlib_cmd_tx: Option<std::sync::mpsc::Sender<crate::zlib_ui::ZCommand>>,
    pub(crate) zlib_event_rx: Option<std::sync::mpsc::Receiver<crate::zlib_ui::ZEvent>>,
    pub ext_show_cookie_input: bool,
    pub ext_cookie_buf: String,
    pub weread_cookie_cached: String,
    pub ext_qr_session: Option<crate::weread_api::QrSession>,
    pub ext_qr_bitmap: Option<cpui::Bitmap>,
    pub ext_qr_status: String,
    pub(crate) ext_qr_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub(crate) ext_cmd_tx: Option<std::sync::mpsc::Sender<crate::sync_ui::ExtCommand>>,
    pub(crate) ext_event_rx: Option<std::sync::mpsc::Receiver<crate::sync_ui::ExtEvent>>,

    pub role_configs: Vec<RoleConfig>,
    pub role_seg_counts: HashMap<String, usize>,
    pub(crate) discovered_speakers: Vec<String>,
    pub(crate) speaker_scan_cursor: usize,
    pub(crate) speaker_scan_active: bool,

    pub left_tab: LeftTab,
    pub right_tab: RightTab,
    pub show_left: bool,
    pub show_right: bool,
    pub expanded_role: Option<String>,
    pub sleep_idx: usize,
    pub(crate) sleep_deadline: Option<Instant>,
    pub(crate) role_reload_after: Option<Instant>,

    pub(crate) tts: Option<TtsEngine>,
    pub voices_cache: Vec<VoiceInfo>,
    pub tts_snap: TtsSnapshot,
    pub reading_session: bool,
    pub reading_page_index: usize,
    pub tts_seg_offset: usize,
    pub last_page_read_finished: bool,
    pub preview_label: Option<String>,
    pub tts_error: Option<String>,
    pub force_silent_tts: bool,

    pub(crate) tr_tx: Sender<TrJob>,
    pub(crate) tr_rx: Receiver<TrResult>,
    pub(crate) tr_req_counter: u64,
    pub tr_pending: HashMap<u64, TransKey>,
    pub(crate) tr_cancels: HashMap<u64, Arc<AtomicBool>>,
    pub tr_results: HashMap<TransKey, TransPair>,
    pub(crate) tr_staged: HashMap<TransKey, TransPair>,
    pub(crate) tr_req_fp: HashMap<u64, u64>,
    pub(crate) tr_auto_prefetch: HashMap<u64, usize>,
    pub(crate) tr_prefetch_deadline: Option<Instant>,
    pub(crate) tr_prefetch_target_page: usize,
    pub(crate) selection_changed_at: Option<Instant>,
    pub sentence_split_paras: std::collections::HashSet<usize>,
    pub focus_para_anchor: Option<usize>,
    pub voice_undo_stack: Vec<VoiceSnapshot>,
    pub last_voice_edit_at: Option<Instant>,
    pub search_box_focused: bool,
    pub settings_ad_preview_open: bool,
    pub ad_words_input: String,
    pub last_ad_filter_info: (usize, String, Vec<crate::ad_clean::FilteredAdItem>),
    pub view_columns: Vec<(usize, usize, usize, usize)>,
    pub pdf_pre_tx: crossbeam_channel::Sender<crate::pdf_prerender_bg::PdfPreJob>,
    pub pdf_pre_rx: crossbeam_channel::Receiver<crate::pdf_prerender_bg::PdfPreDone>,
    pub pdf_pre_generation: u64,
    pub pdf_pre_requested: std::collections::HashSet<(usize, u32)>,
    pub last_pdf_pre_w_px: u32,
    pub bubble_open_bits: u8,
    pub bubble_kind: u8,
    pub toolbar_pill_rect: Option<cpui::Rect>,
    pub last_applied_font_key: String,
    pub font_picker_open: bool,
    pub font_search_query: String,
    pub last_removed_book_entry: Option<crate::persist::LibraryEntry>,
    pub last_removed_book_index: usize,
    pub last_removed_book_at: Option<std::time::Instant>,
    pub delete_prompt_entry_id: Option<String>,
    pub last_bubble_kind: u8,
    pub last_bubble_anchor: Option<cpui::Rect>,
    pub bubble_close_flag: bool,
    pub bubble_btn_rects: [Option<cpui::Rect>; 3],
    pub bubble_panel_rect: Option<cpui::Rect>,
    pub focus_trans_key: Option<TransKey>,
    pub page_compare: bool,

    pub search_query: String,
    pub search_hits: Vec<(usize, usize, usize)>,
    pub search_cursor: usize,
    pub search_active: bool,
    pub(crate) search_scan_next: usize,
    pub(crate) search_auto_jump_pending: bool,

    pub toast: Option<(String, Instant)>,
    pub open_error: Option<String>,
    pub(crate) persist_dirty: bool,
    pub(crate) last_persist_at: Instant,

    // UI 运行态辅助
    pub text_input_focused: bool,
    pub ui_theme_inited: bool,
    pub applied_dark_ui: bool,
    pub shelf_covers: HashMap<String, cpui::Bitmap>,
    pub reveal_para_start: Option<usize>,
    pub last_follow_range: Option<(usize, usize)>,
    pub bookmarks_open: bool,
    pub pdf_zoom: f32,
    pub pdf_zoom_changed_at: Option<std::time::Instant>,
    pub search_resp_cache: Option<cpui::Response>,

    // 在线自然声与后台 OCR
    pub edge: Option<EdgeTtsEngine>,
    pub active_tts_is_edge: bool,
    pub(crate) ocr_tx: crossbeam_channel::Sender<OcrJob>,
    pub(crate) ocr_rx: crossbeam_channel::Receiver<OcrDone>,
    pub(crate) ocr_in_flight: HashSet<(PathBuf, usize)>,
    pub pending_read_after_ocr_page: Option<usize>,
    pub ocr_working: bool,
    pub(crate) last_parallel_page: Option<usize>,
}

impl ReaderApp {
    pub fn new(data_dir: PathBuf, auto_open_first_sample: bool, initial_open: Option<PathBuf>) -> Self {
        let _ = std::fs::create_dir_all(&data_dir);
        let settings = load_settings(&data_dir);
        let mut library = load_library(&data_dir);
        library.sort_by_key(|e| std::cmp::Reverse(e.last_opened));

        let (tr_tx, tr_rx) = spawn_translation_worker();
        let show_right = false; // 右侧伴读/翻译栏已收进底部工具条气泡，不再展示
        let show_left = settings.show_left_toc;
        let initial_dark_ui = settings.paper_theme.is_night();
        let (ocr_tx_c, ocr_rx_c) = pdf_ocr_bg::spawn_pdf_ocr_worker();
        let (pdf_pre_tx_c, pdf_pre_rx_c) = crate::pdf_prerender_bg::spawn_pdf_prerender_worker();

        let init_icloud_cfg = crate::icloud_store::load_cloud_config(&data_dir);
        let init_zlib_site = crate::zlib_client::ZlibClient::load_session(&data_dir).site;
        let mut app = Self {
            data_dir,
            settings,
            library,
            book: None,
            page_index: 0,
            selected_range: None,
            show_trans_lang_picker: false,
            trans_speak_map: Vec::new(),
            trans_tts_session: false,
            trans_session_page: 0,
            inline_page_highlight: false,
            current_snap: None,
            page_segments: Vec::new(),
            dirty_page: true,
            dirty_cast: false,
            last_viewport: (900.0, 760.0),
            update_state: crate::updater::UpdateUiState::default(),
            update_cmd_tx: None,
            update_event_rx: None,
            update_manual_check: false,
            update_auto_checked: false,
            update_started_at: std::time::Instant::now(),
            sync_page_open: false,
            ext_store: crate::external_sync::ExternalSyncStore::default(),
            ext_sync_busy: false,
            ext_sync_status: String::new(),
            ext_source_filter: 0,
            ext_query: String::new(),
            ext_selected_group: None,
            ext_show_cloud_books: false,
            icloud_cfg: init_icloud_cfg,
            icloud_root_override: None,
            icloud_watch_sigs: std::collections::HashMap::new(),
            icloud_last_poll: std::time::Instant::now(),
            zlib_page_open: false,
            settings_page_open: false,
            zlib_query: String::new(),
            zlib_ext_filter: "all".into(),
            zlib_lang_filter: "all".into(),
            zlib_page_num: 1,
            zlib_results: Vec::new(),
            zlib_searching: false,
            zlib_status_text: String::new(),
            zlib_site: init_zlib_site,
            zlib_sites: Vec::new(),
            zlib_show_sites: false,
            zlib_probing_sites: false,
            zlib_probed_once: false,
            zlib_show_settings: false,
            zlib_custom_site_buf: String::new(),
            zlib_email_buf: String::new(),
            zlib_password_buf: String::new(),
            zlib_cookie_buf: String::new(),
            zlib_logged_in: false,
            zlib_login_hint: String::new(),
            zlib_active_dl_href: None,
            zlib_dl_progress: String::new(),
            zlib_dl_done_paths: std::collections::HashMap::new(),
            zlib_dl_errors: std::collections::HashMap::new(),
            zlib_cancel: None,
            zlib_cmd_tx: None,
            zlib_event_rx: None,
            ext_show_cookie_input: false,
            ext_cookie_buf: String::new(),
            weread_cookie_cached: String::new(),
            ext_qr_session: None,
            ext_qr_bitmap: None,
            ext_qr_status: String::new(),
            ext_qr_cancel: None,
            ext_cmd_tx: None,
            ext_event_rx: None,
            role_configs: Vec::new(),
            role_seg_counts: HashMap::new(),
            discovered_speakers: Vec::new(),
            speaker_scan_cursor: 0,
            speaker_scan_active: false,
            left_tab: LeftTab::Toc,
            right_tab: RightTab::Companion,
            show_left,
            show_right,
            expanded_role: None,
            sleep_idx: 0,
            sleep_deadline: None,
            role_reload_after: None,
            tts: None,
            voices_cache: Vec::new(),
            tts_snap: TtsSnapshot::default(),
            reading_session: false,
            reading_page_index: 0,
            tts_seg_offset: 0,
            last_page_read_finished: false,
            preview_label: None,
            tts_error: None,
            force_silent_tts: std::env::var("FXRBOOK_SILENT_TTS").map(|v| v == "1").unwrap_or(false),
            tr_tx,
            tr_rx,
            tr_req_counter: 1,
            tr_pending: HashMap::new(),
            tr_cancels: HashMap::new(),
            tr_results: HashMap::new(),
            tr_staged: HashMap::new(),
            tr_req_fp: HashMap::new(),
            tr_auto_prefetch: HashMap::new(),
            tr_prefetch_deadline: None,
            tr_prefetch_target_page: 0,
            selection_changed_at: None,
            sentence_split_paras: std::collections::HashSet::new(),
            focus_para_anchor: None,
            voice_undo_stack: Vec::new(),
            last_voice_edit_at: None,
            search_box_focused: false,
            settings_ad_preview_open: false,
            ad_words_input: String::new(),
            last_ad_filter_info: (0, String::new(), Vec::new()),
            view_columns: Vec::new(),
            pdf_pre_tx: pdf_pre_tx_c,
            pdf_pre_rx: pdf_pre_rx_c,
            pdf_pre_generation: 0,
            pdf_pre_requested: std::collections::HashSet::new(),
            last_pdf_pre_w_px: 0,
            bubble_open_bits: 0,
            bubble_kind: 0,
            toolbar_pill_rect: None,
            last_applied_font_key: "\u{1}init".to_string(),
            font_picker_open: false,
            font_search_query: String::new(),
            last_removed_book_entry: None,
            last_removed_book_index: 0,
            last_removed_book_at: None,
            delete_prompt_entry_id: None,
            last_bubble_kind: 3,
            last_bubble_anchor: None,
            bubble_close_flag: false,
            bubble_btn_rects: [None, None, None],
            bubble_panel_rect: None,
            focus_trans_key: None,
            page_compare: false,
            search_query: String::new(),
            search_hits: Vec::new(),
            search_cursor: 0,
            search_active: false,
            search_scan_next: 0,
            search_auto_jump_pending: false,
            toast: None,
            open_error: None,
            persist_dirty: false,
            last_persist_at: Instant::now(),
            text_input_focused: false,
            ui_theme_inited: false,
            applied_dark_ui: initial_dark_ui,
            shelf_covers: HashMap::new(),
            reveal_para_start: None,
            last_follow_range: None,
            bookmarks_open: true,
            pdf_zoom: 1.0,
            pdf_zoom_changed_at: None,
            search_resp_cache: None,
            edge: None,
            active_tts_is_edge: false,
            ocr_tx: ocr_tx_c,
            ocr_rx: ocr_rx_c,
            ocr_in_flight: HashSet::new(),
            pending_read_after_ocr_page: None,
            ocr_working: false,
            last_parallel_page: None,
        };

        let sample_paths = ensure_sample_books(&app.data_dir);
        let sample_tomb = crate::tombstones::load(&app.data_dir);
        let had_empty_library = app.library.is_empty();
        let kept_samples: Vec<_> = sample_paths.iter().filter(|p| {
            let canon = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
            let sid = fnv1a_hex(&canon.to_string_lossy());
            !sample_tomb.removed_library.contains(&sid)
        }).cloned().collect();
        for p in &kept_samples {
            let _ = app.import_to_library(p);
        }
        if let Some(p) = initial_open {
            let _ = app.open_book(&p);
        } else if auto_open_first_sample && had_empty_library {
            if let Some(p0) = kept_samples.first() {
                let _ = app.open_book(p0);
            }
        }
        app
    }

    pub fn import_to_library(&mut self, path: &Path) -> Result<String, String> {
        let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let fmt = BookFormat::from_path(&canon).ok_or_else(|| "只支持导入 PDF 或 EPUB 文件".to_string())?;
        let id = fnv1a_hex(&canon.to_string_lossy());
        if let Some(existing) = self.library.iter_mut().find(|e| e.id == id) {
            existing.last_opened = now_secs();
            self.save_library_now();
            return Ok(id);
        }

        let (title, author, total_pages, cover_path) = match fmt {
            BookFormat::Epub => {
                let b = crate::epub::open_epub(&canon)?;
                let cp = self.cover_cache_path(&id);
                let mut saved = false;
                if let Some(cb) = &b.cover_bytes {
                    if cpui::Bitmap::from_png(cb).is_ok() {
                        let _ = std::fs::create_dir_all(&self.data_dir.join("covers"));
                        let _ = std::fs::write(&cp, cb);
                        saved = cp.exists();
                    }
                }
                let chars: usize = b.chapters.iter().flat_map(|c| c.blocks.iter()).map(|bl| bl.text.chars().count()).sum();
                let tp = ((chars as f32) / 620.0).ceil().max(1.0) as usize;
                (b.title.clone(), b.author.clone(), tp, if saved { Some(cp) } else { None })
            }
            BookFormat::Pdf => {
                let mut eng = crate::pdf_engine::PdfEngine::open(&canon)?;
                let pc = eng.page_count;
                let cp = self.cover_cache_path(&id);
                let mut saved = false;
                if let Some(cw) = eng.render_page(0, 200) {
                    let _ = std::fs::create_dir_all(&self.data_dir.join("covers"));
                    let _ = cw.save_png(&cp);
                    saved = cp.exists();
                }
                (eng.title.clone(), eng.author.clone(), pc, if saved { Some(cp) } else { None })
            }
        };
        let fallback = canon.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "未命名书籍".to_string());
        let entry = LibraryEntry {
            id: id.clone(),
            path: canon,
            title: if title.trim().is_empty() { fallback } else { title },
            author,
            format: fmt,
            last_page: 0,
            last_chapter: 0,
            last_block_index: 0,
            last_block_offset: 0,
            total_pages,
            bookmarks: Vec::new(),
            cover_png: cover_path,
            added_at: now_secs(),
            last_opened: now_secs(),
        };
        let _ = crate::tombstones::clear_library_deleted(&self.data_dir, &entry.id);
        if let Some(existing) = self.library.iter_mut().find(|e| e.path == entry.path || e.id == id) {
            existing.last_opened = now_secs();
            existing.last_page = existing.last_page.min(existing.total_pages.saturating_sub(1));
            let exist_id = existing.id.clone();
            self.library.sort_by_key(|e| std::cmp::Reverse(e.last_opened));
            self.save_library_now();
            return Ok(exist_id);
        }
        self.library.insert(0, entry);
        self.save_library_now();
        Ok(id)
    }

    fn cover_cache_path(&self, id: &str) -> PathBuf {
        self.data_dir.join("covers").join(format!("{id}.png"))
    }

    pub fn open_book(&mut self, path: &Path) -> Result<(), String> {
        self.sentence_split_paras.clear();
        self.focus_para_anchor = None;
        let resolved = crate::icloud_store::resolve_local_book_path(path, &self.data_dir);
        let path = resolved.as_path();
        self.stop_reading();
        self.sync_page_open = false;
        self.settings_page_open = false;
        self.zlib_page_open = false;
        if BookFormat::from_path(path).is_none() {
            return Err("只支持 PDF 或 EPUB 文件".to_string());
        }
        let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        // 只打开一次文档：直接由会话拿标题/作者/页数/封面，不再二次 PdfEngine::open
        let mut session = BookSession::open(&canon, self.settings.font_size, self.settings.line_height_ratio)?;
        session.set_ad_filter(self.settings.ad_filter_enabled, self.settings.ad_custom_words.clone(), self.settings.font_size, self.settings.line_height_ratio);
        session.set_pdf_reflow(self.settings.pdf_reflow);
        self.pdf_pre_generation = self.pdf_pre_generation.wrapping_add(1);
        self.pdf_pre_requested.clear();
        let id = fnv1a_hex(&canon.to_string_lossy());
        let real_pc = session.page_count();

        let existing_pos = self.library.iter().position(|e| e.id == id);
        let saved = existing_pos.and_then(|i| self.library.get(i)).cloned();
        let mut cover_path = saved.as_ref().and_then(|e| e.cover_png.clone()).filter(|p| p.exists());

        if cover_path.is_none() {
            let bmp_for_png: Option<cpui::Bitmap> = match session.format {
                BookFormat::Epub => session.cover.clone(),
                BookFormat::Pdf => session.render_pdf_bitmap(0, 160),
            };
            let cover_dir = self.data_dir.join("covers");
            let target = cover_dir.join(format!("{id}.png"));
            let _ = std::fs::create_dir_all(&cover_dir);
            if let Some(b) = bmp_for_png {
                let png = crate::samples::encode_png_rgba(b.size().0, b.size().1, b.rgba());
                if std::fs::write(&target, png).is_ok() {
                    cover_path = Some(target);
                }
            }
        }

        let now = now_secs();
        if let Some(i) = existing_pos {
            let e = &mut self.library[i];
            e.last_opened = now;
            e.total_pages = real_pc;
            if e.title.trim().is_empty() { e.title = session.title.clone(); }
            if cover_path.is_some() { e.cover_png = cover_path.clone(); }
        } else {
            let cover_path2 = cover_path.clone();

            let fallback_title = canon.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "未命名书籍".to_string());
            self.library.push(LibraryEntry {
                id: id.clone(),
                path: canon.clone(),
                title: if session.title.trim().is_empty() { fallback_title } else { session.title.clone() },
                author: session.author.clone(),
                format: session.format,
                last_page: 0,
                last_chapter: 0,
                last_block_index: 0,
                last_block_offset: 0,
                total_pages: real_pc,
                bookmarks: Vec::new(),
                cover_png: cover_path2,
                added_at: now,
                last_opened: now,
            });
        }
        self.library.sort_by_key(|e| std::cmp::Reverse(e.last_opened));

        let start_page = match &saved {
            Some(e) if e.format == BookFormat::Epub => {
                if e.last_page >= real_pc || e.last_block_index > 0 || e.last_chapter > 0 {
                    session.page_for_anchor(e.last_chapter, e.last_block_index, e.last_block_offset).min(real_pc.saturating_sub(1))
                } else {
                    e.last_page.min(real_pc.saturating_sub(1))
                }
            }
            Some(e) => e.last_page.min(real_pc.saturating_sub(1)),
            None => 0,
        };

        self.page_index = start_page;
        self.selected_range = None;
        self.book = Some(session);
        self.dirty_page = true;
        self.dirty_cast = true;
        self.tr_results.clear();
        self.focus_trans_key = None;
        self.page_compare = false;
        self.search_hits.clear();
        self.search_active = false;
        self.open_error = None;
        self.tts_error = None;
        self.tts_snap = TtsSnapshot::default();
        self.ocr_in_flight.clear();
        self.pending_read_after_ocr_page = None;
        self.ocr_working = false;
        self.last_parallel_page = None;

        self.discovered_speakers.clear();
        let mut rc = self.auto_cast_for_mode(&[]);
        self.apply_role_overrides(&mut rc);
        self.role_configs = rc;
        self.speaker_scan_cursor = 0;
        self.speaker_scan_active = true;

        self.ensure_page_current();
        self.save_library_now();
        self.save_settings_now();
        Ok(())
    }

    pub fn open_library_entry(&mut self, id: &str) {
        let path = self.library.iter().find(|e| e.id == id).map(|e| e.path.clone());
        if let Some(p) = path {
            if !p.exists() {
                self.toast = Some(("书籍文件已被移动或删除".to_string(), Instant::now()));
                return;
            }
            if let Err(e) = self.open_book(&p) {
                self.open_error = Some(e);
            }
        }
    }

    pub fn close_to_library(&mut self) {
        self.stop_reading();
        self.save_progress_now();
        self.book = None;
        self.settings_page_open = false;
        self.sync_page_open = false;
        self.zlib_page_open = false;
        self.left_tab = LeftTab::Books;
        self.show_left = false;
        self.save_library_now();
    }

    pub fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    pub fn current_entry_id(&self) -> Option<String> {
        let b = self.book.as_ref()?;
        let path = b.path.canonicalize().unwrap_or_else(|_| b.path.clone());
        Some(fnv1a_hex(&path.to_string_lossy()))
    }

    pub fn current_bookmarks(&self) -> Vec<Bookmark> {
        if let Some(id) = self.current_entry_id() {
            if let Some(e) = self.library.iter().find(|e| e.id == id) {
                return e.bookmarks.clone();
            }
        }
        Vec::new()
    }

    pub fn toggle_bookmark_current_page(&mut self) {
        let Some(id) = self.current_entry_id() else { return };
        let page = self.page_index;
        let label = self.book.as_ref().map(|b| format!("{} · P{}", b.chapter_title_of_page(page), page + 1)).unwrap_or_else(|| format!("第 {} 页", page + 1));
        let mut added = false;
        if let Some(e) = self.library.iter_mut().find(|e| e.id == id) {
            if let Some(pos) = e.bookmarks.iter().position(|b| b.page == page) {
                e.bookmarks.remove(pos);
            } else {
                e.bookmarks.push(Bookmark { page, label });
                e.bookmarks.sort_by_key(|b| b.page);
                added = true;
            }
        }
        if added {
            let _ = crate::tombstones::clear_bookmark_deleted(&self.data_dir, &id, page);
        } else {
            let _ = crate::tombstones::record_bookmark_deleted(&self.data_dir, &id, page);
        }
        self.save_library_now();
        self.toast(if added { format!("已添加书签：第 {} 页", page + 1) } else { "已移除本书签".to_string() });
    }

    pub fn is_bookmarked_current_page(&self) -> bool {
        let Some(id) = self.current_entry_id() else { return false };
        self.library.iter().find(|e| e.id == id).map(|e| e.bookmarks.iter().any(|b| b.page == self.page_index)).unwrap_or(false)
    }

    pub fn book_lang_tag(&self) -> String {
        if let Some(b) = &self.book {
            if b.format == BookFormat::Epub && !b.language_hint.is_empty() {
                return b.language_hint.clone();
            }
        }
        if let Some(snap) = &self.current_snap {
            return match detect_language(&snap.text) {
                TextLang::Zh => "zh-CN".to_string(),
                TextLang::Ja => "ja-JP".to_string(),
                TextLang::Ko => "ko-KR".to_string(),
                _ => "en-US".to_string(),
            };
        }
        "zh-CN".to_string()
    }

    pub fn go_to_page(&mut self, idx: usize, from_auto_reading: bool) {
        let Some(session) = &self.book else { return };
        let pc = session.page_count();
        if pc == 0 {
            return;
        }
        let clamped = idx.min(pc - 1);
        let changed = clamped != self.page_index;
        self.page_index = clamped;
        if changed {
            self.selected_range = None;
            self.dirty_page = true;
            self.last_page_read_finished = false;
            if self.reading_session && !from_auto_reading {
                self.stop_reading();
            }
            self.persist_dirty = true;
        }
        self.ensure_page_current();
    }

    pub fn page_count(&self) -> usize {
        self.book.as_ref().map(|b| b.page_count()).unwrap_or(0)
    }

    pub fn ensure_page_current(&mut self) {
        if self.book.is_none() {
            return;
        }
        let old_anchor = self.book.as_ref().unwrap().anchor_for_page(self.page_index);
        let (cw, ch) = self.epub_page_metrics();
        if let Some(session) = &mut self.book {
            if session.ensure_layout_for(self.settings.font_size, self.settings.line_height_ratio, cw, ch, &self.settings.font_family) {
                self.page_index = session.page_for_anchor(old_anchor.0, old_anchor.1, old_anchor.2);
                self.dirty_page = true;
                self.persist_dirty = true;
            }
        }

        let pc = self.page_count();
        let snap_outdated = self
            .current_snap
            .as_ref()
            .map(|s| s.page_index != self.page_index || s.page_count != pc)
            .unwrap_or(true);

        if self.dirty_page || snap_outdated {
            let snap = self.book.as_mut().unwrap().snapshot(self.page_index);
            if self.selected_range.map(|(_, e)| e > snap.text.len()).unwrap_or(false) {
                self.selected_range = None;
            }
            self.current_snap = Some(snap);
            self.view_columns.clear();
            // 双栏或按章连续滑动：把对应页合成一份连续文本快照存入 current_snap，使选中/翻译/朗读按原字节区间零偏移工作
            let is_reflow_text = self.book.as_ref().map(|b| b.format == crate::model::BookFormat::Epub || self.settings.pdf_text_mode).unwrap_or(false);
            let eff_mode = crate::reading_focus::effective_read_layout_mode(self.settings.read_layout_mode, self.last_viewport.0, self.show_left, false, self.page_compare, self.settings.font_size);
            if !self.page_compare && eff_mode != 0 && is_reflow_text && pc > 0 {
                if let Some(b) = &mut self.book {
                    if eff_mode == 1 {
                        let mut parts = vec![(self.page_index, b.snapshot(self.page_index))];
                        if self.page_index + 1 < pc {
                            parts.push((self.page_index + 1, b.snapshot(self.page_index + 1)));
                        }
                        let (merged, vc) = crate::book_session::merge_view_snapshots(self.page_index, pc, &parts, true);
                        self.current_snap = Some(merged);
                        self.view_columns = vc;
                    } else {
                        let ch_pages: Vec<usize> = b.pages_of_chapter(self.page_index).into_iter().take(60).collect();
                        let ch_pages = if ch_pages.is_empty() { vec![self.page_index] } else { ch_pages };
                        let parts: Vec<(usize, crate::book_session::PageSnapshot)> = ch_pages.into_iter().map(|np| (np, b.snapshot(np))).collect();
                        let (merged, vc) = crate::book_session::merge_view_snapshots(self.page_index, pc, &parts, false);
                        self.current_snap = Some(merged);
                        self.view_columns = vc;
                    }
                }
            }
            self.dirty_page = false;
            self.dirty_cast = true;
        }

        if self.dirty_cast {
            // 收集邻近页原生文本做跨页页眉页脚模板比对（native_text_of_page 只读原生文字缓存/原生提取，绝不触发 Vision OCR）
            let mut neighbor_texts: Vec<String> = Vec::new();
            let pg = self.page_index;
            let pc = self.page_count();
            if let Some(b) = self.book.as_mut() {
                for delta in [-4isize, -3, -2, -1, 1, 2, 3, 4] {
                    let np = pg as isize + delta;
                    if np >= 0 && (np as usize) < pc && np as usize != pg {
                        let t = b.native_text_of_page(np as usize);
                        if !t.trim().is_empty() {
                            neighbor_texts.push(t);
                        }
                    }
                }
            }
            if let Some(snap) = &self.current_snap {
                let mut segs = casting::cast_segments(&snap.text, self.settings.multi_role);
                let spans: Vec<(usize, usize)> = segs.iter().map(|s| (s.start, s.end)).collect();
                let keep = crate::reading_focus::running_segment_keep_mask(&snap.text, &spans, &neighbor_texts);
                let custom_w = self.settings.ad_custom_words.clone();
                let ad_keep: Vec<bool> = segs.iter().map(|s| self.settings.ad_filter_enabled && crate::ad_clean::classify_ad_line(snap.text.get(s.start..s.end).unwrap_or(""), 0, &custom_w).is_some()).collect();
                let mut i = 0usize;
                segs.retain(|_| {
                    let k = keep.get(i).copied().unwrap_or(true) && !ad_keep.get(i).copied().unwrap_or(false);
                    i += 1;
                    k
                });
                self.page_segments = segs;
            }
            self.recompute_role_counts();
            self.dirty_cast = false;
        }
    }

    /// 返回正文内宽 cw 与分页正文高预算 ch（draw_text_page 的纸卡内宽 = cw、内高 = ch + 安全余量，两者严格同源）
    pub(crate) fn epub_page_metrics(&self) -> (f32, f32) {
        let left_w = if self.show_left { 240.0 } else { 0.0 };
        let right_w = 0.0;
        let stage_w = (self.last_viewport.0 - left_w - right_w).max(320.0);
        // 黄金行宽：约 40~42 个汉字宽（font 18 时约 756pt），不再写死窄版心
        let max_cw = (self.settings.font_size * 42.0).clamp(680.0, 1000.0);
        let cw = (stage_w - 80.0).min(max_cw).max(260.0);
        let banner_res = if self.update_state.kind != crate::updater::UpdateUiKind::Hidden { 48.0 } else { 0.0 };
        // 视口高 - 顶栏48 - 副栏36 - 进度线2 - 胶囊区76（共162）- 横幅(若有) - 上下外留白20 - 纸卡上下内边距48 - 一行防溢出余量28
        let card_outer_h = (self.last_viewport.1 - 162.0 - banner_res - 20.0).max(260.0);
        let mut ch = (card_outer_h - 48.0 - 28.0).max(200.0);
        if self.settings.inline_bilingual && !self.page_compare {
            // 内联双语每段下多一段译文（约占原文高度的 1.6~2 倍），每页原文预算收紧到 ~48% 保证整页双语刚好一张纸内
            ch = (ch * 0.62).max(180.0);
        }
        let eff_mode = crate::reading_focus::effective_read_layout_mode(self.settings.read_layout_mode, self.last_viewport.0, self.show_left, false, self.page_compare, self.settings.font_size);
        if eff_mode == 1 {
            let max_col = (self.settings.font_size * 38.0).clamp(300.0, 640.0);
            let col_cw = (((stage_w - 80.0) - 24.0) / 2.0).min(max_col).max(220.0);
            (col_cw, ch)
        } else {
            (cw, ch)
        }
    }

    fn recompute_role_counts(&mut self) {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for seg in &self.page_segments {
            *counts.entry(seg.speaker.clone()).or_insert(0) += 1;
        }
        self.role_seg_counts = counts;
    }

    pub fn select_range(&mut self, start: usize, end: usize) {
        let Some(snap) = &self.current_snap else { return };
        let mut s = start.min(snap.text.len());
        let mut e = end.min(snap.text.len());
        while s > 0 && !snap.text.is_char_boundary(s) { s -= 1; }
        while e < snap.text.len() && !snap.text.is_char_boundary(e) { e += 1; }
        if e > s {
            self.selected_range = Some((s, e));
            self.selection_changed_at = Some(Instant::now());
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        let (s, e) = self.selected_range?;
        self.current_snap.as_ref()?.text.get(s..e).map(|t| t.to_string()).filter(|t| !t.trim().is_empty())
    }

    pub fn speaker_at_offset(&self, byte_off: usize) -> String {
        if !self.settings.multi_role {
            return NARRATOR.to_string();
        }
        if let Some(seg) = self.page_segments.iter().find(|s| byte_off >= s.start && byte_off < s.end) {
            return seg.speaker.clone();
        }
        self.page_segments.iter().find(|s| s.end > byte_off).map(|s| s.speaker.clone()).unwrap_or_else(|| NARRATOR.to_string())
    }

    pub fn companion_focus(&self) -> (String, String, Option<(usize, usize)>) {
        let Some(snap) = &self.current_snap else {
            return (NARRATOR.to_string(), String::new(), None);
        };
        if self.reading_session && self.reading_page_index == self.page_index {
            if let Some((s, e)) = self.tts_snap.seg_global_range {
                if let Some(txt) = snap.text.get(s..e) {
                    return (self.speaker_at_offset(s), clean_subtitle_text(txt), Some((s, e)));
                }
            }
        }
        if let Some((s, e)) = self.selected_range {
            if let Some(txt) = snap.text.get(s..e) {
                return (self.speaker_at_offset(s), clean_subtitle_text(txt), Some((s, e)));
            }
        }
        if let Some(first) = self.page_segments.first() {
            if let Some(txt) = snap.text.get(first.start..first.end) {
                return (first.speaker.clone(), clean_subtitle_text(txt), Some((first.start, first.end)));
            }
        }
        (NARRATOR.to_string(), String::new(), None)
    }

    pub fn sentence_bounds_containing(&self, byte_off: usize) -> Option<(usize, usize)> {
        let snap = self.current_snap.as_ref()?;
        for sp in split_sentences(&snap.text) {
            if byte_off >= sp.start && byte_off <= sp.end {
                return Some((sp.start, sp.end));
            }
        }
        self.page_segments.iter().find(|s| byte_off >= s.start && byte_off <= s.end).map(|s| (s.start, s.end))
    }

    pub(crate) fn apply_role_overrides(&self, configs: &mut [RoleConfig]) {
        for cfg in configs.iter_mut() {
            if let Some(ov) = self.settings.role_voices.get(&cfg.speaker) {
                let want_edge = self.settings.tts_mode == TtsMode::EdgeOnline;
                if want_edge != edge_voices::is_edge_voice(&ov.voice_id) {
                    continue;
                }
                let mut merged = ov.clone();
                merged.speaker = cfg.speaker.clone();
                merged.color_index = cfg.color_index;
                *cfg = merged;
            }
        }
    }

    pub fn update_role_config(&mut self, updated: RoleConfig, persist_override: bool) {
        self.push_voice_undo();
        if let Some(slot) = self.role_configs.iter_mut().find(|r| r.speaker == updated.speaker) {
            *slot = updated.clone();
        } else {
            self.role_configs.push(updated.clone());
        }
        if persist_override {
            self.settings.role_voices.insert(updated.speaker.clone(), updated);
            self.save_settings_now();
        }
        self.role_reload_after = Some(Instant::now() + Duration::from_millis(380));
    }

    pub fn auto_cast_for_mode(&self, speakers: &[String]) -> Vec<RoleConfig> {
        if self.settings.tts_mode == TtsMode::EdgeOnline {
            edge_voices::default_edge_role_configs(speakers, &self.book_lang_tag())
        } else {
            tts::auto_role_configs(speakers, &self.book_lang_tag())
        }
    }

    pub fn set_tts_mode(&mut self, mode: TtsMode) {
        if self.settings.tts_mode == mode {
            return;
        }
        self.push_voice_undo();
        let cur_off = self.tts_snap.seg_global_range.map(|(s, _)| s);
        let was_active = self.reading_session && self.tts_snap.active && !self.tts_snap.paused && self.reading_page_index == self.page_index;
        self.stop_reading();
        self.settings.tts_mode = mode;
        self.remap_role_voices_for_mode();
        self.save_settings_now();
        self.toast(if mode == TtsMode::EdgeOnline { "已切换在线自然声" } else { "已切换系统自带语音" });
        if was_active {
            self.start_reading_from(cur_off);
        }
    }

    fn remap_role_voices_for_mode(&mut self) {
        let speakers: Vec<String> = self.role_configs.iter().filter(|r| r.speaker != NARRATOR).map(|r| r.speaker.clone()).collect();
        let fresh = self.auto_cast_for_mode(&speakers);
        for rc in self.role_configs.iter_mut() {
            if let Some(f) = fresh.iter().find(|x| x.speaker == rc.speaker) {
                rc.voice_id = f.voice_id.clone();
                rc.voice_label = f.voice_label.clone();
            }
        }
        let want_edge = self.settings.tts_mode == TtsMode::EdgeOnline;
        self.settings.role_voices.retain(|_, c| want_edge == edge_voices::is_edge_voice(&c.voice_id));
    }

    pub fn reset_roles_auto(&mut self) {
        self.push_voice_undo();
        let mut rc = self.auto_cast_for_mode(&self.discovered_speakers);
        for c in &mut rc {
            c.color_index = self.role_configs.iter().find(|r| r.speaker == c.speaker).map(|r| r.color_index).unwrap_or(c.color_index);
        }
        self.role_configs = rc;
        self.settings.role_voices.clear();
        self.save_settings_now();
        self.toast("已按演员名单重新自动配声");
        self.role_reload_after = Some(Instant::now() + Duration::from_millis(380));
    }

    pub fn rescan_speakers(&mut self) {
        self.speaker_scan_cursor = 0;
        self.discovered_speakers.clear();
        self.speaker_scan_active = true;
        self.toast("正在重新识别全书角色…");
    }

    pub fn voice_options_for_book(&self) -> Vec<(String, String)> {
        if self.settings.tts_mode == TtsMode::EdgeOnline {
            let is_zh = self.book_lang_tag().starts_with("zh");
            let pool = edge_voices::edge_pool(is_zh);
            return pool.iter().map(|v| (v.short_name.to_string(), v.label.to_string())).collect();
        }
        let lang = self.book_lang_tag();
        let prefix = if lang.starts_with("zh") { "zh" } else if lang.starts_with("en") { "en" } else { "" };
        let mut list = if prefix.is_empty() {
            self.voices_cache.iter().filter(|v| !tts::is_novelty_voice(v)).cloned().collect::<Vec<_>>()
        } else {
            curated_voices_from_list(prefix, &self.voices_cache)
        };
        for r in &self.role_configs {
            if !r.voice_id.is_empty() && !list.iter().any(|v| v.id == r.voice_id) {
                if let Some(v) = self.voices_cache.iter().find(|v| v.id == r.voice_id) {
                    list.push(v.clone());
                }
            }
        }
        list.into_iter().map(|v| (v.id.clone(), format!("{} · {}", v.name, v.language))).collect()
    }

    pub fn role_color_index(&self, speaker: &str) -> usize {
        self.role_configs.iter().find(|r| r.speaker == speaker).map(|r| r.color_index).unwrap_or(0)
    }

    fn ensure_tts(&mut self) -> Result<(), String> {
        if self.tts.is_none() {
            self.tts = Some(TtsEngine::new()?);
        }
        if self.voices_cache.is_empty() {
            self.voices_cache = tts::available_voices();
        }
        Ok(())
    }

    pub fn toggle_play_pause(&mut self) {
        if self.book.is_none() {
            return;
        }
        if self.active_tts_is_edge {
            if let Some(e) = &mut self.edge {
                let s = e.snapshot();
                if s.active && !s.paused {
                    e.pause();
                    self.tts_snap = e.snapshot();
                    return;
                }
                if s.active && s.paused {
                    e.resume();
                    self.tts_snap = e.snapshot();
                    return;
                }
            }
            self.start_reading_from(None);
            return;
        }
        if self.tts.is_none() {
            self.start_reading_from(None);
            return;
        }
        let snap = self.tts.as_ref().unwrap().snapshot();
        self.tts_snap = snap.clone();
        if snap.active && !snap.paused {
            if let Some(t) = &mut self.tts {
                t.pause();
                self.tts_snap = t.snapshot();
            }
            return;
        }
        if snap.active && snap.paused {
            if let Some(t) = &mut self.tts {
                t.resume();
                self.tts_snap = t.snapshot();
            }
            return;
        }
        self.start_reading_from(None);
    }

    pub fn start_reading_selected(&mut self) {
        let start_off = self.selected_range.map(|(s, _)| s);
        self.start_reading_from(start_off);
    }

    pub fn start_reading_from(&mut self, byte_offset: Option<usize>) {
        self.start_reading_from_internal(byte_offset, false);
    }

    pub(crate) fn start_reading_from_internal(&mut self, byte_offset: Option<usize>, force_system: bool) {
        if self.book.is_none() {
            return;
        }
        self.ensure_page_current();

        if self.page_segments.is_empty() {
            if self.is_pdf_page_awaiting_ocr() {
                self.pending_read_after_ocr_page = Some(self.page_index);
                self.toast("正在后台识别本页扫描文字，完成后自动朗读");
                self.pump_pdf_ocr();
            } else {
                self.toast("本页没有可朗读的文字");
            }
            return;
        }

        let start_idx = match byte_offset {
            Some(off) => self.page_segments.iter().position(|s| off >= s.start && off < s.end)
                .or_else(|| self.page_segments.iter().position(|s| s.end > off))
                .unwrap_or(0),
            None => 0,
        };
        let items = self.build_speak_items_for_segments(start_idx, false);
        if items.is_empty() {
            self.toast("本页没有可朗读的内容");
            return;
        }
        self.execute_speak_items(items, None, Some(start_idx), force_system);
    }

    pub(crate) fn build_speak_items_for_segments(&self, start_idx: usize, _force_system: bool) -> Vec<SpeakItem> {
        let page_text = self.current_snap.as_ref().map(|s| s.text.clone()).unwrap_or_default();
        let multi = self.settings.multi_role;
        let global_speed = self.settings.speed_factor();
        let lang_tag = self.book_lang_tag();
        let fallback_lang = if lang_tag.starts_with("zh") { "zh-CN" } else { "en-US" }.to_string();
        let silent = self.force_silent_tts;

        self.page_segments[start_idx..]
            .iter()
            .filter_map(|seg| {
                let slice = page_text.get(seg.start..seg.end)?.to_string();
                let speaker = if multi { seg.speaker.clone() } else { NARRATOR.to_string() };
                let rc = self.role_configs.iter().find(|r| r.speaker == speaker).cloned()
                    .unwrap_or_else(|| self.role_configs.first().cloned().unwrap_or_else(|| RoleConfig::narrator(String::new(), "默认".into())));
                Some(SpeakItem {
                    text: slice,
                    speaker,
                    voice_id: if rc.voice_id.is_empty() { None } else { Some(rc.voice_id.clone()) },
                    fallback_lang: fallback_lang.clone(),
                    rate: (global_speed * (1.0 + rc.rate_delta)).clamp(0.45, 2.6),
                    pitch: rc.pitch,
                    volume: if silent { 0.0 } else { 1.0 },
                    post_delay: if multi && seg.is_dialogue { 0.09 } else { 0.14 },
                    global_start: seg.start,
                    global_end: seg.end,
                })
            })
            .collect()
    }

    pub(crate) fn is_pdf_page_awaiting_ocr(&self) -> bool {
        let Some(book) = &self.book else { return false };
        if book.format != BookFormat::Pdf || book.has_ocr_text(self.page_index) {
            return false;
        }
        self.current_snap.as_ref().map(|sn| sn.text.chars().filter(|c| c.is_alphanumeric()).count() < 10).unwrap_or(false)
    }

    pub(crate) fn execute_speak_items(&mut self, items: Vec<SpeakItem>, preview_title: Option<String>, page_seg_offset: Option<usize>, force_system: bool) {
        let is_page = preview_title.is_none();
        self.trans_speak_map.clear();
        self.trans_tts_session = false;
        self.inline_page_highlight = false;

        // 1. 在线 Edge 路径（默认，除非强制系统或调用方要求系统）
        if !force_system && self.settings.tts_mode == TtsMode::EdgeOnline {
            let cache_dir = self.data_dir.join("edge_tts_cache");
            if self.edge.is_none() {
                self.edge = EdgeTtsEngine::new(cache_dir).ok();
            }
            let lang = self.book_lang_tag();
            if let Some(edge) = &mut self.edge {
                let mut e_items = items.clone();
                for it in e_items.iter_mut() {
                    let need_map = match &it.voice_id {
                        Some(v) => !edge_voices::is_edge_voice(v),
                        None => true,
                    };
                    if need_map {
                        let vid = if it.speaker != NARRATOR {
                            edge_voices::edge_voice_for_speaker(&it.speaker, &lang).short_name.to_string()
                        } else if it.fallback_lang.starts_with("zh") {
                            "zh-CN-XiaoxiaoNeural".to_string()
                        } else if it.fallback_lang.starts_with("en") {
                            "en-US-AriaNeural".to_string()
                        } else {
                            edge_voices::edge_voice_for_speaker(&it.speaker, &lang).short_name.to_string()
                        };
                        it.voice_id = Some(vid);
                    }
                }
                match edge.speak(e_items) {
                    Ok(()) => {
                        if let Some(t) = &mut self.tts {
                            t.stop();
                        }
                        self.active_tts_is_edge = true;
                        self.finish_speak_start(is_page, preview_title, page_seg_offset);
                        return;
                    }
                    Err(e) => {
                        self.toast(format!("在线语音暂不可用，已改用系统语音（{e}）"));
                    }
                }
            } else {
                self.toast("在线语音线程不可用，已改用系统语音");
            }
        }

        // 2. 系统语音路径（系统模式 / 在线异常回退）
        if let Err(e) = self.ensure_tts() {
            self.tts_error = Some(e.clone());
            self.toast(format!("无法启动系统语音：{e}"));
            return;
        }
        // 若条目里是 Edge 声线 id（回退场景），映射回系统自然声线保证多角色仍有不同音色
        let has_edge_voice = items.iter().any(|it| it.voice_id.as_deref().map(edge_voices::is_edge_voice).unwrap_or(false));
        let mut sys_items = items;
        if has_edge_voice {
            let speakers: Vec<String> = sys_items.iter().map(|i| i.speaker.clone()).collect();
            let sys_cast = tts::auto_role_configs(&speakers, &self.book_lang_tag());
            for it in sys_items.iter_mut() {
                if it.voice_id.as_deref().map(edge_voices::is_edge_voice).unwrap_or(true) {
                    if let Some(sc) = sys_cast.iter().find(|c| c.speaker == it.speaker) {
                        it.voice_id = Some(sc.voice_id.clone());
                        
                    } else {
                        it.voice_id = None;
                    }
                }
            }
        }

        if let Some(t) = &mut self.tts {
            match t.speak(sys_items) {
                Ok(()) => {
                    if let Some(e) = &mut self.edge {
                        e.stop();
                    }
                    self.active_tts_is_edge = false;
                    self.finish_speak_start(is_page, preview_title, page_seg_offset);
                }
                Err(e) => {
                    self.tts_error = Some(e.clone());
                    self.toast(format!("朗读失败：{e}"));
                }
            }
        }
    }

    fn finish_speak_start(&mut self, is_page: bool, preview_title: Option<String>, page_seg_offset: Option<usize>) {
        self.tts_error = None;
        if is_page {
            self.reading_session = true;
            self.reading_page_index = self.page_index;
            self.tts_seg_offset = page_seg_offset.unwrap_or(0);
            self.last_page_read_finished = false;
            self.preview_label = None;
            self.selected_range = None;
            self.reset_sleep_timer();
            self.tts_snap = if self.active_tts_is_edge {
                self.edge.as_ref().map(|e| e.snapshot()).unwrap_or_default()
            } else {
                self.tts.as_ref().map(|t| t.snapshot()).unwrap_or_default()
            };
        } else {
            self.reading_session = false;
            self.preview_label = preview_title;
            self.tts_snap = if self.active_tts_is_edge {
                self.edge.as_ref().map(|e| e.snapshot()).unwrap_or_default()
            } else {
                self.tts.as_ref().map(|t| t.snapshot()).unwrap_or_default()
            };
        }
    }

    pub fn stop_reading(&mut self) {
        if let Some(t) = &mut self.tts {
            t.stop();
        }
        if let Some(e) = &mut self.edge {
            e.stop();
        }
        self.tts_snap = TtsSnapshot::default();
        self.reading_session = false;
        self.active_tts_is_edge = false;
        self.preview_label = None;
        self.role_reload_after = None;
        self.trans_speak_map.clear();
        self.trans_tts_session = false;
        self.inline_page_highlight = false;
    }

    pub fn preview_role(&mut self, speaker: &str) {
        if self.book.is_none() {
            return;
        }
        self.ensure_page_current();
        if let Err(e) = self.ensure_tts() {
            self.toast(format!("语音不可用：{e}"));
            return;
        }
        let sample_line = self
            .page_segments
            .iter()
            .find(|s| s.speaker == speaker && (s.is_dialogue || speaker == NARRATOR))
            .and_then(|s| self.current_snap.as_ref()?.text.get(s.start..s.end))
            .map(|t| {
                t.trim_matches(|c: char| matches!(c, '「' | '」' | '“' | '”' | '"' | '‘' | '’')).trim().to_string()
            })
            .filter(|t| t.chars().count() >= 4)
            .unwrap_or_else(|| {
                if self.book_lang_tag().starts_with("zh") {
                    format!("我是{speaker}，很高兴与你一起读这一页。")
                } else {
                    "Let us read this story together, one voice at a time.".to_string()
                }
            });

        let rc = self.role_configs.iter().find(|r| r.speaker == speaker).cloned()
            .unwrap_or_else(|| RoleConfig::narrator(String::new(), "默认".into()));
        let fallback_lang = if rc.voice_id.is_empty() || edge_voices::is_edge_voice(&rc.voice_id) {
            if self.book_lang_tag().starts_with("zh") { "zh-CN" } else { "en-US" }.to_string()
        } else {
            tts::voice_language_for(&rc.voice_id, &self.book_lang_tag())
        };
        let item = SpeakItem {
            text: sample_line,
            speaker: speaker.to_string(),
            voice_id: if rc.voice_id.is_empty() { None } else { Some(rc.voice_id) },
            fallback_lang,
            rate: (self.settings.speed_factor() * (1.0 + rc.rate_delta)).clamp(0.5, 2.4),
            pitch: rc.pitch,
            volume: if self.force_silent_tts { 0.0 } else { 1.0 },
            post_delay: 0.05,
            global_start: 0,
            global_end: 0,
        };
        let title = format!("试听角色 · {speaker}");
        self.execute_speak_items(vec![item], Some(title), None, false);
    }

    fn translated_voice_and_lang(&self) -> (Option<String>, String) {
        let tgt = self.settings.translate.target_lang.clone();
        let (prefix, fallback_lang) = if tgt.starts_with("zh-Hant") {
            ("zh", "zh-TW")
        } else if tgt.starts_with("zh") {
            ("zh", "zh-CN")
        } else if tgt.starts_with("ja") {
            ("ja", "ja-JP")
        } else {
            ("en", "en-US")
        };
        let voice_id = if self.settings.tts_mode == TtsMode::EdgeOnline {
            let vid = match prefix {
                "zh" if tgt.starts_with("zh-Hant") => "zh-TW-HsiaoChenNeural",
                "zh" => "zh-CN-XiaoxiaoNeural",
                "ja" => "ja-JP-NanamiNeural",
                _ => "en-US-AriaNeural",
            };
            Some(vid.to_string())
        } else {
            curated_voices_from_list(prefix, &self.voices_cache).into_iter().next().map(|v| v.id)
        };
        (voice_id, fallback_lang.to_string())
    }

    fn make_translated_item(&self, text: String, gs: usize, voice_id: &Option<String>, fallback_lang: &str) -> SpeakItem {
        let ge = gs + text.len();
        SpeakItem {
            text,
            speaker: NARRATOR.to_string(),
            voice_id: voice_id.clone(),
            fallback_lang: fallback_lang.to_string(),
            rate: self.settings.speed_factor().clamp(0.6, 2.2),
            pitch: 1.0,
            volume: if self.force_silent_tts { 0.0 } else { 1.0 },
            post_delay: 0.08,
            global_start: gs,
            global_end: ge,
        }
    }

    pub fn speak_translated_text(&mut self, text: &str) {
        self.speak_translated_key(text, self.focus_trans_key.clone());
    }

    /// 朗读译文（单段）并启用译文文字内部的实时逐词高亮（映射到对应原文段 key 所在行）
    pub fn speak_translated_key(&mut self, text: &str, key: Option<TransKey>) {
        let t = text.trim().to_string();
        if t.is_empty() {
            return;
        }
        if self.settings.tts_mode != TtsMode::EdgeOnline {
            let _ = self.ensure_tts();
        }
        let (voice_id, fallback_lang) = self.translated_voice_and_lang();
        let item = self.make_translated_item(t.clone(), 0, &voice_id, &fallback_lang);
        let len = item.text.len();
        self.execute_speak_items(vec![item], Some("朗读译文".to_string()), None, false);
        if let Some(k) = key {
            self.trans_speak_map = vec![TransSpeakMap { global_range: (0, len), text: t, key: k }];
        }
    }

    /// 连读整页已翻译完成的段落，逐段/逐词实时高亮右栏译文，开启 auto_next_page 时自动翻页续读译文
    pub fn start_reading_page_translation(&mut self) {
        if self.book.is_none() {
            return;
        }
        self.ensure_page_current();
        if self.settings.tts_mode != TtsMode::EdgeOnline {
            let _ = self.ensure_tts();
        }
        let (voice_id, fallback_lang) = self.translated_voice_and_lang();
        let mut items: Vec<SpeakItem> = Vec::new();
        let mut maps: Vec<TransSpeakMap> = Vec::new();
        let mut cursor = 0usize;
        if let Some(snap) = &self.current_snap {
            for p in &snap.paras {
                if snap.text.get(p.start..p.end).map(|s| s.trim().chars().count() < 2).unwrap_or(true) {
                    continue;
                }
                let key = TransKey {
                    target_lang: self.settings.translate.target_lang.clone(),
                    page: self.page_index,
                    start: p.start,
                    end: p.end,
                };
                let Some(pair) = self.tr_results.get(&key) else { continue };
                if pair.error.is_some() {
                    continue;
                }
                let t = pair.translated.trim().to_string();
                if t.is_empty() {
                    continue;
                }
                let item = self.make_translated_item(t.clone(), cursor, &voice_id, &fallback_lang);
                let gs = item.global_start;
                let ge = item.global_end;
                cursor = ge + 4;
                items.push(item);
                maps.push(TransSpeakMap { global_range: (gs, ge), text: t, key });
            }
        }
        if items.is_empty() {
            self.translate_whole_page_compare();
            self.toast("本页译文还没准备好，已先开始整页翻译；译完后再点「连读译文」即可跟读高亮");
            return;
        }
        let p = self.page_index;
        self.execute_speak_items(items, Some("连读译文".to_string()), None, false);
        self.trans_speak_map = maps;
        self.trans_tts_session = true;
        self.trans_session_page = p;
        self.reading_page_index = p;
    }

    pub fn trans_row_is_playing(&self, key: &TransKey) -> bool {
        if !self.tts_snap.active {
            return false;
        }
        self.trans_speak_map.iter().any(|m| {
            &m.key == key && self.tts_snap.seg_global_range.map(|cs| {
                let a0 = m.global_range.0.max(cs.0);
                let b0 = m.global_range.1.min(cs.1);
                a0 < b0
            }).unwrap_or(false)
        })
    }

    /// 返回右栏 row_text 内当前正在朗读的词的局部字节区间（精确映射、严格字符边界安全）
    pub fn trans_highlight_word_for_row(&self, key: &TransKey, row_text: &str) -> Option<(usize, usize)> {
        if !self.tts_snap.active || !self.trans_row_is_playing(key) {
            return None;
        }
        let (ws, we) = self.tts_snap.word_global_range?;
        let m = self.trans_speak_map.iter().find(|m| &m.key == key)?;
        let a0 = ws.max(m.global_range.0);
        let b0 = we.min(m.global_range.1);
        if b0 <= a0 {
            return None;
        }
        map_local_word_into_row(&m.text, a0 - m.global_range.0, b0 - m.global_range.0, row_text)
    }

    fn reset_sleep_timer(&mut self) {
        let mins = SLEEP_OPTIONS[self.sleep_idx.min(SLEEP_OPTIONS.len() - 1)].0;
        self.sleep_deadline = if mins == 0 { None } else { Some(Instant::now() + Duration::from_secs(mins as u64 * 60)) };
    }

    pub fn set_sleep_option(&mut self, idx: usize) {
        self.sleep_idx = idx.min(SLEEP_OPTIONS.len() - 1);
        self.reset_sleep_timer();
    }

    pub fn current_active_word_range(&self) -> Option<(usize, usize)> {
        if (self.reading_session && self.reading_page_index == self.page_index)
            || (self.inline_page_highlight && self.tts_snap.active && self.reading_page_index == self.page_index)
        {
            self.tts_snap.word_global_range
        } else {
            None
        }
    }

    pub fn current_active_seg_range(&self) -> Option<(usize, usize)> {
        if (self.reading_session && self.reading_page_index == self.page_index)
            || (self.inline_page_highlight && self.tts_snap.active && self.reading_page_index == self.page_index)
        {
            self.tts_snap.seg_global_range
        } else {
            None
        }
    }

    pub fn set_multi_role(&mut self, on: bool) {
        if self.settings.multi_role == on {
            return;
        }
        self.push_voice_undo();
        let cur_off = self.tts_snap.seg_global_range.map(|(s, _)| s);
        let was_active = self.reading_session && self.tts_snap.active && !self.tts_snap.paused;
        self.settings.multi_role = on;
        self.dirty_cast = true;
        self.save_settings_now();
        self.ensure_page_current();
        if was_active {
            self.start_reading_from(cur_off);
        }
    }

    pub fn handle_dropped_files(&mut self, paths: &[PathBuf]) {
        for p in paths {
            if BookFormat::from_path(p).is_some() {
                if let Err(e) = self.open_book(p) {
                    self.open_error = Some(e);
                }
                break;
            } else {
                self.toast("拖入的文件不是 PDF 或 EPUB");
            }
        }
    }

    pub fn save_progress_now(&mut self) {
        let Some(session) = &self.book else { return };
        let Some(id) = self.current_entry_id() else { return };
        let page = self.page_index;
        let pc = session.page_count();
        let (ch, bi, boff) = session.anchor_for_page(page);
        if let Some(e) = self.library.iter_mut().find(|e| e.id == id) {
            e.last_page = page;
            e.last_chapter = ch;
            e.last_block_index = bi;
            e.last_block_offset = boff;
            e.total_pages = pc;
            // 每次阅读位置更新都刷新最近阅读时间：合并时按最新阅读时间取胜，绝不取最大百分比覆盖回退
            e.last_opened = crate::persist::now_secs();
        }
        self.persist_dirty = true;
    }

    pub fn save_library_now(&self) {
        let _ = save_library(&self.data_dir, &self.library);
    }

    pub fn save_settings_now(&self) {
        let _ = save_settings(&self.data_dir, &self.settings);
    }

    pub fn close_cleanup(&mut self) {
        self.stop_reading();
        self.save_progress_now();
        self.save_library_now();
        self.save_settings_now();
    }
}

fn clean_subtitle_text(raw: &str) -> String {
    // 把 PDF 行内软换行合并：汉字之间去掉换行产生的缝隙，英文词之间换成空格
    let mut out = String::with_capacity(raw.len());
    let mut pending_ws_newline = false;
    let mut pending_ws = false;
    let mut prev_ch: Option<char> = None;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if ch == '\n' || ch == '\r' {
                pending_ws_newline = true;
            } else {
                pending_ws = true;
            }
            continue;
        }
        if pending_ws_newline || pending_ws {
            if !out.is_empty() {
                let is_cjk = |c: char| (c as u32) >= 0x2E80;
                if !(prev_ch.map(is_cjk).unwrap_or(false) && is_cjk(ch)) {
                    out.push(' ');
                }
            }
        }
        pending_ws = false;
        pending_ws_newline = false;
        out.push(ch);
        prev_ch = Some(ch);
    }
    out
}

/// 将一段被朗读文本中的局部字节区间 [ls, le) 映射到展示文本 row_text 中的精确字符边界位置
pub fn map_local_word_into_row(map_text: &str, ls: usize, le: usize, row_text: &str) -> Option<(usize, usize)> {
    if le <= ls || le > map_text.len() {
        return None;
    }
    if !map_text.is_char_boundary(ls) || !map_text.is_char_boundary(le) {
        return None;
    }
    let base = row_text.find(map_text).unwrap_or(0);
    let a = base + ls;
    let b = base + le;
    if b > row_text.len() || !row_text.is_char_boundary(a) || !row_text.is_char_boundary(b) {
        return None;
    }
    Some((a, b))
}


impl ReaderApp {
    /// PDF 原版缩放调整（25%–400%），记录变更时刻用于 140ms 停稳高清重绘
    pub fn adjust_pdf_zoom(&mut self, delta: f32) {
        self.pdf_zoom = (self.pdf_zoom + delta).clamp(0.25, 4.0);
        self.pdf_zoom_changed_at = Some(std::time::Instant::now());
    }

    pub fn reset_pdf_zoom(&mut self) {
        self.pdf_zoom = 1.0;
        self.pdf_zoom_changed_at = Some(std::time::Instant::now());
    }

    /// 切换专注模式：0 关闭 -> 1 周边淡化 -> 2 背景高亮 -> 0
    pub fn cycle_focus_mode(&mut self) {
        self.settings.focus_mode = (self.settings.focus_mode + 1) % 3;
        self.save_settings_now();
    }

    fn focused_paragraph_start_for_action(&self) -> Option<(usize, usize)> {
        let paras = &self.current_snap.as_ref()?.paras;
        if let Some((s, _)) = self.selected_range {
            if let Some(p) = paras.iter().find(|p| s >= p.start && s < p.end) {
                return Some((p.start, p.end));
            }
        }
        if let Some((as_s, _)) = self.current_active_seg_range() {
            if let Some(p) = paras.iter().find(|p| as_s >= p.start && as_s < p.end) {
                return Some((p.start, p.end));
            }
        }
        if let Some(a) = self.focus_para_anchor {
            if let Some(p) = paras.iter().find(|p| a >= p.start && a < p.end) {
                return Some((p.start, p.end));
            }
        }
        paras.iter().find(|p| !matches!(p.kind, crate::model::BlockKind::Heading(_))).map(|p| (p.start, p.end))
    }

    /// 按 3 或工具条按钮切换当前段的「一句一行」显示（不改源文本与字节偏移）
    pub fn toggle_sentence_split_focus(&mut self) {
        self.ensure_page_current();
        if let Some((ps, pe)) = self.focused_paragraph_start_for_action() {
            if self.sentence_split_paras.contains(&ps) {
                self.sentence_split_paras.remove(&ps);
                self.toast("已恢复整段显示");
            } else {
                self.sentence_split_paras.insert(ps);
                self.toast("当前段已按句拆行");
            }
            let _ = pe;
        }
    }

    /// 专注模式下 ↑ / ↓ 在当前页段落间移动聚焦位置
    pub fn move_focus_para(&mut self, dir: isize) {
        self.ensure_page_current();
        let Some(snap) = &self.current_snap else { return };
        let body: Vec<usize> = snap.paras.iter()
            .filter(|p| !matches!(p.kind, crate::model::BlockKind::Heading(_)) && p.end > p.start)
            .map(|p| p.start)
            .collect();
        if body.is_empty() { return; }
        let cur_idx = self.focus_para_anchor
            .and_then(|a| body.iter().position(|&s| s == a))
            .unwrap_or(0);
        let next_idx = ((cur_idx as isize + dir).max(0) as usize).min(body.len() - 1);
        let next_start = body[next_idx];
        self.focus_para_anchor = Some(next_start);
        self.reveal_para_start = Some(next_start);
    }
}


impl ReaderApp {
    pub(crate) fn push_voice_undo(&mut self) {
        let should_push = self.last_voice_edit_at.map(|t| t.elapsed() > Duration::from_millis(600)).unwrap_or(true)
            || self.voice_undo_stack.is_empty();
        if should_push {
            self.voice_undo_stack.push(VoiceSnapshot {
                multi_role: self.settings.multi_role,
                tts_mode: self.settings.tts_mode,
                role_configs: self.role_configs.clone(),
                role_voices: self.settings.role_voices.clone(),
            });
            while self.voice_undo_stack.len() > 10 {
                self.voice_undo_stack.remove(0);
            }
        }
        self.last_voice_edit_at = Some(Instant::now());
    }

    pub fn can_undo_voice_change(&self) -> bool {
        !self.voice_undo_stack.is_empty()
            && self.last_voice_edit_at.map(|t| t.elapsed() < Duration::from_secs(12)).unwrap_or(false)
    }

    pub fn undo_last_voice_change(&mut self) -> bool {
        let Some(snap) = self.voice_undo_stack.pop() else { return false };
        let cur_off = self.tts_snap.seg_global_range.map(|(s, _)| s);
        let was_active = self.reading_session && self.tts_snap.active && !self.tts_snap.paused && self.reading_page_index == self.page_index;
        self.stop_reading();
        self.settings.multi_role = snap.multi_role;
        self.settings.tts_mode = snap.tts_mode;
        self.role_configs = snap.role_configs;
        self.settings.role_voices = snap.role_voices;
        self.dirty_cast = true;
        self.ensure_page_current();
        self.save_settings_now();
        self.last_voice_edit_at = None;
        if was_active {
            self.start_reading_from(cur_off);
        }
        self.toast("已撤销配音修改");
        true
    }
}


impl ReaderApp {
    /// 把当前书会话的过滤结果缓存到 app（进设置页 book 置 None 后也能展示预览明细）
    pub fn capture_ad_filter_info(&mut self) {
        if let Some(b) = &self.book {
            self.last_ad_filter_info = (b.ad_filtered_count(), b.title.clone(), b.ad_filtered_samples());
        }
    }

    /// 过滤开关或自定义词变化时应用；未在书内时记录缓存已关闭提示，回到书内时 open_book 自动应用最新设置
    pub fn apply_ad_filter_now(&mut self) {
        if let Some(b) = &mut self.book {
            b.set_ad_filter(self.settings.ad_filter_enabled, self.settings.ad_custom_words.clone(), self.settings.font_size, self.settings.line_height_ratio);
            self.capture_ad_filter_info();
            self.selected_range = None;
            self.dirty_cast = true;
            self.dirty_page = true;
            self.ensure_page_current();
            self.save_progress_now();
        } else if !self.settings.ad_filter_enabled {
            self.last_ad_filter_info.0 = 0;
            self.last_ad_filter_info.2.clear();
        }
    }
}


impl ReaderApp {
    pub fn set_read_layout_mode(&mut self, mode: u8) {
        let m = mode.min(2);
        if self.settings.read_layout_mode == m {
            return;
        }
        self.settings.read_layout_mode = m;
        if m == 2 {
            // 连续滑动按一整章顺读：切到当前章起点，滚到底即本章读完
            if let Some(b) = &self.book {
                if let Some(first_p) = b.pages_of_chapter(self.page_index).first().copied() {
                    self.page_index = first_p;
                }
            }
        }
        self.page_compare = false;
        self.last_parallel_page = None;
        self.save_settings_now();
        self.selected_range = None;
        self.dirty_page = true;
        self.dirty_cast = true;
        self.ensure_page_current();
        self.toast(match m {
            1 => "阅读方式：双栏（左右两页同排，翻页一次两页）",
            2 => "阅读方式：连续滑动（滚轮顺读本章，底栏按章翻）",
            _ => "阅读方式：单页分页",
        });
    }

    pub fn cycle_read_layout_mode(&mut self) {
        let next = (self.settings.read_layout_mode + 1) % 3;
        self.set_read_layout_mode(next);
    }

    /// 底栏与键盘 ←/→ 使用的智能翻步：双栏一次两页，连续滑动按章跳，其余按一页
    fn eff_read_mode(&self) -> u8 {
        crate::reading_focus::effective_read_layout_mode(self.settings.read_layout_mode, self.last_viewport.0, self.show_left, false, self.page_compare, self.settings.font_size)
    }

    pub fn go_step_prev(&mut self) {
        let mode = self.eff_read_mode();
        if mode == 2 {
            if let Some(b) = &self.book {
                let (prev_t, _, has_prev, _) = b.chapter_step_targets(self.page_index);
                if has_prev {
                    self.go_to_page(prev_t, false);
                } else {
                    self.toast("已经是第一章");
                }
            }
        } else {
            let step = if mode == 1 { 2 } else { 1 };
            self.go_to_page(self.page_index.saturating_sub(step), false);
        }
    }

    pub fn go_step_next(&mut self) {
        let pc = self.page_count();
        if pc == 0 {
            return;
        }
        let mode = self.eff_read_mode();
        if mode == 2 {
            if let Some(b) = &self.book {
                let (_, next_t, _, has_next) = b.chapter_step_targets(self.page_index);
                if has_next {
                    self.go_to_page(next_t, false);
                } else {
                    self.toast("已经是最后一章");
                }
            }
        } else {
            let step = if mode == 1 { 2 } else { 1 };
            self.go_to_page((self.page_index + step).min(pc.saturating_sub(1)), false);
        }
    }

    pub fn page_turn_labels(&self) -> (&'static str, &'static str) {
        if self.eff_read_mode() == 2 {
            ("上一章", "下一章")
        } else {
            ("上一页", "下一页")
        }
    }

    pub fn set_inline_bilingual(&mut self, on: bool) {
        if self.settings.inline_bilingual == on && (!on || !self.page_compare) {
            return;
        }
        if on && self.page_compare {
            self.close_parallel_compare();
        }
        self.settings.inline_bilingual = on;
        self.last_parallel_page = None;
        self.save_settings_now();
        if on {
            self.toast("已开启内联双语：每段原文下直接跟译文");
            self.enqueue_parallel_page_quiet();
        } else {
            self.toast("已切回纯原文阅读");
        }
    }

    pub fn set_translation_view_mode(&mut self, mode_idx: usize) {
        match mode_idx {
            1 => self.set_inline_bilingual(true),
            2 => {
                self.set_inline_bilingual(false);
                self.translate_whole_page_compare();
            }
            _ => {
                if self.page_compare {
                    self.close_parallel_compare();
                }
                self.set_inline_bilingual(false);
            }
        }
    }

    pub fn translation_view_idx(&self) -> usize {
        if self.page_compare { 2 } else if self.settings.inline_bilingual { 1 } else { 0 }
    }
}


impl ReaderApp {
    /// 后台预渲染相邻页位图（仅 PDF 原版模式；主线程只投递有界任务，不阻塞）
    pub(crate) fn pump_pdf_prerender_and_request(&mut self) {
        // 1. 收割已完成的后台位图，只接受当前打开文件且代数匹配的结果（generation 隔离旧预取）
        while let Ok(done) = self.pdf_pre_rx.try_recv() {
            if done.generation != self.pdf_pre_generation {
                continue;
            }
            let cur_w = self.last_pdf_pre_w_px;
            if cur_w == 0 {
                continue;
            }
            let b1 = ((done.target_w_px.max(64) + 23) / 48) * 48;
            let b2 = ((cur_w.max(64) + 23) / 48) * 48;
            if b1 != b2 {
                continue;
            }
            if let Some(bmp) = done.bitmap {
                if let Some(session) = &mut self.book {
                    if session.path == done.path {
                        session.insert_prerendered_pdf_bitmap(done.page, cur_w, bmp, self.page_index);
                    }
                }
            }
        }

        // 2. 投递相邻页预渲染（前 1 后 1 后 2），已在缓存或已投递过的跳过
        if self.settings.pdf_text_mode || self.page_compare || self.settings.read_layout_mode != 0 {
            return;
        }
        let page = self.page_index;
        let pc = self.page_count();
        let tw = self.last_pdf_pre_w_px;
        if pc == 0 || tw < 64 {
            return;
        }
        let bucket_w = ((tw.max(64) + 23) / 48) * 48;
        let path = match &self.book {
            Some(s) if s.format == crate::model::BookFormat::Pdf => s.path.clone(),
            _ => return,
        };
        if self.pdf_pre_requested.len() > 64 {
            self.pdf_pre_requested.clear();
        }
        let candidates = [page + 1, page.wrapping_sub(1), page + 2, page.wrapping_sub(2)];
        for p in candidates {
            if p >= pc || p == page {
                continue;
            }
            if self.book.as_ref().map(|s| s.pdf_bitmap_is_cached(p, tw)).unwrap_or(false) {
                continue;
            }
            if self.pdf_pre_requested.contains(&(p, bucket_w)) {
                continue;
            }
            let job = crate::pdf_prerender_bg::PdfPreJob { path: path.clone(), page: p, target_w_px: tw, generation: self.pdf_pre_generation };
            if self.pdf_pre_tx.try_send(job).is_ok() {
                self.pdf_pre_requested.insert((p, bucket_w));
            }
        }
    }
}


impl ReaderApp {
    pub fn set_reading_font(&mut self, family_key: &str) {
        // 支持内置短 key、空串（默认），以及任意系统已安装的字体家族名
        let trimmed = family_key.trim();
        let valid_custom = crate::system_fonts::is_valid_font_family_name(trimmed);
        let known_short = crate::theme::READING_FONT_OPTIONS.iter().any(|(k, _, _)| *k == trimmed);
        let key = if trimmed.is_empty() || known_short || valid_custom { trimmed } else { "" };
        let is_pdf_orig = self.book.as_ref().map(|b| b.format == crate::model::BookFormat::Pdf).unwrap_or(false) && !self.settings.pdf_text_mode;
        let switch_to_text = !key.is_empty() && is_pdf_orig;
        let changed = self.settings.font_family != key;
        if !changed && !switch_to_text {
            return;
        }
        self.settings.font_family = key.to_string();
        if switch_to_text {
            self.settings.pdf_text_mode = true;
        }
        self.save_settings_now();
        self.dirty_page = true;
        self.dirty_cast = true;
        self.ensure_page_current();
        if switch_to_text {
            self.toast(&format!("PDF 原版字形固定，已切到文本模式应用「{}」（点顶栏「原版」可切回）", crate::theme::font_label_for_key(key)));
        }
    }

    pub fn adjust_reading_font_size(&mut self, delta: f32) {
        let is_pdf_orig = self.book.as_ref().map(|b| b.format == crate::model::BookFormat::Pdf).unwrap_or(false) && !self.settings.pdf_text_mode;
        let new_fs = (self.settings.font_size + delta).clamp(13.0, 32.0);
        if !is_pdf_orig && (self.settings.font_size - new_fs).abs() < 0.01 {
            return;
        }
        self.settings.font_size = new_fs;
        if is_pdf_orig {
            self.settings.pdf_text_mode = true;
            self.toast("PDF 原版字号固定，已切到文本模式调整字号（点顶栏「原版」可切回）");
        }
        self.save_settings_now();
        self.dirty_page = true;
        self.dirty_cast = true;
        self.ensure_page_current();
    }
}
