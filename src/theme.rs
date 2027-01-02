//! 阅伴视觉规范：普通 shadcn 风格组件、原生字重（400/500/700，不用 600 假粗）、
//! 阅读纸张主题与界面框架主题分离、正文状态色满足 WCAG AA 对比度。

use cpui::{Color, FontSpec, FontWeight, Theme};
use serde::{Deserialize, Serialize};

/// 阅读字体选项：(key, 按钮短名, tooltip 全称说明)。key "" 表示界面默认黑体。
pub const READING_FONT_OPTIONS: [(&str, &str, &str); 5] = [
    ("", "默认", "默认黑体（界面同字体）"),
    ("song", "宋体", "宋体-简（书卷衬线，适合长时间读正文）"),
    ("kai", "楷体", "楷体-简（手写楷体风格）"),
    ("yuan", "圆体", "圆体-简（圆润柔和）"),
    ("hei", "苹方", "苹方黑体（PingFang SC）"),
];

/// 正文容器使用的 CPUI 字体：默认走界面字体 FontKind::Ui，其余映射固定顺序的自定义字体栈 Custom(0..3)
pub fn reading_font_kind(family_key: &str) -> cpui::FontKind {
    match family_key {
        "song" => cpui::FontKind::Custom(0),
        "kai" => cpui::FontKind::Custom(1),
        "yuan" => cpui::FontKind::Custom(2),
        "hei" => cpui::FontKind::Custom(3),
        _ => cpui::FontKind::Ui,
    }
}

/// CoreText 分页宽度测量使用的 PostScript 字体名（与实际渲染字体族一致）
pub fn reading_font_ct_name(family_key: &str) -> &'static str {
    match family_key {
        "song" => "SongtiSC-Regular",
        "kai" => "KaitiSC-Regular",
        "yuan" => "YuantiSC-Regular",
        "hei" => "PingFangSC-Regular",
        _ => "PingFangSC-Regular",
    }
}

pub fn build_fontset() -> cpui::FontSet {
    let mut fonts = cpui::FontSet::default();
    // 自定义阅读字体栈（索引 0..3 对应 Custom(0..3)：宋体、楷体、圆体、苹方；末尾附内嵌思源黑体兜底缺字）
    fonts.stacks.clear();
    let fallback = FontSpec::Bytes(include_bytes!("../assets/fonts/SourceHanSansSC-Regular.ttf"));
    for family in ["Songti SC", "Kaiti SC", "Yuanti SC", "PingFang SC"] {
        fonts.add(cpui::FontStack::proportional(vec![
            FontSpec::Name(family.to_string()),
            fallback.clone(),
        ]));
    }
    fonts.ui = vec![
        FontSpec::Bytes(include_bytes!("../assets/fonts/SourceHanSansSC-Regular.ttf")),
        FontSpec::Bytes(include_bytes!("../assets/fonts/SourceHanSansSC-Medium.ttf")),
        FontSpec::Bytes(include_bytes!("../assets/fonts/SourceHanSansSC-Bold.ttf")),
        FontSpec::Name("PingFang SC".to_string()),
    ];
    fonts.mono = vec![
        FontSpec::Name("SF Mono".to_string()),
        FontSpec::Name("Menlo".to_string()),
        FontSpec::Bytes(include_bytes!("../assets/fonts/SourceHanSansSC-Regular.ttf")),
    ];
    fonts.cjk_language = Some("zh-CN".to_string());
    fonts
}

/// 浅色框架主题：干净米白底、柔和墨蓝文字、青瓷蓝强调色（适合长时间阅读的工具壳）
pub fn ui_light_theme() -> Theme {
    let accent = Color::hex(0x2F6B66); // 沉静的青瓷深青，配白字对比度充足
    Theme {
        background: Color::hex(0xF5F4F0),
        foreground: Color::hex(0x23272B),
        surface: Color::hex(0xFCFBF8),
        muted: Color::hex(0xECEAE4),
        muted_foreground: Color::hex(0x5C6168),
        border: Color::hex(0xE3E0D8),
        border_strong: Color::hex(0xCFCBC0),
        accent,
        accent_hover: Color::hex(0x285D59),
        accent_active: Color::hex(0x224F4B),
        accent_foreground: Color::hex(0xFFFFFF),
        switch_thumb_off: Color::hex(0xFFFFFF),
        secondary: Color::hex(0xEAE8E1),
        secondary_foreground: Color::hex(0x23272B),
        danger: Color::hex(0xDC2626),
        danger_hover: Color::hex(0xEF4444),
        danger_active: Color::hex(0xB91C1C),
        danger_foreground: Color::hex(0xFFFFFF),
        success: Color::hex(0x15803D),
        success_foreground: Color::hex(0xFFFFFF),
        warning: Color::hex(0xB45309),
        warning_foreground: Color::hex(0xFFFFFF),
        ring: accent.alpha(0.35),
        shadow: Color::hex(0x1A1D24).alpha(0.10),
        scrim: Color::hex(0x14181F).alpha(0.40),
        tooltip: Color::hex(0x23272B),
        tooltip_foreground: Color::hex(0xFAFAF8),
        selection: accent.alpha(0.20),
        radius_sm: 5.0,
        radius: 7.0,
        radius_lg: 10.0,
        font_size_sm: 12.0,
        ..Theme::light().with_font_size(13.0)
    }
}

