//! 底层技术借鉴实测基准与真实截图：
//! 1. 手估字符系数折行 vs CoreText 精确测量折行：真实字宽溢出预算行数与宽度偏差；
//! 2. PDF 后台预渲染入缓存后的主线程命中耗时 vs 冷渲染耗时（走真实后台 worker 线程）；
//! 3. 真实英文 PDF 文本模式「PDF 断行重排 关/开」段落数对比与真实截图。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use fxrbook::pdf_prerender_bg::{PdfPreJob, spawn_pdf_prerender_worker};
use fxrbook::preview::HeadlessUi;
use fxrbook::state::ReaderApp;

fn heuristic_char_width(c: char, fs: f32) -> f32 {
    let u = c as u32;
    if (0x2E80..=0x9FFF).contains(&u) || (0x3000..=0x303F).contains(&u) || (0xFF00..=0xFFEF).contains(&u) || u == 0x2014 || u == 0x2026 || u == 0x201C || u == 0x201D {
        fs
    } else if c == ' ' { fs * 0.30 } else { fs * 0.54 }
}

fn heuristic_wrap(text: &str, fs: f32, max_w: f32) -> Vec<(usize, usize)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < chars.len() {
        let sb = chars[pos].0;
        let mut w = 0.0;
        let mut i = pos;
        while i < chars.len() && w + heuristic_char_width(chars[i].1, fs) <= max_w {
            w += heuristic_char_width(chars[i].1, fs);
            i += 1;
        }
        let end_b = if i < chars.len() { chars[i].0 } else { text.len() };
        out.push((sb, end_b.max(sb + chars[pos].1.len_utf8())));
        pos = if i > pos { i } else { pos + 1 };
    }
    out
}

