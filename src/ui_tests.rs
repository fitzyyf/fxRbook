//! 真实 CPUI 界面无头交互测试：点击、切页、目录开关、双语翻译流水线在控件树中出现。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

use crate::preview::HeadlessUi;
use crate::state::{ReaderApp, RightTab};
use crate::translate::TranslateEngine;

fn temp_app_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("fxr_ui_test_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn spawn_ui_mock_translate(text_out: &'static str) -> (String, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = stop.clone();
    std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        while !stop_c.load(std::sync::atomic::Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).ok();
                    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        continue;
                    }
                    let mut cl = 0usize;
                    loop {
                        line.clear();
                        let n = reader.read_line(&mut line).unwrap_or(0);
                        if n == 0 || line == "\r\n" || line == "\n" {
                            break;
                        }
                        if line.to_ascii_lowercase().starts_with("content-length:") {
                            cl = line[15..].trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; cl];
                    if cl > 0 && reader.read_exact(&mut body).is_err() {
                        continue;
                    }
                    let payload = format!("{{\"choices\":[{{\"message\":{{\"role\":\"assistant\",\"content\":\"{text_out}\"}}}}]}}");
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", payload.len(), payload);
                    let s = reader.get_mut();
                    let _ = s.write_all(resp.as_bytes());
                    let _ = s.flush();
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    });
    (format!("http://{addr}/v1"), stop)
}

