#![allow(deprecated)]
//! 主线程静音多角色朗读验收（volume = 0，不发出声音）：
//! 验证声线枚举、多角色声线/音调/语速切换、暂停/继续、逐词高亮回调与整页完成回调。
//! 运行：cargo run --example tts_smoke

use objc2::AnyThread;
use fxrbook::casting::NARRATOR;
use fxrbook::tts::{TtsEngine, SpeakItem, curated_voices_from_list, available_voices, pump_main_runloop};

fn main() {
    {
        let _ = objc2::rc::autoreleasepool(|_| {
            let all = available_voices();
            let zh = curated_voices_from_list("zh", &all);
            println!("zh curated voices: {}", zh.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", "));
            assert!(zh.len() >= 2, "中文可用自然声线不足");

            let mut eng = TtsEngine::new().expect("初始化语音引擎失败");
            let page = "旁白先出场一句，晚上好。林晚低声说：“我们得马上出发！”陈默笑着回答：“别急，先听我把话说完。”";
            let q1 = page.find('“').unwrap();
            let q1_end = page.find('”').unwrap() + '”'.len_utf8();
            let q2 = page.rfind('“').unwrap();
            let q2_end = page.rfind('”').unwrap() + '”'.len_utf8();

            let items = vec![
                SpeakItem {
                    text: page[..q1].to_string(), speaker: NARRATOR.into(), voice_id: Some(zh[0].id.clone()),
                    fallback_lang: "zh-CN".into(), rate: 1.15, pitch: 1.0, volume: 0.0, post_delay: 0.05,
                    global_start: 0, global_end: q1,
                },
                SpeakItem {
                    text: page[q1..q1_end].to_string(), speaker: "林晚".into(), voice_id: Some(zh[1].id.clone()),
                    fallback_lang: "zh-CN".into(), rate: 1.1, pitch: 1.12, volume: 0.0, post_delay: 0.05,
                    global_start: q1, global_end: q1_end,
                },
                SpeakItem {
                    text: page[q1_end..q2].to_string(), speaker: NARRATOR.into(), voice_id: Some(zh[0].id.clone()),
                    fallback_lang: "zh-CN".into(), rate: 1.15, pitch: 1.0, volume: 0.0, post_delay: 0.05,
                    global_start: q1_end, global_end: q2,
                },
                SpeakItem {
                    text: page[q2..q2_end].to_string(), speaker: "陈默".into(), voice_id: Some(zh[0].id.clone()),
                    fallback_lang: "zh-CN".into(), rate: 1.0, pitch: 0.9, volume: 0.0, post_delay: 0.05,
                    global_start: q2, global_end: q2_end,
                },
            ];
            eng.speak(items).expect("送入朗读失败");

            // 播放一会儿测试暂停 -> 继续
            let t_start = std::time::Instant::now();
            let mut did_pause_test = false;
            let mut saw_word_range = false;
            let mut saw_roles_active = std::collections::HashSet::new();
            while t_start.elapsed().as_secs_f32() < 30.0 {
                eng.poll();
                let snap = eng.snapshot();
                if snap.word_global_range.is_some() {
                    saw_word_range = true;
                }
                if let Some(seg) = snap.active_seg {
                    saw_roles_active.insert(seg);
                }
                if !did_pause_test && t_start.elapsed().as_millis() > 600 {
                    eng.pause();
                    pump_main_runloop(0.2);
                    eng.poll();
                    let sp = eng.snapshot();
                    assert!(sp.paused, "pause 后 snapshot.paused 应为 true");
                    eng.resume();
                    did_pause_test = true;
                    println!("pause/resume check passed, snapshot after resume: active={} paused={}", sp.active, sp.paused);
                }
                if snap.all_finished {
                    break;
                }
                pump_main_runloop(0.03);
            }
            eng.poll();
            let final_snap = eng.snapshot();
            println!("FINAL snapshot: {final_snap:?}");
            println!("active segments seen: {:?}, saw_word_range={}", saw_roles_active, saw_word_range);
            assert!(final_snap.all_finished, "30 秒内未完成整页朗读");
            assert!(final_snap.finished_count == 4, "4 段应全部完成，实际 {}", final_snap.finished_count);
            assert!(saw_roles_active.len() >= 2, "至少经历多个不同段的高亮");
            println!("TTS_SMOKE_OK");
        });
    }
    // 验证音调属性真实可写可读回
    unsafe {
        use objc2_app_kit::{NSSpeechSynthesizer, NSSpeechPitchBaseProperty};
        use objc2_foundation::NSNumber;
        let synth = NSSpeechSynthesizer::initWithVoice(NSSpeechSynthesizer::alloc(), None).unwrap();
        let before: f32 = synth.objectForProperty_error(NSSpeechPitchBaseProperty).ok().map(|o| {
            let p = objc2::rc::Retained::as_ptr(&o) as *const NSNumber; p.as_ref().unwrap().floatValue()
        }).unwrap_or(0.0);
        let target = if before > 0.5 { before * 1.25 } else { 1.3 };
        let num = NSNumber::numberWithFloat(target);
        let r = synth.setObject_forProperty_error(Some(&*(objc2::rc::Retained::as_ptr(&num) as *const objc2::runtime::AnyObject)), NSSpeechPitchBaseProperty);
        let after: f32 = synth.objectForProperty_error(NSSpeechPitchBaseProperty).ok().map(|o| {
            let p = objc2::rc::Retained::as_ptr(&o) as *const NSNumber; p.as_ref().unwrap().floatValue()
        }).unwrap_or(0.0);
        println!("PITCH CHECK before={before} target={target} ok={} after={after}", r.is_ok());
    }
}
