//! 借鉴 Torto 设计理念（独立实现、不抄代码）的集成测试：API Key 不上云、最新时间戳进度合并与删除墓碑、
//! 自动预取静默与旧页取消、暂存原子发布与源指纹防过期、专注淡化与一句一行像素验证、脚注就地卡片、PDF 缩放范围。

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::external_sync::ExternalSyncStore;
use crate::icloud_store;
use crate::persist::{self, LibraryEntry, Settings};
use crate::preview::HeadlessUi;
use crate::reading_focus::pdf_render_width;
use crate::state::{ReaderApp, TransPair};
use crate::state::TransKey;

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fxr_borrow_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn sample_entry(id: &str, page: usize, opened: u64) -> LibraryEntry {
    LibraryEntry {
        id: id.to_string(),
        path: PathBuf::from(format!("/tmp/nonexistent_{id}.pdf")),
        title: format!("Book {id}"),
        author: "作者".into(),
        format: crate::model::BookFormat::Pdf,
        last_page: page,
        last_chapter: 0,
        last_block_index: 0,
        last_block_offset: 0,
        total_pages: 100,
        bookmarks: Vec::new(),
        cover_png: None,
        added_at: opened,
        last_opened: opened,
    }
}

#[test]
fn api_key_never_written_to_local_or_cloud_settings_and_migrates() {
    let dir = temp_dir("key_iso");
    let cloud = temp_dir("key_cloud");

    // 1) 新写 settings：本地 settings.json 不含 Key，credentials.json 含 Key 且 load 读回
    let mut s = Settings::default();
    s.translate.api_key = "sk-local-only-999".into();
    persist::save_settings(&dir, &s).unwrap();
    let local_txt = fs::read_to_string(dir.join("settings.json")).unwrap();
    assert!(!local_txt.contains("sk-local-only-999"), "本地 settings.json 不得写入 API Key");
    let cred_txt = fs::read_to_string(dir.join("credentials.json")).unwrap();
    assert!(cred_txt.contains("sk-local-only-999"));
    assert_eq!(persist::load_settings(&dir).translate.api_key, "sk-local-only-999");

    // 2) 开启 iCloud：云端 settings.json 也不含 API Key
    icloud_store::enable_icloud_sync_with_root(&dir, &cloud, false).unwrap();
    let cloud_txt = fs::read_to_string(cloud.join("settings.json")).unwrap();
    assert!(!cloud_txt.contains("sk-local-only-999"), "iCloud settings.json 绝不能把 API Key 带上云");

    // 3) 云端配置被另一台机器改写（无 Key）后本地加载，API Key 仍从本机凭据取回
    let mut cloud_s: Settings = serde_json::from_str(&cloud_txt).unwrap();
    cloud_s.font_size = 21.0;
    fs::write(cloud.join("settings.json"), serde_json::to_string(&cloud_s).unwrap()).unwrap();
    let loaded = persist::load_settings(&dir);
    assert_eq!(loaded.translate.api_key, "sk-local-only-999");
    assert!((loaded.font_size - 21.0).abs() < 0.01);

    // 4) 旧版明文 settings.json 迁移到 credentials.json 并清除原明文
    let dir2 = temp_dir("key_legacy");
    let mut legacy = Settings::default();
    legacy.translate.api_key = "sk-legacy-plain".into();
    fs::write(dir2.join("settings.json"), serde_json::to_string(&legacy).unwrap()).unwrap();
    assert_eq!(persist::load_settings(&dir2).translate.api_key, "sk-legacy-plain");
    let migrated_txt = fs::read_to_string(dir2.join("settings.json")).unwrap();
    assert!(!migrated_txt.contains("sk-legacy-plain"), "旧明文 Key 应迁移后从 settings.json 抹掉");
    assert_eq!(persist::load_settings(&dir2).translate.api_key, "sk-legacy-plain");

    // 5) 清空 API Key 后重新加载仍为空（不被旧凭据复活）
    let mut cleared = persist::load_settings(&dir);
    cleared.translate.api_key.clear();
    persist::save_settings(&dir, &cleared).unwrap();
    assert_eq!(persist::load_settings(&dir).translate.api_key, "");

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&cloud);
    let _ = fs::remove_dir_all(&dir2);
}

