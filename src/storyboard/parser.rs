//! 解析 `.osb` / `.osu` 的 `[Events]` 节为 `Storyboard`。
//!
//! 兼容的写法：
//! - 层由 `//Storyboard Layer N (...)` 注释区块或元素行内首个参数（数字/名称）共同决定；
//! - 命令行以空白缩进区分，`L`/`T` 组行从属于最近的元素；
//! - 旧版数字元素行（`0,0,"bg.jpg",x,y` 背景、`1,0,"video.mp4"` 视频）；
//! - 带引号的路径（可包含逗号）、缺失的起止时间与起止值。

use crate::storyboard::easing::Easing;
use crate::storyboard::model::*;

#[derive(Debug)]
pub struct ParseError(pub String);
impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "storyboard 解析失败: {}", self.0)
    }
}
impl std::error::Error for ParseError {}

enum Group {
    Loop(CommandLoop),
    Trigger(CommandTrigger),
}

struct Cursor {
    sprite: Option<Sprite>,
    is_animation: bool,
    anim: Option<(u32, f32, LoopType)>,
    group: Option<Group>,
}

impl Cursor {
    fn new() -> Cursor {
        Cursor { sprite: None, is_animation: false, anim: None, group: None }
    }

    fn flush_group(&mut self) {
        if let (Some(g), Some(s)) = (self.group.take(), self.sprite.as_mut()) {
            match g {
                Group::Loop(l) => s.loops.push(l),
                Group::Trigger(t) => s.triggers.push(t),
            }
        }
    }

    fn push_command(&mut self, cmd: Command, indent: usize) {
        // 与 lazer 一致按缩进深度分组：深度 >= 2 的命令属于当前 L/T 组，
        // 更浅的命令结束该组、回到元素顶层（否则后置命令会被吞进循环，
        // 迭代时长与命令时间全部错乱）。
        if indent >= 2 {
            match &mut self.group {
                Some(Group::Loop(l)) => l.commands.push(cmd),
                Some(Group::Trigger(t)) => t.commands.push(cmd),
                None => {
                    if let Some(s) = self.sprite.as_mut() {
                        s.commands.push(cmd);
                    }
                }
            }
            return;
        }
        self.flush_group();
        if let Some(s) = self.sprite.as_mut() {
            s.commands.push(cmd);
        }
    }

    fn flush_into(&mut self, sb: &mut Storyboard) {
        self.flush_group();
        if let Some(s) = self.sprite.take() {
            if self.is_animation {
                if let Some((frame_count, frame_delay, loop_type)) = self.anim {
                    sb.elements.push(Element::Animation(Animation {
                        base: s,
                        frame_count,
                        frame_delay,
                        loop_type,
                    }));
                } else {
                    sb.warnings.push("Animation 元素缺少帧数/帧间隔，按 Sprite 处理".into());
                    sb.elements.push(Element::Sprite(s));
                }
            } else {
                sb.elements.push(Element::Sprite(s));
            }
        }
        self.is_animation = false;
        self.anim = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    /// 无节头的片段（测试和只含事件的 .osb）按 Events 解析。
    Events,
    Variables,
    Other,
}

pub fn parse(input: &str) -> Result<Storyboard, ParseError> {
    let mut variables = Vec::new();
    parse_with_variables(input, &mut variables)
}

/// 解析 `.osb` / `.osu` 文本，同时读写共享的 `[Variables]` 变量表，
/// 以便 `.osu` 中定义的变量在同一谱组的 `.osb` 中继续生效（与 lazer
/// `LegacyStoryboardDecoder` 跨流复用 `variables` 字典一致）。
pub fn parse_with_variables(
    input: &str,
    variables: &mut Vec<(String, String)>,
) -> Result<Storyboard, ParseError> {
    let mut sb = Storyboard::default();
    let mut cur = Cursor::new();
    let mut section = Section::Events;
    let mut current_layer = Layer::Background;
    // 无文件头时与 `LegacyStoryboardDecoder()` 一样用 LATEST_VERSION(14)，
    // 不套用 v6 以前的动画帧间隔公式。
    let mut version: i32 = 14;

    // .osu/.osb 常带 UTF-8 BOM 与 "osu file format vNN" 头行
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);

