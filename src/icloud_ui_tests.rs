use std::fs;
use std::time::{Duration, Instant};

use crate::persist::save_library;
use crate::preview::HeadlessUi;
use crate::state::ReaderApp;

#[test]
fn ui_icloud_enable_external_update_and_disable_migrate_back() {
    let root = std::env::temp_dir().join(format!("fxr_ic_ui_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let local = root.join("local");
    let cloud = root.join("icloud_sim");
    fs::create_dir_all(&local).unwrap();
    fs::create_dir_all(&cloud).unwrap();

    let mut app = ReaderApp::new(local.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.icloud_root_override = Some(cloud.clone());
    save_library(&local, &[]).unwrap();
    // 预置已同步过的笔记缓存，避免打开页触发后台苹果同步
    let mut st = crate::external_sync::load_store(&local);
    st.updated_apple_ts = crate::external_sync::now_unix_ts();
    crate::external_sync::save_store(&local, &st).unwrap();

    let mut h = HeadlessUi::new(1360.0, 1080.0, 1.0);
    h.step(&mut app, 4, 20);
    assert!(h.click_label(&mut app, "设置", true));
    h.step(&mut app, 5, 20);
    assert!(app.settings_page_open, "点击书架「设置」后应打开设置页");
    assert!(h.has_label("iCloud 云盘") && h.has_label("开启 iCloud 同步"), "iCloud 设置集中在设置页");

    // 真实点击「开启 iCloud 同步」
    assert!(h.click_label(&mut app, "开启 iCloud 同步", true));
    h.step(&mut app, 6, 20);
    assert!(app.icloud_cfg.enabled, "点击开启后 icloud_cfg.enabled 应为 true");
    assert!(cloud.join("settings.json").exists() && cloud.join("library.json").exists() && cloud.join("external_sync.json").exists());

    // 像素验证 iCloud 卡片标签真的画在屏幕上
    let lbl_rect = {
        let tree = h.ctx.accessibility();
        tree.nodes.iter().find_map(|(_, n)| {
            if n.value() == Some("iCloud 云盘") { n.bounds() } else { None }
        }).expect("iCloud 标签 bounds")
    };
    let snap = h.target.snapshot();
    let sx = snap.width as f64 / 1360.0;
    let sy = snap.height as f64 / 1080.0;
    let (sw_px, sh_px) = (snap.width as usize, snap.height as usize);
    let mut dark = 0u32;
    for y in ((lbl_rect.y0 * sy) as usize).min(sh_px)..((lbl_rect.y1 * sy) as usize).min(sh_px) {
        for x in ((lbl_rect.x0 * sx) as usize).min(sw_px)..((lbl_rect.x1 * sx) as usize).min(sw_px) {
            if ((snap.pixels[y * snap.width as usize + x] >> 16) & 0xFF) < 150 {
                dark += 1;
            }
        }
    }
    assert!(dark > 20, "iCloud 卡片标签应在屏幕上真实绘制：dark={dark}");

    // 模拟另一台 Mac 直接往 iCloud 云目录写新配置（用 fs::write 绕过本进程自写签名）
    
    let mut cfg_val: crate::persist::Settings = serde_json::from_str(&fs::read_to_string(cloud.join("settings.json")).unwrap()).unwrap();
    cfg_val.font_size = 24.0;
    cfg_val.paper_theme = crate::theme::PaperTheme::EyeGreen;
    fs::write(cloud.join("settings.json"), serde_json::to_string_pretty(&cfg_val).unwrap()).unwrap();
    std::thread::sleep(Duration::from_millis(15)); // 确保 mtime 毫秒不同

    app.icloud_last_poll = Instant::now() - Duration::from_secs(10);
    app.poll_icloud_changes();
    assert!((app.settings.font_size - 24.0).abs() < 0.01, "远端 iCloud 配置变更应热加载到内存：font_size={}", app.settings.font_size);
    assert_eq!(app.settings.paper_theme, crate::theme::PaperTheme::EyeGreen);

    // 在设置页点「关闭同步」-> 云端最新值（24.0）回写到本地 settings.json
    assert!(h.click_label(&mut app, "关闭同步", true));
    h.step(&mut app, 5, 20);
    assert!(!app.icloud_cfg.enabled);
    let local_s = crate::persist::load_settings(&local);
    assert!((local_s.font_size - 24.0).abs() < 0.01, "关闭回迁后本地应保留云端最新的 24.0 配置，实际 {}", local_s.font_size);

    let _ = std::fs::remove_dir_all(&root);
}
