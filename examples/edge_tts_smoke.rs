//! Edge 在线神经语音主线程静音实测（volume=0 不发声）：
//! 验证真实合成、AVAudioPlayer 播放、词级高亮时间同步、暂停/继续、三声线切换与本地 MP3 缓存秒播。
//! 运行：cargo run --example edge_tts_smoke

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fxrbook::edge_tts::EdgeTtsEngine;
use fxrbook::tts::{pump_main_runloop, SpeakItem};

fn main() {
    let cache = PathBuf::from("/tmp/fxr_edge_smoke_cache");
    let _ = std::fs::remove_dir_all(&cache);
    let mut eng = EdgeTtsEngine::new(cache).expect("创建 Edge 语音引擎失败");

    let page = "旁白开场一句。林晚兴奋地说：“今晚的月色真美，我们一起去灯塔看看吧！”陈默笑着回答：“好，现在就出发！”";
    let q1 = page.find("“").unwrap();
    let q1e = page.find("”").unwrap() + "”".len();
    let q2 = page.rfind("“").unwrap();
    let q2e = page.rfind("”").unwrap() + "”".len();

    let items = vec![
        SpeakItem {
            text: page[..q1].to_string(), speaker: "旁白".into(), voice_id: Some("zh-CN-YunyangNeural".into()),
            fallback_lang: "zh-CN".into(), rate: 1.05, pitch: 1.0, volume: 0.0, post_delay: 0.06,
            global_start: 0, global_end: q1,
        },
        SpeakItem {
            text: page[q1..q1e].to_string(), speaker: "林晚".into(), voice_id: Some("zh-CN-XiaoxiaoNeural".into()),
            fallback_lang: "zh-CN".into(), rate: 1.1, pitch: 1.06, volume: 0.0, post_delay: 0.06,
            global_start: q1, global_end: q1e,
        },
        SpeakItem {
            text: page[q2..q2e].to_string(), speaker: "陈默".into(), voice_id: Some("zh-CN-YunxiNeural".into()),
            fallback_lang: "zh-CN".into(), rate: 1.0, pitch: 0.96, volume: 0.0, post_delay: 0.06,
            global_start: q2, global_end: q2e,
        },
    ];

    eng.speak(items.clone()).expect("送入 Edge 朗读失败");
    let t0 = Instant::now();
    let mut words_seen: HashSet<(usize, usize)> = HashSet::new();
    let mut segs_seen: HashSet<usize> = HashSet::new();
    let mut did_pause_test = false;

    while t0.elapsed() < Duration::from_secs(40) {
        eng.poll();
        pump_main_runloop(0.03);
        let s = eng.snapshot();
        if let Some(w) = s.word_global_range {
            words_seen.insert(w);
        }
        if let Some(seg) = s.active_seg {
            segs_seen.insert(seg);
        }
        if !did_pause_test && words_seen.len() >= 3 {
            eng.pause();
            pump_main_runloop(0.2);
            eng.poll();
            let w_before = eng.snapshot().word_global_range;
            for _ in 0..8 {
                eng.poll();
                pump_main_runloop(0.03);
            }
            let w_after = eng.snapshot().word_global_range;
            assert!(eng.snapshot().paused, "pause 后应为 paused");
            assert_eq!(w_before, w_after, "暂停期间词高亮位置不应移动");
            eng.resume();
            did_pause_test = true;
            println!("[edge smoke] pause/resume hold_check=ok");
        }
        if s.all_finished {
            break;
        }
    }
    eng.poll();
    let snap = eng.snapshot();
    println!("[edge smoke] final all_finished={} finished={}/{} distinct_words={} segs_seen={:?}", snap.all_finished, snap.finished_count, snap.seg_count, words_seen.len(), segs_seen);
    assert!(snap.all_finished, "40 秒内未完成全部 3 段 Edge 朗读：{snap:?}");
    assert_eq!(snap.finished_count, 3, "3 段应全部完成");
    assert_eq!(segs_seen.len(), 3, "应经历全部 3 个角色段");
    assert!(words_seen.len() >= 8, "逐词高亮应随播放推进多次变化，实际 {} 种：{words_seen:?}", words_seen.len());

    // 缓存二次播放秒开验证
    eng.speak(vec![items[1].clone()]).expect("缓存重播失败");
    let ct0 = Instant::now();
    let mut started_fast = false;
    while ct0.elapsed() < Duration::from_secs(2) {
        eng.poll();
        pump_main_runloop(0.015);
        if eng.snapshot().active_seg.is_some() && eng.snapshot().active {
            started_fast = true;
            break;
        }
    }
    println!("[edge smoke] cached replay started={} in {:?}", started_fast, ct0.elapsed());
    assert!(started_fast, "缓存命中后 2 秒内应开始播放");
    // 等一小段确认播放推进后停止
    pump_main_runloop(0.4);
    eng.poll();
    assert!(!eng.snapshot().all_finished || eng.snapshot().word_global_range.is_some() || eng.snapshot().seg_global_range.is_some());
    eng.stop();
    println!("EDGE_TTS_SMOKE_OK");
}
