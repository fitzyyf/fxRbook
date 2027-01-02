//! 用户实测问题回归测试：大体积纯图片扫描 PDF 不卡死主线程；在线/系统语音选择器一键切换生效。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::preview::HeadlessUi;
use crate::state::ReaderApp;
use crate::persist::TtsMode;

/// 生成纯图像、零文字层的多页 PDF（PDF 规范允许不加 Filter 的原始 RGB 流）。
fn write_image_only_pdf(path: &Path, pages: usize, w: usize, h: usize) -> Vec<u8> {
    let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets: Vec<usize> = vec![0]; // object 0 reserved

    let write_obj = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, num: usize, body: &[u8]| {
        while offsets.len() <= num {
            offsets.push(0);
        }
        offsets[num] = out.len();
        out.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };

    write_obj(&mut out, &mut offsets, 1, b"<< /Type /Catalog /Pages 2 0 R >>");

    let mut kids = Vec::new();
    for i in 0..pages {
        let page_obj = 3 + i * 3;
        kids.push(format!("{page_obj} 0 R"));
    }
    let pages_dict = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages);
    write_obj(&mut out, &mut offsets, 2, pages_dict.as_bytes());

    // 构造带几条灰色书页纹理的 RGB 图像数据
    let mut rgb = vec![248u8; w * h * 3];
    for y in (h / 6)..(h * 5 / 6) {
        if (y / 3) % 2 == 0 {
            for x in (w / 8)..(w * 7 / 8) {
                let idx = (y * w + x) * 3;
                rgb[idx] = 150;
                rgb[idx + 1] = 155;
                rgb[idx + 2] = 165;
            }
        }
    }

    for i in 0..pages {
        let page_obj = 3 + i * 3;
        let content_obj = page_obj + 1;
        let image_obj = page_obj + 2;

        let content = format!("q {w} 0 0 {h} 0 0 cm /Im{i} Do Q\n");
        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] /Resources << /XObject << /Im{i} {image_obj} 0 R >> >> /Contents {content_obj} 0 R >>"
        );
        write_obj(&mut out, &mut offsets, page_obj, page_dict.as_bytes());

        offsets.resize(content_obj + 1, 0);
        offsets[content_obj] = out.len();
        out.extend_from_slice(format!("{content_obj} 0 obj\n<< /Length {} >>\nstream\n{content}endstream\nendobj\n", content.len()).as_bytes());

        offsets.resize(image_obj + 1, 0);
        offsets[image_obj] = out.len();
        out.extend_from_slice(
            format!(
                "{image_obj} 0 obj\n<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
                rgb.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&rgb);
        out.extend_from_slice(b"\nendstream\nendobj\n");
    }

    let max_obj = offsets.len() - 1;
    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", max_obj + 1).as_bytes());
    for num in 1..=max_obj {
        out.extend_from_slice(format!("{:010} 00000 n \n", offsets[num]).as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n", max_obj + 1).as_bytes(),
    );
    std::fs::write(path, &out).unwrap();
    out
}