fn main() {
    // ---- 1. CoreText 精确折行 vs 手估折行 ----
    let sample = "Effective context engineering determines whether long-horizon agents stay reliable under pressure. 在真实的智能体工程系统里，上下文窗口往往比模型本身的参数规模更容易成为瓶颈，工具调用结果、检索片段和中间推理会迅速挤占有效注意力。When tool outputs grow noisy, structured compression and selective memory retrieval outperform naive truncation across long multi-step tasks.";
    let fs = 18.0;
    let max_w = 520.0;
    let h_lines = heuristic_wrap(sample, fs, max_w);
    let mut h_over = 0;
    let mut h_dev_sum = 0.0;
    let mut h_max_dev = 0.0f32;
    for (s, e) in &h_lines {
        let real_w = fxrbook::text_metrics::measure_width(&sample[*s..*e], fs);
        if real_w > max_w { h_over += 1; }
        let est_w = sample[*s..*e].chars().map(|c| heuristic_char_width(c, fs)).sum::<f32>();
        let dev = (est_w - real_w).abs() / real_w.max(1.0);
        h_dev_sum += dev;
        if dev > h_max_dev { h_max_dev = dev; }
    }
    let n_lines = h_lines.len().max(1) as f32;

    let c_lines = fxrbook::paginate::wrap_line_ranges(sample, fs, max_w);
    let mut c_over = 0;
    for (s, e) in &c_lines {
        let real_w = fxrbook::text_metrics::measure_width(&sample[*s..*e], fs);
        // 避头标点允许一个小标点宽度容差（≤18pt）
        if real_w > max_w + 18.0 { c_over += 1; }
    }
    println!("BENCH_TEXT old_est_lines={} over_budget={} avg_dev_pct={:.1} max_dev_pct={:.1} | new_coretext_lines={} over_budget={}", h_lines.len(), h_over, h_dev_sum / n_lines * 100.0, h_max_dev * 100.0, c_lines.len(), c_over);

    // ---- 2. PDF 后台邻页预渲染入缓存 vs 冷渲染 ----
    let out = PathBuf::from("/tmp/fxr_tech_shots");
    std::fs::create_dir_all(&out).unwrap();
    let tmp = PathBuf::from(format!("/tmp/fxr_tech_bench_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let real_pdf = PathBuf::from("/Users/fitz.yyf/Library/Mobile Documents/iCloud~md~obsidian/Documents/F2/📚 F9-资料/图书/The Agentic Enterprise (Early Release) A Leaders Guide to Orchestrating, Governing, and Scaling AI Agent Systems (Babak Hodjat, Antoine Blondeau) (z-library.sk, 1lib.sk, z-lib.sk).pdf");
    let pdf_path = if real_pdf.exists() {
        real_pdf
    } else {
        let s = fxrbook::samples::ensure_sample_books(&tmp);
        s.into_iter().find(|p| p.extension().and_then(|x| x.to_str()) == Some("pdf")).unwrap()
    };

    let mut sess = fxrbook::book_session::BookSession::open(&pdf_path, 18.0, 1.75).unwrap();
    let target_w = 960u32;
    // 用完全未访问过的新页测冷渲染
    let pc = sess.page_count();
    let cold_p1 = (pc / 2).min(pc.saturating_sub(3));
    let t0 = Instant::now();
    let b_cold = sess.render_pdf_bitmap(cold_p1, target_w).expect("冷渲染成功");
    let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;
    drop(b_cold);

    // 走真实后台 worker 渲染邻页 cold_p1+1
    let (tx, rx) = spawn_pdf_prerender_worker();
    tx.send(PdfPreJob { path: pdf_path.clone(), page: cold_p1 + 1, target_w_px: target_w, generation: 1 }).unwrap();
    let done = rx.recv_timeout(Duration::from_secs(15)).expect("后台预渲染超时");
    let bmp_bg = done.bitmap.expect("后台产出位图");
    sess.insert_prerendered_pdf_bitmap(done.page, target_w, bmp_bg, cold_p1);
    let t1 = Instant::now();
    let mut hit_ok = 0;
    for _ in 0..50 {
        if sess.render_pdf_bitmap(cold_p1 + 1, target_w).is_some() {
            hit_ok += 1;
        }
    }
    let avg_hit_us = t1.elapsed().as_secs_f64() * 1_000_000.0 / 50.0;
    println!("BENCH_PDF_PRERENDER page={} cold_render_ms={:.1} prerendered_cache_hit_us={:.1} hit_ok={}/50 speedup={:.0}x", cold_p1, cold_ms, avg_hit_us, hit_ok, (cold_ms * 1000.0) / avg_hit_us.max(0.1));

    // ---- 3. 真实 PDF 文本模式：重排关（原逐行） vs 重排开（reflow 自然段）----
    let find_prose_page = |app: &mut ReaderApp| -> usize {
        (8..app.page_count().min(28)).find(|&p| {
            app.go_to_page(p, false);
            app.ensure_page_current();
            app.current_snap.as_ref().map(|s| s.text.chars().count() > 1400).unwrap_or(false)
        }).unwrap_or(3)
    };

    // A. 重排关
    let mut app_off = ReaderApp::new(tmp.join("off"), true, None);
    app_off.force_silent_tts = true;
    app_off.update_auto_checked = true;
    app_off.show_left = false;
    app_off.show_right = false;
    app_off.settings.pdf_text_mode = true;
    app_off.settings.pdf_reflow = false;
    app_off.open_book(&pdf_path).unwrap();
    let p_off = find_prose_page(&mut app_off);
    app_off.go_to_page(p_off, false);
    app_off.ensure_page_current();
    let off_paras = app_off.current_snap.as_ref().map(|s| s.paras.len()).unwrap_or(0);
    let mut h_off = HeadlessUi::new(1280.0, 880.0, 2.0);
    h_off.step(&mut app_off, 6, 20);
    app_off.update_auto_checked = true;
    app_off.toast = None;
    h_off.step(&mut app_off, 3, 20);
    h_off.save_png(&out.join("t1_pdf_reflow_off.png")).unwrap();

    // B. 重排开
    let mut app_on = ReaderApp::new(tmp.join("on"), true, None);
    app_on.force_silent_tts = true;
    app_on.update_auto_checked = true;
    app_on.show_left = false;
    app_on.show_right = false;
    app_on.settings.pdf_text_mode = true;
    app_on.settings.pdf_reflow = true;
    app_on.open_book(&pdf_path).unwrap();
    app_on.go_to_page(p_off, false);
    app_on.ensure_page_current();
    let on_paras = app_on.current_snap.as_ref().map(|s| s.paras.len()).unwrap_or(0);
    let mut h_on = HeadlessUi::new(1280.0, 880.0, 2.0);
    h_on.step(&mut app_on, 6, 20);
    app_on.update_auto_checked = true;
    app_on.toast = None;
    h_on.step(&mut app_on, 3, 20);
    h_on.save_png(&out.join("t2_pdf_reflow_on.png")).unwrap();

    println!("REAL_PDF_REFLOW_PAGE page={} paragraphs_off={} paragraphs_on={}", p_off + 1, off_paras, on_paras);
    let _ = std::fs::remove_dir_all(&tmp);
}
