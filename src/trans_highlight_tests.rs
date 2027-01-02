use std::fs;
use std::path::PathBuf;

use crate::preview::HeadlessUi;
use crate::state::{map_local_word_into_row, ReaderApp, TransPair, TransSpeakMap};
use crate::tts::TtsSnapshot;

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fxr_thl_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn local_word_mapping_is_utf8_boundary_and_trim_safe() {
    let row = "  \n你好世界，这是译文\n  ";
    let map = "你好世界，这是译文";
    let (a, b) = map_local_word_into_row(map, 6, 9, row).expect("应精确映射到世字");
    assert_eq!(row.get(a..b), Some("世"));
    assert_eq!(map_local_word_into_row(map, 7, 9, row), None);
    assert_eq!(map_local_word_into_row(map, 100, 105, row), None);
}

#[test]
fn trans_speak_map_only_lights_current_segment_and_word() {
    let dir = tmp_dir("map_scope");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.ensure_page_current();

    let rows = app.current_page_compare_rows();
    assert!(rows.len() >= 2);
    let k0 = rows[0].0.clone();
    let k1 = rows[1].0.clone();
    let t0 = "第一句话对应的译文内容";
    let t1 = "第二句话对应的译文内容";
    let len0 = t0.len();
    let start1 = len0 + 4;
    let len1 = t1.len();

    app.trans_speak_map = vec![
        TransSpeakMap { global_range: (0, len0), text: t0.into(), key: k0.clone() },
        TransSpeakMap { global_range: (start1, start1 + len1), text: t1.into(), key: k1.clone() },
    ];
    app.tts_snap = TtsSnapshot {
        active: true,
        seg_global_range: Some((start1, start1 + len1)),
        word_global_range: Some((start1 + 3, start1 + 6)),
        ..Default::default()
    };

    assert!(!app.trans_row_is_playing(&k0), "整批连读里只有正在播的段亮行背景，未播段不亮");
    assert!(app.trans_row_is_playing(&k1));
    let r1 = app.trans_highlight_word_for_row(&k1, t1).expect("当前播放译文词应有局部区间");
    assert_eq!(t1.get(r1.0..r1.1), Some("二"));
    assert_eq!(app.trans_highlight_word_for_row(&k0, t0), None);

    app.tts_snap.active = false;
    assert!(!app.trans_row_is_playing(&k1));

    let _ = fs::remove_dir_all(&dir);
}

fn count_word_hl_pixels(pixels: &[u32], w: usize, h: usize, x0: f32, y0: f32, x1: f32, y1: f32, vw: f32, vh: f32) -> u32 {
    let sx = w as f64 / vw as f64;
    let sy = h as f64 / vh as f64;
    let xa = (x0.max(0.0) as f64 * sx) as usize;
    let xb = (x1 as f64 * sx) as usize;
    let ya = (y0.max(0.0) as f64 * sy) as usize;
    let yb = (y1 as f64 * sy) as usize;
    let mut c = 0u32;
    for y in ya..yb.min(h) {
        for x in xa..xb.min(w) {
            let px = pixels[y * w + x];
            let r = ((px >> 16) & 0xFF) as i32;
            let g = ((px >> 8) & 0xFF) as i32;
            let b = (px & 0xFF) as i32;
            if r > 235 && g > 175 && g < 234 && b < 190 && (r - b) > 65 {
                c += 1;
            }
        }
    }
    c
}

