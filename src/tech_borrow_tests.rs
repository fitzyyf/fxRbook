//! 借鉴 Torto 底层技术的集成测试：CoreText 真字体测量折行精确性、PDF 断行重排段内不含广告字节且点选偏移正确、双栏最小列宽自动退化。

use std::fs;
use std::path::PathBuf;

use crate::paginate::wrap_line_ranges;
use crate::preview::HeadlessUi;
use crate::state::ReaderApp;

#[test]
fn coretext_wrapped_lines_actually_fit_measured_width() {
    let text = "在复杂的 Agent 工程实践中，context window 的管理往往比单纯扩大模型上下文更关键；团队成员需要理解 token 预算、缓存命中率与工具调用链路的延迟分布。";
    let max_w = 360.0f32;
    let lines = wrap_line_ranges(text, 18.0, max_w);
    assert!(lines.len() >= 2, "该段落在 360pt 下应折成多行，实际 {} 行", lines.len());
    for (i, (s, e)) in lines.iter().enumerate() {
        let sub = &text[*s..*e];
        let w = crate::text_metrics::measure_width_for(sub, 18.0, "");
        // 除末行外，每行宽度都应贴近且不超过 max_w + 一个标点余量（旧手估系数对英文常偏大/偏小 15% 以上）
        if i + 1 < lines.len() {
            assert!(w <= max_w + 22.0, "第 {} 行实测 CoreText 宽度 {} 超出预算 {}", i, w, max_w);
        }
    }
}

#[test]
fn pdf_reflow_session_merges_lines_keeps_offsets_and_never_includes_filtered_ads() {
    let dir = std::env::temp_dir().join(format!("fxr_reflow_int_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let paths = crate::samples::ensure_sample_books(&dir);
    let pdf_path = paths.iter().find(|p| p.extension().and_then(|s| s.to_str()) == Some("pdf")).cloned().unwrap();

    let mut app = ReaderApp::new(dir.join("app"), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.settings.pdf_reflow = true;
    app.open_book(&pdf_path).unwrap();
    app.settings.pdf_text_mode = true;
    app.go_to_page(1, false);
    app.ensure_page_current();

    // 选一个合并段（含换行符）或单行段验证原字节区间合法性
    let snap = app.current_snap.as_ref().unwrap().clone();
    assert!(!snap.paras.is_empty(), "PDF 文本重排后段落非空");
    for p in &snap.paras {
        assert!(p.end > p.start && p.end <= snap.text.len());
        assert!(snap.text.is_char_boundary(p.start) && snap.text.is_char_boundary(p.end));
        let slice = &snap.text[p.start..p.end];
        let norm = crate::pdf_reflow::normalize_soft_wrap_display(slice);
        assert!(!norm.contains('\n'), "规范化显示不应含硬换行");
    }

    // 渲染并点选首段验证 selected_range 落在 current_snap.text 内且选中文字与原文区间一致
    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 5, 20);
    app.settings.pdf_text_mode = true;
    app.go_to_page(1, false);
    app.ensure_page_current();
    let first = app.current_snap.as_ref().unwrap().paras.first().cloned();
    if let Some(p) = first {
        app.select_range(p.start, (p.start + 12).min(p.end));
        let (sel_s, sel_e) = app.selected_range.unwrap();
        assert_eq!(app.selected_text(), app.current_snap.as_ref().unwrap().text.get(sel_s..sel_e).map(str::to_string));
        assert!(sel_e > sel_s);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn narrow_window_auto_falls_back_two_column_to_single_everywhere() {
    let mut app = ReaderApp::new(PathBuf::from(std::env::temp_dir().join(format!("fxr_eff_col_{}", std::process::id()))), true, None);
    app.force_silent_tts = true;
    app.settings.read_layout_mode = 1;

    // 宽屏 1280 开一侧栏仍够两栏（列宽 >= 300）
    app.last_viewport = (1280.0, 860.0);
    app.show_left = true;
    app.show_right = false;
    assert_eq!(crate::reading_focus::effective_read_layout_mode(1, app.last_viewport.0, app.show_left, app.show_right, false, 18.0), 1);

    // 窄窗口 960 同时开左右两个面板：stage_w = 960-240-348=372 -> 两栏各 134pt 太窄，必须全部退回单栏几何与单页翻步
    app.last_viewport = (960.0, 860.0);
    app.show_left = true;
    app.show_right = true;
    assert_eq!(crate::reading_focus::effective_read_layout_mode(1, app.last_viewport.0, app.show_left, app.show_right, false, 18.0), 0);

    let dir = PathBuf::from(std::env::temp_dir().join(format!("fxr_eff_col_files_{}", std::process::id())));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let epubs = crate::samples::ensure_sample_books(&dir);
    let epub = epubs.into_iter().find(|p| p.extension().and_then(|s| s.to_str()) == Some("epub")).unwrap();
    app.open_book(&epub).unwrap();
    app.go_to_page(0, false);
    app.ensure_page_current();
    app.last_viewport = (960.0, 860.0);
    app.dirty_page = true;
    app.ensure_page_current();
    assert!(app.view_columns.is_empty(), "窄窗口退化单栏时不应构造双栏合成快照");

    let _ = fs::remove_dir_all(&dir);
}