    for raw in input.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("osu file format v") {
            version = rest.trim().parse().unwrap_or(14);
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("//") {
            // "//Storyboard Layer 3 (Foreground)" 决定后续元素的默认层
            let low = rest.trim().to_ascii_lowercase();
            if let Some(after) = low.strip_prefix("storyboard layer ") {
                if let Some(d) = after.chars().next().and_then(|c| c.to_digit(10)) {
                    if let Some(l) = Layer::from_token(&d.to_string()) {
                        current_layer = l;
                    }
                }
            }
            continue;
        }

        if trimmed.starts_with('[') {
            let header = trimmed.to_ascii_lowercase();
            if header.starts_with("[events") {
                section = Section::Events;
                cur.flush_into(&mut sb);
            } else if header.starts_with("[variables") {
                if section == Section::Events {
                    cur.flush_into(&mut sb);
                }
                section = Section::Variables;
            } else {
                if section == Section::Events {
                    cur.flush_into(&mut sb);
                }
                section = Section::Other;
            }
            continue;
        }
        if section == Section::Variables {
            let line = strip_inline_comment(line);
            // SplitKeyVal(line, '=', trim: false)：不裁掉键值两端空白。
            if let Some((key, value)) = line.split_once('=') {
                if !key.is_empty() {
                    if let Some((_, existing)) = variables.iter_mut().find(|(k, _)| k == key) {
                        *existing = value.to_string();
                    } else {
                        variables.push((key.to_string(), value.to_string()));
                    }
                }
            }
            continue;
        }
        if section != Section::Events {
            if let Some(v) = trimmed.strip_prefix("WidescreenStoryboard:") {
                sb.widescreen = Some(v.trim() == "1");
            }
            if let Some(v) = trimmed.strip_prefix("UseSkinSprites:") {
                sb.use_skin_sprites = v.trim() == "1";
            }
            continue;
        }

        // LegacyDecoder.StripComments：先剥离行尾未加引号的 // 注释再做变量替换
        let line = strip_inline_comment(line);
        // decodeVariables：每个变量替换一次（替换结果里的 $ 不再展开）。
        let expanded;
        let line_ref: &str = if line.contains('$') {
            expanded = variables.iter().fold(line.to_string(), |acc, (key, value)| acc.replace(key, value));
            &expanded
        } else {
            line
        };
        // 行首空格和 '_' 都是命令深度（LegacyStoryboardDecoder.handleEvents）。
        let (depth, body) = storyboard_depth(line_ref);
        let trimmed = body.trim_end();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            if let Some(rest) = trimmed.strip_prefix("//") {
                let low = rest.trim().to_ascii_lowercase();
                if let Some(after) = low.strip_prefix("storyboard layer ") {
                    if let Some(d) = after.chars().next().and_then(|c| c.to_digit(10)) {
                        if let Some(l) = Layer::from_token(&d.to_string()) {
                            current_layer = l;
                        }
                    }
                }
            }
            continue;
        }

