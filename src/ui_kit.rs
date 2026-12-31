//! 界面通用小构件与文本裁剪辅助。

use std::fmt::Display;

use cpui::{Color, Rect, Ui};

pub fn dot(ui: &mut Ui<'_>, color: Color) {
    ui.canvas(10.0, 10.0).paint(|p| {
        p.rounded(Rect::new(0.0, 0.0, 10.0, 10.0), 5.0, color);
    });
}

pub fn section_label(ui: &mut Ui<'_>, text: impl Display) {
    let muted = ui.theme().muted_foreground;
    ui.text(text).text_size(12).text_color(muted).w_fill();
}

pub fn muted_text(ui: &mut Ui<'_>, text: impl Display) {
    let muted = ui.theme().muted_foreground;
    ui.text(text).text_size(12).line_height(18).text_color(muted).w_fill();
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut it = s.chars();
    let taken: String = it.by_ref().take(max_chars).collect();
    if it.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

pub fn role_display_name_short(speaker: &str) -> String {
    truncate_chars(speaker, 10)
}

/// 触发原生文件选择对话框（多选 PDF / EPUB）。
pub fn trigger_open_dialog(ui: &mut Ui<'_>) {
    ui.show_file_dialog(
        "import_books_dialog",
        cpui::FileDialog::open_files()
            .title("选择 PDF 或 EPUB 图书")
            .filter("PDF / EPUB 图书", &["pdf", "epub"]),
    );
}
