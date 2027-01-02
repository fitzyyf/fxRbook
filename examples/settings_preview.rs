//! 统一设置页与精简书架预览（真实设置/书架数据只读加载 + 真实站点探测，不写用户正式数据目录）。

use std::path::PathBuf;

use fxrbook::preview::HeadlessUi;
use fxrbook::state::ReaderApp;
use fxrbook::zlib_client::ZlibClient;
use fxrbook::zlib_ui::ZlibSiteProbeUi;

fn main() {
    let out_dir = PathBuf::from("/tmp/fxr_set_shots");
    let _ = std::fs::create_dir_all(&out_dir);
    let tmp_data = PathBuf::from(format!("/tmp/fxr_set_preview_data_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_data);
    std::fs::create_dir_all(&tmp_data).unwrap();

    // 1. 设置页全分组（展开真实可用地址列表）+ 点击展开登录管理区也能单独看，这里拍主视图 + 地址列表
    {
        let mut app = ReaderApp::new(tmp_data.clone(), false, None);
        app.force_silent_tts = true;
        app.update_auto_checked = true;

        // 只读复制用户 iCloud 正式 settings 到隔离目录加载，展示真实偏好
        let formal_icloud = PathBuf::from("/Users/fitz.yyf/Library/Mobile Documents/com~apple~CloudDocs/FxRbook");
        if formal_icloud.join("settings.json").exists() {
            std::fs::copy(formal_icloud.join("settings.json"), tmp_data.join("settings.json")).unwrap();
            app.settings = fxrbook::persist::load_settings(&tmp_data);
        }
        app.icloud_cfg = fxrbook::icloud_store::load_cloud_config(&PathBuf::from("/Users/fitz.yyf/Library/Application Support/FxRbook"));
        app.open_settings_page();

        let probes = ZlibClient::probe_sites_parallel(vec![
            "https://z-lib.by".into(),
            "https://z-lib.ms".into(),
            "https://z-lib.sk".into(),
            "https://libb.la".into(),
        ]);
        app.zlib_sites = probes.iter().map(|p| ZlibSiteProbeUi {
            site: p.site.clone(), ok: p.ok, latency_ms: p.latency_ms, note: p.note.clone(),
        }).collect();
        app.zlib_site = probes.iter().find(|p| p.ok).map(|p| p.site.clone()).unwrap_or_else(|| "https://z-lib.by".into());
        app.zlib_show_sites = true;

        let mut h = HeadlessUi::new(1360.0, 1160.0, 2.0);
        h.step(&mut app, 6, 20);
        h.save_png(&out_dir.join("s1_settings_full.png")).unwrap();
        println!("saved s1_settings_full.png");
    }

    // 2. 精简后的书架（真实 iCloud 书架只读数据）
    {
        let mut app = ReaderApp::new(tmp_data.clone(), false, None);
        app.force_silent_tts = true;
        app.update_auto_checked = true;
        let icloud_lib = PathBuf::from("/Users/fitz.yyf/Library/Mobile Documents/com~apple~CloudDocs/FxRbook/library.json");
        if icloud_lib.exists() {
            std::fs::copy(&icloud_lib, tmp_data.join("library.json")).unwrap();
            app.library = fxrbook::persist::load_library(&tmp_data);
        }
        let mut h = HeadlessUi::new(1280.0, 800.0, 2.0);
        h.step(&mut app, 4, 20);
        h.pump_realtime(&mut app, 0.5);
        h.save_png(&out_dir.join("s2_shelf_clean.png")).unwrap();
        println!("saved s2_shelf_clean.png");
    }

    let _ = std::fs::remove_dir_all(&tmp_data);
}