        // 按首个 token 分发：元素/组行与命令行都可能带缩进（真实 .osb 中 L/T 组行
        // 通常缩进一格、组内命令两格），因此不做缩进判断，只看关键字。
        let first_token = trimmed.split(',').next().unwrap_or("").trim().to_ascii_lowercase();
        if matches!(first_token.as_str(), "l" | "t") || !is_command_letter(&first_token) {
            let f = split_csv(trimmed);
            match first_token.as_str() {
                // 旧版数字元素行(lazer LegacyEventType:Sprite=4 / Sample=5 /
                // Animation=6,Enum.TryParse 数字与关键字同名)。osu!tutorial
                // 等老图写的是 `4,0,1,"bg.jpg",x,y`。
                "4" | "6" if f.len() >= 5 => {
                    cur.flush_into(&mut sb);
                    let is_animation = first_token == "6";
                    // 数字行的层/原点是位置参数(层是 0-4 的数字)
                    match parse_element_line(&f, is_animation, Layer::Background, version) {
                        Ok((sprite, anim)) => {
                            cur.sprite = Some(sprite);
                            cur.is_animation = is_animation;
                            cur.anim = anim;
                        }
                        Err(e) => sb.warnings.push(format!("跳过元素行 “{trimmed}”: {e}")),
                    }
                }
                "5" if f.len() >= 4 => {
                    cur.flush_into(&mut sb);
                    sb.samples.push(Sample {
                        time: parse_f32(&f[1]).unwrap_or(0.0),
                        layer: parse_f32(&f[2]).unwrap_or(0.0) as i32,
                        path: f[3].clone(),
                        volume: f.get(4).and_then(|v| parse_f32(v)).unwrap_or(100.0),
                    });
                }
                "sprite" | "animation" => {
                    cur.flush_into(&mut sb);
                    match parse_element_line(&f, first_token == "animation", current_layer, version) {
                        Ok((sprite, anim)) => {
                            cur.sprite = Some(sprite);
                            cur.is_animation = first_token == "animation";
                            cur.anim = anim;
                        }
                        Err(e) => sb.warnings.push(format!("跳过元素行 “{trimmed}”: {e}")),
                    }
                }
                "sample" => {
                    cur.flush_into(&mut sb);
                    if f.len() >= 4 {
                        sb.samples.push(Sample {
                            time: parse_f32(&f[1]).unwrap_or(0.0),
                            layer: parse_f32(&f[2]).unwrap_or(0.0) as i32,
                            path: f[3].clone(),
                            volume: f.get(4).and_then(|v| parse_f32(v)).unwrap_or(100.0),
                        });
                    } else {
                        sb.warnings.push(format!("Sample 行参数不足: {trimmed}"));
                    }
                }
                "video" => {
                    cur.flush_into(&mut sb);
                    if f.len() >= 3 {
                        sb.videos.push(Video { start_time: parse_f32(&f[1]).unwrap_or(0.0), path: f[2].clone() });
                    }
                }
                "l" => {
                    if cur.sprite.is_some() {
                        cur.flush_group();
                        let start = f.get(1).and_then(|s| parse_f32(s)).unwrap_or(0.0);
                        // L,start,count 的 count 是播放次数而非重复次数:
                        // 0 表示播放一次(lazer 传 repeatCount=count-1、
                        // TotalIterations=repeat+1,stable 同)。存原始 0 会让
                        // 循环体完全不执行,精灵落到"无命令常驻"分支,
                        // 以默认变换永久显示(My Love 的巨大字幕残留即此因)。
                        let count = f
                            .get(2)
                            .and_then(|s| parse_f32(s))
                            .unwrap_or(1.0)
                            .max(0.0) as u32;
                        cur.group = Some(Group::Loop(CommandLoop {
                            start_time: start,
                            total_iterations: count.max(1),
                            commands: Vec::new(),
                        }));
                    }
                }
                "t" => {
                    if cur.sprite.is_some() {
                        cur.flush_group();
                        // 缺省窗口是 MinValue..MaxValue（整段时间都 ActiveAt）。
                        // 第 5 字段取负后是 GroupNumber，不是循环次数。
                        cur.group = Some(Group::Trigger(CommandTrigger {
                            trigger_name: f.get(1).cloned().unwrap_or_default(),
                            start_time: f.get(2).and_then(|s| parse_f32(s)).unwrap_or(f32::NEG_INFINITY),
                            end_time: f.get(3).and_then(|s| parse_f32(s)).unwrap_or(f32::INFINITY),
                            group_number: f
                                .get(4)
                                .and_then(|s| s.trim().parse::<i32>().ok())
                                .map(|v| -v)
                                .unwrap_or(0),
                            commands: Vec::new(),
                        }));
                    }
                }
                "0" => {
                    // 旧版背景: 0,offset,"bg.jpg",x,y
                    if f.len() >= 5 && cur.sprite.is_none() {
                        sb.elements.push(Element::Sprite(Sprite {
                            layer: Layer::Background,
                            origin: Origin::TopLeft,
                            path: f[2].clone(),
                            x: parse_f32(&f[3]).unwrap_or(0.0),
                            y: parse_f32(&f[4]).unwrap_or(0.0),
                            always_visible: true,
                            commands: Vec::new(),
                            loops: Vec::new(),
                            triggers: Vec::new(),
                        }));
                    }
                }
                "1" => {
                    // 旧版视频: 1,offset,"video.mp4"
                    cur.flush_into(&mut sb);
                    if f.len() >= 3 {
                        sb.videos.push(Video { start_time: parse_f32(&f[1]).unwrap_or(0.0), path: f[2].clone() });
                    }
                }
                "2" | "break" => { /* Break Periods，忽略 */ }
                _ => {
                    sb.warnings.push(format!("忽略无法识别的行: {trimmed}"));
                }
            }
            continue;
        }

