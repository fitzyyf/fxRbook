//! 阅读体验四态真实渲染预览（借鉴 Torto 产品体验、全部自研 Rust/CPUI 绘制）：
//! 双栏阅读 / 内联双语（真实 Bing 翻译）/ 连续滑动按章 / 专注自动脚注浮卡。

use std::path::PathBuf;

use fxrbook::model::BlockKind;
use fxrbook::preview::HeadlessUi;
use fxrbook::state::ReaderApp;

fn fs_write_all(p: &std::path::Path, b: Vec<u8>) {
    std::fs::write(p, b).unwrap();
}

fn main() {
    let out = PathBuf::from("/tmp/fxr_rx_shots");
    std::fs::create_dir_all(&out).unwrap();
    let tmp = PathBuf::from(format!("/tmp/fxr_rx_preview_data_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let zh_epub = PathBuf::from("/Users/fitz.yyf/Library/Application Support/FxRbook/samples/雨夜灯塔 · 多角色有声书.epub");
    assert!(zh_epub.exists(), "样例书应存在");

    // 1) 双栏阅读
    {
        let mut app = ReaderApp::new(tmp.join("two_col"), true, None);
        app.force_silent_tts = true;
        app.update_auto_checked = true;
        app.show_left = false;
        app.show_right = false;
        app.settings.pdf_text_mode = true;
        app.open_book(&zh_epub).unwrap();
        app.go_to_page(1, false);
        app.ensure_page_current();
        app.set_read_layout_mode(1);
        app.update_auto_checked = true;
        let mut h = HeadlessUi::new(1360.0, 880.0, 2.0);
        h.step(&mut app, 6, 20);
        app.update_auto_checked = true;
        app.toast = None;
        h.step(&mut app, 3, 20);
        h.save_png(&out.join("rx1_two_column.png")).unwrap();
        println!("saved rx1_two_column.png columns={} page={}", app.view_columns.len(), app.page_index);
    }

    // 2) 内联双语（真实 Bing 在线翻译当前页各段，右栏保持关闭）
    {
        let mut app = ReaderApp::new(tmp.join("inline_bi"), true, None);
        app.force_silent_tts = true;
        app.update_auto_checked = true;
        app.show_left = false;
        app.show_right = false;
        app.settings.translate.target_lang = "en".into();
        app.settings.translate.engine = fxrbook::translate::TranslateEngine::OnlineAuto;
        app.settings.inline_bilingual = true;
        app.open_book(&zh_epub).unwrap();
        app.go_to_page(1, false);
        app.ensure_page_current();
        app.set_translation_view_mode(1); // 内联双语

        let mut h = HeadlessUi::new(1280.0, 880.0, 2.0);
        h.step(&mut app, 5, 20);
        // 等真实 Bing 翻译回来（最多等 14 秒；返回结构里的译文来自真实网络）
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(14);
        while std::time::Instant::now() < deadline {
            h.pump_realtime(&mut app, 0.4);
            let pg = app.page_index;
            let expected = app.current_snap.as_ref().map(|s| s.paras.iter().filter(|p| p.end > p.start).count()).unwrap_or(1);
            let done = app.tr_results.iter().filter(|(k, p)| k.page == pg && p.error.is_none() && !p.translated.is_empty()).count();
            if done >= expected.saturating_sub(1).max(1) && !app.is_translating_any() {
                break;
            }
        }
        app.update_auto_checked = true;
        app.toast = None;
        h.step(&mut app, 6, 20);
        let tr_count = app.tr_results.values().filter(|p| p.error.is_none() && !p.translated.is_empty()).count();
        println!("saved rx2_inline_bilingual.png real_translated_pairs={} show_right={}", tr_count, app.show_right);
        h.save_png(&out.join("rx2_inline_bilingual.png")).unwrap();
        assert!(tr_count > 0, "内联双语至少应有真实译文填充");
    }

    // 3) 连续滑动按章阅读
    {
        let mut app = ReaderApp::new(tmp.join("cont"), true, None);
        app.force_silent_tts = true;
        app.update_auto_checked = true;
        app.show_left = false;
        app.show_right = false;
        app.settings.pdf_text_mode = true;
        app.open_book(&zh_epub).unwrap();
        app.set_read_layout_mode(2);
        app.update_auto_checked = true;
        let mut h = HeadlessUi::new(1280.0, 880.0, 2.0);
        h.step(&mut app, 6, 20);
        app.update_auto_checked = true;
        app.toast = None;
        h.step(&mut app, 3, 20);
        h.save_png(&out.join("rx3_continuous_chapter.png")).unwrap();
        println!("saved rx3_continuous_chapter.png labels={:?} paras={}", app.page_turn_labels(), app.current_snap.as_ref().map(|s| s.paras.len()).unwrap_or(0));
    }

    // 4) 专注模式自动脚注预览（Torto reference-preview 风格蓝标卡片）
    {
        let fn_epub = tmp.join("脚注示例.epub");
        {
            let buf = std::io::Cursor::new(Vec::new());
            let mut zip = zip::ZipWriter::new(buf);
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("mimetype", stored).unwrap();
            std::io::Write::write_all(&mut zip, b"application/epub+zip").unwrap();
            zip.start_file("META-INF/container.xml", deflated).unwrap();
            std::io::Write::write_all(&mut zip, b"<?xml version=\"1.0\"?><container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>").unwrap();
            zip.start_file("OEBPS/content.opf", deflated).unwrap();
            let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="bid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="bid">fn-book</dc:identifier><dc:title>交互设计实证方法</dc:title><dc:language>zh-CN</dc:language></metadata>
  <manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/><item id="nav" href="nav.xhtml" properties="nav" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;
            std::io::Write::write_all(&mut zip, opf.as_bytes()).unwrap();
            zip.start_file("OEBPS/nav.xhtml", deflated).unwrap();
            std::io::Write::write_all(&mut zip, r#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol><li><a href="c1.xhtml">第四章 指标与偏差</a></li></ol></nav></body></html>"#.as_bytes()).unwrap();
            zip.start_file("OEBPS/c1.xhtml", deflated).unwrap();
            let html = r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><body>
<h1>第四章 指标与偏差</h1>
<p>这项技术最初在基准实验中展现出稳定优势[1]，随后在真实业务流程中被大规模采用[2]，成为团队默认的工程基线。</p>
<p>研究者指出，任何新方法都要警惕指标与实际体验之间的偏差，不能只看单次测试结果，而要回到真实读者与使用者的长期感受。</p>
<p>实验小组在三个不同地区的样本上重复了同一套流程，结果保持了高度一致。</p>
<p>[1] MacKenzie &amp; Zhang, 1997. 人机交互界面可用性评估方法研究。</p>
<p>[2] Koltringer &amp; Grechenig, 2004. 复杂软件系统的可访问性与测量偏差综述。</p>
</body></html>"#;
            std::io::Write::write_all(&mut zip, html.as_bytes()).unwrap();
            fs_write_all(&fn_epub, zip.finish().unwrap().into_inner());
        }
        let mut fn_app = ReaderApp::new(tmp.join("fnfocus_app"), true, None);
        fn_app.force_silent_tts = true;
        fn_app.update_auto_checked = true;
        fn_app.show_left = false;
        fn_app.show_right = false;
        fn_app.open_book(&fn_epub).unwrap();
        fn_app.ensure_page_current();
        let first_p = fn_app.current_snap.as_ref().and_then(|s| s.paras.iter().find(|p| matches!(p.kind, BlockKind::Paragraph)).map(|p| p.start)).unwrap_or(0);
        fn_app.settings.focus_mode = 1; // 周边淡化
        fn_app.focus_para_anchor = Some(first_p);
        fn_app.selected_range = None;
        let mut h = HeadlessUi::new(1280.0, 880.0, 2.0);
        h.step(&mut fn_app, 5, 20);
        fn_app.update_auto_checked = true;
        h.step(&mut fn_app, 3, 20);
        h.save_png(&out.join("rx4_focus_auto_footnote.png")).unwrap();
        println!("saved rx4_focus_auto_footnote.png has_auto_fn={}", h.has_label("脚注预览"));
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
