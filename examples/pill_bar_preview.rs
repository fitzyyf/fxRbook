//! 气泡互斥单开与宋体切换预览图（结束后恢复用户原设置）。
use std::fs;
use std::path::PathBuf;
use fxrbook::preview::HeadlessUi;
use fxrbook::state::ReaderApp;

fn main() {
    let out = PathBuf::from("/tmp/fxr_bubble_font_shots");
    let _ = fs::create_dir_all(&out);
    let tmp = PathBuf::from(format!("/tmp/fxr_bubble_data_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let mut app = ReaderApp::new(tmp.clone(), true, None);
    let orig_font = app.settings.font_family.clone();
    let orig_fs = app.settings.font_size;

    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.show_left = true;
    app.show_right = false;
    app.settings.font_size = 18.0;
    app.settings.font_family.clear();
    app.settings.inline_bilingual = false;

    let sdir = PathBuf::from("/Users/fitz.yyf/Library/Application Support/FxRbook/samples");
    if let Ok(rd) = fs::read_dir(&sdir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|s| s == "epub").unwrap_or(false) {
                let _ = app.open_book(&p);
                break;
            }
        }
    }

    let mut h = HeadlessUi::new(1360.0, 880.0, 2.0);
    h.step(&mut app, 6, 20);
    app.toast = None;

    let c1 = h.click_label(&mut app, "伴读", true);
    h.step(&mut app, 4, 20);
    app.toast = None;
    h.step(&mut app, 2, 20);
    h.save_png(&out.join("b_1_companion.png")).unwrap();
    println!("saved b_1_companion click={} kind={} bits={}", c1, app.bubble_kind, app.bubble_open_bits);

    let c2 = h.click_label(&mut app, "排版", true);
    h.step(&mut app, 3, 20);
    let c3 = h.click_label(&mut app, "宋体", true);
    h.step(&mut app, 6, 20);
    app.toast = None;
    h.step(&mut app, 2, 20);
    h.save_png(&out.join("b_2_font_song.png")).unwrap();
    println!("saved b_2_font_song c2={} c3={} kind={} bits={} font={}", c2, c3, app.bubble_kind, app.bubble_open_bits, app.settings.font_family);

    // 恢复用户原设置，不污染配置文件
    app.settings.font_family = orig_font;
    app.settings.font_size = orig_fs;
    app.save_settings_now();
    let _ = fs::remove_dir_all(&tmp);
}