        if let Some(cmd) = parse_command(trimmed, &mut sb.warnings) {
            // depth < 2 结束当前 L/T 组，命令回到精灵顶层。
            cur.push_command(cmd, depth);
        }
    }

    cur.flush_into(&mut sb);
    Ok(sb)
}

/// 剥离行内未加双引号的 `//` 注释（保留行末前导缩进，裁掉注释前尾随空白）。
fn strip_inline_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quoted = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => quoted = !quoted,
            b'/' if !quoted && i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                if i > 0 {
                    return line[..i].trim_end();
                }
                return line;
            }
            _ => {}
        }
        i += 1;
    }
    line
}

/// 行首连续的空格和 `_` 是故事板命令深度，其余才是正文。
fn storyboard_depth(line: &str) -> (usize, &str) {
    let mut depth = 0usize;
    for (i, c) in line.char_indices() {
        if c == ' ' || c == '_' {
            depth += 1;
        } else {
            return (depth, &line[i..]);
        }
    }
    (depth, "")
}

fn is_command_letter(tok: &str) -> bool {
    matches!(tok, "f" | "m" | "mx" | "my" | "s" | "v" | "r" | "c" | "p")
}

/// 解析 Sprite/Animation 元素行。返回 (精灵, 动画参数)。
fn parse_element_line(
    f: &[String],
    is_animation: bool,
    default_layer: Layer,
    version: i32,
) -> Result<(Sprite, Option<(u32, f32, LoopType)>), String> {
    // 兼容两种形式：
    //   Sprite,layer,origin,path,x,y            （显式层）
    //   Sprite,origin,path,x,y                  （层由注释区块决定）
    let needed = if is_animation { 6 } else { 4 }; // 无层形式的最少参数量
    let mut i = 1;
    let mut layer = default_layer;
    if f.len() > i + 1 {
        if let (Some(l), true) = (
            Layer::from_token(&f[i]),
            Origin::from_token(&f[i + 1]).is_some(),
        ) {
            // 消费层参数后，剩余 token 需仍够 origin,path,x,y(,count,delay[,loop])
            if f.len() - (i + 1) >= needed {
                layer = l;
                i += 1;
            }
        }
    }
    if f.len() < i + needed {
        return Err(format!("参数数量 {} 不足", f.len() - 1));
    }
    let origin = Origin::from_token(&f[i]).unwrap_or(Origin::Centre);
    let path = f[i + 1].clone();
    let x = parse_f32(&f[i + 2]).unwrap_or(320.0);
    let y = parse_f32(&f[i + 3]).unwrap_or(240.0);

    let mut anim = None;
    if is_animation {
        let frame_count = parse_f32(&f[i + 4]).unwrap_or(1.0).max(1.0) as u32;
        let mut frame_delay = parse_f32(&f[i + 5]).unwrap_or(0.0).max(0.0);
        // LegacyStoryboardDecoder：v6 以前的帧间隔按 stable 公式换算。
        if version < 6 {
            let rounded = (0.015 * f64::from(frame_delay)).round_ties_even();
            frame_delay = (rounded * 1.186 * (1000.0 / 60.0)) as f32;
        }
        let loop_type = f.get(i + 6).map(|s| LoopType::from_token(s)).unwrap_or(LoopType::LoopForever);
        anim = Some((frame_count, frame_delay, loop_type));
    }

    Ok((
        Sprite {
            layer,
            origin,
            path,
            x,
            y,
            always_visible: false,
            commands: Vec::new(),
            loops: Vec::new(),
            triggers: Vec::new(),
        },
        anim,
    ))
}

