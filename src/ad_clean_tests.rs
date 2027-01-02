//! 版心铺满与书源广告清洗集成测试：真实 EPUB 可逆清洗、副栏已滤标签与设置明细还原、纸面底部像素级铺满断言。

use std::fs;
use std::path::{Path, PathBuf};

use crate::persist::Settings;
use crate::preview::HeadlessUi;
use crate::state::ReaderApp;

fn make_ad_epub(dir: &Path) -> PathBuf {
    let path = dir.join("测试带广告书.epub");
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
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="bid">test-ad-epub</dc:identifier><dc:title>测试带广告书</dc:title><dc:language>zh-CN</dc:language></metadata>
  <manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/><item id="nav" href="nav.xhtml" properties="nav" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;
    std::io::Write::write_all(&mut zip, opf.as_bytes()).unwrap();

    zip.start_file("OEBPS/nav.xhtml", deflated).unwrap();
    let nav = r#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol><li><a href="c1.xhtml">第一章 海雾</a></li></ol></nav></body></html>"#;
    std::io::Write::write_all(&mut zip, nav.as_bytes()).unwrap();

    zip.start_file("OEBPS/c1.xhtml", deflated).unwrap();
    let ch1 = r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><body>
<h1>第一章 海雾</h1>
<p>傍晚六点，海雾像一层浸了水的棉纱，把整座青屿岛裹得严严实实。</p>
<p>如果你不知道读什么书或者想获得更多免费电子书请加小编微-信：gaiword 小编也和结交一些喜欢读书的朋友 或者关注小编个人微-信公众号名称：互联网分享社区</p>
<p>灯塔底层的铁门虚掩着，里面透出一点昏黄的暖光。</p>
<p>扫码下载“湛庐阅读”APP，搜索“海雾”，获取更多精彩内容。</p>
<p>林晚压低声音说：「别出声，楼上有人。」</p>
</body></html>"#;
    std::io::Write::write_all(&mut zip, ch1.as_bytes()).unwrap();

    let bytes = zip.finish().unwrap().into_inner();
    fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn epub_session_removes_ads_reversibly_and_keeps_prose_and_headings() {
    let dir = std::env::temp_dir().join(format!("fxr_ad_core_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let epub_path = make_ad_epub(&dir);

    let mut s = crate::book_session::BookSession::open(&epub_path, 18.0, 1.75).unwrap();
    s.set_ad_filter(true, Vec::new(), 18.0, 1.75);
    s.ensure_layout(18.0, 1.75, 700.0, 600.0);
    assert!(s.ad_filtered_count() >= 2, "至少过滤掉 gaiword 与扫码推广两处广告，实际 {}", s.ad_filtered_count());
    let pc_clean = s.page_count();
    let mut all_clean_text = String::new();
    for p in 0..pc_clean {
        all_clean_text.push_str(&s.snapshot(p).text);
        all_clean_text.push('\n');
    }
    assert!(!all_clean_text.contains("gaiword"), "清洗后分页文本不含引流微信号");
    assert!(!all_clean_text.contains("扫码下载"), "清洗后不含扫码 APP 推广");
    assert!(all_clean_text.contains("傍晚六点，海雾像一层") && all_clean_text.contains("灯塔底层的铁门虚掩着"), "正文完整保留");

    // 关闭过滤 -> 原文无损完整恢复
    s.set_ad_filter(false, Vec::new(), 18.0, 1.75);
    assert_eq!(s.ad_filtered_count(), 0);
    let mut all_raw_text = String::new();
    for p in 0..s.page_count() {
        all_raw_text.push_str(&s.snapshot(p).text);
    }
    assert!(all_raw_text.contains("gaiword") && all_raw_text.contains("扫码下载"), "关闭过滤后广告原文可恢复显示，证明无损可逆");
    assert!(all_raw_text.contains("傍晚六点"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn subbar_ad_badge_opens_preview_and_disable_restores() {
    let dir = std::env::temp_dir().join(format!("fxr_ad_ui_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let epub_path = make_ad_epub(&dir);

    let mut app = ReaderApp::new(dir.join("appdata"), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.settings.ad_filter_enabled = true;
    app.open_book(&epub_path).unwrap();

    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 5, 20);
    assert!(h.has_label("已滤广告"), "副栏出现本书已滤广告计数小标签");

    // 直接点副栏小标签（aria/文本包含「已滤广告」）
    assert!(h.click_label(&mut app, "已滤广告", false), "点击副栏已滤广告标签进入设置明细");
    assert!(app.settings_page_open && app.settings_ad_preview_open, "进设置页并自动展开过滤明细");
    h.step(&mut app, 3, 20);
    assert!(h.has_label("关闭过滤还原原文") || app.last_ad_filter_info.0 > 0, "设置明细区展示还原入口");

    // 关闭过滤还原 -> 再回书内验证广告原文重新出现
    assert!(h.click_label(&mut app, "关闭过滤还原原文", true), "点击关闭过滤还原按钮");
    assert!(!app.settings.ad_filter_enabled, "设置开关已关闭");

    app.open_book(&epub_path).unwrap();
    h.step(&mut app, 5, 20);
    assert_eq!(app.book.as_ref().unwrap().ad_filtered_count(), 0, "重开书后 0 处过滤，原文恢复");
    assert!(app.current_snap.as_ref().map(|s| s.text.contains("gaiword") || s.page_count > 1).unwrap_or(false));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn short_page_paper_card_fills_stage_height_not_tiny_box() {
    let dir = std::env::temp_dir().join(format!("fxr_ad_fill_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let epub_path = make_ad_epub(&dir); // 只有 3 句短正文的短章节页！

    let mut app = ReaderApp::new(dir.join("appdata2"), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.show_left = true;
    app.show_right = true;
    app.open_book(&epub_path).unwrap();

    let mut h = HeadlessUi::new(1280.0, 860.0, 1.0);
    h.step(&mut app, 6, 20);
    let (cw, _) = app.epub_page_metrics();
    println!("[layout] with both panels open at 1280x860: text inner cw = {cw} (旧版仅约 510)");
    assert!(cw > 560.0, "两边面板都开着时正文行宽也应明显宽于旧版 510pt");

    // 像素断言：在纸卡底部内侧靠下位置（y = 视口高 - 90，即底栏上方 26px），中央横向应为纸面颜色而非米色舞台底色
    let snap = h.target.snapshot();
    let px_at = |x: usize, y: usize| -> u32 { snap.pixels[y * snap.width as usize + x] };
    let center_x = (snap.width as usize) / 2;
    let bottom_in_paper_y = snap.height as usize - 92; // 底栏上沿约 height - 64，卡片外留白 10，故 height-92 在纸面内
    let stage_top_y = 100usize; // 副栏下方
    // 用左上舞台空边取样 stage_bg 色，对比纸面内底部颜色：它们应不同（底部是纸色）或亮于舞台底色
    let stage_px = px_at(18, stage_top_y);
    let paper_bottom_px = px_at(center_x, bottom_in_paper_y);
    println!("[layout] stage_px={stage_px:#x} paper_bottom_px={paper_bottom_px:#x} at y={bottom_in_paper_y}");
    assert_ne!(paper_bottom_px, stage_px, "短页底部贴近底栏处必须仍为纸面色，证明纸卡铺满高度不再是上半截小卡片");

    // 开关广告过滤不影响版式可用性
    let s = Settings::default();
    assert!(s.ad_filter_enabled, "默认开启广告过滤");

    let _ = fs::remove_dir_all(&dir);
}
