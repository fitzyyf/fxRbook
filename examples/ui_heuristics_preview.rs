//! 阅读页控制重组真实渲染预览（10 条 UI 规范落地）：真实书页 + 真实 Bing 翻译 + 真实撤销条与状态灯。
//! 只读复制用户书架到临时目录，不改用户正式数据。

use std::path::PathBuf;

use fxrbook::model::BlockKind;
use fxrbook::preview::HeadlessUi;
use fxrbook::state::{ReaderApp, RightTab};

fn main() {
    let out = PathBuf::from("/tmp/fxr_uh_shots");
    std::fs::create_dir_all(&out).unwrap();
    let tmp = PathBuf::from(format!("/tmp/fxr_uh_preview_data_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let icloud_lib = PathBuf::from("/Users/fitz.yyf/Library/Mobile Documents/com~apple~CloudDocs/FxRbook/library.json");
    if icloud_lib.exists() {
        std::fs::copy(&icloud_lib, tmp.join("library.json")).unwrap();
    }

    let mut app = ReaderApp::new(tmp.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.settings.tts_mode = fxrbook::persist::TtsMode::System;
    app.settings.auto_next_page = false;
    app.settings.pdf_text_mode = true;
    app.settings.translate.target_lang = "en".into();
    app.library = fxrbook::persist::load_library(&tmp);

    // 找中文长书《雨夜灯塔》或第一本存在的 EPUB
    let zh_epub = app.library.iter()
        .find(|e| e.path.exists() && e.title.contains("雨夜灯塔") && e.format == fxrbook::model::BookFormat::Epub)
        .or_else(|| app.library.iter().find(|e| e.path.exists() && e.format == fxrbook::model::BookFormat::Epub))
        .cloned();
    if let Some(e) = zh_epub {
        app.open_book(&e.path).unwrap();
    }
    app.show_left = false;
    app.show_right = false; // 验证不开右面板也能就地翻译阅读

    let mut h = HeadlessUi::new(1280.0, 860.0, 2.0);
    h.step(&mut app, 6, 20);
    app.ensure_page_current();

    // 选第一段正文首句 -> 真实调就地翻译（真实 Bing 网络翻译）
    let sel = app.current_snap.as_ref().and_then(|s| {
        let p = s.paras.iter().find(|p| matches!(p.kind, BlockKind::Paragraph) && p.end - p.start > 16)?;
        Some((p.start, p.end))
    });
    if let Some((s, e)) = sel {
        app.select_range(s, e);
        h.step(&mut app, 3, 16);
        app.translate_selected_inline();
        // 等真实网络翻译回来
        let t0 = std::time::Instant::now();
        while t0.elapsed() < std::time::Duration::from_secs(10) {
            h.pump_realtime(&mut app, 0.3);
            if h.has_label("译文") && !app.is_translating_key(&fxrbook::state::TransKey {
                target_lang: "en".into(), page: app.page_index, start: s, end: e,
            }) {
                break;
            }
        }
        h.step(&mut app, 5, 20);
        assert!(!app.show_right, "就地翻译全程未强开右侧面板");
        h.save_png(&out.join("u1_inline_translate_clean_bars.png")).unwrap();
        println!("saved u1_inline_translate_clean_bars.png");

        // 图 2：打开伴读面板、切一次多角色触发撤销条，并静音真实播放本页显示「暂停/停止/正在朗读」状态
        app.show_right = true;
        app.right_tab = RightTab::Companion;
        app.set_multi_role(!app.settings.multi_role); // 触发撤销栈
        app.start_reading_from(Some(s));
        h.pump_realtime(&mut app, 1.4);
        h.step(&mut app, 5, 20);
        h.save_png(&out.join("u2_companion_undo_playing_state.png")).unwrap();
        println!("saved u2_companion_undo_playing_state.png playing={} paused={} undo={}", app.tts_snap.active, app.tts_snap.paused, app.can_undo_voice_change());
        app.stop_reading();
    } else {
        panic!("没有找到可用的真实 EPUB 书");
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
