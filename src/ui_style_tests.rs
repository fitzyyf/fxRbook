use std::fs;
use std::path::PathBuf;

use crate::external_sync::ExternalSyncStore;
use crate::preview::HeadlessUi;
use crate::state::{ReaderApp, TransPair};
use crate::tts::TtsSnapshot;
use crate::zlib_ui::ZlibSiteProbeUi;

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fxr_style_t_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn style_settings_zlib_sites_no_blank_and_bad_disabled() {
    let dir = tmp_dir("zlib_style");
    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.zlib_probed_once = true;
    app.open_settings_page();
    app.zlib_site = "https://libb.la".into();
    app.zlib_sites = vec![
        ZlibSiteProbeUi { site: "https://libb.la".into(), ok: true, latency_ms: 1200, note: "可用".into() },
        ZlibSiteProbeUi { site: "https://z-lib.by".into(), ok: true, latency_ms: 1800, note: "可用".into() },
        ZlibSiteProbeUi { site: "https://z-lib.sk".into(), ok: false, latency_ms: 500, note: "站点防护拦截".into() },
    ];
    app.zlib_show_sites = true;

    let mut h = HeadlessUi::new(1280.0, 880.0, 1.0);
    h.step(&mut app, 5, 20);

    let tree = h.ctx.accessibility();
    let mut last_site_y1 = None;
    let mut account_row_y0 = None;
    for (_, n) in &tree.nodes {
        let txt = n.value().map(|s| s.to_string()).or_else(|| n.label().map(|s| s.to_string()));
        if let Some(t) = txt {
            if t.contains("站点防护拦截") {
                last_site_y1 = n.bounds().map(|b| b.y1);
            }
            if (t == "登录 / 管理") && account_row_y0.is_none() {
                account_row_y0 = n.bounds().map(|b| b.y0);
            }
        }
    }
    let y1 = last_site_y1.expect("找到最后一条站点行");
    let y0 = account_row_y0.expect("找到设置页账号行按钮");
    println!("[style settings sites] last_site_y1={y1:.1} account_btn_y0={y0:.1} gap={:.1}", y0 - y1);
    assert!(y0 - y1 < 95.0 && y0 - y1 > 0.0, "设置页可用地址列表下方不应残留大片空白，间距 {}", y0 - y1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn style_sync_page_clean_and_config_lives_in_settings() {
    let dir = tmp_dir("sync_style");
    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.ext_store = ExternalSyncStore::default();
    app.icloud_cfg.enabled = true;
    app.sync_page_open = true;
    app.book = None;

    let mut h = HeadlessUi::new(1280.0, 800.0, 1.0);
    h.step(&mut app, 5, 20);
    assert!(h.has_label("返回书架"), "同步页有单个完整返回书架按钮");
    assert!(!h.has_label("开启 iCloud 同步") && !h.has_label("关闭同步"), "同步页不再堆放 iCloud 配置开关");
    assert!(h.click_label(&mut app, "返回书架", true));
    assert!(!app.sync_page_open);

    // 配置开关统一在设置页可见可操作
    app.open_settings_page();
    h.step(&mut app, 5, 20);
    assert!(h.has_label("关闭同步"));
    assert!(h.has_label("微信登录上云：开") || h.has_label("微信登录上云：关"));
    assert!(h.has_label("返回书架"));
    assert!(h.click_label(&mut app, "返回书架", true));
    assert!(!app.settings_page_open);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn style_settings_changes_persist_to_disk() {
    let dir = tmp_dir("settings_persist");
    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.open_settings_page();

    let mut h = HeadlessUi::new(1280.0, 880.0, 1.0);
    h.step(&mut app, 5, 20);

    assert!(h.click_label(&mut app, "含预览", true), "设置页可点含预览通道");
    assert!(app.settings.update_include_preview);
    assert!(h.click_label(&mut app, "系统语音", true), "设置页可切换默认语音");
    assert_eq!(app.settings.tts_mode, crate::persist::TtsMode::System);

    let saved = crate::persist::load_settings(&dir);
    assert!(saved.update_include_preview, "更新通道选择已写入 settings.json");
    assert_eq!(saved.tts_mode, crate::persist::TtsMode::System, "默认语音已写入 settings.json");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn style_right_panel_focus_follows_playing_segment_but_keeps_click_focus() {
    let dir = tmp_dir("focus_style");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.ensure_page_current();

    let rows = app.current_page_compare_rows();
    assert!(rows.len() >= 2);
    let (k0, src0) = (rows[0].0.clone(), rows[0].1.clone());
    let (k1, src1) = (rows[1].0.clone(), rows[1].1.clone());
    app.tr_results.insert(k0.clone(), TransPair { source: src0, translated: "第一段译文".into(), provider: "t".into(), from_cache: false, error: None });
    app.tr_results.insert(k1.clone(), TransPair { source: src1, translated: "第二段译文".into(), provider: "t".into(), from_cache: false, error: None });
    app.focus_trans_key = Some(k0.clone());

    assert_eq!(app.focused_translation().map(|(_, p)| p.translated.as_str()), Some("第一段译文"));

    app.tts_snap = TtsSnapshot { active: true, seg_global_range: Some((k1.start, k1.end)), ..Default::default() };
    app.reading_session = true;
    app.reading_page_index = app.page_index;
    assert_eq!(app.focused_translation().map(|(_, p)| p.translated.as_str()), Some("第二段译文"));

    let _ = fs::remove_dir_all(&dir);
}
