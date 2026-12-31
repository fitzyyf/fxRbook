//! 验证 ReaderApp 内 Edge 在线多角色与系统语音的端到端闭环（音量 0 静音）：
//! - 连读关闭时严格按页朗读并在本页结束自动停在本页；
//! - 正文高亮经历多个不同角色；
//! - 切系统语音后正常启动系统朗读。

use std::time::{Duration, Instant};

use fxrbook::persist::TtsMode;
use fxrbook::state::ReaderApp;
use fxrbook::tts::pump_main_runloop;

fn main() {
    let dir = std::env::temp_dir().join(format!("fxr_app_tts_int_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.settings.tts_mode = TtsMode::EdgeOnline;
    app.settings.auto_next_page = false;
    app.settings.speed_idx = 4; // 2.0× 加速跑完整页验收
    app.go_to_page(0, false);
    app.tick(1360.0, 880.0);

    let start_page = app.page_index;
    app.start_reading_from(None);
    assert!(app.active_tts_is_edge, "默认 Edge 模式应从 Edge 后端启动");

    let t0 = Instant::now();
    let mut speakers_heard = std::collections::HashSet::new();
    let mut saw_word = false;
    while t0.elapsed() < Duration::from_secs(90) {
        app.tick(1360.0, 880.0);
        pump_main_runloop(0.04);
        if app.reading_session {
            speakers_heard.insert(app.companion_focus().0.clone());
        }
        if app.current_active_word_range().is_some() {
            saw_word = true;
        }
        if app.last_page_read_finished && !app.reading_session {
            break;
        }
    }
    println!(
        "[app integration] edge page done: last_page_read_finished={} page_index={} speakers_seen={:?} saw_word={} error={:?}",
        app.last_page_read_finished, app.page_index, speakers_heard, saw_word, app.tts_error
    );
    assert!(app.last_page_read_finished && !app.reading_session, "90 秒内本页朗读未完成：{:#?}", app.tts_snap);
    assert_eq!(app.page_index, start_page, "连读关闭时不应自动翻页");
    assert!(speakers_heard.len() >= 2, "本页应至少经历 2 个不同角色的高亮：{speakers_heard:?}");
    assert!(saw_word, "在线朗读过程应产生词级高亮");

    // 切系统语音试听当前页首段（静默）
    app.set_tts_mode(TtsMode::System);
    assert_eq!(app.settings.tts_mode, TtsMode::System);
    let first_off = app.page_segments.first().map(|s| s.start).unwrap_or(0);
    app.start_reading_from(Some(first_off));
    let ts = Instant::now();
    while ts.elapsed() < Duration::from_secs(5) {
        app.tick(1360.0, 880.0);
        pump_main_runloop(0.04);
        if app.tts_snap.active {
            break;
        }
    }
    println!("[app integration] system active={} is_edge={} err={:?}", app.tts_snap.active, app.active_tts_is_edge, app.tts_error);
    assert!(app.tts_snap.active && !app.active_tts_is_edge, "切到系统语音后应由系统语音引擎播放");
    app.stop_reading();
    app.close_cleanup();
    let _ = std::fs::remove_dir_all(&dir);
    println!("APP_TTS_INTEGRATION_OK");
}
