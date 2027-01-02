//! 可复用的无头界面驱动器：离屏真实渲染 CPUI 界面、注入无障碍点击或键盘事件、导出 PNG。
//! 供 cargo test UI 测试与主线程实拍示例共用。

use std::path::Path;
use std::time::{Duration, Instant};

use cpui::{Context, Offscreen};

use crate::state::ReaderApp;
use crate::theme::{build_fontset, ui_dark_theme, ui_light_theme};

pub struct HeadlessUi {
    pub ctx: Context,
    pub target: Offscreen,
    time: Instant,
}

impl HeadlessUi {
    pub fn new(width: f32, height: f32, scale: f32) -> Self {
        let fonts = build_fontset();
        let target = Offscreen::with_fonts(width, height, scale, &fonts).expect("创建离屏渲染目标");
        let mut ctx = Context::new(ui_light_theme());
        ctx.set_themes(ui_light_theme(), ui_dark_theme());
        ctx.set_system_dark(false);
        Self { ctx, target, time: Instant::now() }
    }

    fn clear_input_edges(&mut self) {
        self.ctx.input.pressed = false;
        self.ctx.input.released = false;
        self.ctx.input.down = false;
        self.ctx.input.secondary = false;
        self.ctx.input.middle_down = false;
        self.ctx.input.keys.clear();
        self.ctx.input.text.clear();
        self.ctx.input.scroll = 0.0;
        self.ctx.input.scroll_x = 0.0;
    }

    pub fn step(&mut self, app: &mut ReaderApp, n: usize, frame_ms: u64) {
        for _ in 0..n {
            self.time += Duration::from_millis(frame_ms.max(1));
            self.ctx.input.time = Some(self.time);
            self.ctx.frame(&mut self.target, app);
            self.clear_input_edges();
        }
    }

    /// 真实时间推进（泵主线程 runloop 让语音回调到达，并驱动 UI tick）。
    pub fn pump_realtime(&mut self, app: &mut ReaderApp, seconds: f32) {
        let deadline = Instant::now() + Duration::from_secs_f32(seconds);
        while Instant::now() < deadline {
            crate::tts::pump_main_runloop(0.03);
            self.time += Duration::from_millis(35);
            self.ctx.input.time = Some(self.time);
            self.ctx.frame(&mut self.target, app);
            self.clear_input_edges();
        }
    }

    pub fn click_label(&mut self, app: &mut ReaderApp, label: &str, exact: bool) -> bool {
        let roles = [
            cpui::accesskit::Role::Button,
            cpui::accesskit::Role::Link,
            cpui::accesskit::Role::Tab,
            cpui::accesskit::Role::RadioButton,
            cpui::accesskit::Role::CheckBox,
            cpui::accesskit::Role::Switch,
        ];
        self.step(app, 3, 16);
        for pass in 0..2 {
            let target_nid = {
                let tree = self.ctx.accessibility();
                tree.nodes.iter().find_map(|(nid, n)| {
                    if !roles.contains(&n.role()) || n.is_disabled() {
                        return None;
                    }
                    let matches = n.label().map(|l| if exact && pass == 0 { l == label } else { l.contains(label) }).unwrap_or(false);
                    if matches { Some(*nid) } else { None }
                })
            };
            if let Some(nid) = target_nid {
                let req = cpui::accesskit::ActionRequest {
                    target_tree: cpui::accesskit::TreeId::ROOT,
                    target_node: nid,
                    action: cpui::accesskit::Action::Click,
                    data: None,
                };
                if self.ctx.accessibility_action(req) {
                    self.step(app, 5, 20);
                    return true;
                }
            }
        }
        false
    }

    /// 在逻辑像素坐标 (x, y) 模拟真实鼠标按下与松开（用于测试聚焦文本框、点击非按钮区域）
    pub fn click_point(&mut self, app: &mut ReaderApp, x: f32, y: f32) {
        self.step(app, 2, 16);
        self.ctx.input.pointer = Some((x, y));
        self.ctx.input.down = true;
        self.ctx.input.pressed = true;
        self.time += Duration::from_millis(16);
        self.ctx.input.time = Some(self.time);
        self.ctx.frame(&mut self.target, app);
        self.ctx.input.pressed = false;
        self.ctx.input.down = false;
        self.ctx.input.released = true;
        self.time += Duration::from_millis(16);
        self.ctx.input.time = Some(self.time);
        self.ctx.frame(&mut self.target, app);
        self.clear_input_edges();
        self.step(app, 2, 16);
    }

    /// 注入快捷键（如 Cmd+= 字号放大），与键盘 events 一样走真实 handle_shortcuts 路径
    pub fn press_shortcut(&mut self, app: &mut ReaderApp, sc: cpui::Shortcut) {
        self.step(app, 2, 16);
        self.ctx.input.shortcuts.push(sc);
        self.step(app, 1, 16);
        self.ctx.input.shortcuts.clear();
        self.step(app, 2, 16);
    }

    pub fn press_key(&mut self, app: &mut ReaderApp, key: cpui::Key) {
        self.step(app, 2, 16);
        self.ctx.input.keys.push(key);
        self.step(app, 1, 16);
        self.step(app, 3, 16);
    }

    pub fn has_label(&self, part: &str) -> bool {
        let tree = self.ctx.accessibility();
        tree.nodes.iter().any(|(_, n)| {
            n.label().map(|l| l.contains(part)).unwrap_or(false) || n.value().map(|v| v.contains(part)).unwrap_or(false)
        })
    }

    pub fn all_texts(&self) -> Vec<String> {
        let tree = self.ctx.accessibility();
        let mut out = Vec::new();
        for (_, n) in &tree.nodes {
            if let Some(l) = n.label() {
                if !l.is_empty() {
                    out.push(l.to_string());
                }
            }
        }
        out
    }

    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        let snap = self.target.snapshot();
        if snap.width == 0 || snap.height == 0 || snap.pixels.is_empty() {
            return Err("Offscreen 截图为空".to_string());
        }
        let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
        for &px in &snap.pixels {
            rgba.push(((px >> 16) & 0xFF) as u8);
            rgba.push(((px >> 8) & 0xFF) as u8);
            rgba.push((px & 0xFF) as u8);
            rgba.push(255);
        }
        let png = crate::samples::encode_png_rgba(snap.width, snap.height, &rgba);
        std::fs::write(path, png).map_err(|e| format!("写入截图失败 {}: {e}", path.display()))
    }
}
