//! 渲染升级入口与提示胶囊界面实拍（用真实组件渲染）

use std::path::PathBuf;
use fxrbook::preview::HeadlessUi;
use fxrbook::state::ReaderApp;
use fxrbook::updater::UpdateEvent;

fn main() {
    let dir = PathBuf::from("/tmp/fxr_upd_ui_shot_data");
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    app.show_left = false;

    app.apply_update_event(UpdateEvent::Available {
        version: "0.1.2".into(),
        summary: "增量包 3.1 MB".into(),
        bytes: 3282066,
        is_delta: true,
    });
    let mut h = HeadlessUi::new(1280.0, 800.0, 2.0);
    h.step(&mut app, 8, 20);
    let out1 = PathBuf::from("/tmp/fxrbook_shots/09_update_shelf_available.png");
    h.save_png(&out1).unwrap();

    let pdfs: Vec<PathBuf> = std::fs::read_dir(dir.join("samples")).unwrap()
        .filter_map(|e| {
            let p = e.ok()?.path();
            if p.extension().map(|s| s == "pdf").unwrap_or(false) { Some(p) } else { None }
        })
        .collect();
    app.open_book(&pdfs[0]).unwrap();
    app.apply_update_event(UpdateEvent::Progress { stage: "下载增量包".into(), pct: 64 });
    h.step(&mut app, 6, 20);
    let out2 = PathBuf::from("/tmp/fxrbook_shots/10_update_progress.png");
    h.save_png(&out2).unwrap();

    app.apply_update_event(UpdateEvent::ReadyRestart {
        version: "0.1.2".into(),
        app_path: PathBuf::from("/Applications/阅伴.app"),
        used_full: false,
        bytes_downloaded: 3282066,
    });
    h.step(&mut app, 6, 20);
    let out3 = PathBuf::from("/tmp/fxrbook_shots/11_update_ready_restart.png");
    h.save_png(&out3).unwrap();

    println!("saved {} / {} / {}", out1.display(), out2.display(), out3.display());
    app.close_cleanup();
    let _ = std::fs::remove_dir_all(&dir);
}