/// 深色框架主题：石墨墨色底、冷灰蓝面板、柔和青瓷亮青强调（配深字按钮）
pub fn ui_dark_theme() -> Theme {
    Theme {
        background: Color::hex(0x15181D),
        foreground: Color::hex(0xECEDEF),
        surface: Color::hex(0x1D2128),
        muted: Color::hex(0x262B34),
        muted_foreground: Color::hex(0xA3ABB8),
        border: Color::hex(0x2B313B),
        border_strong: Color::hex(0x3D4552),
        accent: Color::hex(0x5EC2B8),
        accent_hover: Color::hex(0x72CEC5),
        accent_active: Color::hex(0x4CB0A6),
        accent_foreground: Color::hex(0x0E1E1C),
        switch_thumb_off: Color::hex(0xD4D8DE),
        secondary: Color::hex(0x2A303A),
        secondary_foreground: Color::hex(0xECEDEF),
        danger: Color::hex(0xEF4444),
        danger_hover: Color::hex(0xF87171),
        danger_active: Color::hex(0xDC2626),
        danger_foreground: Color::hex(0xFFFFFF),
        success: Color::hex(0x34D399),
        success_foreground: Color::hex(0x0B1F17),
        warning: Color::hex(0xFBBF24),
        warning_foreground: Color::hex(0x231A02),
        ring: Color::hex(0x5EC2B8).alpha(0.40),
        shadow: Color::hex(0x000000).alpha(0.35),
        scrim: Color::hex(0x07090C).alpha(0.65),
        tooltip: Color::hex(0xECEDEF),
        tooltip_foreground: Color::hex(0x15181D),
        selection: Color::hex(0x5EC2B8).alpha(0.25),
        radius_sm: 5.0,
        radius: 7.0,
        radius_lg: 10.0,
        font_size_sm: 12.0,
        ..Theme::dark().with_font_size(13.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaperTheme {
    WarmPaper,
    PureWhite,
    EyeGreen,
    Night,
}

impl Default for PaperTheme {
    fn default() -> Self { Self::WarmPaper }
}

impl PaperTheme {
    pub fn label(self) -> &'static str {
        match self {
            PaperTheme::WarmPaper => "暖纸",
            PaperTheme::PureWhite => "白纸",
            PaperTheme::EyeGreen => "护眼",
            PaperTheme::Night => "墨夜",
        }
    }

    pub fn all() -> [Self; 4] {
        [Self::WarmPaper, Self::PureWhite, Self::EyeGreen, Self::Night]
    }

    pub fn is_night(self) -> bool {
        matches!(self, Self::Night)
    }

    /// 书页纸张底色
    pub fn paper_bg(self) -> Color {
        match self {
            Self::WarmPaper => Color::hex(0xFBF7EE),
            Self::PureWhite => Color::hex(0xFFFFFF),
            Self::EyeGreen => Color::hex(0xE9F2E4),
            Self::Night => Color::hex(0x1A1D23),
        }
    }

    /// 书页所在舞台背景色（衬出纸张边界）
    pub fn stage_bg(self) -> Color {
        match self {
            Self::WarmPaper => Color::hex(0xECE7DC),
            Self::PureWhite => Color::hex(0xE9EAEE),
            Self::EyeGreen => Color::hex(0xD6E3CF),
            Self::Night => Color::hex(0x101216),
        }
    }

    pub fn text_fg(self) -> Color {
        match self {
            Self::Night => Color::hex(0xE8E6E0),
            _ => Color::hex(0x25231F),
        }
    }

    pub fn muted_fg(self) -> Color {
        match self {
            Self::Night => Color::hex(0x9AA1AD),
            _ => Color::hex(0x6E685E),
        }
    }

    pub fn card_bg(self) -> Color {
        match self {
            Self::Night => Color::hex(0x232730),
            Self::EyeGreen => Color::hex(0xF3F8EF),
            _ => Color::hex(0xFFFFFF),
        }
    }

    /// 当前朗读句高亮底色（柔和琥珀）
    pub fn active_sentence_bg(self) -> Color {
        match self {
            Self::Night => Color::hex(0x7A5A1A).alpha(0.48),
            _ => Color::hex(0xF8C75E).alpha(0.38),
        }
    }

    /// 当前正在读的词级高亮（在句级底色上叠加更亮暖色）
    pub fn active_word_bg(self) -> Color {
        match self {
            Self::Night => Color::hex(0xD99B26).alpha(0.55),
            _ => Color::hex(0xF59E0B).alpha(0.36),
        }
    }

    /// 用户点选句底色（青蓝）
    pub fn selected_bg(self) -> Color {
        match self {
            Self::Night => Color::hex(0x2E6F8E).alpha(0.45),
            _ => Color::hex(0x38BDF8).alpha(0.26),
        }
    }

    pub fn search_bg(self) -> Color {
        Color::hex(0xA3E635).alpha(0.30)
    }
}

pub fn role_dot_color(role_color_index: usize) -> Color {
    Color::hex(crate::model::ROLE_COLORS[role_color_index % crate::model::ROLE_COLORS.len()])
}

pub fn font_weight_for_heading(level: u8) -> FontWeight {
    if level <= 2 { FontWeight::BOLD } else { FontWeight::MEDIUM }
}
