//! 排版居中与图标化、书架删除与墓碑撤销、系统任意字体应用的像素与状态集成测试。

use std::fs;
use std::path::PathBuf;

use crate::preview::HeadlessUi;
use crate::state::ReaderApp;

fn tdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fxr_ux_polish_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn has_btn(h: &HeadlessUi, lbl: &str) -> bool {
    h.ctx.accessibility().nodes.iter().any(|(_, n)| format!("{:?}", n.role()) == "Button" && n.label() == Some(lbl))
}

fn btn_center(h: &HeadlessUi, lbl: &str) -> (f64, f64, f64, f64) {
    h.ctx.accessibility().nodes.iter().find_map(|(_, n)| {
        if format!("{:?}", n.role()) == "Button" && n.label() == Some(lbl) {
            n.bounds().map(|b| (b.x0, b.y0, b.x1, b.y1))
        } else { None }
    }).unwrap_or_else(|| panic!("找不到按钮 {lbl}"))
}

#[test]
fn layout_panel_rows_are_equal_width_and_aligned_right_edges() {
    let dir = tdir("layout_align");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.show_left = true;
    let mut h = HeadlessUi::new(1360.0, 900.0, 1.0);
    h.step(&mut app, 5, 20);

    assert!(h.click_label(&mut app, "排版", true));
    h.step(&mut app, 4, 20);
    assert_eq!(app.bubble_kind, 3);
    for lbl in ["分页", "双栏", "滑动", "关闭", "周边淡化", "高亮", "暖纸", "白纸", "护眼", "墨夜"] {
        assert!(has_btn(&h, lbl), "排版面板应有 {lbl} 按钮");
    }
    // 分页/双栏/滑动三按钮必须精确等宽
    let (p0, _, p1, _) = btn_center(&h, "分页");
    let (c0, _, c1, _) = btn_center(&h, "双栏");
    let (s0, _, s1, _) = btn_center(&h, "滑动");
    assert!((p1 - p0 - (c1 - c0)).abs() < 2.0, "分页与双栏按钮必须等宽：{} vs {}", p1 - p0, c1 - c0);
    assert!((c1 - c0 - (s1 - s0)).abs() < 2.0, "双栏与滑动按钮必须等宽");
    // 各分组行最右按钮右边缘必须对齐（不左偏留白）：滑动/高亮/墨夜最右 x1 差 < 3pt
    assert!((s1 - btn_center(&h, "高亮").2).abs() < 3.0, "方式行与专注行最右边缘应齐平：{s1} vs {}", btn_center(&h, "高亮").2);
    assert!((s1 - btn_center(&h, "墨夜").2).abs() < 3.0, "方式行与纸张行最右边缘应齐平：{s1} vs {}", btn_center(&h, "墨夜").2);

    // 气泡内容相对底部工具条胶囊居中：胶囊中心 x 与「排版」所在气泡标题「收起」按钮横向区域核对（气泡在胶囊中心正上方）
    let pill_rect = app.toolbar_pill_rect.expect("记录胶囊整体矩形");
    let bp = app.bubble_panel_rect.expect("记录气泡矩形");
    let bp_mid = (bp.x + bp.w / 2.0) as f64;
    let pill_mid = (pill_rect.x + pill_rect.w / 2.0) as f64;
    assert!((bp_mid - pill_mid).abs() < 2.0, "气泡横向中心应与工具条胶囊中心对齐：{bp_mid} vs {pill_mid}");

    // 展开系统字体选择器（验证支持选择系统已安装其它字体）
    assert!(h.click_label(&mut app, "系统字体", true));
    h.step(&mut app, 4, 20);
    assert!(app.font_picker_open);
    assert!(h.has_label("共匹配"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn shelf_remove_undo_tombstone_and_disk_safety() {
    let dir = tdir("shelf_del");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;

    // 构造两本真实临时文件并导入书架（拷贝样本 epub 作为真实存在的磁盘文件）
    let samples_dir = PathBuf::from("/Users/fitz.yyf/Library/Application Support/FxRbook/samples");
    let mut epub_src = None;
    if let Ok(rd) = fs::read_dir(&samples_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|s| s == "epub").unwrap_or(false) {
                epub_src = Some(p);
                break;
            }
        }
    }
    let Some(src) = epub_src else { return };
    let b1 = dir.join("书甲.epub");
    let b2 = dir.join("书乙.epub");
    fs::copy(&src, &b1).unwrap();
    fs::copy(&src, &b2).unwrap();
    app.import_to_library(&b1).ok();
    let id1 = app.library.iter().find(|e| e.path == b1 || e.path.canonicalize().ok() == b1.canonicalize().ok()).map(|e| e.id.clone()).unwrap_or_else(|| app.library[0].id.clone());
    let _ = app.import_to_library(&b2);
    let count_before = app.library.len();
    assert!(count_before >= 1);

    // 从书架移除：条目消失、磁盘原文件仍然存在、撤销记录存在
    let removed_ok = app.remove_book_from_shelf(&id1);
    assert!(removed_ok);
    assert!(!app.library.iter().any(|e| e.id == id1), "移除后书架不再有该条目");
    assert!(b1.exists(), "从书架移除绝不能删除磁盘原书文件");
    assert!(app.can_undo_remove_book(), "移除后 12 秒内应可撤销");

    // 墓碑持久化：load_library 读取时仍过滤该墓碑记录，不会被同步复活
    let loaded = crate::persist::load_library(&dir);
    assert!(!loaded.iter().any(|e| e.id == id1), "删除墓碑在持久化加载时仍过滤被删条目");

    // 撤销后恢复且墓碑清除
    assert!(app.undo_remove_book(), "点击撤销应恢复书籍");
    assert!(app.library.iter().any(|e| e.id == id1));
    let loaded2 = crate::persist::load_library(&dir);
    assert!(loaded2.iter().any(|e| e.id == id1), "撤销后清除墓碑，磁盘书架恢复该条目");

    // UI 书架点「删除」弹选择框，点「仅从书架移除」后出现「撤销」
    app.close_to_library();
    app.settings.library_list_view = false;
    let mut h = HeadlessUi::new(1360.0, 880.0, 1.0);
    h.step(&mut app, 5, 20);
    assert!(has_btn(&h, "删除"), "书架界面直接可见「删除」按钮");
    assert!(h.click_label(&mut app, "删除", true));
    h.step(&mut app, 3, 20);
    assert!(app.delete_prompt_entry_id.is_some());
    assert!(has_btn(&h, "移入废纸篓") && has_btn(&h, "仅从书架移除"));
    assert!(h.click_label(&mut app, "仅从书架移除", true));
    h.step(&mut app, 3, 20);
    assert!(app.can_undo_remove_book(), "仅从书架移除后产生可撤销状态");
    assert!(has_btn(&h, "撤销"), "移除后出现「撤销」按钮供反悔");

    let _ = fs::remove_dir_all(&dir);
}


#[test]
fn switching_between_system_fonts_changes_kind_slot_and_epub_pixels() {
    let dir = tdir("sys_font_px");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    let src = PathBuf::from("/Users/fitz.yyf/Library/Application Support/FxRbook/samples");
    let mut epub = None;
    if let Ok(rd) = fs::read_dir(&src) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|s| s == "epub").unwrap_or(false) { epub = Some(p); break; }
        }
    }
    let Some(ep) = epub else { return };
    app.open_book(&ep).ok();
    app.settings.font_size = 19.0;
    let mut h = HeadlessUi::new(1200.0, 820.0, 2.0);
    h.step(&mut app, 5, 20);

    let k_default = crate::theme::reading_font_kind("");
    assert!(matches!(k_default, cpui::FontKind::Ui));

    app.set_reading_font("Songti SC");
    h.step(&mut app, 5, 20);
    let k1 = crate::theme::reading_font_kind(&app.settings.font_family);
    let p_song = h.target.snapshot().pixels.clone();

    app.set_reading_font("Kaiti SC");
    h.step(&mut app, 5, 20);
    let k2 = crate::theme::reading_font_kind(&app.settings.font_family);
    let p_kai = h.target.snapshot().pixels.clone();

    assert_ne!(k1, k2, "连续两次切换字体 FontKind 槽位编号必须变化以驱动缓存刷新");
    assert_ne!(p_song, p_kai, "EPUB 正文从宋体切楷体像素必须真实改变");

    app.set_reading_font("Georgia");
    h.step(&mut app, 5, 20);
    assert_eq!(app.settings.font_family, "Georgia", "任意系统家族名原样持久化到 font_family");
    assert!(matches!(crate::theme::reading_font_kind("Georgia"), cpui::FontKind::Custom(_)));
    assert!(!app.settings.pdf_text_mode || app.book.as_ref().map(|b| b.format == crate::model::BookFormat::Pdf).unwrap_or(false));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn trash_button_real_click_moves_original_file_to_macos_trash() {
    let dir = tdir("trash_real");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.close_to_library();
    app.settings.library_list_view = false;

    // 建一本独特命名的真实书文件（避免覆盖用户同名文件）
    let unique_name = format!("fxr_trash_test_book_{}.pdf", std::process::id());
    let book_path = dir.join(&unique_name);
    fs::write(&book_path, b"%PDF-1.4 test content for trash verification").unwrap();
    let entry_id = format!("trash_uid_{}", std::process::id());
    app.library.push(crate::persist::LibraryEntry {
        id: entry_id.clone(),
        path: book_path.clone(),
        title: "废纸篓验证书".to_string(),
        author: String::new(),
        format: crate::model::BookFormat::Pdf,
        last_page: 0,
        last_chapter: 0,
        last_block_index: 0,
        last_block_offset: 0,
        total_pages: 1,
        bookmarks: Vec::new(),
        cover_png: None,
        added_at: 1,
        last_opened: 1,
    });
    app.save_library_now();

    // 定位「废纸篓验证书」卡片上的删除按钮坐标：直接把待确认 id 放入并渲染弹窗，真实点击「移入废纸篓」按钮
    app.delete_prompt_entry_id = Some(entry_id.clone());
    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 5, 20);
    assert!(has_btn(&h, "移入废纸篓"));
    assert!(h.click_label(&mut app, "移入废纸篓", true));
    h.step(&mut app, 3, 20);

    assert!(!app.library.iter().any(|e| e.id == entry_id), "移入废纸篓后书架不含该条目");
    assert!(!book_path.exists(), "磁盘原位置的 PDF 原文件必须被移走（不是只删书架记录）");

    // 验证原文件进了系统废纸篓 ~/.Trash，然后清掉这个测试文件保持用户废纸篓干净
    let home = std::env::var("HOME").unwrap();
    let trash_dir = PathBuf::from(home).join(".Trash");
    let mut found_in_trash: Vec<PathBuf> = fs::read_dir(&trash_dir).unwrap().flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with("fxr_trash_test_book_")).unwrap_or(false))
        .collect();
    assert!(!found_in_trash.is_empty(), "原书文件应当在 macOS 系统废纸篓里找到（可还原）");
    for p in found_in_trash.drain(..) {
        let _ = fs::remove_file(&p);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn deleted_sample_books_never_reappear_after_app_restart() {
    let dir = tdir("sample_no_reseed");
    let mut app1 = ReaderApp::new(dir.clone(), true, None);
    app1.force_silent_tts = true;
    app1.update_auto_checked = true;
    // 删光内置示例（data_dir/samples 下的条目）
    let sample_ids: Vec<String> = app1.library.iter()
        .filter(|e| e.path.starts_with(dir.join("samples")))
        .map(|e| e.id.clone())
        .collect();
    assert!(!sample_ids.is_empty(), "新目录初始化后应有内置示例书");
    for sid in &sample_ids {
        assert!(app1.remove_book_from_shelf(sid));
    }
    assert!(app1.library.iter().all(|e| !e.path.starts_with(dir.join("samples"))));
    drop(app1);

    // 同一 data_dir 重启应用：已删的内置示例绝不再自动加回书架
    let app2 = ReaderApp::new(dir.clone(), true, None);
    for sid in &sample_ids {
        assert!(!app2.library.iter().any(|e| &e.id == sid), "重启后被删除的内置示例书又复活了：{sid}");
    }
    assert!(app2.library.iter().all(|e| !e.path.starts_with(dir.join("samples"))));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn icon_only_toolbar_companion_merge_and_real_fade_in_out_pixels() {
    let dir = tdir("icon_fade");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.show_left = false;
    let samples_dir = PathBuf::from("/Users/fitz.yyf/Library/Application Support/FxRbook/samples");
    if let Ok(rd) = fs::read_dir(&samples_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|s| s == "epub").unwrap_or(false) { let _ = app.open_book(&p); break; }
        }
    }
    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 6, 20);
    app.toast = None;

    // 纯图标工具条：无文字，且每个按钮宽度 < 50pt
    for lbl in ["上一页", "朗读本页", "下一页", "翻译", "排版"] {
        assert!(has_btn(&h, lbl), "纯图标工具条仍保留 {lbl} 无障碍按钮入口");
        let (x0, _, x1, _) = btn_center(&h, lbl);
        assert!(x1 - x0 < 50.0, "纯图标按钮 {lbl} 宽度应小于 50pt，实际 {}", x1 - x0);
    }
    assert!(!has_btn(&h, "伴读"), "伴读不再单独摆放文字按钮（已与播放合并）");

    // B 键打开伴读气泡（合并后入口之一）
    h.press_shortcut(&mut app, cpui::Shortcut::new('b'));
    h.step(&mut app, 3, 20);
    assert_eq!(app.bubble_kind, 1, "按 B 应打开合并后的伴读设置气泡");

    // 切到排版气泡并等淡入完成
    app.bubble_kind = 3;
    h.step(&mut app, 24, 16);
    let panel = app.bubble_panel_rect.expect("打开时记录气泡矩形");
    // 采样气泡卡片内部左上角纯底色小块（远离文字）在绝对屏幕上的坐标
    let sample_x = (panel.x as usize) + 8;
    let sample_y = (panel.y as usize) + 8;

    fn block_sum(pix: &[u32], w: usize, px: usize, py: usize) -> i64 {
        let mut s = 0i64;
        for dy in 0..4 {
            for dx in 0..4 {
                let idx = (py + dy) * w + (px + dx);
                s += pix[idx] as i64;
            }
        }
        s
    }

    let snap_open = h.target.snapshot();
    let sum_full = block_sum(&snap_open.pixels, snap_open.width as usize, sample_x, sample_y);

    // 触发关闭 -> 逐帧推进，采集中间过渡帧
    app.bubble_kind = 0;
    let mut mid_sums = Vec::new();
    for _ in 0..12 {
        h.step(&mut app, 1, 16);
        let snap = h.target.snapshot();
        mid_sums.push(block_sum(&snap.pixels, snap.width as usize, sample_x, sample_y));
        if app.bubble_panel_rect.is_none() && mid_sums.len() >= 6 {
            // 多采几帧保证覆盖渐变尾段
        }
    }
    h.step(&mut app, 12, 16);
    let snap_closed = h.target.snapshot();
    let sum_bg = block_sum(&snap_closed.pixels, snap_closed.width as usize, sample_x, sample_y);

    assert!((sum_full - sum_bg).abs() > 200, "确认采样块在打开与关闭时颜色有明显差异：{sum_full} vs {sum_bg}");
    let lo = sum_full.min(sum_bg);
    let hi = sum_full.max(sum_bg);
    let span = (hi - lo) as f64;
    let between_count = mid_sums.iter().filter(|&&v| {
        let d = (v - lo) as f64;
        d > span * 0.12 && d < span * 0.88
    }).count();
    assert!(between_count >= 2, "关闭气泡必须有至少 2 帧处于半透明过渡态（真实淡入淡出），实际中间帧数={between_count}, seq={mid_sums:?}, full={sum_full}, bg={sum_bg}");
    assert!((mid_sums[0] - sum_bg).abs() < (sum_full - sum_bg).abs() as i64, "第 1 帧淡出应已开始下降（不再瞬间消失）");

    // 最终淡出完成后画面与背景完全一致
    let snap_after = h.target.snapshot();
    let sum_after = block_sum(&snap_after.pixels, snap_after.width as usize, sample_x, sample_y);
    assert_eq!(sum_after, sum_bg, "淡出结束后画面必须完全恢复干净背景");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn shelf_list_columns_uniform_buttons_and_aligned_right_edge() {
    let dir = tdir("list_align");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.close_to_library();
    app.settings.library_list_view = true;
    let mut h = HeadlessUi::new(1360.0, 880.0, 1.0);
    h.step(&mut app, 6, 20);

    let (_, _, list_toggle_x1, _) = btn_center(&h, "列表");
    let dels: Vec<(f64, f64)> = h.ctx.accessibility().nodes.iter().filter_map(|(_, n)| {
        if format!("{:?}", n.role()) == "Button" && n.label() == Some("删除") {
            n.bounds().map(|b| (b.x0, b.x1))
        } else { None }
    }).collect();
    assert!(!dels.is_empty(), "列表视图每行有删除按钮");
    for (dx0, dx1) in &dels {
        assert!((*dx1 - *dx0 - 58.0).abs() < 2.0, "列表删除按钮必须统一等宽 58pt");
        assert!((dx1 - dels[0].1).abs() < 1.5, "所有删除按钮右边缘必须对齐成一竖线");
    }
    let right_edge = dels[0].1;
    assert!((list_toggle_x1 - right_edge).abs() < 28.0, "列表最右按钮右边缘应与上方「列表」切换按钮右边缘对齐（不再右侧空 70pt 黑洞）：toggle_x1={list_toggle_x1} del_x1={right_edge}");

    let _ = fs::remove_dir_all(&dir);
}
