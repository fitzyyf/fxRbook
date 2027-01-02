//! 借鉴 Torto 风格后的真实 UI 验收预览：专注周边淡化、一句一行与选中工具条、书架列表视图。
//! 使用真实书页与真实 iCloud 书架只读数据，不改动用户正式配置。

use std::path::PathBuf;

use fxrbook::model::BlockKind;
use fxrbook::preview::HeadlessUi;
use fxrbook::state::ReaderApp;

fn main() {
    let out_dir = PathBuf::from("/tmp/fxr_borrow_shots");
    std::fs::create_dir_all(&out_dir).unwrap();
    let tmp = PathBuf::from(format!("/tmp/fxr_borrow_prev_data_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let icloud_root = PathBuf::from("/Users/fitz.yyf/Library/Mobile Documents/com~apple~CloudDocs/FxRbook");
    // 复制真实书架到隔离临时目录
    if icloud_root.join("library.json").exists() {
        std::fs::copy(icloud_root.join("library.json"), tmp.join("library.json")).unwrap();
    }

    // 1 & 2：找书架里真实存在的 EPUB 书打开（优先雨夜灯塔/含中文长段的书）
    let mut app = ReaderApp::new(tmp.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.library = fxrbook::persist::load_library(&tmp);
    let epub_entry = app.library.iter().find(|e| e.path.exists() && e.format == fxrbook::model::BookFormat::Epub).cloned();
    if let Some(e) = epub_entry {
        app.open_book(&e.path).unwrap();
        app.show_left = false;
        app.show_right = false;
        app.settings.pdf_text_mode = true;
        let mut h = HeadlessUi::new(1360.0, 880.0, 2.0);
        h.step(&mut app, 6, 20);
        app.ensure_page_current();

        // 选中间的正文段作为聚焦段
        let mid_p = app.current_snap.as_ref().and_then(|s| {
            let body: Vec<_> = s.paras.iter().filter(|p| matches!(p.kind, BlockKind::Paragraph | BlockKind::Quote) && p.end - p.start > 20).collect();
            body.get(body.len() / 2).or_else(|| body.first()).map(|p| (p.start, p.end))
        });

        // 图 1：周边淡化模式（键盘 F 对应生产接口 cycle_focus_mode）
        if let Some((ps, pe)) = mid_p {
            app.focus_para_anchor = Some(ps);
            app.settings.focus_mode = 1; // 周边淡化
            h.step(&mut app, 5, 20);
            h.save_png(&out_dir.join("ui1_focus_dim_real.png")).unwrap();
            println!("saved ui1_focus_dim_real.png focus=({ps},{pe})");

            // 图 2：当前段「一句一行」+ 选中其中一句出现轻工具条
            app.settings.focus_mode = 0;
            let sub = fxrbook::reading_focus::sentence_ranges(&app.current_snap.as_ref().unwrap().text[ps..pe]);
            if let Some(&(sa, sb)) = sub.first() {
                app.select_range(ps + sa, ps + sb);
            }
            app.sentence_split_paras.insert(ps);
            h.step(&mut app, 5, 20);
            h.save_png(&out_dir.join("ui2_sentence_split_real.png")).unwrap();
            println!("saved ui2_sentence_split_real.png split_rows={}", sub.len());
        }
    }

    // 3：书架列表视图（真实书架与封面）
    {
        let mut app2 = ReaderApp::new(tmp.clone(), false, None);
        app2.force_silent_tts = true;
        app2.update_auto_checked = true;
        app2.library = fxrbook::persist::load_library(&tmp);
        app2.settings.library_list_view = true;
        let mut h2 = HeadlessUi::new(1280.0, 820.0, 2.0);
        h2.step(&mut app2, 4, 20);
        h2.pump_realtime(&mut app2, 0.6);
        h2.save_png(&out_dir.join("ui3_shelf_list_real.png")).unwrap();
        println!("saved ui3_shelf_list_real.png");
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