#[test]
fn progress_uses_latest_read_time_and_tombstones_block_resurrection() {
    let older_high = sample_entry("b1", 80, 1_000);
    let newer_back = sample_entry("b1", 12, 2_000); // 用户后来往回翻到第 12 页继续读
    let merged = icloud_store::merge_libraries(&[older_high], &[newer_back]);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].last_page, 12, "进度应按最新阅读时间取胜，绝不能取最大百分比覆盖往回翻");

    let dir = temp_dir("tomb_e2e");
    let s = Settings::default();
    persist::save_settings(&dir, &s).unwrap();
    crate::tombstones::record_note_deleted(&dir, "note_del_1").unwrap();
    let mut store = ExternalSyncStore::default();
    let mut n = crate::external_sync::ExternalNote {
        id: "note_del_1".into(), source: crate::external_sync::SyncSource::AppleBooks,
        external_book_id: "b".into(), book_title: "书".into(), chapter: "".into(), text: "被删的划线".into(),
        note: "".into(), color_idx: 1, kind_label: "划线".into(), date_str: "".into(), sort_ts: 5,
    };
    store.notes.push(n.clone());
    crate::external_sync::save_store(&dir, &store).unwrap();
    let loaded = crate::external_sync::load_store(&dir);
    assert!(loaded.notes.iter().all(|x| x.id != "note_del_1"), "被墓碑记录的笔记保存与重读后都不应复活");

    n.id = "note_keep_2".into();
    store.notes.push(n);
    crate::external_sync::save_store(&dir, &store).unwrap();
    let loaded2 = crate::external_sync::load_store(&dir);
    assert!(loaded2.notes.iter().any(|x| x.id == "note_keep_2"));

    // 书签删除墓碑：toggle 删除后重读消失，重新添加后墓碑清除
    let book_dir = temp_dir("bm_tomb_app");
    let mut app = ReaderApp::new(book_dir.clone(), true, None);
    app.force_silent_tts = true;
    app.page_index = 3;
    app.toggle_bookmark_current_page(); // 添加
    assert!(app.library.iter().any(|e| e.bookmarks.iter().any(|b| b.page == 3)));
    app.toggle_bookmark_current_page(); // 删除 -> 写墓碑
    let reloaded = persist::load_library(&book_dir);
    assert!(reloaded.iter().all(|e| e.bookmarks.iter().all(|b| b.page != 3)), "已删书签重读后不复活");
    app.toggle_bookmark_current_page(); // 重新添加 -> 清墓碑
    assert!(persist::load_library(&book_dir).iter().any(|e| e.bookmarks.iter().any(|b| b.page == 3)));

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&book_dir);
}

