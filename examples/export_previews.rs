//! 主线程真实数据离屏实拍：驱动真实多角色静音朗读与真实在线翻译，导出界面 PNG 供视觉验收。
//! 运行：cargo run --example export_previews

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fxrbook::preview::HeadlessUi;
use fxrbook::state::{ReaderApp, RightTab};
use fxrbook::theme::PaperTheme;

fn find_sub(text: &str, needle: &str) -> Option<usize> {
    text.find(needle)
}

fn main() {
    let data_dir = PathBuf::from("/tmp/fxrbook_shot_data");
    let out_dir = PathBuf::from("/tmp/fxrbook_shots");
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&out_dir);
    std::fs::create_dir_all(&out_dir).unwrap();

    let mut app = ReaderApp::new(data_dir.clone(), true, None);
    app.force_silent_tts = true;
    app.show_left = true;
    app.show_right = true;
    app.right_tab = RightTab::Companion;
    app.settings.paper_theme = PaperTheme::WarmPaper;
    app.settings.multi_role = true;

    let mut h = HeadlessUi::new(1440.0, 920.0, 1.5);
    h.step(&mut app, 30, 25); // 让演员识别扫描跑完

    // 加一个当前页书签让左栏展示书签区
    app.toggle_bookmark_current_page();
    h.step(&mut app, 4, 20);

    // 从林晚第一段对话开读，画面正好高亮在角色台词上
    app.expanded_role = Some("林晚".to_string());
    let lin_off = find_sub(&app.current_snap.as_ref().unwrap().text, "别出声").unwrap_or(0);
    let seg_off = app.sentence_bounds_containing(lin_off).map(|(s, _)| s).unwrap_or(0);
    app.start_reading_from(Some(seg_off));

    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(12) {
        h.pump_realtime(&mut app, 0.12);
        let is_named_dlg = app.reading_session && app.companion_focus().0 == "林晚";
        if is_named_dlg && app.tts_snap.word_global_range.is_some() {
            // 再读 0.35 秒让词高亮稳定在句中位置
            h.pump_realtime(&mut app, 0.35);
            break;
        }
    }
    println!("[shot 1] roles={:?} speaker={} snap_active={}", app.role_configs.iter().map(|r| r.speaker.as_str()).collect::<Vec<_>>(), app.companion_focus().0, app.tts_snap.active);
    h.step(&mut app, 2, 16);
    let p1 = out_dir.join("01_epub_multivoice_companion.png");
    h.save_png(&p1).unwrap();
    app.stop_reading();
    println!("saved {}", p1.display());

    // 2. PDF 原版书页 + 高亮叠加 + 目录
    let sample_dir = data_dir.join("samples");
    let pdf_path: PathBuf = app.library.iter().find(|e| e.format.label() == "PDF").map(|e| e.path.clone())
        .unwrap_or_else(|| sample_dir.join("雨夜来信 · PDF 原版演示.pdf"));
    app.open_book(&pdf_path).expect("打开 PDF 示例");
    app.show_left = true;
    app.settings.pdf_text_mode = false;
    app.paper_or_zoom_reset();
    app.go_to_page(1, false);
    h.step(&mut app, 20, 25);

    let (pdf_seg_start, pdf_target_start) = {
        let txt = &app.current_snap.as_ref().unwrap().text;
        for sg in &app.page_segments {
            if let Some(sl) = txt.get(sg.start..sg.end) {
                if sl.contains("迟到") {
                    println!("[debug pdf seg] {:?} speaker={}", sl, sg.speaker);
                }
            }
        }
        let seg = app.page_segments.iter().find(|sg| {
            txt.get(sg.start..sg.end).map(|sl| sl.chars().filter(|c| !c.is_whitespace()).collect::<String>().contains("你迟到了")).unwrap_or(false)
        }).cloned();
        match seg {
            Some(s) => (s.start, s.start),
            None => (0, 0),
        }
    };
    app.start_reading_from(Some(pdf_seg_start));
    let t1 = Instant::now();
    while t1.elapsed() < Duration::from_secs(10) {
        h.pump_realtime(&mut app, 0.04);
        let in_target = app.current_active_seg_range().map(|(s, _)| s == pdf_target_start).unwrap_or(false);
        if in_target && app.reading_session && app.current_active_word_range().is_some() {
            break;
        }
    }
    println!("[shot 2] pdf pages={} active_seg={:?} word={:?} speaker={}", app.page_count(), app.current_active_seg_range(), app.current_active_word_range(), app.companion_focus().0);
    let p2 = out_dir.join("02_pdf_original_overlay_toc.png");
    h.save_png(&p2).unwrap();
    app.stop_reading();
    println!("saved {}", p2.display());

    // 3. 英文书句子翻译（真实 Bing 在线翻译）
    let en_path: PathBuf = app.library.iter().find(|e| e.path.to_string_lossy().contains("Lighthouse Letters")).map(|e| e.path.clone()).unwrap();
    app.open_book(&en_path).expect("打开英文 EPUB");
    app.show_left = false;
    app.show_right = true;
    app.right_tab = RightTab::Translate;
    app.settings.paper_theme = PaperTheme::PureWhite;
    app.settings.translate.target_lang = "zh-Hans".into();
    h.step(&mut app, 20, 25);

    let en_sel = {
        let txt = &app.current_snap.as_ref().unwrap().text;
        let off = find_sub(txt, "You must be Miss Bennett").or_else(|| find_sub(txt, "Clara")).unwrap_or(0);
        app.sentence_bounds_containing(off).or_else(|| Some((off, (off + 80).min(txt.len())))).unwrap()
    };
    app.select_range(en_sel.0, en_sel.1);
    app.translate_current_focus_sentence();

    let t2 = Instant::now();
    while t2.elapsed() < Duration::from_secs(25) {
        h.pump_realtime(&mut app, 0.12);
        if let Some((_, p)) = app.focused_translation() {
            if !p.translated.is_empty() || p.error.is_some() {
                break;
            }
        }
    }
    h.step(&mut app, 4, 20);
    if let Some((_, p)) = app.focused_translation() {
        println!("[shot 3] provider={} translated={} err={:?}", p.provider, p.translated, p.error);
    } else {
        println!("[shot 3] WARNING no focused translation yet");
    }
    let p3 = out_dir.join("03_en_sentence_translation.png");
    h.save_png(&p3).unwrap();
    println!("saved {}", p3.display());

    // 4. 整页双语对照（全部本页段落逐步翻译填充）
    app.translate_whole_page_compare();
    let t3 = Instant::now();
    while t3.elapsed() < Duration::from_secs(60) {
        h.pump_realtime(&mut app, 0.3);
        let rows = app.current_page_compare_rows();
        let total = rows.len();
        let done = rows.iter().filter(|(_, _, p, _)| p.as_ref().map(|x| x.error.is_none() && !x.translated.is_empty()).unwrap_or(false)).count();
        if total > 0 && done >= total {
            break;
        }
    }
    let rows_now = app.current_page_compare_rows();
    if let Some(r) = rows_now.get(1).or_else(|| rows_now.first()) {
        app.select_range(r.0.start, r.0.end);
        app.focus_trans_key = Some(r.0.clone());
    }
    h.step(&mut app, 4, 20);
    println!("[shot 4] parallel rows done={}/{}", rows_now.iter().filter(|(_, _, p, _)| p.as_ref().map(|x| !x.translated.is_empty()).unwrap_or(false)).count(), rows_now.len());
    let p4 = out_dir.join("04_en_bilingual_page_compare.png");
    h.save_png(&p4).unwrap();
    println!("saved {}", p4.display());

    // 5. 书架首页（封面插画 + 阅读进度）
    app.close_to_library();
    // 让第一本示例书也留下阅读进度，展示进度条层次
    h.step(&mut app, 6, 30);
    let p5 = out_dir.join("05_library_shelf.png");
    h.save_png(&p5).unwrap();
    println!("saved {}", p5.display());


    // 6. 墨夜深色主题 + 自定义模型设置面板（验证深色对比度与 API Key 密码框）
    app.open_book(&sample_dir.join("雨夜灯塔 · 多角色有声书.epub")).expect("打开中文 EPUB 做夜读图");
    app.show_left = false;
    app.show_right = true;
    app.right_tab = RightTab::Translate;
    app.settings.paper_theme = PaperTheme::Night;
    app.settings.translate.engine = fxrbook::translate::TranslateEngine::OpenAICompatible;
    app.settings.translate.base_url = "https://api.openai.com/v1".into();
    app.settings.translate.model = "gpt-4o-mini".into();
    app.settings.translate.api_key = "demo-key-12345678".into();
    app.selected_range = None;
    h.step(&mut app, 8, 25);
    // 夜读模式下点选一个英文/中文句子展示深色下的选中高亮
    {
        let txt = app.current_snap.as_ref().unwrap().text.clone();
        if let Some(pos) = find_sub(&txt, "Mayday, mayday") {
            if let Some((s, e)) = app.sentence_bounds_containing(pos) {
                app.select_range(s, e);
            }
        }
    }
    h.step(&mut app, 4, 20);
    let p6 = out_dir.join("06_night_custom_model.png");
    h.save_png(&p6).unwrap();
    println!("saved {}", p6.display());
    app.settings.translate.api_key.clear();

    app.close_cleanup();
    println!("ALL_PREVIEWS_EXPORTED -> {}", out_dir.display());
}

trait PreviewReset {
    fn paper_or_zoom_reset(&mut self);
}

impl PreviewReset for ReaderApp {
    fn paper_or_zoom_reset(&mut self) {
        self.pdf_zoom = 1.0;
        self.settings.paper_theme = PaperTheme::WarmPaper;
        self.settings.paper_theme = PaperTheme::WarmPaper;
    }
}

#[allow(dead_code)]
fn _path_keep(p: &Path) -> &Path { p }
