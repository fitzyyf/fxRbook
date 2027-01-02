//! 底部居中工具条 + 伴读/翻译/排版原生气泡 + 阅读字体设置测试。

use std::fs;
use std::path::PathBuf;

use crate::preview::HeadlessUi;
use crate::state::ReaderApp;

fn tdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fxr_bubble_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn open_sample_app(tag: &str) -> (PathBuf, ReaderApp) {
    let dir = tdir(tag);
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.settings.font_size = 18.0;
    app.show_right = false;
    let sdir = PathBuf::from("/Users/fitz.yyf/Library/Application Support/FxRbook/samples");
    if let Ok(rd) = fs::read_dir(&sdir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|s| s == "epub").unwrap_or(false) {
                let dst = dir.join("sample.epub");
                let _ = fs::copy(&p, &dst);
                app.open_book(&dst).unwrap();
                break;
            }
        }
    }
    (dir, app)
}

fn has_btn(h: &HeadlessUi, label: &str) -> bool {
    h.ctx.accessibility().nodes.iter().any(|(_, n)| {
        format!("{:?}", n.role()) == "Button" && n.label() == Some(label)
    })
}

fn count_btn(h: &HeadlessUi, label: &str) -> usize {
    h.ctx.accessibility().nodes.iter().filter(|(_, n)| {
        format!("{:?}", n.role()) == "Button" && n.label() == Some(label)
    }).count()
}

fn btn_y(h: &HeadlessUi, label: &str) -> f64 {
    h.ctx.accessibility().nodes.iter().find_map(|(_, n)| {
        if format!("{:?}", n.role()) == "Button" && n.label() == Some(label) {
            n.bounds().map(|b| (b.y0 + b.y1) / 2.0)
        } else { None }
    }).unwrap_or_else(|| panic!("找不到按钮 {label} 的 bounds"))
}

#[test]
fn toolbar_popovers_open_and_switch_via_real_clicks() {
    let (dir, mut app) = open_sample_app("popovers");
    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 5, 20);

    // 1) 工具条：翻页朗读 + 伴读/翻译/排版 气泡入口同排且「下一页」只有一处
    for lbl in ["上一页", "朗读本页", "下一页", "翻译", "排版"] {
        assert!(has_btn(&h, lbl), "工具条应有按钮 {lbl}");
    }
    let y_next = btn_y(&h, "下一页");
    for lbl in ["上一页", "朗读本页", "翻译", "排版"] {
        assert!((btn_y(&h, lbl) - y_next).abs() < 12.0, "工具条按钮 {lbl} 应与下一页同排");
    }
    assert_eq!(count_btn(&h, "下一页"), 1, "下一页按钮只有工具条一处");

    // 2) 伴读气泡：打开 -> 连读开关切换生效 -> 收起按钮关闭
    assert!({ h.press_shortcut(&mut app, cpui::Shortcut::new('b')); h.step(&mut app, 4, 20); true });
    h.step(&mut app, 3, 20);
    assert_ne!(app.bubble_open_bits & 1, 0, "点击工具条伴读应打开伴读气泡");
    assert!(has_btn(&h, "连读"), "伴读气泡内显示连读按钮");
    let old_an = app.settings.auto_next_page;
    assert!(h.click_label(&mut app, "连读", true));
    assert_ne!(app.settings.auto_next_page, old_an);
    assert!(h.click_label(&mut app, "收起", true));
    h.step(&mut app, 3, 20);
    assert_eq!(app.bubble_open_bits & 1, 0, "点收起后伴读气泡关闭");

    // 3) 翻译气泡：打开 -> 切双语/原文 -> 按 Esc 原生关闭
    assert!(h.click_label(&mut app, "翻译", true));
    h.step(&mut app, 3, 20);
    assert_ne!(app.bubble_open_bits & 2, 0, "点击工具条翻译应打开翻译气泡");
    assert!(has_btn(&h, "双语") && has_btn(&h, "对照"));
    assert!(h.click_label(&mut app, "双语", true));
    assert!(app.settings.inline_bilingual && !app.page_compare);
    h.press_key(&mut app, cpui::Key::Escape);
    h.step(&mut app, 3, 20);
    assert_eq!(app.bubble_open_bits & 2, 0, "按 Esc 后翻译气泡关闭");
    app.settings.inline_bilingual = false;
    app.save_settings_now();

    // 4) 排版气泡：字体切换
    assert!(h.click_label(&mut app, "排版", true));
    h.step(&mut app, 3, 20);
    assert_ne!(app.bubble_open_bits & 4, 0);
    assert!(h.click_label(&mut app, "宋体", true));
    assert_eq!(app.settings.font_family, "song");
    if app.bubble_open_bits & 4 == 0 {
        assert!(h.click_label(&mut app, "排版", true));
        h.step(&mut app, 3, 20);
    }
    assert!(h.click_label(&mut app, "楷体", true));
    assert_eq!(app.settings.font_family, "kai");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn font_family_setting_changes_metrics_layout_and_persists() {
    let (dir, mut app) = open_sample_app("font");
    app.ensure_page_current();

    assert!(format!("{:?}", crate::theme::reading_font_kind("song")).contains("Custom"));
    assert_eq!(format!("{:?}", crate::theme::reading_font_kind("")), "Ui");
    assert_eq!(crate::theme::build_fontset().stacks.len(), 4, "FontSet 注册了 4 个自定义阅读字体栈");

    // CoreText 字宽测量不同字体数值不同
    let w_song = crate::text_metrics::measure_width_for("Reading different fonts", 20.0, "song");
    let w_hei = crate::text_metrics::measure_width_for("Reading different fonts", 20.0, "hei");
    assert!(w_song > 10.0 && w_hei > 10.0);
    assert!((w_song - w_hei).abs() > 1.0, "宋体与苹方字宽应有明显差异：song={w_song} hei={w_hei}");

    // 切换字体触发重排并持久化到 settings.json
    app.set_reading_font("song");
    assert_eq!(app.settings.font_family, "song");
    if app.book.is_some() {
        let fam = app.book.as_ref().unwrap().current_font_family_key();
        assert_eq!(fam, "song", "BookSession 已按宋体重排");
    }
    let app2 = ReaderApp::new(dir.clone(), true, None);
    assert_eq!(app2.settings.font_family, "song", "重启后字体设置持久化恢复");

    // 设置页「阅读排版」也有字体按钮
    let mut app3 = ReaderApp::new(dir.clone(), true, None);
    app3.force_silent_tts = true;
    app3.update_auto_checked = true;
    app3.open_settings_page();
    let mut h3 = HeadlessUi::new(1280.0, 900.0, 1.0);
    h3.step(&mut app3, 5, 20);
    assert!(h3.click_label(&mut app3, "楷体", true), "设置页阅读字体点楷体生效");
    assert_eq!(app3.settings.font_family, "kai");

    let _ = fs::remove_dir_all(&dir);
}