#[test]
fn image_only_pdf_300_pages_opens_scans_and_caches_without_main_thread_freeze() {
    let dir = std::env::temp_dir().join(format!("fxr_imgpdf_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pdf_path = dir.join("scan300.pdf");
    write_image_only_pdf(&pdf_path, 300, 120, 180);

    // 先确认 PDFKit 能正常打开且确实没有文字层
    let eng = crate::pdf_engine::PdfEngine::open(&pdf_path).expect("PDFKit 打开 300 页纯图 PDF");
    assert_eq!(eng.page_count, 300);
    assert!(eng.native_text(0).trim().is_empty(), "测试 PDF 必须没有原生文字层");

    let mut app = ReaderApp::new(dir.clone(), false, None);
    let t_open = Instant::now();
    app.open_book(&pdf_path).expect("打开 300 页纯图 PDF");
    let open_dt = t_open.elapsed();
    assert_eq!(app.page_count(), 300);

    // 主线程跑演员扫描与 OCR 预读期间逐帧测时：任何一帧都不允许出现 OCR 级卡顿
    let mut max_tick = Duration::ZERO;
    let mut total_ticks_time = Duration::ZERO;
    for _ in 0..40 {
        let t0 = Instant::now();
        app.tick(1360.0, 880.0);
        let dt = t0.elapsed();
        max_tick = max_tick.max(dt);
        total_ticks_time += dt;
    }

    // 连续 20 次取同一页原版书页位图：必须全部命中 cpui::Bitmap 缓存（微秒级，不重渲染不拷贝像素）
    app.book.as_mut().unwrap().render_pdf_bitmap(0, 1200).expect("首次渲染书页位图");
    let t_cache0 = Instant::now();
    for _ in 0..20 {
        let b = app.book.as_mut().unwrap().render_pdf_bitmap(0, 1200).expect("缓存位图");
        assert!(b.size().0 > 500);
    }
    let cached_20_dt = t_cache0.elapsed();

    // 触发全书搜索（300 页无原生文字，也不允许同步触发 OCR 卡帧）
    app.search_query = "灯塔".to_string();
    app.run_search();
    let mut max_search_tick = Duration::ZERO;
    for _ in 0..40 {
        let t0 = Instant::now();
        app.tick(1360.0, 880.0);
        max_search_tick = max_search_tick.max(t0.elapsed());
    }

    println!(
        "[pdf perf] 300p image-only open={open_dt:?} max_scan_tick={max_tick:?} avg_scan_tick={:?} bitmap_20_cached={cached_20_dt:?} max_search_tick={max_search_tick:?}",
        total_ticks_time / 40
    );
    assert!(open_dt < Duration::from_secs(3), "打开耗时过长：{open_dt:?}");
    assert!(max_tick < Duration::from_millis(500), "演员扫描期间出现主线程卡顿帧：{max_tick:?}");
    assert!(cached_20_dt < Duration::from_millis(150), "20 次缓存位图取用耗时异常（未命中缓存）：{cached_20_dt:?}");
    assert!(max_search_tick < Duration::from_millis(500), "PDF 搜索期间出现主线程卡顿帧：{max_search_tick:?}");

    app.close_cleanup();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ui_switch_tts_engine_between_online_and_system_remaps_voices_and_persists() {
    let dir: PathBuf = std::env::temp_dir().join(format!("fxr_tts_mode_ui_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    assert_eq!(app.settings.tts_mode, TtsMode::EdgeOnline, "默认应为在线自然声");

    let mut h = HeadlessUi::new(1440.0, 920.0, 1.0);
    h.step(&mut app, 8, 16);
    assert!({ h.press_shortcut(&mut app, cpui::Shortcut::new('b')); h.step(&mut app, 4, 20); true }, "点击工具条伴读打开气泡");
    h.step(&mut app, 3, 16);
    assert_eq!(app.bubble_kind, 1);
    assert!(h.has_label("声音"), "伴读气泡应显示声音引擎切换行");
    assert!(h.has_label("在线自然声") && h.has_label("系统语音"), "应有在线自然声与系统语音两个可选项");

    // 切到系统语音
    assert!(h.click_label(&mut app, "系统语音", true), "点击「系统语音」应成功");
    assert_eq!(app.settings.tts_mode, TtsMode::System);
    assert!(app.role_configs.iter().all(|r| !r.voice_id.ends_with("Neural")), "切到系统语音后角色声线必须全部换为系统声线");
    assert!(app.voice_options_for_book().iter().all(|(id, _)| !id.ends_with("Neural")), "声线下拉也应切为系统声线");

    // 切回在线自然声
    assert!(h.click_label(&mut app, "在线自然声", true), "点击「在线自然声」应成功");
    assert_eq!(app.settings.tts_mode, TtsMode::EdgeOnline);
    assert!(app.role_configs.iter().all(|r| r.voice_id.ends_with("Neural")), "切回在线后角色声线必须全部为 Edge 神经声线");
    assert!(app.voice_options_for_book().iter().all(|(id, _)| id.ends_with("Neural")), "声线下拉应为 Edge 神经声线");

    app.save_settings_now();
    let reloaded = ReaderApp::new(dir.clone(), false, None);
    assert_eq!(reloaded.settings.tts_mode, TtsMode::EdgeOnline, "语音引擎选择应持久化保存");

    let _ = std::fs::remove_dir_all(&dir);
}
