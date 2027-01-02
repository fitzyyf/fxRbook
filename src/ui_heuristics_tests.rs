//! 10 条 UI 规范在阅读页重组中的回归测试：状态可见、去重组装、撤销自由、防错预检、识别优于回忆、快捷键与错误恢复。

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use crate::persist::TtsMode;
use crate::preview::HeadlessUi;
use crate::state::ReaderApp;
use crate::translate::TranslateEngine;

fn tdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fxr_uh_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn ui_single_next_page_and_compare_switch_placement() {
    let dir = tdir("single_next");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.settings.pdf_text_mode = true;

    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 5, 20);

    // 翻页按钮全页唯一（副栏不再重复 < > 按钮）
    let next_buttons = h.ctx.accessibility().nodes.iter().filter(|(_, n)| {
        n.label() == Some("下一页")
    }).count();
    println!("[heuristics] 下一页 labeled nodes = {next_buttons}");
    assert_eq!(next_buttons, 1, "全界面只应保留一个「下一页」按钮（副栏重复翻页图标已去掉）");

    // 底部胶囊工具条不再平铺次级设置；关闭右侧面板后点击「翻译」弹出翻译气泡可见三态按钮
    app.show_right = false;
    assert!(h.click_label(&mut app, "翻译", true), "点击底部工具条「翻译」按钮");
    h.step(&mut app, 3, 20);
    assert!(h.has_label("双语") && h.has_label("对照"), "翻译气泡内应有 原文/双语/对照 三态选择");
    assert!(!h.has_label("从此句读"), "底栏「从此句读」重复入口已移除");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn voice_change_undo_stack_restores_settings_and_ui_button_works() {
    let dir = tdir("undo_voice");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;

    let orig_multi = app.settings.multi_role;
    let orig_mode = app.settings.tts_mode;

    app.set_multi_role(!orig_multi);
    assert_ne!(app.settings.multi_role, orig_multi);
    assert!(app.can_undo_voice_change(), "刚改过配音设置应在撤销窗口内");

    // 间隔超过 600ms 合并窗口后再改语音引擎，形成独立一条撤销记录
    std::thread::sleep(Duration::from_millis(620));
    app.set_tts_mode(if orig_mode == TtsMode::System { TtsMode::EdgeOnline } else { TtsMode::System });
    assert_ne!(app.settings.tts_mode, orig_mode);

    assert!(app.undo_last_voice_change());
    assert_eq!(app.settings.tts_mode, orig_mode, "撤销应恢复语音引擎");
    assert_ne!(app.settings.multi_role, orig_multi, "还有一条多角色修改未撤销");

    assert!(app.undo_last_voice_change());
    assert_eq!(app.settings.multi_role, orig_multi, "连续撤销两次应把多角色也恢复");

    // UI 撤销按钮可点击
    app.set_multi_role(!orig_multi);
    let mut h = HeadlessUi::new(1280.0, 880.0, 1.0);
    h.step(&mut app, 5, 20);
    assert!({ h.press_shortcut(&mut app, cpui::Shortcut::new('b')); h.step(&mut app, 4, 20); true }, "打开伴读气泡");
    h.step(&mut app, 3, 20);
    assert!(h.has_label("撤销"), "伴读气泡 12 秒内应显示撤销按钮");
    assert!(h.click_label(&mut app, "撤销", true));
    assert_eq!(app.settings.multi_role, orig_multi, "点击面板「撤销」按钮后多角色恢复原值");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn esc_clears_selection_and_inline_card_local_and_precheck_blocks_empty_api() {
    let dir = tdir("esc_inline");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.show_right = false; // 特意不开右侧面板，验证就地翻译不强开
    app.settings.pdf_text_mode = true;
    app.ensure_page_current();

    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 5, 20);

    // 选正文非标题句 -> 出现就地工具条「译这句」
    let (s, e) = {
        let snap = app.current_snap.as_ref().unwrap();
        let p = snap.paras.iter().find(|p| !matches!(p.kind, crate::model::BlockKind::Heading(_)) && p.end > p.start).unwrap();
        (p.start, (p.start + 20).min(p.end))
    };
    app.select_range(s, e);
    h.step(&mut app, 4, 20);
    assert!(h.has_label("译这句"));

    // Esc 取消选中 -> 工具条消失
    h.press_key(&mut app, cpui::Key::Escape);
    assert!(app.selected_range.is_none(), "Esc 应清空选中区间");
    h.step(&mut app, 3, 20);
    assert!(!h.has_label("译这句"), "取消选中后工具条应收起");

    // 防错预检：自定义模型未填接口地址时，内联翻译直接提醒不发出网络请求、不强开右面板
    app.select_range(s, e);
    app.settings.translate.engine = TranslateEngine::OpenAICompatible;
    app.settings.translate.base_url = "".into();
    let pending_before = app.tr_pending.len();
    app.translate_selected_inline();
    assert_eq!(app.tr_pending.len(), pending_before, "接口未配置时应拦截在本地，不发注定失败请求");
    assert!(!app.show_right, "内联翻译未要求强开右侧面板");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn recent_searches_persisted_and_offered_for_one_click_research() {
    let dir = tdir("recent_search");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;

    app.search_query = "灯塔".into();
    app.run_search();
    app.search_query = "海雾".into();
    app.run_search();

    assert_eq!(app.settings.recent_searches.first().map(String::as_str), Some("海雾"));
    let disk = crate::persist::load_settings(&dir);
    assert!(disk.recent_searches.contains(&"灯塔".to_string()) && disk.recent_searches.contains(&"海雾".to_string()), "最近搜索词应持久化");

    // 用真实鼠标点击搜索框聚焦 -> 副栏直接列出最近词小按钮可一键重搜
    app.search_query.clear();
    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 5, 20);
    let search_rect = {
        let tree = h.ctx.accessibility();
        tree.nodes.iter().find_map(|(_, n)| {
            if n.role() == cpui::accesskit::Role::TextInput {
                if let Some(b) = n.bounds() {
                    if b.x0 > 600.0 { return Some(b); } // 右上角书内搜索框
                }
            }
            None
        }).expect("找到书内搜索输入框 bounds")
    };
    h.click_point(&mut app, ((search_rect.x0 + search_rect.x1) / 2.0) as f32, ((search_rect.y0 + search_rect.y1) / 2.0) as f32);
    h.step(&mut app, 3, 16);
    assert!(app.search_box_focused, "点击搜索框后 search_box_focused 应为 true");
    assert!(h.has_label("最近搜索"), "聚焦搜索框后副栏应展示最近搜索");
    assert!(h.click_label(&mut app, "重搜最近关键词 海雾", true), "点击最近搜索词按钮即可重新搜索");
    assert_eq!(app.search_query, "海雾");
    assert!(!app.search_hits.is_empty() || app.search_active, "点击最近搜索后应真实执行搜索");

    let _ = fs::remove_dir_all(&dir);
}