#[test]
fn bubbles_are_exclusive_and_close_on_outside_click() {
    let (dir, mut app) = open_sample_app("excl");
    app.show_left = true;
    app.show_right = false;
    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 5, 20);

    assert!({ h.press_shortcut(&mut app, cpui::Shortcut::new('b')); h.step(&mut app, 4, 20); true });
    h.step(&mut app, 3, 20);
    assert_eq!(app.bubble_kind, 1);
    assert_eq!(count_btn(&h, "收起"), 1, "只应有一个气泡");

    // 直接点工具条「排版」：伴读气泡关掉，只开排版气泡（绝不叠加两个气泡、两个绿按钮）
    assert!(h.click_label(&mut app, "排版", true));
    h.step(&mut app, 3, 20);
    assert_eq!(app.bubble_kind, 3, "直接切换到排版气泡");
    assert_eq!(app.bubble_open_bits, 4, "打开位只应是排版 bit4，不能两个气泡并存");
    assert_eq!(count_btn(&h, "收起"), 1, "屏幕上仍然只有一个气泡");

    // 点击气泡外部空白（左侧目录区域 x=30,y=200 在上方透明遮罩内且在气泡外）-> 气泡关闭
    h.click_point(&mut app, 30.0, 200.0);
    h.step(&mut app, 3, 20);
    assert_eq!(app.bubble_kind, 0, "点击气泡外部应关闭气泡");

    // 再打开后点「收起」按钮也关闭
    assert!({ h.press_shortcut(&mut app, cpui::Shortcut::new('b')); h.step(&mut app, 4, 20); true });
    h.step(&mut app, 3, 20);
    assert_eq!(app.bubble_kind, 1);
    assert!(h.click_label(&mut app, "收起", true));
    h.step(&mut app, 3, 20);
    assert_eq!(app.bubble_kind, 0, "点收起按钮关闭气泡");

    let _ = fs::remove_dir_all(&dir);
}


#[test]
fn right_companion_translate_sidebar_is_removed_and_voices_in_settings() {
    let (dir, mut app) = open_sample_app("no_right_bar");
    app.show_right = true; // 即使旧设置 show_right_panel=true，阅读页也不再画右栏也不留 348 空白
    let mut h = HeadlessUi::new(1360.0, 880.0, 1.0);
    h.step(&mut app, 5, 20);

    // 全屏「伴读」按钮只有工具条那一处（没有右栏 segmented Tab 或右侧按钮）
    assert_eq!(count_btn(&h, "伴读"), 0, "伴读已合并进播放主按钮，工具条不再单独摆放文字伴读按钮");
    assert_eq!(count_btn(&h, "翻译"), 1, "翻译按钮只应出现在底部工具条一处");
    assert!(!has_btn(&h, "面板"), "顶栏右侧面板开关已移除");
    assert!(!h.has_label("有声书多角色"), "未打开气泡时屏幕上没有伴读开关");

    let (cw_true, _) = app.epub_page_metrics();
    app.show_right = false;
    let (cw_false, _) = app.epub_page_metrics();
    assert!((cw_true - cw_false).abs() < 0.01, "右栏宽度不再影响正文版心宽：{cw_true} vs {cw_false}");

    // 精细角色声线在设置页「角色声线」卡
    app.close_to_library();
    app.open_settings_page();
    h.step(&mut app, 5, 20);
    assert!(h.has_label("角色声线"), "设置页应展示角色声线精细配置卡");
    assert!(h.has_label("自动配声") && h.has_label("重找角色"));

    let _ = fs::remove_dir_all(&dir);
}
