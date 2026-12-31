use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BookFormat {
    Pdf,
    Epub,
}

impl BookFormat {
    pub fn from_path(path: &std::path::Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "pdf" => Some(Self::Pdf),
            "epub" => Some(Self::Epub),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Epub => "EPUB",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockKind {
    Heading(u8),
    Paragraph,
    Quote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub kind: BlockKind,
    pub text: String,
}

impl Block {
    pub fn para(text: impl Into<String>) -> Self {
        Self { kind: BlockKind::Paragraph, text: text.into() }
    }

    pub fn heading(level: u8, text: impl Into<String>) -> Self {
        Self { kind: BlockKind::Heading(level.clamp(1, 4)), text: text.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chapter {
    pub id: String,
    pub title: String,
    pub blocks: Vec<Block>,
}

/// 某个角色（旁白或具体人物）的配音设定。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoleConfig {
    pub speaker: String,
    pub voice_id: String,
    pub voice_label: String,
    /// AVSpeech pitchMultiplier，0.7 ~ 1.3，默认 1.0。
    pub pitch: f32,
    /// 语速偏移（相对默认语速 0.5 的增减），-0.15 ~ 0.15。
    pub rate_delta: f32,
    pub color_index: usize,
}

impl RoleConfig {
    pub fn narrator(voice_id: String, voice_label: String) -> Self {
        Self {
            speaker: "旁白".to_string(),
            voice_id,
            voice_label,
            pitch: 1.0,
            rate_delta: 0.0,
            color_index: 0,
        }
    }
}

/// 角色标识色（用于圆点/细条标记，文字本体仍用高对比前景色）
pub const ROLE_COLORS: [u32; 6] = [0xD97706, 0x0284C7, 0x059669, 0xDB2777, 0x7C3AED, 0xB45309];
