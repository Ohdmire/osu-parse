//! Storyboard 数据模型 —— `.osb` / `.osu` Events 节的内存表示。
//!
//! 命令、循环、触发器的时间单位均为毫秒；颜色的分量在解析时已归一化到 0..1。

use crate::storyboard::easing::Easing;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Video = 0,
    Background = 1,
    Fail = 2,
    Pass = 3,
    Foreground = 4,
    Overlay = 5,
}

impl Layer {
    pub fn from_token(tok: &str) -> Option<Layer> {
        match tok.trim().to_ascii_lowercase().as_str() {
            "background" | "0" => Some(Layer::Background),
            "fail" | "1" => Some(Layer::Fail),
            "pass" | "2" => Some(Layer::Pass),
            "foreground" | "3" => Some(Layer::Foreground),
            "overlay" | "4" => Some(Layer::Overlay),
            "video" | "5" => Some(Layer::Video),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Layer::Video => "Video",
            Layer::Background => "Background",
            Layer::Fail => "Fail",
            Layer::Pass => "Pass",
            Layer::Foreground => "Foreground",
            Layer::Overlay => "Overlay",
        }
    }

    pub fn legacy_id(self) -> i32 {
        match self {
            Layer::Background => 0,
            Layer::Fail => 1,
            Layer::Pass => 2,
            Layer::Foreground => 3,
            Layer::Overlay => 4,
            Layer::Video => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    TopLeft,
    Centre,
    CentreLeft,
    CentreRight,
    TopCentre,
    TopRight,
    BottomLeft,
    BottomCentre,
    BottomRight,
    Custom,
}

impl Origin {
    pub fn from_token(tok: &str) -> Option<Origin> {
        match tok.trim().to_ascii_lowercase().as_str() {
            // 数字序号是 `LegacyOrigins` 的枚举序，不是名字的字母序。
            "topleft" | "0" => Some(Origin::TopLeft),
            "centre" | "center" | "1" => Some(Origin::Centre),
            "centreleft" | "centerleft" | "2" => Some(Origin::CentreLeft),
            "topright" | "3" => Some(Origin::TopRight),
            "bottomcentre" | "bottomcenter" | "4" => Some(Origin::BottomCentre),
            "topcentre" | "topcenter" | "5" => Some(Origin::TopCentre),
            "custom" | "6" => Some(Origin::Custom),
            "centreright" | "centerright" | "7" => Some(Origin::CentreRight),
            "bottomleft" | "8" => Some(Origin::BottomLeft),
            "bottomright" | "9" => Some(Origin::BottomRight),
            _ => None,
        }
    }

    /// 锚点在精灵内的比例位置（0..1），旋转与翻转围绕该点进行。
    /// lazer `LegacyStoryboardDecoder.parseOrigin` 把 `Custom` 等未知值回退为 `TopLeft`。
    pub fn anchor(self) -> [f32; 2] {
        match self {
            Origin::TopLeft | Origin::Custom => [0.0, 0.0],
            Origin::Centre => [0.5, 0.5],
            Origin::CentreLeft => [0.0, 0.5],
            Origin::CentreRight => [1.0, 0.5],
            Origin::TopCentre => [0.5, 0.0],
            Origin::TopRight => [1.0, 0.0],
            Origin::BottomLeft => [0.0, 1.0],
            Origin::BottomCentre => [0.5, 1.0],
            Origin::BottomRight => [1.0, 1.0],
        }
    }

    /// 对应 lazer `StoryboardExtensions.AdjustOrigin`：
    /// `flip_h ^ (vec_scale_x < 0)` 时水平翻转锚点（x0 <-> x2），
    /// `flip_v ^ (vec_scale_y < 0)` 时垂直翻转锚点（y0 <-> y2）。
    pub fn adjust(self, vec_scale_x: f32, vec_scale_y: f32, flip_h: bool, flip_v: bool) -> Origin {
        let (mut x, mut y): (u8, u8) = match self {
            Origin::TopLeft | Origin::Custom => (0, 0),
            Origin::TopCentre => (1, 0),
            Origin::TopRight => (2, 0),
            Origin::CentreLeft => (0, 1),
            Origin::Centre => (1, 1),
            Origin::CentreRight => (2, 1),
            Origin::BottomLeft => (0, 2),
            Origin::BottomCentre => (1, 2),
            Origin::BottomRight => (2, 2),
        };
        if flip_h ^ (vec_scale_x < 0.0) {
            x = 2 - x;
        }
        if flip_v ^ (vec_scale_y < 0.0) {
            y = 2 - y;
        }
        match (x, y) {
            (0, 0) => Origin::TopLeft,
            (1, 0) => Origin::TopCentre,
            (2, 0) => Origin::TopRight,
            (0, 1) => Origin::CentreLeft,
            (1, 1) => Origin::Centre,
            (2, 1) => Origin::CentreRight,
            (0, 2) => Origin::BottomLeft,
            (1, 2) => Origin::BottomCentre,
            (2, 2) => Origin::BottomRight,
            _ => unreachable!(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopType {
    LoopForever,
    LoopOnce,
}

impl LoopType {
    pub fn from_token(tok: &str) -> LoopType {
        match tok.trim().to_ascii_lowercase().as_str() {
            "looponce" | "1" => LoopType::LoopOnce,
            _ => LoopType::LoopForever,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parameter {
    FlipHorizontal,
    FlipVertical,
    AdditiveBlending,
}

/// 单条 storyboard 命令携带的效果与起止值。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Effect {
    Fade { from: f32, to: f32 },
    Move { from: [f32; 2], to: [f32; 2] },
    MoveX { from: f32, to: f32 },
    MoveY { from: f32, to: f32 },
    Scale { from: f32, to: f32 },
    VecScale { from: [f32; 2], to: [f32; 2] },
    Rotate { from: f32, to: f32 }, // 弧度
    Colour { from: [f32; 3], to: [f32; 3] },
    Parameter { param: Parameter, end_active: bool },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Command {
    pub easing: Easing,
    pub effect: Effect,
    pub start_time: f64,
    pub end_time: f64,
}

impl Command {
    /// 该命令对各通道贡献的 (起始值, 终止值)；未涉及返回 None。
    pub fn alpha(&self) -> Option<(f32, f32)> {
        match self.effect {
            Effect::Fade { from, to } => Some((from, to)),
            _ => None,
        }
    }
    pub fn x(&self) -> Option<(f32, f32)> {
        match self.effect {
            Effect::Move { from, to } => Some((from[0], to[0])),
            Effect::MoveX { from, to } => Some((from, to)),
            _ => None,
        }
    }
    pub fn y(&self) -> Option<(f32, f32)> {
        match self.effect {
            Effect::Move { from, to } => Some((from[1], to[1])),
            Effect::MoveY { from, to } => Some((from, to)),
            _ => None,
        }
    }
    pub fn scale_x(&self) -> Option<(f32, f32)> {
        match self.effect {
            Effect::Scale { from, to } => Some((from, to)),
            Effect::VecScale { from, to } => Some((from[0], to[0])),
            _ => None,
        }
    }
    pub fn scale_y(&self) -> Option<(f32, f32)> {
        match self.effect {
            Effect::Scale { from, to } => Some((from, to)),
            Effect::VecScale { from, to } => Some((from[1], to[1])),
            _ => None,
        }
    }
    pub fn uniform_scale(&self) -> Option<(f32, f32)> {
        match self.effect {
            Effect::Scale { from, to } => Some((from, to)),
            _ => None,
        }
    }
    pub fn vector_scale(&self) -> Option<([f32; 2], [f32; 2])> {
        match self.effect {
            Effect::VecScale { from, to } => Some((from, to)),
            _ => None,
        }
    }
    pub fn rotation(&self) -> Option<(f32, f32)> {
        match self.effect {
            Effect::Rotate { from, to } => Some((from, to)),
            _ => None,
        }
    }
    pub fn colour(&self) -> Option<([f32; 3], [f32; 3])> {
        match self.effect {
            Effect::Colour { from, to } => Some((from, to)),
            _ => None,
        }
    }
    pub fn parameter(&self) -> Option<(Parameter, bool)> {
        match self.effect {
            Effect::Parameter { param, end_active } => Some((param, end_active)),
            _ => None,
        }
    }
}

/// `L,startTime,loopCount` 命令循环；子命令时间为相对循环起始的毫秒。
/// `loopCount` 是循环体的**播放次数**：0 也播放一次（lazer
/// LegacyStoryboardDecoder 对 `L,start,n` 传 `repeatCount = n - 1`、
/// `TotalIterations = repeatCount + 1`,与 stable 一致——"Zero means a
/// single playback")。
#[derive(Debug, Clone)]
pub struct CommandLoop {
    pub start_time: f64,
    /// 循环体播放次数,恒 ≥ 1。
    pub total_iterations: u32,
    pub commands: Vec<Command>,
}

/// `T,triggerName,startTime,endTime,groupNumber`。
/// lazer `LegacyStoryboardDecoder` 把第 5 字段取负后存成 `GroupNumber`
/// （stable 同款），缺省 0。命令时间相对触发时刻，只在窗口内触发。
#[derive(Debug, Clone)]
pub struct CommandTrigger {
    pub trigger_name: String,
    pub start_time: f64,
    pub end_time: f64,
    pub group_number: i32,
    pub commands: Vec<Command>,
}

#[derive(Debug, Clone)]
pub struct Sprite {
    /// 声明顺序（跨 `Sprite`/`Animation`/`Video` 全局递增，用于还原 `Video` 层交错 Z 序）。
    pub order: usize,
    pub layer: Layer,
    pub origin: Origin,
    pub path: String,
    pub x: f32,
    pub y: f32,
    /// 旧版背景行（`0,0,"bg.jpg",x,y`）生成的常驻精灵。
    pub always_visible: bool,
    pub commands: Vec<Command>,
    pub loops: Vec<CommandLoop>,
    pub triggers: Vec<CommandTrigger>,
}

#[derive(Debug, Clone)]
pub struct Animation {
    pub base: Sprite,
    pub frame_count: u32,
    pub frame_delay: f64,
    pub loop_type: LoopType,
}

#[derive(Debug, Clone)]
pub enum Element {
    Sprite(Sprite),
    Animation(Animation),
}

impl Element {
    pub fn sprite(&self) -> &Sprite {
        match self {
            Element::Sprite(s) => s,
            Element::Animation(a) => &a.base,
        }
    }

    pub fn sprite_mut(&mut self) -> &mut Sprite {
        match self {
            Element::Sprite(s) => s,
            Element::Animation(a) => &mut a.base,
        }
    }
}

/// 视频元素（对齐 lazer `StoryboardVideo : StoryboardSprite`，支持附带变换命令/循环/触发器）。
#[derive(Debug, Clone)]
pub struct Video {
    /// 声明顺序（跨 `Sprite`/`Animation`/`Video` 全局递增，用于还原 `Video` 层交错 Z 序）。
    pub order: usize,
    pub start_time: f64,
    pub path: String,
    pub commands: Vec<Command>,
    pub loops: Vec<CommandLoop>,
    pub triggers: Vec<CommandTrigger>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // 信息保留给 --list / 未来按需使用
pub struct Sample {
    pub time: f64,
    pub layer: i32,
    pub path: String,
    /// 音量百分比(lazer:第 5 参,缺省 100)。
    pub volume: f32,
}

#[derive(Debug, Clone, Default)]
pub struct Storyboard {
    pub elements: Vec<Element>,
    pub videos: Vec<Video>,
    pub samples: Vec<Sample>,
    /// .osu [General] 的 WidescreenStoryboard；None = 未知（纯 .osb），按宽屏处理。
    pub widescreen: Option<bool>,
    /// `[General] UseSkinSprites: 1`。贴图先查当前皮肤，再查谱面文件。
    pub use_skin_sprites: bool,
    /// 解析期间跳过/修正的内容（数量多时只打印前几条）。
    pub warnings: Vec<String>,
}
