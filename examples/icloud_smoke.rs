//! iCloud 云盘同步真实落地冒烟与界面截图
//! 用法：
//!   cargo run --example icloud_smoke -- preview       # 用 /tmp 目录渲染界面图
//!   cargo run --example icloud_smoke -- apply-real    # 对正式数据目录执行生产开启合并，写入真实 iCloud 云盘

use std::path::PathBuf;

use fxrbook::icloud_store;
use fxrbook::preview::HeadlessUi;
use fxrbook::state::ReaderApp;

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "preview".into());
    if mode == "shelf-shot" {
        let dir = PathBuf::from("/tmp/fxr_shelf_shot_data");
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = ReaderApp::new(dir.clone(), false, None);
        app.force_silent_tts = true;
        app.update_auto_checked = true;
        app.show_left = false;
        app.show_right = false;
        let mut h = HeadlessUi::new(1280.0, 800.0, 2.0);
        h.step(&mut app, 8, 20);
        let out = PathBuf::from("/tmp/fxrbook_shots/17_shelf_sync_entry.png");
        h.save_png(&out).unwrap();
        println!("saved {}", out.display());
        app.close_cleanup();
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    if mode == "sync-apple-cloud" {
        let home = std::env::var("HOME").unwrap();
        let real_data = PathBuf::from(home).join("Library/Application Support/FxRbook");
        let r = fxrbook::external_sync::sync_apple_books(&real_data).expect("sync apple failed");
        let st = fxrbook::external_sync::load_store(&real_data);
        println!("SYNC_APPLE_TO_ICLOUD_OK books={} shelf={} notes={} -> {}", r.shelf_books, st.books.len(), st.notes.len(), fxrbook::external_sync::load_store(&real_data).notes.len());
        return;
    }
    if mode == "apply-real" {
        let home = std::env::var("HOME").unwrap();
        let real_data = PathBuf::from(home).join("Library/Application Support/FxRbook");
        let cloud_root = icloud_store::default_icloud_root();
        let msg = icloud_store::enable_icloud_sync(&real_data, Some(&cloud_root), false).expect("real enable failed");
        println!("{msg}");
        for name in ["settings.json", "library.json", "external_sync.json"] {
            let cp = cloud_root.join(name);
            assert!(cp.is_file(), "云端文件应已生成：{}", cp.display());
            let s = std::fs::metadata(&cp).unwrap();
            println!("  cloud file {} ({} bytes)", cp.display(), s.len());
        }
        // 通过本地 data_dir 走公开 load 函数读配置/书架，验证读的就是云目录里的内容
        let s = fxrbook::persist::load_settings(&real_data);
        let lib = fxrbook::persist::load_library(&real_data);
        assert!(s.font_size > 5.0 && lib.len() > 0, "通过本地入口读取应命中云端配置与书架");
        println!("  resolved state dir = {}", icloud_store::resolve_state_dir(&real_data).display());
        println!("  sync_cookie = {} (默认仅本地)", icloud_store::load_cloud_config(&real_data).sync_cookie);
        println!("ICLOUD_REAL_ENABLE_OK");
        return;
    }

    // preview：隔离临时目录，真实苹果数据 + 临时云目录开启展示
    let local = PathBuf::from("/tmp/fxr_icloud_preview_local");
    let cloud = PathBuf::from("/tmp/fxr_icloud_preview_cloud");
    let _ = std::fs::remove_dir_all(&local);
    let _ = std::fs::remove_dir_all(&cloud);

    let mut app = ReaderApp::new(local.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.show_left = false;
    app.show_right = false;
    app.icloud_root_override = Some(cloud.clone());

    // 先同步真实苹果图书数据到本地
    let _ = fxrbook::external_sync::sync_apple_books(&local);
    app.ext_store = fxrbook::external_sync::load_store(&local);

    // 开启 iCloud 云同步（走与按钮完全一致的入口）
    app.enable_icloud_from_ui();
    app.sync_page_open = true;
    app.book = None;
    app.ext_sync_status = "iCloud 已开启 · 苹果图书真实数据 · Cookie 默认仅本机".into();

    let mut h = HeadlessUi::new(1360.0, 880.0, 2.0);
    h.step(&mut app, 8, 20);
    let out = PathBuf::from("/tmp/fxrbook_shots/16_icloud_enabled_sync.png");
    h.save_png(&out).unwrap();
    println!("saved {}", out.display());
    app.close_cleanup();
    let _ = std::fs::remove_dir_all(&local);
    let _ = std::fs::remove_dir_all(&cloud);
}
