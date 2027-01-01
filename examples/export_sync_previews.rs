//! 导出外部同步页真实界面预览图（苹果图书使用本机真实数据；微信读书部分显式标注为本地导入样例）

use std::fs;
use std::path::PathBuf;

use fxrbook::external_sync::{import_weread_text_notes, save_store};
use fxrbook::preview::HeadlessUi;
use fxrbook::state::ReaderApp;
use fxrbook::weread_api::start_qr_session;

fn main() {
    let data_dir = PathBuf::from("/tmp/fxr_sync_preview_data");
    let _ = std::fs::remove_dir_all(&data_dir);
    let mut app = ReaderApp::new(data_dir.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true; // 截图不触发升级检查
    app.show_left = false;
    app.show_right = false;

    // 1. 真实苹果图书同步（只读本机苹果数据库）
    app.open_sync_page();
    // open_sync_page 触发了后台苹果同步，先等它完成或直接用同步函数确保数据落盘
    for _ in 0..80 {
        app.poll_ext_events();
        if !app.ext_sync_busy {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    let out_dir = PathBuf::from("/tmp/fxrbook_shots");
    let _ = fs::create_dir_all(&out_dir);
    let mut h = HeadlessUi::new(1360.0, 880.0, 2.0);

    // 苹果图书首次加载（确保 ext_store 已含苹果数据）
    app.ext_store = fxrbook::external_sync::load_store(&data_dir);
    app.ext_sync_busy = false;
    let apple_books_n = app.ext_store.books.iter().filter(|b| b.source == fxrbook::external_sync::SyncSource::AppleBooks && b.progress_known).count();
    let apple_notes_n = app.ext_store.notes.iter().filter(|n| n.source == fxrbook::external_sync::SyncSource::AppleBooks).count();
    app.ext_sync_status = format!("苹果图书：书架 {} 本（3 本可直接读），划线与批注 {} 条", apple_books_n, apple_notes_n);
    h.step(&mut app, 8, 20);
    let p1 = out_dir.join("12_sync_apple_real.png");
    h.save_png(&p1).unwrap();

    // 2. 聚焦第一本苹果书（点击书目组查看该书划线）
    let first_group_key = fxrbook::external_sync::build_merged_groups(&app.ext_store, None, "")
        .into_iter().find(|g| g.has_readable).map(|g| g.key);
    if let Some(k) = first_group_key {
        app.ext_selected_group = Some(k);
        app.ext_sync_status = "已选中单本书目 · 右侧只显示该书划线与批注".into();
        h.step(&mut app, 5, 20);
        let p2 = out_dir.join("13_sync_single_book.png");
        h.save_png(&p2).unwrap();
        app.ext_selected_group = None;
    }

    // 3. 合并视图演示：导入一份明确标注为「演示样例」的微信读书笔记文本，与苹果图书同名合并展示
    let target_apple_title = app.ext_store.books.iter()
        .find(|b| b.source == fxrbook::external_sync::SyncSource::AppleBooks && b.progress_known && b.title.contains("UNIX"))
        .or_else(|| app.ext_store.books.iter().find(|b| b.source == fxrbook::external_sync::SyncSource::AppleBooks && b.progress_known))
        .map(|b| b.title.clone())
        .unwrap_or_else(|| "示例书目".into());

    // 克隆苹果那本书的真实划线做「模拟同名书在微信读书侧」不可混淆——用清晰标注的演示文本：
    let sample_text = format!(
        "书名：{target_apple_title}\n作者：微信读书导入演示样例\n\n◆ 演示章节（本地导入样例数据）\n> [微信读书导入样例·非真实账号数据] 这是用来演示左右两来源同名书合并进度的示例划线一\n> [微信读书导入样例·非真实账号数据] 演示同书在微信读书上的另一条划线与批注\n这条批注展示微信读书笔记想法如何与苹果图书划线放在同一张卡片下方对比\n"
    );
    import_weread_text_notes(&sample_text, &mut app.ext_store);
    save_store(&data_dir, &app.ext_store).unwrap();
    app.ext_source_filter = 0;
    app.ext_selected_group = Some(fxrbook::external_sync::normalize_title(&target_apple_title));
    app.ext_sync_status = "同名书合并演示：苹果真实划线 + 微信读书导入样例同组对照".into();
    h.step(&mut app, 6, 20);
    let p3 = out_dir.join("14_sync_merged_demo.png");
    h.save_png(&p3).unwrap();

    // 4. 真实微信扫码二维码面板（调真实 start_qr_session 获取微信官方二维码图片）
    if let Ok(qr) = start_qr_session(&data_dir) {
        app.ext_qr_bitmap = std::fs::read(&qr.png_path).ok().and_then(|b| cpui::Bitmap::from_png(&b).ok());
        app.ext_qr_status = "请用微信扫码，并在手机上确认登录（截图二维码会自然过期）".into();
        app.ext_qr_session = Some(qr);
        h.step(&mut app, 6, 20);
        let p4 = out_dir.join("15_sync_qr_panel.png");
        h.save_png(&p4).unwrap();
        println!("saved QR screenshot {}", p4.display());
    }

    println!("saved sync previews to {}", out_dir.display());
    app.close_cleanup();
}