/// 解析缩进的命令行，如 `F,0,0,,1` 或 `M,3,500,1500,320,240,520,240`。
fn parse_command(line: &str, warnings: &mut Vec<String>) -> Option<Command> {
    let f = split_csv(line);
    let ctype = f[0].trim().to_ascii_uppercase();
    if !matches!(ctype.as_str(), "F" | "M" | "MX" | "MY" | "S" | "V" | "R" | "C" | "P") {
        warnings.push(format!("忽略未知命令: {line}"));
        return None;
    }

    let num = |i: usize| -> Option<f32> { f.get(i).and_then(|s| parse_f32(s)) };
    let easing = num(1).map(|v| Easing::from_id(v as i32)).unwrap_or(Easing::LINEAR);
    let start = num(2).unwrap_or(0.0);
    let mut end = num(3).unwrap_or(start);
    // lazer `StoryboardCommand`:endTime < startTime 时钳 endTime = startTime
    //(零时长命令),不是交换。交换会把 end<start 的笔误变成从 0ms 起的长
    // 命令:Kuusou Ressha(1128531) sb\8/9.png 的 `F,0,39852,1,0`(结束
    // 时间漏写、1 是起始值)交换成 [1,39852] 的 0→0 后,其结束值 0 又被
    // 同通道更晚结束的 F,0,37109,39852,1 覆盖,文字 39.8s 后永久残留。
    if end < start {
        end = start;
    }

    // 数值成对（from/to），缺失一侧时用另一侧补齐
    let pair = |a: Option<f32>, b: Option<f32>| -> Option<(f32, f32)> {
        match (a, b) {
            (Some(x), Some(y)) => Some((x, y)),
            (Some(x), None) | (None, Some(x)) => Some((x, x)),
            (None, None) => None,
        }
    };
    let vec2 = |a: [Option<f32>; 2], b: [Option<f32>; 2]| -> Option<([f32; 2], [f32; 2])> {
        let x = pair(a[0], b[0])?;
        let y = pair(a[1], b[1])?;
        Some(([x.0, y.0], [x.1, y.1]))
    };

    let effect = match ctype.as_str() {
        "F" => {
            let (from, to) = pair(num(4), num(5))?;
            Effect::Fade { from, to }
        }
        "M" => {
            let (from, to) = vec2([num(4), num(5)], [num(6), num(7)])?;
            Effect::Move { from, to }
        }
        "MX" => {
            let (from, to) = pair(num(4), num(5))?;
            Effect::MoveX { from, to }
        }
        "MY" => {
            let (from, to) = pair(num(4), num(5))?;
            Effect::MoveY { from, to }
        }
        "S" => {
            let (from, to) = pair(num(4), num(5))?;
            Effect::Scale { from, to }
        }
        "V" => {
            let (from, to) = vec2([num(4), num(5)], [num(6), num(7)])?;
            Effect::VecScale { from, to }
        }
        "R" => {
            let (from, to) = pair(num(4), num(5))?;
            Effect::Rotate { from, to }
        }
        "C" => {
            let norm = |v: f32| (v / 255.0).clamp(0.0, 1.0);
            let (r, g, b) = (num(4), num(5), num(6));
            let (r2, g2, b2) = (num(7), num(8), num(9));
            let to = [norm(pair(r, r2)?.1), norm(pair(g, g2)?.1), norm(pair(b, b2)?.1)];
            let from = [norm(pair(r, r2)?.0), norm(pair(g, g2)?.0), norm(pair(b, b2)?.0)];
            Effect::Colour { from, to }
        }
        "P" => {
            let p = f.get(4)?.trim().to_ascii_uppercase();
            let param = match p.as_str() {
                "H" => Parameter::FlipHorizontal,
                "V" => Parameter::FlipVertical,
                "A" => Parameter::AdditiveBlending,
                _ => {
                    warnings.push(format!("忽略未知参数命令 P,{p}"));
                    return None;
                }
            };
            Effect::Parameter(param)
        }
        _ => return None,
    };

    Some(Command { easing, effect, start_time: start, end_time: end })
}

fn parse_f32(s: &str) -> Option<f32> {
    s.trim().parse::<f32>().ok()
}

