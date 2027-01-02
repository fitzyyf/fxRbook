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
    let (sx, sy, ex, ey) = btn_center(&h, "收起");
    let close_mid_x = (sx + ex) / 2.0;
    assert!(close_mid_x > pill_rect.x as f64 && close_mid_x < (pill_rect.x + pill_rect.w) as f64, "气泡应在胶囊正上方区域");
    let _ = (sy, ey);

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

    // UI 书架有「移除」按钮可见，点一次直接生效并出现「撤销」按钮
    app.close_to_library();
    let mut h = HeadlessUi::new(1360.0, 880.0, 1.0);
    h.step(&mut app, 5, 20);
    assert!(has_btn(&h, "移除"), "书架界面直接可见「移除」按钮");
    assert!(h.click_label(&mut app, "移除", true));
    h.step(&mut app, 3, 20);
    assert!(app.can_undo_remove_book(), "真实点击书架「移除」按钮后产生可撤销移除");
    assert!(has_btn(&h, "撤销"), "书架移除后出现「撤销」按钮供反悔");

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
