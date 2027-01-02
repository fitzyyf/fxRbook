//! 字体设置应用到图书阅读文本的像素级回归测试（防止开关改了字没变的假生效）。

use std::fs;
use std::path::PathBuf;

use crate::preview::HeadlessUi;
use crate::state::ReaderApp;

fn tdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fxr_font_apply_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn find_sample_ext(ext: &str) -> Option<PathBuf> {
    let sdir = PathBuf::from("/Users/fitz.yyf/Library/Application Support/FxRbook/samples");
    if let Ok(rd) = fs::read_dir(&sdir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|s| s == ext).unwrap_or(false) {
                return Some(p);
            }
        }
    }
    None
}

#[test]
fn pdf_original_selecting_font_auto_switches_to_text_mode_and_renders_font() {
    let Some(pdf) = find_sample_ext("pdf") else { return };
    let dir = tdir("pdf_auto");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.settings.font_family.clear();
    app.settings.font_size = 18.0;
    app.settings.pdf_text_mode = false; // 默认 PDF 原版位图模式
    app.settings.pdf_reflow = true;
    app.open_book(&pdf).unwrap();
    let target_p = 10.min(app.page_count().saturating_sub(1));
    app.go_to_page(target_p, false);
    app.ensure_page_current();

    let mut h = HeadlessUi::new(1360.0, 880.0, 1.0);
    h.step(&mut app, 5, 20);

    // 用户在 PDF 原版下点选「宋体」
    app.set_reading_font("song");
    assert_eq!(app.settings.font_family, "song");
    assert!(app.settings.pdf_text_mode, "PDF 原版选择阅读字体必须自动切到文本模式让字体生效");
    h.step(&mut app, 6, 20);
    let snap_song = h.target.snapshot().pixels.clone();
    let (w, hh) = {
        let s = h.target.snapshot();
        (s.width as usize, s.height as usize)
    };

    // 再切到楷体 -> 正文像素必须有明显差异，证明字体在 PDF 文本视图上真实渲染变化
    app.set_reading_font("kai");
    h.step(&mut app, 6, 20);
    let snap_kai = h.target.snapshot().pixels.clone();
    let mut diff = 0u64;
    let mut tot = 0u64;
    for y in 120..(hh * 3 / 4) {
        for x in (w / 5)..(w * 4 / 5) {
            let i = y * w + x;
            if i < snap_song.len().min(snap_kai.len()) {
                tot += 1;
                let r1 = ((snap_song[i] >> 16) & 0xFF) as i32;
                let r2 = ((snap_kai[i] >> 16) & 0xFF) as i32;
                if (r1 - r2).abs() > 40 {
                    diff += 1;
                }
            }
        }
    }
    let ratio = diff as f64 / tot.max(1) as f64;
    assert!(ratio > 0.03, "PDF 文本视图切宋体到楷体正文像素应有明显变化，实际比例={ratio:.4}");

    // 字号调整在 PDF 文本模式正常生效
    let fs_before = app.settings.font_size;
    app.adjust_reading_font_size(2.0);
    assert_eq!(app.settings.font_size, (fs_before + 2.0).min(32.0));
    assert!(app.settings.pdf_text_mode);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pdf_original_adjust_font_size_also_switches_to_text_mode() {
    let Some(pdf) = find_sample_ext("pdf") else { return };
    let dir = tdir("pdf_sz");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.settings.font_size = 18.0;
    app.settings.pdf_text_mode = false;
    app.open_book(&pdf).unwrap();
    app.adjust_reading_font_size(1.0);
    assert!(app.settings.pdf_text_mode, "PDF 原版调整阅读字号同样自动切到文本模式");
    assert_eq!(app.settings.font_size, 19.0);
    let _ = fs::remove_dir_all(&dir);
}