#[test]
fn ui_companion_to_translate_click_flow_renders_result() {
    let dir = temp_app_dir("trflow");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.show_left = true;

    let (base_url, stop) = spawn_ui_mock_translate("界面译文：今晚的星星很亮。");
    app.settings.translate.engine = TranslateEngine::OpenAICompatible;
    app.settings.translate.base_url = base_url;
    app.settings.translate.model = "ui-mock".into();
    app.settings.translate.api_key = "sk-ui-secret".into();

    let mut h = HeadlessUi::new(1440.0, 920.0, 1.0);
    h.step(&mut app, 5, 16);

    assert!(h.has_label("朗读本页"), "底部应有「朗读本页」按钮。现有文本：{:?}", &h.all_texts()[..h.all_texts().len().min(30)]);
    assert!(h.has_label("有声书多角色"), "右侧伴读面板应展示有声书开关");

    // 切到右侧栏翻译 Tab（底部工具条另有「翻译」气泡按钮，按右侧面板 x 区域坐标精确点击右栏 Tab）
    let tab_xy = h.ctx.accessibility().nodes.iter().find_map(|(_, n)| {
        if n.label() == Some("翻译") {
            n.bounds().and_then(|r| if r.x0 > 1440.0 - 345.0 { Some(((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0)) } else { None })
        } else { None }
    }).expect("找到右侧栏内的「翻译」Tab");
    h.click_point(&mut app, tab_xy.0 as f32, tab_xy.1 as f32);
    h.step(&mut app, 2, 16);
    assert_eq!(app.right_tab, RightTab::Translate, "点击「翻译」后 right_tab 应变");

    // 点击「译当前句」走后台 worker -> 结果回填 -> 渲染到控件树
    assert!(h.click_label(&mut app, "译当前句", true), "应能点击「译当前句」按钮");

    let start = Instant::now();
    let mut rendered_ok = false;
    while start.elapsed() < Duration::from_secs(8) {
        h.step(&mut app, 4, 25);
        std::thread::sleep(Duration::from_millis(40));
        if h.has_label("今晚的星星很亮") && h.has_label("译文已就绪") {
            rendered_ok = true;
            break;
        }
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(rendered_ok, "译文应真实显示在界面控件树里。当前文本：{:?}", h.all_texts());

    // 切回右栏伴读 Tab（避开底部工具条同名的「伴读」气泡按钮，按右栏区域坐标精确点击）
    let c_xy = h.ctx.accessibility().nodes.iter().find_map(|(_, n)| {
        if n.label() == Some("伴读") {
            n.bounds().and_then(|r| if r.x0 > 1440.0 - 345.0 { Some(((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0)) } else { None })
        } else { None }
    }).expect("找到右侧栏内的「伴读」Tab");
    h.click_point(&mut app, c_xy.0 as f32, c_xy.1 as f32);
    h.step(&mut app, 2, 16);
    assert_eq!(app.right_tab, RightTab::Companion);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ui_pdf_mode_switch_toc_drawer_and_shelf_navigation() {
    let dir = temp_app_dir("pdfnav");
    let paths = crate::samples::ensure_sample_books(&dir);
    let pdf_path = paths[1].clone();
    let mut app = ReaderApp::new(dir.clone(), false, Some(pdf_path));
    app.force_silent_tts = true;
    app.show_left = false;

    let mut h = HeadlessUi::new(1440.0, 920.0, 1.0);
    h.step(&mut app, 5, 16);

    // 顶栏「目录」开关
    assert!(h.click_label(&mut app, "目录", true), "应点击顶栏目录按钮");
    assert!(app.show_left, "点击后左侧目录抽屉应展开");
    assert!(h.has_label("第一章 雨夜的咖啡馆"), "目录抽屉里应显示 PDF 章节书签");

    // PDF 原版 -> 文本切换
    assert!(h.click_label(&mut app, "文本", true), "应点击「文本」分段");
    assert!(app.settings.pdf_text_mode, "切到文本模式后 pdf_text_mode 应为 true");

    // 顶栏「下一页」小圆角图标按钮 aria 文本为「下一页」，底部也有「下一页」按钮；点第一个并验证页码前进
    let p0 = app.page_index;
    assert!(h.click_label(&mut app, "下一页", true));
    assert_eq!(app.page_index, p0 + 1, "点击下一页应翻页");

    // 书签开关（顶栏按钮 label 恰为「书签」）
    assert!(h.click_label(&mut app, "书签", true));
    assert!(app.is_bookmarked_current_page(), "点击书签按钮应给当前页加书签");

    // 回书架
    assert!(h.click_label(&mut app, "书架", true));
    assert!(app.book.is_none(), "点击书架应返回书库首页");
    h.step(&mut app, 4, 16);
    assert!(h.has_label("阅伴 FxRbook"), "书架首页标题可见");
    assert!(h.has_label("导入 PDF / EPUB"), "书架导入入口可见");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ui_keyboard_page_turn_and_multi_role_toggle() {
    let dir = temp_app_dir("keys");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    let mut h = HeadlessUi::new(1360.0, 880.0, 1.0);
    h.step(&mut app, 5, 16);

    let p0 = app.page_index;
    h.press_key(&mut app, cpui::Key::Right);
    assert_eq!(app.page_index, p0 + 1, "右方向键应翻到下一页");
    h.press_key(&mut app, cpui::Key::Left);
    assert_eq!(app.page_index, p0, "左方向键应回到上一页");

    // 多角色开关（switch aria label 通常含「有声书多角色」）
    let before = app.settings.multi_role;
    assert!(h.click_label(&mut app, "有声书多角色", false), "应能点击有声书多角色开关");
    assert_ne!(app.settings.multi_role, before, "开关切换后 multi_role 应翻转");

    let _ = std::fs::remove_dir_all(&dir);
}

fn spawn_unique_counter_mock() -> (String, Arc<AtomicBool>) {
    use std::sync::atomic::AtomicUsize;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = stop.clone();
    let counter = Arc::new(AtomicUsize::new(1));
    std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        while !stop_c.load(std::sync::atomic::Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).ok();
                    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 { continue; }
                    let mut cl = 0usize;
                    loop {
                        line.clear();
                        let n = reader.read_line(&mut line).unwrap_or(0);
                        if n == 0 || line == "\r\n" || line == "\n" { break; }
                        if line.to_ascii_lowercase().starts_with("content-length:") {
                            cl = line[15..].trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; cl];
                    if cl > 0 && reader.read_exact(&mut body).is_err() { continue; }
                    let n = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let txt = format!("独立译文段{n}号");
                    let payload = format!("{{\"choices\":[{{\"message\":{{\"role\":\"assistant\",\"content\":\"{}\"}}}}]}}", txt);
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", payload.len(), payload);
                    let s = reader.get_mut();
                    let _ = s.write_all(resp.as_bytes());
                    let _ = s.flush();
                }
                Err(_) => std::thread::sleep(Duration::from_millis(8)),
            }
        }
    });
    (format!("http://{addr}/v1"), stop)
}

#[test]
fn ui_parallel_compare_left_source_right_translation_and_click_highlight() {
    let dir = temp_app_dir("parallel_lr");
    let mut app = ReaderApp::new(dir.clone(), true, None);
    app.force_silent_tts = true;
    app.show_left = true; // 测试开启对照会自动收起左栏腾出宽度

    let (base_url, stop) = spawn_unique_counter_mock();
    app.settings.translate.engine = TranslateEngine::OpenAICompatible;
    app.settings.translate.base_url = base_url;
    app.settings.translate.model = "mock".into();

    let mut h = HeadlessUi::new(1440.0, 940.0, 1.0);
    h.step(&mut app, 5, 16);

    app.translate_whole_page_compare();
    assert!(app.page_compare, "点击整页对照应开启 page_compare");
    assert!(!app.show_left, "开启左右对照时应自动收起左目录给正文让宽");

    // 等待 mock 把本页段落全部译完
    let t0 = Instant::now();
    let mut done_all = false;
    while t0.elapsed() < Duration::from_secs(10) {
        h.step(&mut app, 4, 30);
        std::thread::sleep(Duration::from_millis(25));
        let rows = app.current_page_compare_rows();
        let total = rows.len();
        let done = rows.iter().filter(|(_, _, p, _)| p.as_ref().map(|x| x.error.is_none() && !x.translated.is_empty()).unwrap_or(false)).count();
        if total >= 4 && done == total {
            done_all = true;
            break;
        }
    }
    assert!(done_all, "mock 翻译应在 10 秒内填满本页所有对照段");

    h.step(&mut app, 4, 20);
    assert!(h.has_label("左右对照"), "顶部应显示左右对照状态标签");
    assert!(!h.has_label("本页逐段对照"), "右侧窄栏不应再堆上下对照列表");

    // 取前两段各自的原文与译文 label 与屏幕矩形坐标
    let rows = app.current_page_compare_rows();
    let (key0, src0) = (rows[0].0.clone(), rows[0].1.trim().to_string());
    let (key1, src1) = (rows[1].0.clone(), rows[1].1.trim().to_string());
    let tr0 = app.tr_results.get(&key0).unwrap().translated.clone();
    let tr1 = app.tr_results.get(&key1).unwrap().translated.clone();

    let (rect_l0, rect_r0, rect_l1) = {
        let tree = h.ctx.accessibility();
        let mut rl0 = None;
        let mut rr0 = None;
        let mut rl1 = None;
        for (_, n) in &tree.nodes {
            if let Some(lbl) = n.label() {
                if lbl == src0 && rl0.is_none() { rl0 = n.bounds(); }
                if lbl == tr0 && rr0.is_none() { rr0 = n.bounds(); }
                if lbl == src1 && rl1.is_none() { rl1 = n.bounds(); }
            }
        }
        (rl0.expect("找到第一段原文节点"), rr0.expect("找到第一段译文节点"), rl1.expect("找到第二段原文节点"))
    };
    println!("[parallel geometry] left0={:?} right0={:?} left1={:?}", rect_l0, rect_r0, rect_l1);
    // 1) 原文在左，译文在右
    assert!(rect_l0.x0 < rect_r0.x0 - 100.0, "原文必须位于左半侧，译文位于右半侧：left_x={} right_x={}", rect_l0.x0, rect_r0.x0);
    // 右侧面板（伴读/翻译分段或标题）左边缘坐标：中央对照译文不得越过它
    let panel_left_x = {
        let tree = h.ctx.accessibility();
        tree.nodes.iter().find_map(|(_, n)| {
            let is_it = n.label().map(|l| l.contains("翻译服务")).unwrap_or(false) || n.value().map(|v| v.contains("翻译服务")).unwrap_or(false);
            if is_it { n.bounds().map(|b| b.x0) } else { None }
        }).expect("找到右侧翻译引擎标签矩形")
    };
    println!("[parallel bounds] left_r_col_end={} right_panel_left={}", rect_r0.x1, panel_left_x);
    assert!(rect_r0.x1 < panel_left_x - 4.0, "右栏译文不得越过右侧面板左边缘（右面板被挤出屏幕即为溢出）：right_col_end={} panel_left={}", rect_r0.x1, panel_left_x);
    assert!(panel_left_x < 1200.0, "右侧面板左边缘应保持在窗口右侧内侧（不被挤到窗口外）：panel_left={panel_left_x}");
    // 2) 同一段的原文与译文在同一水平行（y 顶部接近）
    assert!((rect_l0.y0 - rect_r0.y0).abs() < 24.0, "同一段左右应水平对齐：left_y={} right_y={}", rect_l0.y0, rect_r0.y0);
    // 第二段在第一段下方
    assert!(rect_l1.y0 > rect_l0.y1 - 2.0, "第二段原文应排在第一段下方：y1={} y0={}", rect_l1.y0, rect_l1.y0);

    // 3) 点击左栏第二段原文 -> 该行 selected_range 为该段，出现就地操作按钮
    assert!(h.click_label(&mut app, &src1, true), "点击第二段原文 link 应成功");
    assert_eq!(app.selected_range, Some((key1.start, key1.end)), "点击原文段后应选中该段字节范围实现高亮");
    h.step(&mut app, 3, 16);
    assert!(h.has_label("朗读原文") && h.has_label("重译此段"), "选中段下方应出现朗读原文/译文操作按钮");

    // 4) 点击第一段的右栏译文 -> 反向联动选中第一段的原文范围
    assert!(h.click_label(&mut app, &tr0, true), "点击右栏第一段译文 link 应成功");
    assert_eq!(app.selected_range, Some((key0.start, key0.end)), "点击译文应反向高亮对应原文段");
    assert_eq!(app.focus_trans_key.as_ref().map(|k| (k.start, k.end)), Some((key0.start, key0.end)), "右侧译文聚焦卡同步该段");

    // 5) 点退出对照恢复普通正文流
    app.show_right = false; // 关闭右侧伴读面板避免「翻译」重名，确保点击工具条「翻译」气泡按钮
    h.step(&mut app, 2, 16);
    assert!(h.click_label(&mut app, "翻译", true), "点击底部工具条「翻译」按钮弹出翻译气泡");
    h.step(&mut app, 2, 16);
    assert!(h.click_label(&mut app, "原文", true), "在翻译气泡里点「原文」应退出左右对照");
    assert!(!app.page_compare, "退出对照后 page_compare 应为 false");

    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = (src0.len(), tr1.len());
}

#[test]
fn ui_top_bar_single_line_long_pdf_title_no_subline_and_no_overlap() {
    let dir = temp_app_dir("topbar_one");
    let pdf_path = dir.join("long_title.pdf");
    let chs = vec![("Chapter 1".to_string(), vec!["林晚走进房间，把灯打开。".to_string(), "陈默点点头。".to_string()])];
    crate::pdf_engine::create_sample_pdf(&pdf_path, "The Agentic Enterprise (for Raymond Rhine)", &chs).unwrap();

    let mut app = ReaderApp::new(dir.clone(), false, Some(pdf_path));
    app.force_silent_tts = true;
    app.show_left = false;

    // 用户截图约 1150 逻辑宽的窄窗口
    let mut h = HeadlessUi::new(1150.0, 820.0, 1.0);
    h.step(&mut app, 6, 20);

    let (title_rect, shelf_rect, toc_rect, mid_rect) = {
        let tree = h.ctx.accessibility();
        let mut tr = None;
        let mut sr = None;
        let mut cr = None;
        let mut mr = None;
        for (_, n) in &tree.nodes {
            let txt = n.label().or_else(|| n.value());
            if let Some(t) = txt {
                if t.starts_with("The Agentic Enterprise") && tr.is_none() { tr = n.bounds(); }
                if t == "书架" && sr.is_none() { sr = n.bounds(); }
                if t == "目录" && cr.is_none() { cr = n.bounds(); }
                if t == "原版" && mr.is_none() { mr = n.bounds(); }
            }
        }
        (tr.expect("标题节点"), sr.expect("书架按钮"), cr.expect("目录按钮"), mr.expect("原版分段"))
    };
    println!("[topbar] toc={toc_rect:?} shelf={shelf_rect:?} title={title_rect:?} mid={mid_rect:?}");
    // 标题高度仅单行（<24px），且完全位于 48px 顶栏内（无第二行 PDF 副标题）
    assert!((title_rect.y1 - title_rect.y0) < 24.0, "标题应保持单行：{title_rect:?}");
    assert!(title_rect.y1 < 48.5, "顶栏 48px 内不应出现第二行副标题：title_bottom={}", title_rect.y1);
    // 不与目录、书架按钮重叠，也不压到中间「原版」分段
    assert!(title_rect.x0 >= toc_rect.x1 - 1.0, "书名不应盖住目录按钮：title_x0={} toc_x1={}", title_rect.x0, toc_rect.x1);
    assert!(title_rect.x0 >= shelf_rect.x1 - 1.0, "书名不应盖住书架按钮：title_x0={} shelf_x1={}", title_rect.x0, shelf_rect.x1);
    assert!(title_rect.x1 <= mid_rect.x0 + 2.0, "书名不应压到中间版式控件：title_x1={} mid_x0={}", title_rect.x1, mid_rect.x0);

    let _ = std::fs::remove_dir_all(&dir);
}