#[test]
fn ui_compare_paints_live_sentence_word_and_trans_word_highlights() {
    let dir = tmp_dir("ui_px");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.ensure_page_current();
    app.page_compare = true;
    app.show_left = false;

    let rows = app.current_page_compare_rows();
    assert!(rows.len() >= 2);
    let (k0, src0) = (rows[0].0.clone(), rows[0].1.clone());
    let tr0 = "译文第一段：这是正在朗读的翻译内容示例".to_string();
    app.tr_results.insert(k0.clone(), TransPair {
        source: src0.clone(), translated: tr0.clone(), provider: "test".into(), from_cache: false, error: None,
    });
    let (k1, src1) = (rows[1].0.clone(), rows[1].1.clone());
    app.tr_results.insert(k1.clone(), TransPair {
        source: src1, translated: "译文第二段：保持普通背景不参与当前段高亮".into(), provider: "test".into(), from_cache: false, error: None,
    });

    let mut h = HeadlessUi::new(1360.0, 880.0, 1.0);
    h.step(&mut app, 4, 20);
    assert!(h.has_label("连读译文"));

    // 找到左右两列第一段的几何位置（通过初始单 link 节点 label 精确拿首行 y 区间）
    let (left_full, right_full) = {
        let tree = h.ctx.accessibility();
        let mut l = None;
        let mut r = None;
        for (_, n) in &tree.nodes {
            if let Some(lbl) = n.label() {
                if let Some(b) = n.bounds() {
                    if lbl == src0 && l.is_none() { l = Some((b.x0 as f32, b.y0 as f32, b.x1 as f32, b.y1 as f32)); }
                    if lbl == tr0 && r.is_none() { r = Some((b.x0 as f32, b.y0 as f32, b.x1 as f32, b.y1 as f32)); }
                }
            }
        }
        (l.expect("左栏首段原文节点"), r.expect("右栏首段译文节点"))
    };
    assert!(right_full.0 > left_full.2 + 40.0, "译文必须在原文右侧：{right_full:?} vs {left_full:?}");

    // 场景 1：正常朗读左栏 -> 原文内出现句+词高亮像素
    let w_end = src0.char_indices().nth(4).map(|(i, _)| i).unwrap_or(src0.len().min(8));
    app.reading_session = true;
    app.reading_page_index = app.page_index;
    app.tts_snap = TtsSnapshot {
        active: true,
        seg_global_range: Some((k0.start, k0.end)),
        word_global_range: Some((k0.start, w_end)),
        ..Default::default()
    };
    h.step(&mut app, 4, 20);
    assert_eq!(app.current_active_word_range(), Some((k0.start, w_end)));

    // 左栏列宽区域内统计暖琥珀词高亮像素（允许跟读滚动改变 y 位置）
    let snap = h.target.snapshot();
    let l_px = count_word_hl_pixels(&snap.pixels, snap.width as usize, snap.height as usize, left_full.0 - 12.0, 120.0, right_full.0 - 24.0, 820.0, 1360.0, 880.0);
    println!("[thl ui] left column word highlight pixels={l_px}");
    h.save_png(&std::path::PathBuf::from("/tmp/thl_debug_render.png")).unwrap();
    assert!(l_px > 30, "左栏原文实时词高亮像素应被画出，实际 {l_px}");

    // 场景 2：朗读译文 -> 右栏译文内部出现逐词高亮像素（且左栏原文当前词不再亮）
    app.reading_session = false;
    app.trans_speak_map = vec![TransSpeakMap { global_range: (0, tr0.len()), text: tr0.clone(), key: k0.clone() }];
    let tr_we = tr0.char_indices().nth(8).map(|(i, _)| i).unwrap_or(tr0.len());
    app.tts_snap = TtsSnapshot {
        active: true,
        seg_global_range: Some((0, tr0.len())),
        word_global_range: Some((0, tr_we)),
        ..Default::default()
    };
    h.step(&mut app, 4, 20);

    let snap2 = h.target.snapshot();
    let r_px = count_word_hl_pixels(&snap2.pixels, snap2.width as usize, snap2.height as usize, right_full.0 - 12.0, 120.0, right_full.2 + 140.0, 820.0, 1360.0, 880.0);
    let l_after_px = count_word_hl_pixels(&snap2.pixels, snap2.width as usize, snap2.height as usize, left_full.0 - 12.0, 120.0, right_full.0 - 24.0, 820.0, 1360.0, 880.0);
    println!("[thl ui] right translated word highlight pixels={r_px} left_after={l_after_px}");
    assert!(r_px > 30, "右栏译文内部逐词高亮像素应被画出，实际 {r_px}");
    assert_eq!(l_after_px, 0, "译文朗读时原文不应再亮原文词高亮，实际 {l_after_px}");

    let _ = fs::remove_dir_all(&dir);
}
