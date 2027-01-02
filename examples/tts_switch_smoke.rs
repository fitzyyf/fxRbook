//! 主线程静音复现与验收：阅读中切换「有声书多角色」或更换角色声线后，播放不得飞快跳段/瞬间读完整页。
//! volume = 0 不发出声音；走真实 NSSpeechSynthesizer 回调与 ReaderApp 生产切换入口。

use std::collections::HashSet;
use std::time::{Duration, Instant};

use fxrbook::persist::TtsMode;
use fxrbook::state::ReaderApp;
use fxrbook::tts::pump_main_runloop;

fn pump_for(app: &mut ReaderApp, secs: f64) -> (usize, usize, bool) {
    let t0 = Instant::now();
    let mut seen_ranges: HashSet<(usize, usize)> = HashSet::new();
    let mut max_finished = 0usize;
    let mut saw_all_finished = false;
    while t0.elapsed() < Duration::from_secs_f64(secs) {
        app.tick(1360.0, 880.0);
        pump_main_runloop(0.04);
        if let Some(r) = app.tts_snap.seg_global_range {
            if app.tts_snap.active {
                seen_ranges.insert(r);
            }
        }
        max_finished = max_finished.max(app.tts_snap.finished_count);
        if app.tts_snap.all_finished || app.last_page_read_finished {
            saw_all_finished = true;
        }
    }
    (seen_ranges.len(), max_finished, saw_all_finished)
}

fn main() {
    let dir = std::env::temp_dir().join(format!("fxr_switch_smoke_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.settings.tts_mode = TtsMode::System;
    app.settings.auto_next_page = false;
    app.settings.speed_idx = 1; // 1.0×
    app.settings.multi_role = true;
    app.go_to_page(0, false);
    app.ensure_page_current();

    println!("[smoke] page_segments={} multi_role={}", app.page_segments.len(), app.settings.multi_role);
    assert!(app.page_segments.len() >= 5, "样例页应有足够多段用于复现");

    // ---- 场景 1：朗读中开启/关闭有声书多角色 ----
    app.start_reading_from(None);
    let _ = pump_for(&mut app, 1.2);
    println!("[smoke before toggle] active={} seg_range={:?} finished={}", app.tts_snap.active, app.tts_snap.seg_global_range, app.tts_snap.finished_count);

    app.set_multi_role(false);
    let (started_3s, fin_3s, all_done_1) = pump_for(&mut app, 3.0);
    println!("SMOKE_MULTI_ROLE_TOGGLE_3S started_ranges={} max_finished={} all_finished={}", started_3s, fin_3s, all_done_1);

    app.stop_reading();
    app.set_multi_role(true);
    app.start_reading_from(None);
    let _ = pump_for(&mut app, 1.2);
    app.set_multi_role(false); // 再切回一次确认双向切换也正常
    app.set_multi_role(true);
    let (started_3s_b, fin_3s_b, all_done_1b) = pump_for(&mut app, 3.0);
    println!("SMOKE_MULTI_ROLE_DOUBLE_TOGGLE_3S started_ranges={} max_finished={} all_finished={}", started_3s_b, fin_3s_b, all_done_1b);

    // ---- 场景 2：朗读中修改角色声线（走 update_role_config -> 380ms 防抖重读）----
    app.stop_reading();
    app.start_reading_from(None);
    let _ = pump_for(&mut app, 1.2);
    if let Some(mut rc) = app.role_configs.iter().find(|r| r.speaker == fxrbook::casting::NARRATOR).cloned() {
        rc.rate_delta = (rc.rate_delta + 0.04).min(0.2);
        rc.pitch = (rc.pitch + 0.03).min(1.3);
        app.update_role_config(rc, true);
    } else {
        panic!("应有旁白角色配置");
    }
    let (started_role, fin_role, all_done_role) = pump_for(&mut app, 3.8);
    println!("SMOKE_ROLE_VOICE_CHANGE_WINDOW started_ranges={} max_finished={} all_finished={}", started_role, fin_role, all_done_role);

    let pass = started_3s <= 3 && !all_done_1
        && started_3s_b <= 3 && !all_done_1b
        && started_role <= 4 && !all_done_role
        && app.tts_snap.active && !app.tts_snap.paused;

    app.stop_reading();
    let _ = std::fs::remove_dir_all(&dir);

    if !pass {
        println!("TTS_SWITCH_SMOKE_FAILED: 切换语音/多角色后段跳过速度异常（疑似打断竞态）");
        std::process::exit(1);
    }
    println!("TTS_SWITCH_SMOKE_OK: 切换语音/多角色后仍按正常语速逐句播放");
}