/// 按逗号切分，支持双引号包裹的字段（引号内容不切分、保留逗号）。
fn split_csv(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for ch in line.chars() {
        match ch {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            c => cur.push(c),
        }
    }
    out.push(cur.trim().to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_elements_and_commands() {
        let sb = parse(
            "[Events]\n\
             //Storyboard Layer 0 (Background)\n\
             Sprite,Centre,\"bg.jpg\",320,240\n\
             F,0,0,1000,0,1\n\
             M,1,0,1000,320,240,520,240\n\
             //Storyboard Layer 3 (Foreground)\n\
             Animation,Centre,\"sb/a.png\",320,240,4,20,LoopOnce\n\
             S,2,0,500,1,2\n",
        )
        .unwrap();
        assert_eq!(sb.elements.len(), 2);
        let Element::Sprite(s) = &sb.elements[0] else { panic!() };
        assert_eq!(s.layer, Layer::Background);
        assert_eq!(s.path, "bg.jpg");
        assert_eq!(s.commands.len(), 2);
        assert_eq!(s.commands[1].effect, Effect::Move { from: [320.0, 240.0], to: [520.0, 240.0] });
        let Element::Animation(a) = &sb.elements[1] else { panic!() };
        assert_eq!(a.base.layer, Layer::Foreground);
        assert_eq!((a.frame_count, a.frame_delay, a.loop_type), (4, 20.0, LoopType::LoopOnce));
    }

    #[test]
    fn quoted_path_with_comma() {
        let sb = parse("Sprite,Centre,\"a,b.png\",10,20\n F,0,0,,1\n").unwrap();
        assert_eq!(sb.elements[0].sprite().path, "a,b.png");
    }

    #[test]
    fn numeric_origins_follow_legacy_enum() {
        let sb = parse("Sprite,0,3,\"a.png\",0,0\n F,0,0,,1\nSprite,0,9,\"b.png\",0,0\n F,0,0,,1\n").unwrap();
        assert_eq!(sb.elements[0].sprite().origin, Origin::TopRight);
        assert_eq!(sb.elements[1].sprite().origin, Origin::BottomRight);
    }

    #[test]
    fn underscore_indent_stays_inside_the_loop() {
        let sb = parse("Sprite,Centre,\"a.png\",0,0\n_L,0,2\n__F,0,0,100,0,1\n").unwrap();
        let s = sb.elements[0].sprite();
        assert_eq!(s.loops.len(), 1);
        assert_eq!(s.loops[0].commands.len(), 1);
        assert!(s.commands.is_empty());
    }

    #[test]
    fn variables_substitute_once() {
        let sb = parse("[Variables]\n$img=bg.jpg\n[Events]\nSprite,Background,Centre,\"$img\",0,0\n F,0,0,,1\n").unwrap();
        assert_eq!(sb.elements[0].sprite().path, "bg.jpg");
    }

    #[test]
    fn explicit_layer_token() {
        let sb = parse("Sprite,Foreground,Centre,\"x.png\",0,0\n F,0,0,,1\n").unwrap();
        assert_eq!(sb.elements[0].sprite().layer, Layer::Foreground);
    }

    #[test]
    fn loops_and_triggers_attach_to_element() {
        let sb = parse(
            "Sprite,Centre,\"x.png\",0,0\n\
             L,1000,3\n  F,0,0,100,0,1\n \
             T,Passing,0,1000\n  S,0,0,50,1,2\n",
        )
        .unwrap();
        let s = sb.elements[0].sprite();
        assert_eq!(s.loops.len(), 1);
        assert_eq!(s.loops[0].total_iterations, 3);
        assert_eq!(s.loops[0].commands.len(), 1);
        assert_eq!(s.triggers.len(), 1);
        assert_eq!(s.triggers[0].trigger_name, "Passing");
        assert_eq!(s.triggers[0].commands.len(), 1);
    }

    #[test]
    fn command_after_loop_ends_the_group() {
        // world.execute(me); 的实际写法：循环之后还有顶层 S/C/P 命令，
        // 它们不得被吞进循环（否则迭代时长与命令时间全部错乱）
        let sb = parse(
            "Sprite,Centre,\"x.png\",320,240\n \
             L,12002,6\n  M,2,0,3600,320,480,197.067,-107.271\n  F,0,0,3600,1,0\n \
             S,0,15011,,0.2\n \
             C,0,15011,15511,0,0,0,255,255,255\n",
        )
        .unwrap();
        let s = sb.elements[0].sprite();
        assert_eq!(s.loops.len(), 1);
        assert_eq!(s.loops[0].commands.len(), 2, "循环组只有 M/F 两条");
        assert_eq!(s.commands.len(), 2, "S/C 是顶层命令");
        assert_eq!(s.commands[0].effect, Effect::Scale { from: 0.2, to: 0.2 });
        assert_eq!(s.commands[0].start_time, 15011.0);
    }

    #[test]
    fn missing_values_inherit() {
        let sb = parse("Sprite,Centre,\"x.png\",0,0\n F,0,500,,0.5\n M,0,0,,320,240\n").unwrap();
        let s = sb.elements[0].sprite();
        assert_eq!(s.commands[0].effect, Effect::Fade { from: 0.5, to: 0.5 });
        assert_eq!(s.commands[0].start_time, 500.0);
        assert_eq!(s.commands[0].end_time, 500.0);
        assert_eq!(s.commands[1].effect, Effect::Move { from: [320.0, 240.0], to: [320.0, 240.0] });
    }

    #[test]
    fn numeric_element_lines_parse() {
        // osu!tutorial 的旧版数字行:4=Sprite 5=Sample 6=Animation,
        // 层/原点也是位置数字(lazer LegacyEventType 枚举数字同名)。
        let sb = parse(
            "4,0,1,\"bg.jpg\",320,264
              5,1000,0,\"sectionpass.mp3\"
              6,0,1,\"anim.png\",320,240,2,75,LoopForever
",
        )
        .unwrap();
        assert_eq!(sb.elements.len(), 2, "Sprite + Animation");
        assert_eq!(sb.elements[0].sprite().layer, Layer::Background);
        assert_eq!(sb.elements[0].sprite().origin, Origin::Centre);
        assert_eq!(sb.elements[0].sprite().path, "bg.jpg");
        assert_eq!(sb.samples.len(), 1, "数字 Sample 行");
        assert_eq!(sb.samples[0].path, "sectionpass.mp3");
    }

    #[test]
    fn bare_sprite_never_drawn() {
        // lazer 语义:无任何命令的精灵(空命令组 StartTime=MaxValue/
        // EndTimeForDisplay=MinValue)永不存活、永不绘制——
        // world.execute(me); 的裸背景副本因此表现为纯黑背景。
        let sb = parse("Sprite,Background,Centre,\"bg.jpg\",0,0
").unwrap();
        let compiled = crate::storyboard::timeline::CompiledStoryboard::compile(sb);
        assert!(
            compiled.elements[0].state_at(0.0).is_none()
                && compiled.elements[0].state_at(100_000.0).is_none(),
            "无命令精灵在任意时刻都不可见"
        );
    }

    #[test]
    fn loop_count_zero_plays_once() {
        // My Love(1388906)的写法:L,start,0 —— count 是播放次数,
        // 0 = 单次播放(lazer LegacyStoryboardDecoder: repeatCount=count-1、
        // TotalIterations=repeat+1)。存 0 会让循环体不执行,精灵落到
        // "无命令常驻"分支,以默认变换永久显示。
        let sb = parse(
            "Sprite,Background,Centre,\"big.png\",320,240\n \
             L,11630,0\n  S,0,0,,0.5\n  F,0,0,343,0,1\n  F,0,343,7886,1,0\n",
        )
        .unwrap();
        let s = sb.elements[0].sprite();
        assert_eq!(s.loops.len(), 1);
        assert_eq!(s.loops[0].total_iterations, 1, "count 0 = 播放一次");
        assert_eq!(s.loops[0].commands.len(), 3);

        // 时间线上必须真的展开出这条循环的命令:11628ms 处精灵应因循环内
        // F(0→1) 尚未开始而不可见(lazer 语义:首个 F 命令从其起始值生效),
        // 若循环被跳过,精灵会以 alpha 1 常驻 → state_at 在任意时刻都返回 Some
        let compiled = crate::storyboard::timeline::CompiledStoryboard::compile(sb);
        let sprite = &compiled.elements[0];
        let before = sprite.state_at(11628.0).map(|st| st.alpha);
        assert!(
            before.map_or(true, |a| a <= 0.001),
            "循环展开后 11630ms 前不可见(state_at={before:?}),常驻即循环未展开"
        );
        let during = sprite.state_at(12000.0).map(|st| (st.alpha, st.scale_x));
        let (alpha, scale) = during.expect("12000ms 时循环正在播放,精灵必须可见");
        assert!(alpha > 0.99, "循环内 F(0→1) 应已到 1,实际 {alpha}");
        assert!((scale - 0.5).abs() < 1e-4, "循环内 S=0.5 应生效,实际 {scale}");
    }

    #[test]
    fn colour_normalizes() {
        let sb = parse("Sprite,Centre,\"x.png\",0,0\n C,0,0,100,255,0,0,0,255,0\n").unwrap();
        match sb.elements[0].sprite().commands[0].effect {
            Effect::Colour { from, to } => {
                assert!((from[0] - 1.0).abs() < 1e-6 && from[1].abs() < 1e-6);
                assert!(to[1] > 0.99 && to[0].abs() < 1e-6);
            }
            ref e => panic!("{e:?}"),
        }
    }

    #[test]
    fn legacy_background_and_video() {
        let sb = parse("0,0,\"bg.jpg\",0,0\n1,0,\"video.mp4\"\n").unwrap();
        assert_eq!(sb.elements.len(), 1);
        assert!(sb.elements[0].sprite().always_visible);
        assert_eq!(sb.videos.len(), 1);
        assert_eq!(sb.videos[0].path, "video.mp4");
    }

    #[test]
    fn centre_right_origin_and_bom() {
        // BOM + osu file format 头行 + CentreRight origin（Mr HeliX 谱面实际用法）
        let sb = parse(
            "\u{feff}osu file format v14\r\n\
             [Events]\r\n\
             Sprite,Overlay,CentreRight,\"sb/square.png\",800,0\r\n\
             F,0,0,100,0,1\r\n",
        )
        .unwrap();
        assert!(sb.warnings.is_empty(), "{:?}", sb.warnings);
        let s = sb.elements[0].sprite();
        assert_eq!(s.origin, Origin::CentreRight);
        assert_eq!(s.path, "sb/square.png");
        assert_eq!((s.x, s.y), (800.0, 0.0));
    }

    #[test]
    fn parameters_parse() {
        let sb = parse("Sprite,Centre,\"x.png\",0,0\n P,0,0,100,A\n P,0,0,100,H\n").unwrap();
        let s = sb.elements[0].sprite();
        assert_eq!(s.commands[0].effect, Effect::Parameter(Parameter::AdditiveBlending));
        assert_eq!(s.commands[1].effect, Effect::Parameter(Parameter::FlipHorizontal));
    }

    #[test]
    fn preserves_negative_timestamps() {
        let sb = parse(
            "Sprite,Centre,\"x.png\",0,0\n \
             F,0,-500,500,0,1\n \
             L,-1000,3\n  M,0,0,200,0,0,10,0\n",
        )
        .unwrap();
        let s = sb.elements[0].sprite();
        assert_eq!(s.commands[0].start_time, -500.0);
        assert_eq!(s.commands[0].end_time, 500.0);
        assert_eq!(s.loops[0].start_time, -1000.0);
    }

    #[test]
    fn video_layer_tokens_parse() {
        let sb = parse(
            "Sprite,Video,Centre,\"a.png\",0,0\n F,0,0,100,1\n\
             Sprite,5,Centre,\"b.png\",0,0\n F,0,0,100,1\n",
        )
        .unwrap();
        assert_eq!(sb.elements[0].sprite().layer, Layer::Video);
        assert_eq!(sb.elements[1].sprite().layer, Layer::Video);
    }

    #[test]
    fn legacy_video_flushes_previous_sprite() {
        let sb = parse(
            "Sprite,Background,Centre,\"a.png\",0,0\n F,0,0,100,1\n\
             1,1000,\"v.mp4\"\n \
             F,0,2000,3000,0\n",
        )
        .unwrap();
        assert_eq!(sb.elements.len(), 1);
        assert_eq!(sb.videos.len(), 1);
        assert_eq!(sb.elements[0].sprite().commands.len(), 1, "视频后的命令不得泄漏给前一个精灵");
    }

    #[test]
    fn inline_comments_stripped_outside_quotes() {
        let sb = parse(
            "[Variables]\n$dir=sb // comment\n\
             [Events]\n\
             Sprite,Background,Centre,\"$dir/a.png\",320,240 // sprite comment\n \
             F,0,0,100,0,1 // fade comment\n",
        )
        .unwrap();
        assert_eq!(sb.elements[0].sprite().path, "sb/a.png");
        assert_eq!(sb.elements[0].sprite().commands.len(), 1);
        assert_eq!(sb.elements[0].sprite().commands[0].effect, Effect::Fade { from: 0.0, to: 1.0 });
    }

    #[test]
    fn variables_shared_across_streams() {
        let mut vars = Vec::new();
        let _osu = parse_with_variables("[Variables]\n$x=sb/from_osu.png\n[Events]\n", &mut vars).unwrap();
        let osb = parse_with_variables("[Events]\nSprite,Background,Centre,\"$x\",320,240\n F,0,0,100,1\n", &mut vars).unwrap();
        assert_eq!(osb.elements[0].sprite().path, "sb/from_osu.png");
    }
}