#[test]
fn auto_prefetch_is_silent_and_cancels_stale_page_jobs() {
    let dir = temp_dir("prefetch");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.ensure_page_current();
    assert!(app.book.is_some());
    app.show_right = false;
    app.settings.show_right_panel = false;
    app.focus_trans_key = None;

    // 自动预取投递后：不抢 focus_trans_key、不强开右侧翻译面板
    app.page_compare = true;
    app.enqueue_parallel_page_now();
    assert!(app.focus_trans_key.is_none(), "后台自动预取绝不能覆盖用户焦点 focus_trans_key");
    assert!(!app.show_right, "后台自动预取绝不能强开右侧翻译面板");

    // 手动投递一个非自动任务并伪造 pending 证明自动预取不会误删用户手动任务
    let old_page = app.page_index;
    let manual_key = TransKey { target_lang: "en".into(), page: old_page, start: 999_900, end: 999_910 };
    app.tr_pending.insert(999_888, manual_key);
    app.tr_cancels.insert(999_888, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));

    // 用真实键盘右键翻页切到新页（与生产 handle_shortcuts 同一入口）
    let mut h = HeadlessUi::new(1360.0, 880.0, 1.0);
    h.step(&mut app, 5, 16);
    if app.page_count() > 1 {
        h.press_key(&mut app, cpui::Key::Right);
        assert_ne!(app.page_index, old_page, "键盘右键应真实切到下一页");
        let auto_reqs_before: Vec<u64> = app.tr_auto_prefetch.keys().copied().collect();
        if !auto_reqs_before.is_empty() {
            app.enqueue_parallel_page_now();
            for rid in auto_reqs_before {
                assert!(!app.tr_pending.contains_key(&rid), "切页后旧页自动预取 pending 应立即取消释放 rid={rid} cur_page={} old_page={} in_auto={:?} cur_snap_pg={:?} all_auto={:?} pending_keys={:?}",
                    app.page_index, old_page, app.tr_auto_prefetch.get(&rid), app.current_snap.as_ref().map(|x| x.page_index), app.tr_auto_prefetch, app.tr_pending.keys().collect::<Vec<_>>());
            }
            assert!(app.tr_pending.contains_key(&999_888), "用户手动发起的任务不能被预取清理误杀");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn staged_translation_atomic_publish_and_offscreen_immediate_cache() {
    let dir = temp_dir("staged");
    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    let mk = |_page: usize, text: &str| TransPair {
        source: "src".into(), translated: text.to_string(), provider: "t".into(), from_cache: false, error: None,
    };
    let k_cur = TransKey { target_lang: "en".into(), page: 5, start: 0, end: 10 };
    let k_off = TransKey { target_lang: "en".into(), page: 9, start: 0, end: 10 };
    app.tr_staged.insert(k_cur.clone(), mk(5, "当前页译文"));
    app.tr_staged.insert(k_off.clone(), mk(9, "离屏缓存译文"));
    app.page_index = 5;
    app.selection_changed_at = Some(Instant::now()); // 刚点击选区

    app.flush_staged_translations();
    assert!(!app.tr_results.contains_key(&k_cur), "刚点选文字 250ms 内当前页译文应暂存不立刻撑高跳行");
    assert!(app.tr_results.contains_key(&k_off), "离屏已完成译文应立即入缓存复用");
    assert!(app.is_translating_key(&k_cur), "暂存等待上屏期间仍保持翻译中状态避免 spinner 闪烁消失");

    // 选区稳定超过 250ms -> 一次性批量提交
    app.selection_changed_at = Some(Instant::now() - Duration::from_millis(400));
    app.flush_staged_translations();
    assert!(app.tr_results.contains_key(&k_cur));
    assert!(app.tr_staged.is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ui_focus_mode_dims_non_focus_and_sentence_split_and_toolbar_render() {
    let dir = temp_dir("focus_ui");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.settings.pdf_text_mode = true;
    app.page_compare = false;
    app.show_left = false;
    app.show_right = false;
    app.ensure_page_current();
    assert!(app.current_snap.as_ref().map(|s| s.paras.len() >= 2).unwrap_or(false));

    let mut h = HeadlessUi::new(1280.0, 880.0, 1.0);
    h.step(&mut app, 5, 20);

    // 找一个非聚焦段的文本块位置：默认聚焦第一段正文，所以测最后一段的暗像素
    app.settings.focus_mode = 0;
    h.step(&mut app, 4, 20);
    let para2_val = {
        let snap = app.current_snap.as_ref().unwrap();
        let p = snap.paras.iter().filter(|p| !matches!(p.kind, crate::model::BlockKind::Heading(_))).last().unwrap();
        let txt = snap.text[p.start..p.end].to_string();
        let tree = h.ctx.accessibility();
        tree.nodes.iter().find_map(|(_, n)| {
            if n.value().map(|v| v.contains(txt.chars().take(10).collect::<String>().as_str())).unwrap_or(false)
                || n.label().map(|v| v.contains(&txt.chars().take(6).collect::<String>())).unwrap_or(false)
            {
                n.bounds()
            } else { None }
        })
    };

    // 开启周边淡化后同一页面非聚焦段暗色像素应显著减少（淡灰字在暗像素阈值下大量减少）
    app.settings.focus_mode = 1;
    h.step(&mut app, 4, 20);
    let _normal_dark = count_dark_in_page_region(&h, &app, 0.45, 0.75);
    h.step(&mut app, 2, 20);
    let _ = para2_val;
    let dim_dark = count_dark_in_page_region(&h, &app, 0.45, 0.75);
    println!("[focus dim] region normal_dark~ vs dim_dark={dim_dark} (normal sampled next)");
    app.settings.focus_mode = 0;
    h.step(&mut app, 4, 20);
    let normal_dark2 = count_dark_in_page_region(&h, &app, 0.45, 0.75);
    println!("[focus dim] normal_dark2={normal_dark2} dim_dark={dim_dark}");
    assert!(normal_dark2 > 100, "正常模式正文区域应有足够文本像素");
    assert!(dim_dark < normal_dark2 * 8 / 10, "周边淡化模式下非聚焦段暗像素应明显减少：正常 {normal_dark2} vs 淡化 {dim_dark}");

    // 选中一句 -> 轻工具条「一句一行」出现且可点击，点后该段拆成多行显示
    let first_p_start = {
        let snap = app.current_snap.as_ref().unwrap();
        let p = snap.paras.iter().find(|p| !matches!(p.kind, crate::model::BlockKind::Heading(_)) && p.end > p.start).unwrap();
        (p.start, p.end)
    };
    app.select_range(first_p_start.0, first_p_start.1);
    h.step(&mut app, 5, 20);
    assert!(h.has_label("一句一行"), "选中段应出现「一句一行」工具按钮");
    assert!(h.click_label(&mut app, "一句一行", true), "点「一句一行」按钮可触发拆句");
    h.step(&mut app, 5, 20);
    assert!(app.sentence_split_paras.contains(&first_p_start.0));
    assert!(h.has_label("合并段落"), "已拆句段工具按钮变为「合并段落」");

    let _ = fs::remove_dir_all(&dir);
}

fn count_dark_in_page_region(h: &HeadlessUi, app: &ReaderApp, y_from_frac: f32, y_to_frac: f32) -> u32 {
    // 先 step 一帧由调用方保证；统计中栏非首段文本区域暗色像素
    let win_h = app.last_viewport.1.max(1.0);
    let y0 = (win_h * y_from_frac) as usize;
    let y1 = (win_h * y_to_frac) as usize;
    let snap = h.target.snapshot();
    let scale_y = snap.height as f32 / win_h.max(1.0);
    let scale_x = snap.width as f32 / app.last_viewport.0.max(1.0);
    let x0 = (app.last_viewport.0 * 0.2) as f32 * scale_x;
    let x1 = (app.last_viewport.0 * 0.7) as f32 * scale_x;
    let mut dark = 0u32;
    for y in (y0 as f32 * scale_y) as usize..(y1 as f32 * scale_y) as usize {
        if y >= snap.height as usize { break; }
        for x in x0 as usize..(x1 as usize).min(snap.width as usize) {
            let px = snap.pixels[y * snap.width as usize + x];
            let r = (px >> 16) & 0xFF;
            let g = (px >> 8) & 0xFF;
            let b = px & 0xFF;
            // 只统计深色文字像素（排除暖色高亮背景）
            if r < 120 && g < 120 && b < 120 {
                dark += 1;
            }
        }
    }
    dark
}

#[test]
fn ui_reference_note_card_renders_inline_without_page_jump() {
    let dir = temp_dir("ref_note_ui");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.settings.pdf_text_mode = true;
    app.page_compare = false;
    app.show_left = false;
    app.show_right = false;
    app.ensure_page_current();
    let mut h = HeadlessUi::new(1280.0, 880.0, 1.0);
    h.step(&mut app, 6, 20); // 先完成首次布局分页，避免下一帧 relayout 覆盖测试快照

    // 用真实段落结构克隆改造当前页快照为含 [1] 引用与底部注释行的页面
    let orig_page = app.page_index;
    {
        let snap = app.current_snap.as_mut().unwrap();
        let proto = snap.paras.iter().find(|p| matches!(p.kind, crate::model::BlockKind::Paragraph | crate::model::BlockKind::Quote)).cloned().unwrap_or_else(|| snap.paras[0].clone());
        let a = "用户选中这句包含引用 [1] 需要看注释。";
        let b = "中间另一句正常正文。";
        let c = "[1] Koltringer and Grechenig 2004 comparison study full citation text.";
        let mut text = String::new();
        let mut paras = Vec::new();
        for piece in [a, b, c] {
            text.push_str(piece);
            let st = text.len() - piece.len();
            let mut p = proto.clone();
            p.kind = crate::model::BlockKind::Paragraph;
            p.start = st;
            p.end = text.len();
            paras.push(p);
            text.push_str("\n\n");
        }
        snap.text = text;
        snap.paras = paras;
    }
    app.dirty_page = false;
    app.dirty_cast = true;
    app.select_range(0, "用户选中这句包含引用 [1] 需要看注释。".len());
    h.step(&mut app, 5, 20);
    assert_eq!(app.page_index, orig_page, "脚注就地预览绝不跳页");
    assert!(h.has_label("Koltringer"), "选中含 [1] 的句子后应就地出现注释卡内容");
    assert!(h.has_label("注释"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pdf_zoom_range_and_quiet_width_policy() {
    let dir = temp_dir("pdf_zoom");
    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.adjust_pdf_zoom(10.0);
    assert!((app.pdf_zoom - 4.0).abs() < 1e-4, "PDF 放大上限放宽到 400%");
    assert!(app.pdf_zoom_changed_at.is_some());
    app.adjust_pdf_zoom(-20.0);
    assert!((app.pdf_zoom - 0.25).abs() < 1e-4, "PDF 缩小下限放宽到 25%");
    app.reset_pdf_zoom();
    assert!((app.pdf_zoom - 1.0).abs() < 1e-4);
    assert_eq!(pdf_render_width(500.0, true), 1000, "停稳后精确 2x 像素宽度");
    assert!(pdf_render_width(500.0, false) % 96 == 0, "手势中按 96px 步进桶减少抖动");
    let _ = fs::remove_dir_all(&dir);
}
