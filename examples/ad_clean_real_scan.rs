//! 在真实书《模型思维》缓存 EPUB 上验证广告清洗效果与误伤检查，并渲染两张验收图（版心铺满 + 副栏已滤标签进设置看明细）。

use std::path::PathBuf;

use fxrbook::preview::HeadlessUi;
use fxrbook::state::ReaderApp;

fn main() {
    let src_real = PathBuf::from("/Users/fitz.yyf/Library/Application Support/FxRbook/external_epub_cache/2D36B0DA0FAC349FED6CBBD668CCF0B8.epub");
    assert!(src_real.exists(), "真实缓存书文件应在");
    let out = PathBuf::from("/tmp/fxr_ad_shots");
    std::fs::create_dir_all(&out).unwrap();
    let tmp = PathBuf::from(format!("/tmp/fxr_ad_real_verify_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let book_copy = tmp.join("模型思维_real.epub");
    std::fs::copy(&src_real, &book_copy).unwrap();

    // 1. 纯 BookSession 实测清洗明细与原文保护（开/关过滤各统计一次）
    let mut sess = fxrbook::book_session::BookSession::open(&book_copy, 18.0, 1.75).unwrap();
    sess.set_ad_filter(true, Vec::new(), 18.0, 1.75);
    sess.ensure_layout(18.0, 1.75, 740.0, 580.0);
    let count_on = sess.ad_filtered_count();
    let samples_on = sess.ad_filtered_samples();
    let pc_on = sess.page_count();
    println!("REAL_MODEL_THINKING filter_on count={count_on} page_count={pc_on}");
    for it in samples_on.iter().take(12) {
        println!("  [{} | {}] {}", it.reason, it.where_label, it.excerpt);
    }

    // 全书拼接文本核对保留项（版权授权行、译者序感谢句、正文句子应在；gaiword 广告应不在）
    let mut full_clean = String::new();
    for p in 0..pc_on {
        full_clean.push_str(&sess.snapshot(p).text);
        full_clean.push('\n');
    }
    let has_auth = full_clean.contains("作者授权湛庐文化");
    let has_trans_prose = full_clean.contains("感谢湛庐文化和简学给我这个机会");
    let has_gaiword = full_clean.contains("gaiword");
    let has_app_ad = full_clean.contains("扫码下载“湛庐阅读”APP");
    println!("REAL_CHECKS auth_kept={} translator_prose_kept={} gaiword_present={} app_ad_present={}", has_auth, has_trans_prose, has_gaiword, has_app_ad);

    sess.set_ad_filter(false, Vec::new(), 18.0, 1.75);
    let pc_off = sess.page_count();
    let mut full_raw = String::new();
    for p in 0..pc_off {
        full_raw.push_str(&sess.snapshot(p).text);
    }
    println!("REAL_CHECKS after_disable count={} page_count={} raw_has_gaiword={}", sess.ad_filtered_count(), pc_off, full_raw.contains("gaiword"));
    assert!(has_auth && has_trans_prose, "版权页与译者序不得被误删");
    assert!(!has_gaiword && !has_app_ad, "真实书里的两处广告必须过滤干净");
    assert!(full_raw.contains("gaiword"), "关闭过滤后原广告可完整还原");

    // 2. UI 图 1：短页 + 版心更宽 + 纸面铺满舞台（用样例书短页证明短页不悬空）
    {
        let mut app = ReaderApp::new(tmp.join("app1"), true, None);
        app.force_silent_tts = true;
        app.update_auto_checked = true;
        app.settings.ad_filter_enabled = true;
        app.show_left = true;
        app.show_right = false;
        app.settings.pdf_text_mode = true;
        // 用真实《模型思维》找一段短页或正文页展示宽版心；同时主展示带已滤标签的阅读页
        app.open_book(&book_copy).unwrap();
        // 找一页正文段落适中的页（非版权页）
        let target_p = (3..app.page_count().min(80)).find(|p| {
            app.go_to_page(*p, false);
            app.ensure_page_current();
            app.current_snap.as_ref().map(|s| {
                let prose_n = s.paras.iter().filter(|pp| matches!(pp.kind, fxrbook::model::BlockKind::Paragraph)).count();
                prose_n >= 3 && !s.text.contains("版权所有") && !s.text.contains("ISBN")
            }).unwrap_or(false)
        }).unwrap_or(12);
        app.go_to_page(target_p, false);
        app.ensure_page_current();
        app.update_auto_checked = true;

        let mut h = HeadlessUi::new(1280.0, 860.0, 2.0);
        h.step(&mut app, 6, 20);
        app.update_auto_checked = true;
        h.step(&mut app, 3, 20);
        h.save_png(&out.join("ad1_wide_full_paper_badge.png")).unwrap();
        println!("saved ad1_wide_full_paper_badge.png page={} ad_n={}", app.page_index, app.book.as_ref().map(|b| b.ad_filtered_count()).unwrap_or(0));

        // 3. UI 图 2：点击副栏「已滤广告 N 处」进设置明细（展示真实被过滤的原文和还原按钮）
        let clicked = h.click_label(&mut app, "已滤广告", false);
        println!("clicked subbar ad badge: {}", clicked);
        app.update_auto_checked = true;
        h.step(&mut app, 4, 20);
        h.save_png(&out.join("ad2_settings_real_filtered_preview.png")).unwrap();
        println!("saved ad2_settings_real_filtered_preview.png settings_open={} preview={}", app.settings_page_open, app.settings_ad_preview_open);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
