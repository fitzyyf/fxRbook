//! 主线程真实链路验收：真实在线翻译 + 静音真实 Edge 语音播放（volume=0 不出声），
//! 在对照页验证「正常读书」「朗读译文」「连读译文」三条路径均产生真实逐词高亮区间并截真图。

use std::path::PathBuf;
use std::time::Instant;

use fxrbook::preview::HeadlessUi;
use fxrbook::state::ReaderApp;

fn main() {
    let dir = PathBuf::from("/tmp/fxr_thl_e2e_data");
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true; // 真实合成+播放但静音，绝不干扰用户
    app.update_auto_checked = true;
    app.show_left = false;
    app.settings.translate.target_lang = "en".into();

    let mut h = HeadlessUi::new(1440.0, 940.0, 2.0);
    h.pump_realtime(&mut app, 0.4);

    // 真实整页翻译（使用默认免配置在线翻译引擎）
    app.translate_whole_page_compare();
    let t0 = Instant::now();
    while Instant::now().duration_since(t0).as_secs() < 30 {
        h.pump_realtime(&mut app, 0.25);
        let rows = app.current_page_compare_rows();
        let done = rows.iter().filter(|(_, _, p, _)| p.as_ref().map(|x| x.error.is_none() && !x.translated.is_empty()).unwrap_or(false)).count();
        if rows.len() >= 3 && done >= rows.len().saturating_sub(1) && done >= 3 {
            println!("REAL_TRANSLATE_DONE rows={} done={}", rows.len(), done);
            break;
        }
    }
    let rows = app.current_page_compare_rows();
    let done_rows: Vec<_> = rows.iter().filter(|(_, _, p, _)| p.as_ref().map(|x| x.error.is_none() && !x.translated.is_empty()).unwrap_or(false)).cloned().collect();
    assert!(done_rows.len() >= 2, "真实在线翻译应至少完成 2 段才能验收");

    // 场景 A：翻译对照开启后正常「读书/朗读原文」-> 左栏句+词高亮、右栏对应行高亮
    app.page_compare = true;
    app.start_reading_from(None);
    let t1 = Instant::now();
    let mut saw_word = false;
    while t1.elapsed().as_secs() < 20 {
        h.pump_realtime(&mut app, 0.2);
        if app.current_active_word_range().is_some() {
            saw_word = true;
            h.pump_realtime(&mut app, 0.15);
            break;
        }
    }
    assert!(saw_word, "场景A：翻译对照下正常读书必须产生真实逐词高亮区间");
    let wr = app.current_active_word_range().unwrap();
    let sr = app.current_active_seg_range();
    println!("SCENE_A_REAL_WORD_RANGE={wr:?} seg={sr:?} reading_session={} page_compare={}", app.reading_session, app.page_compare);
    h.save_png(&PathBuf::from("/tmp/fxrbook_shots/21_compare_book_live_hl.png")).unwrap();
    app.stop_reading();
    h.pump_realtime(&mut app, 0.3);

    // 场景 B：点单段「朗读译文」-> 右栏译文内部逐词实时高亮
    let (k0, _, p0, _) = &done_rows[0];
    let tr0 = p0.as_ref().unwrap().translated.clone();
    app.speak_translated_key(&tr0, Some(k0.clone()));
    let t2 = Instant::now();
    let mut saw_tr_local = None;
    while t2.elapsed().as_secs() < 20 {
        h.pump_realtime(&mut app, 0.2);
        if let Some(rng) = app.trans_highlight_word_for_row(k0, &tr0) {
            saw_tr_local = Some(rng);
            break;
        }
    }
    if saw_tr_local.is_none() {
        println!("DEBUG_B_FAIL tr0={:?} snap_active={} all_fin={} seg={:?} word={:?} map_len={} tts_err={:?} preview={:?}", tr0, app.tts_snap.active, app.tts_snap.all_finished, app.tts_snap.seg_global_range, app.tts_snap.word_global_range, app.trans_speak_map.len(), app.tts_error, app.preview_label);
    }
    let loc = saw_tr_local.expect("场景B：朗读译文必须在译文文本内产生实时逐词区间");
    println!("SCENE_B_REAL_TRANS_LOCAL_WORD={loc:?} word_text={:?}", tr0.get(loc.0..loc.1));
    h.save_png(&PathBuf::from("/tmp/fxrbook_shots/22_compare_tr_word_hl.png")).unwrap();
    app.stop_reading();
    h.pump_realtime(&mut app, 0.3);

    // 场景 C：点「连读译文」整页译文连续朗读 -> 多段映射 + 逐词实时高亮
    app.start_reading_page_translation();
    assert!(app.trans_tts_session, "连读译文会话应开启");
    assert!(app.trans_speak_map.len() >= 2, "连读译文映射应包含多个译文段，实际 {}", app.trans_speak_map.len());
    let t3 = Instant::now();
    let mut saw_c = None;
    while t3.elapsed().as_secs() < 20 {
        h.pump_realtime(&mut app, 0.2);
        for m in &app.trans_speak_map {
            if let Some(rng) = app.trans_highlight_word_for_row(&m.key, &m.text) {
                saw_c = Some((m.key.start, rng, m.text.clone()));
                break;
            }
        }
        if saw_c.is_some() { break; }
    }
    let (row_start, loc_c, tr_txt) = saw_c.expect("场景C：连读译文必须实时高亮到具体某段译文词");
    println!("SCENE_C_SESSION rows_mapped={} playing_row_start={} local_word={:?} text={:?}", app.trans_speak_map.len(), row_start, loc_c, tr_txt.get(loc_c.0..loc_c.1));
    h.save_png(&PathBuf::from("/tmp/fxrbook_shots/23_compare_tr_session_hl.png")).unwrap();

    app.stop_reading();
    app.close_cleanup();
    let _ = std::fs::remove_dir_all(&dir);
    println!("TRANS_HIGHLIGHT_REAL_TTS_E2E_OK");
}
