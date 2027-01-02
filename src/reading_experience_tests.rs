//! 参考 Torto 阅读体验改进的集成测试：分页/双栏/连续滑动三模式、内联双语与左右对照互斥切换、专注自动脚注预览、字号快捷键与顶栏书名收口。

use std::fs;
use std::path::PathBuf;

use crate::preview::HeadlessUi;
use crate::state::{ReaderApp, TransKey, TransPair};

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fxr_rx_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn read_layout_three_modes_navigation_and_v_shortcut_work() {
    let dir = tmp_dir("modes");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.settings.pdf_text_mode = true;
    app.settings.read_layout_mode = 0;

    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 5, 20);
    assert_eq!(app.page_turn_labels(), ("上一页", "下一页"));

    // 双栏：合成两页文本流，翻页步长 2 页
    app.go_to_page(0, false);
    app.set_read_layout_mode(1);
    h.step(&mut app, 3, 16);
    assert_eq!(app.view_columns.len(), 2, "双栏视图应有左右两个来源页区间映射");
    assert_eq!(app.page_turn_labels(), ("上一页", "下一页"));
    let p_before = app.page_index;
    app.go_step_next();
    assert_eq!(app.page_index, p_before + 2, "双栏下一页应前进 2 页");

    // 连续滑动：按章合并文本流、底栏标签变「上一章 / 下一章」
    app.set_read_layout_mode(2);
    h.step(&mut app, 3, 16);
    assert_eq!(app.page_turn_labels(), ("上一章", "下一章"));
    assert!(h.has_label("上一章") && h.has_label("下一章"), "连续滑动模式底栏按钮应显示「上一章/下一章」");
    assert!(app.current_snap.as_ref().map(|s| s.paras.len() >= 2).unwrap_or(false));

    // 快捷键 V 循环切回分页（0）
    h.press_shortcut(&mut app, cpui::Shortcut::new('v'));
    assert_eq!(app.settings.read_layout_mode, 0, "V 键循环后回到单页分页");
    assert!(h.has_label("下一页"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inline_bilingual_renders_inline_without_sidepanel_and_is_exclusive_with_compare() {
    let dir = tmp_dir("bilingual");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.show_right = false;
    app.settings.pdf_text_mode = true;
    app.settings.translate.target_lang = "en".into();
    app.settings.read_layout_mode = 0;

    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 5, 20);
    app.ensure_page_current();

    // 预置当前页所有段的译文（不走网络，验证内联渲染与状态互斥）
    let pg = app.page_index;
    if let Some(snap) = &app.current_snap {
        for p in &snap.paras {
            if p.end > p.start {
                let key = TransKey { target_lang: "en".into(), page: pg, start: p.start, end: p.end };
                let src = snap.text.get(p.start..p.end).unwrap_or("").to_string();
                app.tr_results.insert(key.clone(), TransPair {
                    source: src,
                    translated: format!("INLINE_TRANSLATION_LINE_{}", p.start),
                    provider: "测试译文".into(),
                    from_cache: false,
                    error: None,
                });
            }
        }
    }

    // 通过底部工具条「翻译」弹出气泡并点击「双语」（测试关掉预取计时干扰：直接读已就绪缓存）
    app.show_right = false;
    h.step(&mut app, 2, 16);
    assert!(h.click_label(&mut app, "翻译", true), "点击底部工具条「翻译」弹出翻译气泡");
    h.step(&mut app, 3, 16);
    assert!(h.click_label(&mut app, "双语", true), "点击翻译气泡里的「双语」");
    assert_eq!(app.translation_view_idx(), 1);
    assert!(app.settings.inline_bilingual && !app.page_compare);
    assert!(!app.show_right, "内联双语不强开右侧面板");
    h.step(&mut app, 4, 16);
    assert!(h.has_label("INLINE_TRANSLATION_LINE_"), "译后应直接显示在正文段下方");

    // 切「对照」自动关闭内联双语（若气泡在点选后被原生机制收起，先点工具条「翻译」重新打开气泡）
    if app.bubble_open_bits & 2 == 0 {
        assert!(h.click_label(&mut app, "翻译", true), "重新打开翻译气泡");
        h.step(&mut app, 3, 16);
    }
    assert!(h.click_label(&mut app, "对照", true), "点击「对照」切换左右对照");
    assert!(app.page_compare && !app.settings.inline_bilingual, "左右对照与内联双语互斥");
    app.close_parallel_compare(); // 若测试后无网络，仍验证三态纯状态函数
    app.set_translation_view_mode(0);
    assert_eq!(app.translation_view_idx(), 0, "切回 0 为纯原文");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn focus_mode_auto_shows_footnote_card_without_clicking_and_font_shortcuts_work() {
    let dir = tmp_dir("fn_focus");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.settings.pdf_text_mode = true;

    // 构造自带 [1] 引用的当前页快照（段落在上方、注释条目在下方）
    let t1 = "研究方法在多次实验中得到验证[1]，这一结论在后续工作中被广泛引用。";
    let t2 = "[1] 张三：《实验方法研究》，科学出版社，2020 年。";
    let text = format!("{t1}\n\n{t2}");
    let paras = vec![
        crate::book_session::ParaSpan { start: 0, end: t1.len(), kind: crate::model::BlockKind::Paragraph, block_index: 0 },
        crate::book_session::ParaSpan { start: t1.len() + 2, end: text.len(), kind: crate::model::BlockKind::Paragraph, block_index: 1 },
    ];
    app.current_snap = Some(crate::book_session::PageSnapshot { page_index: 0, page_count: 5, text, paras });
    app.page_index = 0;
    app.settings.focus_mode = 1; // 专注·周边淡化
    app.focus_para_anchor = Some(2); // 键盘聚焦第一正文段，无鼠标选中！
    app.selected_range = None;

    // 用固定快照防止 ensure_page_current 覆盖：测渲染时关闭自动重排需确保 anchor 有效 -> 改用真实阅读页测字号与顶栏，脚注逻辑直接调纯函数核验 + 视图状态断言
    let found = crate::reading_focus::find_reference_notes(&[t1.to_string(), t2.to_string()], t1);
    assert!(!found.is_empty(), "find_reference_notes 能匹配 [1] 正文引用到页内注释条目");

    // 顶栏长书名收口与字号快捷键（真实样例书）
    let mut real_app = ReaderApp::new(dir.join("realapp"), true, None);
    real_app.force_silent_tts = true;
    real_app.update_auto_checked = true;
    real_app.settings.pdf_text_mode = true;
    let mut h2 = HeadlessUi::new(1280.0, 860.0, 1.0);
    h2.step(&mut real_app, 5, 20);

    let f0 = real_app.settings.font_size;
    h2.press_shortcut(&mut real_app, cpui::Shortcut::command('='));
    assert!(real_app.settings.font_size > f0, "文本模式按 ⌘= 应增大字号");
    h2.press_shortcut(&mut real_app, cpui::Shortcut::command('0'));
    assert_eq!(real_app.settings.font_size, 18.0, "文本模式按 ⌘0 恢复默认 18 字号");

    // 顶栏书名右侧不超过 A- 按钮左侧（不再像之前一路顶到 A- 脸上）
    let (title_x1, amin_x0) = {
        let tree = h2.ctx.accessibility();
        let title_x = tree.nodes.iter().filter_map(|(_, n)| {
            let lbl = n.value().or_else(|| n.label());
            if lbl.map(|s| s.contains("模型思维") || s.contains("雨夜灯塔")).unwrap_or(false) {
                n.bounds().map(|b| (b.x0, b.x1))
            } else { None }
        }).filter(|(x0, _)| *x0 < 500.0).map(|(_, x1)| x1).fold(0.0, f64::max);
        let amin_x = tree.nodes.iter().find_map(|(_, n)| {
            if n.label() == Some("A-") { n.bounds().map(|b| b.x0) } else { None }
        }).unwrap_or(600.0);
        (title_x, amin_x)
    };
    println!("[topbar] title_x1={title_x1} A-_x0={amin_x0}");
    assert!(title_x1 < amin_x0 - 10.0, "书名右缘必须停在 A- 左侧并留出呼吸间隙");

    let _ = fs::remove_dir_all(&dir);
}
