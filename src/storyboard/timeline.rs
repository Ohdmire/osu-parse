//! 把 `Storyboard` 编译为可直接求值的时间轴：
//! - 展开 `L` 命令循环为绝对时间命令；
//! - 按通道（透明度、x、y、缩放、旋转、颜色、参数）分桶并按开始时间排序；
//! - 提供 `state_at(t)` 对任意时刻求值。
//!
//! `T` 触发器组只解析不自动激活（渲染器无法产生游戏事件），保留计数用于摘要。

use crate::storyboard::model::*;

/// 游戏状态：显示 Fail 层还是 Pass 层。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailState {
    Pass,
    Fail,
}

/// 某个精灵在时刻 t 的完整状态。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpriteState {
    pub x: f32,
    pub y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    /// `S`（Scale）通道的当前值（未乘 `V`）。
    pub scale: f32,
    /// `V`（VectorScale）通道的当前 X 分量（保留符号）。
    pub vec_scale_x: f32,
    /// `V`（VectorScale）通道的当前 Y 分量（保留符号）。
    pub vec_scale_y: f32,
    pub rotation: f32, // 弧度，正值为顺时针
    pub colour: [f32; 3],
    pub alpha: f32,
    pub flip_h: bool,
    pub flip_v: bool,
    pub additive: bool,
}

#[derive(Clone, Copy)]
struct TimedCommand {
    cmd: Command,
    order_id: u64,
}

#[derive(Default)]
struct Channels {
    alpha: Vec<TimedCommand>,
    pos_x: Vec<TimedCommand>,
    pos_y: Vec<TimedCommand>,
    scale: Vec<TimedCommand>,
    vec_scale: Vec<TimedCommand>,
    rotation: Vec<TimedCommand>,
    colour: Vec<TimedCommand>,
    flip_h: Vec<TimedCommand>,
    flip_v: Vec<TimedCommand>,
    additive: Vec<TimedCommand>,
}

impl Channels {
    fn push(&mut self, cmd: Command, order_id: u64) {
        let tc = TimedCommand { cmd, order_id };
        match cmd.effect {
            Effect::Fade { .. } => self.alpha.push(tc),
            Effect::Move { .. } => {
                self.pos_x.push(tc);
                self.pos_y.push(tc);
            }
            Effect::MoveX { .. } => self.pos_x.push(tc),
            Effect::MoveY { .. } => self.pos_y.push(tc),
            Effect::Scale { .. } => self.scale.push(tc),
            Effect::VecScale { .. } => self.vec_scale.push(tc),
            Effect::Rotate { .. } => self.rotation.push(tc),
            Effect::Colour { .. } => self.colour.push(tc),
            Effect::Parameter(p) => match p {
                Parameter::FlipHorizontal => self.flip_h.push(tc),
                Parameter::FlipVertical => self.flip_v.push(tc),
                Parameter::AdditiveBlending => self.additive.push(tc),
            },
        }
    }

    fn finish(&mut self) {
        // 对齐 osu-framework `Transform.COMPARER`：先按 StartTime 升序，
        // 同刻时按应用阶段分配的 order_id（TransformID）升序。
        let by_start_and_id = |a: &TimedCommand, b: &TimedCommand| {
            a.cmd
                .start_time
                .total_cmp(&b.cmd.start_time)
                .then_with(|| a.order_id.cmp(&b.order_id))
        };
        self.alpha.sort_by(by_start_and_id);
        self.pos_x.sort_by(by_start_and_id);
        self.pos_y.sort_by(by_start_and_id);
        self.scale.sort_by(by_start_and_id);
        self.vec_scale.sort_by(by_start_and_id);
        self.rotation.sort_by(by_start_and_id);
        self.colour.sort_by(by_start_and_id);
        self.flip_h.sort_by(by_start_and_id);
        self.flip_v.sort_by(by_start_and_id);
        self.additive.sort_by(by_start_and_id);
    }
}

pub struct AnimationInfo {
    pub frame_count: u32,
    pub frame_delay: f32,
    pub loop_type: LoopType,
}

/// 编译后的单个元素。
pub struct CompiledElement {
    pub layer: Layer,
    pub origin: Origin,
    pub path: String,
    pub start_pos: [f32; 2],
    pub animation: Option<AnimationInfo>,
    /// 旧版背景行生成的常驻精灵：不受命令时间窗约束。
    pub always_visible: bool,
    pub start: f32,
    pub end: f32,
    /// 最早命令时间(lazer `EarliestTransformTime`:顶层命令最早与各循环
    /// 组头时间的最小值)。动画帧的播放位置以此为基准
    /// (`PlaybackPosition = time - EarliestTransformTime`),与显示用的
    /// `start`(含 alpha 可见性特例)分开。
    pub earliest: f32,
    pub trigger_count: usize,
    triggers: Vec<CompiledTrigger>,
    next_order_id: u64,
    ch: Channels,
}

/// 一条 `T` 组。命令时间相对触发时刻（`BeginDelayedSequence`）。
#[derive(Debug, Clone)]
pub struct CompiledTrigger {
    pub name: String,
    pub start: f32,
    pub end: f32,
    pub commands: Vec<Command>,
}

/// 游戏事件。窗口内才会激活对应的 `T` 组。
#[derive(Debug, Clone)]
pub struct TriggerEvent {
    pub time: f32,
    pub kind: TriggerKind,
}

/// 同一次 `PlaySamples` 里的一条 `HitSampleInfo`。
#[derive(Debug, Clone)]
pub struct PlayedHit {
    pub name: String,
    pub bank: String,
    pub suffix: Option<String>,
}

#[derive(Debug, Clone)]
pub enum TriggerKind {
    Passing,
    Failing,
    HitObjectHit,
    Samples(Vec<PlayedHit>),
}

impl CompiledElement {
    /// 时刻 t 不在元素生命周期内返回 None。
    /// 对齐 osu-framework `Drawable.ShouldBeAlive`：半开区间 `[start, end)`。
    pub fn state_at(&self, t: f32) -> Option<SpriteState> {
        if !self.always_visible && !(t >= self.start && t < self.end) {
            return None;
        }
        // osu! 语义（lazer `StoryboardCommand.ApplyInitialValue`）：命令在其开始时间
        // 之前钳制为起始值，因此某通道首条命令开始前，属性 = 首条命令的起始值；
        // Sprite 行声明的 x/y 仅在该通道没有任何命令时生效。
        let [dx, dy] = self.start_pos;
        let scale = sample_f32(&self.ch.scale, t, initial(&self.ch.scale, |c| c.uniform_scale(), 1.0), |c| c.uniform_scale());
        let vec_scale = sample_vec2(
            &self.ch.vec_scale,
            t,
            initial_vec2(&self.ch.vec_scale, |c| c.vector_scale(), [1.0, 1.0]),
            |c| c.vector_scale(),
        );
        let mut state = SpriteState {
            x: sample_f32(&self.ch.pos_x, t, initial(&self.ch.pos_x, |c| c.x(), dx), |c| c.x()),
            y: sample_f32(&self.ch.pos_y, t, initial(&self.ch.pos_y, |c| c.y(), dy), |c| c.y()),
            scale_x: scale * vec_scale[0],
            scale_y: scale * vec_scale[1],
            scale,
            vec_scale_x: vec_scale[0],
            vec_scale_y: vec_scale[1],
            rotation: sample_f32(&self.ch.rotation, t, initial(&self.ch.rotation, |c| c.rotation(), 0.0), |c| c.rotation()),
            colour: sample_colour(&self.ch.colour, t, initial_colour(&self.ch.colour)),
            alpha: sample_f32(&self.ch.alpha, t, initial(&self.ch.alpha, |c| c.alpha(), 1.0), |c| c.alpha()),
            flip_h: active(&self.ch.flip_h, t),
            flip_v: active(&self.ch.flip_v, t),
            additive: active(&self.ch.additive, t),
        };
        // lazer 闪烁技法:alpha 超过 1 时按 1 取模(stable 同源行为,
        // `if (Alpha > 1) Alpha %= 1`)。F 值写到 >1 的谱面靠它制造闪烁。
        if state.alpha > 1.0 {
            state.alpha %= 1.0;
        }
        Some(state)
    }

    /// 动画当前帧索引（帧图片路径 = 路径去扩展名 + 索引 + 扩展名）。
    /// 播放位置以 [`Self::earliest`](lazer `EarliestTransformTime`)为
    /// 基准:`PlaybackPosition = time - EarliestTransformTime`。
    pub fn frame_at(&self, t: f32) -> usize {
        let count = self.animation.as_ref().map_or(1, |a| a.frame_count as usize);
        self.frame_at_with_count(t, count)
    }

    /// 按显式帧数求动画帧索引（`UseSkinSprites` 时皮肤帧数可覆盖 `.osb` 声明的 `frame_count`）。
    pub fn frame_at_with_count(&self, t: f32, frame_count: usize) -> usize {
        let Some(a) = &self.animation else { return 0 };
        let count = frame_count.max(1) as i64;
        if a.frame_delay <= 0.0 {
            return if t >= self.earliest { (count - 1) as usize } else { 0 };
        }
        let local = (t - self.earliest).max(0.0);
        let idx = (local / a.frame_delay).floor() as i64;
        let idx = match a.loop_type {
            LoopType::LoopOnce => idx.clamp(0, count - 1),
            LoopType::LoopForever => idx.rem_euclid(count),
        };
        idx as usize
    }

    /// 把窗口内发生的事件展开成绝对时间命令。
    /// `StoryboardTriggerController.playTrigger`：`ActiveAt` 为真时，
    /// 每条命令 `BeginDelayedSequence(command.StartTime)`，即触发时刻
    /// 加上命令自身的时间。调用一次后触发器清空，重复调用无效果。
    pub fn apply_triggers(&mut self, events: &[TriggerEvent]) {
        let triggers = std::mem::take(&mut self.triggers);
        if triggers.is_empty() || events.is_empty() {
            return;
        }
        for trig in &triggers {
            let mut sorted_cmds = trig.commands.clone();
            sorted_cmds.sort_by(|a, b| {
                a.start_time
                    .total_cmp(&b.start_time)
                    .then_with(|| a.end_time.total_cmp(&b.end_time))
            });
            for ev in events {
                if ev.time < trig.start || ev.time > trig.end {
                    continue;
                }
                if !trigger_matches(&trig.name, &ev.kind) {
                    continue;
                }
                for c in &sorted_cmds {
                    let mut a = *c;
                    a.start_time += ev.time;
                    a.end_time += ev.time;
                    if a.end_time < a.start_time {
                        a.end_time = a.start_time;
                    }
                    self.next_order_id += 1;
                    self.ch.push(a, self.next_order_id);
                }
            }
        }
        self.ch.finish();
    }
}

pub struct CompiledStoryboard {
    /// 按层序（Background→Fail/Pass→Foreground→Overlay）稳定排序后的元素。
    pub elements: Vec<CompiledElement>,
    /// 最后一条命令的结束时间（毫秒）。
    pub duration: f32,
    pub total_commands: usize,
    pub loop_iterations: usize,
    pub videos: usize,
    pub samples: Vec<crate::storyboard::model::Sample>,
    /// WidescreenStoryboard：true = 640×480 向两侧扩展；false = 固定 4:3（宽窗口加黑边）。
    pub widescreen: bool,
}

impl CompiledStoryboard {
    pub fn compile(sb: Storyboard) -> CompiledStoryboard {
        use std::collections::HashSet;

        let norm_path = |p: &str| p.trim().trim_matches('"').replace('\\', "/").to_lowercase();
        let bg_layer_paths: HashSet<String> = sb
            .elements
            .iter()
            .filter(|e| !e.sprite().always_visible && e.sprite().layer == Layer::Background)
            .map(|e| norm_path(&e.sprite().path))
            .collect();

        let mut elements = Vec::new();
        let mut total_commands = 0usize;
        let mut loop_iterations = 0usize;
        let mut duration = 0.0f32;
        let video_count = sb.videos.len();

        #[derive(Clone, Copy)]
        enum EntryKind {
            TopLevel { cmd: Command },
            Loop { cmd: Command, loop_start: f32, iter_dur: f32, total_iterations: u32 },
        }
        struct PendingEntry {
            first_start: f32,
            kind: EntryKind,
        }

        for element in sb.elements {
            let sprite = element.sprite();
            if sprite.always_visible && bg_layer_paths.contains(&norm_path(&sprite.path)) {
                continue;
            }

            let mut ch = Channels::default();
            let mut count = 0usize;
            let mut earliest = f32::MAX;
            let mut pending: Vec<PendingEntry> = Vec::new();

            let mut top_cmds: Vec<Command> = sprite
                .commands
                .iter()
                .map(|c| normalize_range(*c))
                .collect();
            top_cmds.sort_by(|a, b| {
                a.start_time
                    .total_cmp(&b.start_time)
                    .then_with(|| a.end_time.total_cmp(&b.end_time))
            });
            for c in top_cmds {
                earliest = earliest.min(c.start_time);
                pending.push(PendingEntry {
                    first_start: c.start_time,
                    kind: EntryKind::TopLevel { cmd: c },
                });
            }

            for l in &sprite.loops {
                if l.commands.is_empty() {
                    continue;
                }
                let mut l_cmds: Vec<Command> = l
                    .commands
                    .iter()
                    .map(|c| normalize_range(*c))
                    .collect();
                let min_start = l_cmds.iter().map(|c| c.start_time).fold(f32::MAX, f32::min);
                let max_end = l_cmds.iter().map(|c| c.end_time).fold(f32::MIN, f32::max);
                let iter_dur = (max_end - min_start).max(0.0);
                // lazer `StoryboardLoopingGroup.StartTime` = LoopStartTime + min_rel_start
                earliest = earliest.min(l.start_time + min_start);

                l_cmds.sort_by(|a, b| {
                    a.start_time
                        .total_cmp(&b.start_time)
                        .then_with(|| a.end_time.total_cmp(&b.end_time))
                });
                for c in l_cmds {
                    pending.push(PendingEntry {
                        first_start: l.start_time + c.start_time,
                        kind: EntryKind::Loop {
                            cmd: c,
                            loop_start: l.start_time,
                            iter_dur,
                            total_iterations: l.total_iterations,
                        },
                    });
                }
                loop_iterations += if iter_dur == 0.0 {
                    1
                } else {
                    l.total_iterations as usize
                };
            }

            // 对齐 lazer `StoryboardSprite.ApplyTransforms`：
            // `Commands.AllCommands.Concat(LoopingGroups.SelectMany(l => l.AllCommands)).OrderBy(c => c.StartTime)`
            pending.sort_by(|a, b| a.first_start.total_cmp(&b.first_start));

            let next_order_id = pending.len() as u64;
            for (idx, entry) in pending.into_iter().enumerate() {
                let order_id = (idx + 1) as u64;
                match entry.kind {
                    EntryKind::TopLevel { cmd } => {
                        ch.push(cmd, order_id);
                        count += 1;
                    }
                    EntryKind::Loop { cmd, loop_start, iter_dur, total_iterations } => {
                        // lazer `StoryboardLoopingGroup.ApplyTransforms`:
                        // Duration == 0 时不循环，只执行一次。
                        let iters = if iter_dur == 0.0 { 1 } else { total_iterations };
                        for i in 0..iters {
                            let offset = loop_start + iter_dur * i as f32;
                            let mut a = cmd;
                            a.start_time += offset;
                            a.end_time += offset;
                            if a.end_time < a.start_time {
                                a.end_time = a.start_time;
                            }
                            ch.push(a, order_id);
                            count += 1;
                        }
                    }
                }
            }

            let trigger_count = sprite.triggers.iter().map(|t| t.commands.len()).sum::<usize>();
            let triggers = sprite
                .triggers
                .iter()
                .map(|t| CompiledTrigger {
                    name: t.trigger_name.clone(),
                    start: t.start_time,
                    end: t.end_time,
                    commands: t.commands.clone(),
                })
                .collect();

            ch.finish();
            let mut start = f32::MAX;
            let mut end = f32::MIN;
            let all: [&[TimedCommand]; 10] = [
                &ch.alpha, &ch.pos_x, &ch.pos_y, &ch.scale, &ch.vec_scale,
                &ch.rotation, &ch.colour, &ch.flip_h, &ch.flip_v, &ch.additive,
            ];
            for cmds in all {
                for tc in cmds {
                    start = start.min(tc.cmd.start_time);
                    end = end.max(tc.cmd.end_time);
                }
            }
            if sprite.always_visible {
                // 旧版背景行(0,0,"bg.jpg"):宿主把它当作谱面背景绘制,
                // 独立播放器里也常驻显示。
                start = 0.0;
                end = f32::INFINITY;
            } else if count == 0 {
                // 无任何命令的精灵:lazer 的空命令组 StartTime=MaxValue、
                // EndTimeForDisplay=MinValue,ShouldBeAlive 永远为 false,
                // **从不绘制**(world.execute(me); 的裸背景副本 → 纯黑背景,
                // 与 stable 的"裸精灵永久铺底"不同——以 lazer 为准)。
                start = f32::INFINITY;
                end = f32::NEG_INFINITY;
            } else if !ch.alpha.is_empty() {
                // lazer `StoryboardSprite.StartTime` 的 alpha 可见性特例:
                // 最早 alpha 命令从不可见(StartValue==0)起步时,元素出现
                // 时间推迟到第一条可见 alpha 命令(StartValue>0 或
                // EndValue>0)的开始时刻(仅影响显示时机,lazer 用于生命周期
                // 优化;此处同样应用于可见窗口,与 LifetimeStart 一致)。
                let first_alpha = &ch.alpha[0].cmd;
                if first_alpha.alpha().map_or(false, |(from, _)| from == 0.0) {
                    if let Some(first_visible) = ch.alpha.iter().find(|tc| {
                        tc.cmd.alpha().map_or(false, |(from, to)| from > 0.0 || to > 0.0)
                    }) {
                        start = first_visible.cmd.start_time;
                    }
                }
            }
            if end.is_finite() {
                duration = duration.max(end);
            }
            total_commands += count;

            let animation = match &element {
                Element::Animation(a) => Some(AnimationInfo {
                    frame_count: a.frame_count,
                    frame_delay: a.frame_delay,
                    loop_type: a.loop_type,
                }),
                Element::Sprite(_) => None,
            };

            elements.push(CompiledElement {
                layer: sprite.layer,
                origin: sprite.origin,
                path: sprite.path.clone(),
                start_pos: [sprite.x, sprite.y],
                animation,
                always_visible: sprite.always_visible,
                start,
                end,
                earliest,
                trigger_count,
                triggers,
                next_order_id,
                ch,
            });
        }

        // 稳定排序：层内保持文件顺序，层间按渲染顺序
        elements.sort_by_key(|e| e.layer as u8);

        let only_videos = elements.is_empty() && video_count > 0;
        CompiledStoryboard {
            elements,
            duration,
            total_commands,
            loop_iterations,
            videos: video_count,
            samples: sb.samples,
            widescreen: sb.widescreen.unwrap_or(only_videos),
        }
    }
}

fn normalize_range(mut c: Command) -> Command {
    // 同 parser:end < start 钳为零时长(lazer `StoryboardCommand` 语义),
    // 不交换 —— 交换会拉长命令窗口并前移生命周期起点；保留负时间戳。
    if c.end_time < c.start_time {
        c.end_time = c.start_time;
    }
    c
}

/// 通道首条命令的起始值（`finish()` 已按开始时间升序，故即首个）；通道为空时回退默认值。
fn initial(cmds: &[TimedCommand], pick: impl Fn(&Command) -> Option<(f32, f32)>, fallback: f32) -> f32 {
    cmds.first().and_then(|tc| pick(&tc.cmd)).map_or(fallback, |(from, _)| from)
}

fn initial_vec2(
    cmds: &[TimedCommand],
    pick: impl Fn(&Command) -> Option<([f32; 2], [f32; 2])>,
    fallback: [f32; 2],
) -> [f32; 2] {
    cmds.first().and_then(|tc| pick(&tc.cmd)).map_or(fallback, |(from, _)| from)
}

fn initial_colour(cmds: &[TimedCommand]) -> [f32; 3] {
    cmds.first().and_then(|tc| tc.cmd.colour()).map_or([1.0, 1.0, 1.0], |(from, _)| from)
}

/// 对齐 osu-framework `Color4Extensions.ToLinear(float)`（GAMMA = 2.4）。
pub fn srgb_to_linear(c: f32) -> f32 {
    if c == 1.0 {
        1.0
    } else if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// 对齐 osu-framework `Color4Extensions.ToSRGB(float)`（GAMMA = 2.4）。
pub fn linear_to_srgb(c: f32) -> f32 {
    if c == 1.0 {
        1.0
    } else if c < 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// 对齐 osu-framework `SRGBColour::operator *(SRGBColour, SRGBColour)`：
/// 把 sRGB `colour` 与灰度 `OsuColour.Gray(gray)` 相乘后转回 sRGB。
pub fn multiply_srgb_gray(colour: [f32; 3], gray: f32) -> [f32; 3] {
    if gray == 1.0 {
        return colour;
    }
    if colour == [1.0, 1.0, 1.0] {
        return [gray, gray, gray];
    }
    let g_lin = srgb_to_linear(gray.clamp(0.0, 1.0));
    [
        linear_to_srgb(srgb_to_linear(colour[0]) * g_lin),
        linear_to_srgb(srgb_to_linear(colour[1]) * g_lin),
        linear_to_srgb(srgb_to_linear(colour[2]) * g_lin),
    ]
}

/// 对单通道命令序列采样。命令按开始时间升序，后开始的命令覆盖先开始的；
/// 命令结束后值保持，重叠时后启动者生效。
fn sample_f32(
    cmds: &[TimedCommand],
    t: f32,
    default: f32,
    pick: impl Fn(&Command) -> Option<(f32, f32)>,
) -> f32 {
    let mut value = default;
    for tc in cmds {
        let c = &tc.cmd;
        if c.start_time > t {
            break;
        }
        let Some((from, to)) = pick(c) else { continue };
        if t >= c.end_time {
            value = to;
        } else if t <= c.start_time {
            value = from;
        } else {
            let span = (c.end_time - c.start_time).max(1e-6);
            let p = c.easing.apply((t - c.start_time) / span);
            value = from + (to - from) * p;
        }
    }
    value
}

fn sample_vec2(
    cmds: &[TimedCommand],
    t: f32,
    default: [f32; 2],
    pick: impl Fn(&Command) -> Option<([f32; 2], [f32; 2])>,
) -> [f32; 2] {
    let mut value = default;
    for tc in cmds {
        let c = &tc.cmd;
        if c.start_time > t {
            break;
        }
        let Some((from, to)) = pick(c) else { continue };
        if t >= c.end_time {
            value = to;
        } else if t <= c.start_time {
            value = from;
        } else {
            let span = (c.end_time - c.start_time).max(1e-6);
            let p = c.easing.apply((t - c.start_time) / span);
            value = [from[0] + (to[0] - from[0]) * p, from[1] + (to[1] - from[1]) * p];
        }
    }
    value
}

fn sample_colour(cmds: &[TimedCommand], t: f32, default: [f32; 3]) -> [f32; 3] {
    let mut value = default;
    for tc in cmds {
        let c = &tc.cmd;
        if c.start_time > t {
            break;
        }
        let Some((from, to)) = c.colour() else { continue };
        if from == to {
            value = from;
            continue;
        }
        if t >= c.end_time {
            value = to;
        } else if t <= c.start_time {
            value = from;
        } else {
            let span = (c.end_time - c.start_time).max(1e-6);
            // osu-framework `Interpolation.ValueAt(..., Color4, ...)`:
            // 线性空间插值后转回 sRGB，且进度钳在 [0, 1]。
            let v = c.easing.apply((t - c.start_time) / span).clamp(0.0, 1.0);
            let fl = [srgb_to_linear(from[0]), srgb_to_linear(from[1]), srgb_to_linear(from[2])];
            let tl = [srgb_to_linear(to[0]), srgb_to_linear(to[1]), srgb_to_linear(to[2])];
            value = [
                linear_to_srgb(fl[0] + (tl[0] - fl[0]) * v),
                linear_to_srgb(fl[1] + (tl[1] - fl[1]) * v),
                linear_to_srgb(fl[2] + (tl[2] - fl[2]) * v),
            ];
        }
    }
    value
}

/// 参数命令（lazer `LegacyStoryboardDecoder`/`StoryboardBlendingParametersCommand`）：
/// - 零时长（start==end，即 `P,...,,A` 空结束时间）：start=end=Additive，
///   从命令时刻起永久生效；作为通道首条命令时经 `ApplyInitialValue`
///   甚至先于其开始时间生效（"permanent effect regardless of time"）；
/// - 有时长：仅 [start,end) 内生效，结束时刻起回退关闭（end=Inherit/false）。
/// 后启动的命令覆盖先启动的。
fn active(cmds: &[TimedCommand], t: f32) -> bool {
    let mut value = cmds
        .first()
        .is_some_and(|tc| tc.cmd.end_time <= tc.cmd.start_time && tc.cmd.parameter().is_some());
    for tc in cmds {
        let c = &tc.cmd;
        if c.start_time > t {
            break;
        }
        if c.parameter().is_none() {
            continue;
        }
        value = c.end_time <= c.start_time || t < c.end_time;
    }
    value
}

/// `StoryboardTriggerController.Bind` 的名字分发，加上
/// `HitSampleTriggerDefinition.Matches`。
fn trigger_matches(trigger_name: &str, kind: &TriggerKind) -> bool {
    match kind {
        TriggerKind::Passing => trigger_name.eq_ignore_ascii_case("Passing"),
        TriggerKind::Failing => trigger_name.eq_ignore_ascii_case("Failing"),
        TriggerKind::HitObjectHit => trigger_name.eq_ignore_ascii_case("HitObjectHit"),
        TriggerKind::Samples(samples) => hit_sound_matches(trigger_name, samples),
    }
}

struct HitSoundDef {
    addition_name: Option<String>,
    normal_bank: Option<String>,
    addition_bank: Option<String>,
    suffix: Option<String>,
}

fn hit_sound_matches(trigger_name: &str, samples: &[PlayedHit]) -> bool {
    let Some(def) = parse_hit_sound(trigger_name) else { return false };
    let mut found_addition = def.addition_name.is_none();
    let mut addition_bank_ok = def.addition_bank.is_none();
    for sample in samples {
        if sample.name.eq_ignore_ascii_case("hitnormal") {
            if def.normal_bank.as_ref().is_some_and(|b| !sample.bank.eq_ignore_ascii_case(b)) {
                return false;
            }
        } else {
            if def.addition_name.as_ref().is_some_and(|n| sample.name.eq_ignore_ascii_case(n)) {
                found_addition = true;
            }
            if def.addition_bank.as_ref().is_some_and(|b| sample.bank.eq_ignore_ascii_case(b)) {
                addition_bank_ok = true;
            }
        }
        if def.suffix.as_ref().is_some_and(|s| sample.suffix.as_deref() != Some(s.as_str())) {
            return false;
        }
    }
    found_addition && addition_bank_ok
}

/// `(?i)^HitSound(All|Normal|Soft|Drum)?(All|Normal|Soft|Drum)?(Whistle|Clap|Finish)?(\d+)?$`
fn parse_hit_sound(trigger_name: &str) -> Option<HitSoundDef> {
    let rest = trigger_name.get(8..)?;
    if !trigger_name[..8].eq_ignore_ascii_case("hitsound") {
        return None;
    }
    let mut rest = rest;
    let bank1 = take_alt(&mut rest, &["all", "normal", "soft", "drum"]);
    let bank2 = take_alt(&mut rest, &["all", "normal", "soft", "drum"]);
    let name = take_alt(&mut rest, &["whistle", "clap", "finish"]);
    let suffix = if rest.is_empty() {
        None
    } else if rest.bytes().all(|b| b.is_ascii_digit()) {
        Some(rest.to_string())
    } else {
        return None;
    };
    let bank1_is_addition = bank1.is_some() && bank2.is_none() && name.is_some();
    let map_bank = |b: Option<&str>| match b {
        Some("normal") => Some("normal".to_string()),
        Some("soft") => Some("soft".to_string()),
        Some("drum") => Some("drum".to_string()),
        _ => None,
    };
    let addition_name = match name {
        Some("whistle") => Some("hitwhistle".to_string()),
        Some("clap") => Some("hitclap".to_string()),
        Some("finish") => Some("hitfinish".to_string()),
        _ => None,
    };
    Some(HitSoundDef {
        addition_name,
        normal_bank: map_bank(if bank1_is_addition { None } else { bank1 }),
        addition_bank: map_bank(if bank1_is_addition { bank1 } else { bank2 }),
        suffix,
    })
}

fn take_alt<'a>(rest: &mut &'a str, alts: &[&'static str]) -> Option<&'static str> {
    let lower = rest.to_ascii_lowercase();
    for alt in alts {
        if lower.starts_with(alt) {
            *rest = &rest[alt.len()..];
            return Some(*alt);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storyboard::parser::parse;

    fn compile_one(text: &str) -> CompiledStoryboard {
        let sb = parse(text).unwrap();
        CompiledStoryboard::compile(sb)
    }

    #[test]
    fn fade_interpolation_and_hold() {
        let cs = compile_one("Sprite,Centre,\"x.png\",0,0\n F,0,0,1000,0,1\n");
        let e = &cs.elements[0];
        assert_eq!(e.state_at(0.0).unwrap().alpha, 0.0);
        assert!((e.state_at(500.0).unwrap().alpha - 0.5).abs() < 1e-4);
        assert!((e.state_at(999.0).unwrap().alpha - 0.999).abs() < 1e-3);
        assert!(e.state_at(5000.0).is_none(), "最后一条命令结束后不再渲染");
    }

    #[test]
    fn lifetime_window() {
        let cs = compile_one("Sprite,Centre,\"x.png\",0,0\n F,0,500,1000,0,1\n");
        let e = &cs.elements[0];
        assert!(e.state_at(100.0).is_none(), "命令窗口之前不可见");
        assert!(e.state_at(999.9).is_some(), "结束时刻之前仍可见");
        assert!(e.state_at(1000.0).is_none(), "半开区间 [start, end)：结束时刻即不可见");
        assert!(e.state_at(2000.0).is_none(), "窗口之后移除");

        let zero_only = compile_one("Sprite,Centre,\"x.png\",0,0\n F,0,500,,1\n");
        assert!(zero_only.elements[0].state_at(500.0).is_none(), "纯零时长精灵永不存活");
    }

    #[test]
    fn move_and_movex_compose() {
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n M,0,0,1000,0,0,100,100\n MX,0,500,1500,100,300\n",
        );
        let e = &cs.elements[0];
        let s = e.state_at(750.0).unwrap();
        // MX 500..1500 进度 0.25 → x = 100 + 200*0.25 = 150；M 继续驱动 y = 75
        assert!((s.x - 150.0).abs() < 1e-3, "MX 覆盖 x: {}", s.x);
        assert!((s.y - 75.0).abs() < 1e-3, "M 继续驱动 y: {}", s.y);
        let s = e.state_at(250.0).unwrap();
        assert!((s.x - 25.0).abs() < 1e-3);
    }

    #[test]
    fn hit_sound_soft_whistle_matches_addition_bank() {
        let samples = vec![PlayedHit {
            name: "hitnormal".into(),
            bank: "normal".into(),
            suffix: None,
        }, PlayedHit {
            name: "hitwhistle".into(),
            bank: "soft".into(),
            suffix: None,
        }];
        assert!(hit_sound_matches("HitSoundSoftWhistle", &samples));
        assert!(!hit_sound_matches("HitSoundDrumWhistle", &samples));
        assert!(trigger_matches("Passing", &TriggerKind::Passing));
        assert!(!trigger_matches("Passing", &TriggerKind::Failing));
    }

    #[test]
    fn loop_period_is_end_minus_start() {
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n L,1000,2\n  M,0,100,200,0,0,10,0\n",
        );
        let e = &cs.elements[0];
        // Duration = 200-100 = 100. Iteration starts: 1000+100, 1100+100.
        let s = e.state_at(1150.0).unwrap();
        assert!((s.x - 5.0).abs() < 1e-2, "mid first iteration");
        // 周期 100 而不是最晚结束 200：1250 落在第二次的中点，不是第一次结束后的保持值 10。
        let s = e.state_at(1250.0).unwrap();
        assert!((s.x - 5.0).abs() < 1e-2, "second iteration spaced by End-Start");
    }

    #[test]
    fn loop_expansion() {
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n L,1000,3\n  M,0,0,200,0,0,50,0\n",
        );
        let e = &cs.elements[0];
        // 迭代 [1000,1200]/[1200,1400]/[1400,1600]；t=1300 处于第 2 次迭代中点
        let s = e.state_at(1300.0).unwrap();
        assert!((s.x - 25.0).abs() < 1e-3, "{}", s.x);
        let s = e.state_at(1250.0).unwrap();
        assert!((s.x - 12.5).abs() < 1e-3, "{}", s.x);
        assert!(e.state_at(999.0).is_none());
        assert!((cs.duration - 1600.0).abs() < 1e-3);
    }

    #[test]
    fn zero_duration_parameter_is_permanent() {
        // triangles(yf_bmp)等真实 SB 的通用写法:`P,...,,A` 空结束时间 →
        // 零时长命令,从命令时刻起永久加色。若按区间求值,黑底不透明
        // JPEG(tri.jpg)会以普通混合渲染成移动的黑色矩形。
        let cs = compile_one(
            "Animation,Centre,\"x.png\",0,0,16,30,LoopOnce\n P,0,36014,,A\n M,0,36014,36514,0,0,100,100\n",
        );
        let e = &cs.elements[0];
        assert!(e.state_at(36014.0).unwrap().additive);
        assert!(e.state_at(36015.5).unwrap().additive, "零时长参数命令在命令时刻之后仍生效");
        assert!(e.state_at(36513.0).unwrap().additive);
    }

    #[test]
    fn zero_duration_parameter_applies_before_start_as_initial() {
        // lazer ApplyInitialValue:通道首条零时长参数命令在元素创建时即生效
        let cs = compile_one("Sprite,Centre,\"x.png\",0,0\n F,0,0,,1\n P,0,500,,A\n");
        assert!(cs.elements[0].state_at(100.0).unwrap().additive);
    }

    #[test]
    fn parameters_and_colour() {
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n P,0,100,300,A\n P,0,200,400,H\n C,0,0,100,255,255,255,255,0,0\n",
        );
        let e = &cs.elements[0];
        let s = e.state_at(150.0).unwrap();
        assert!(s.additive && !s.flip_h);
        let s = e.state_at(250.0).unwrap();
        assert!(s.additive && s.flip_h);
        let s = e.state_at(399.0).unwrap();
        assert!(!s.additive && s.flip_h, "flip_h 命令 200..400 仍生效");
        assert!((s.colour[0] - 1.0).abs() < 1e-3 && s.colour[1].abs() < 1e-3);
    }

    #[test]
    fn animation_frames() {
        let cs = compile_one(
            "Animation,Centre,\"a.png\",0,0,8,90,LoopForever\n F,0,0,1000,1,1\n",
        );
        let e = &cs.elements[0];
        assert_eq!(e.frame_at(0.0), 0);
        assert_eq!(e.frame_at(1000.0), 1000 / 90 % 8);
        let cs = compile_one(
            "Animation,Centre,\"a.png\",0,0,4,100,LoopOnce\n F,0,0,1000,1,1\n",
        );
        let e = &cs.elements[0];
        assert_eq!(e.frame_at(1_000_000.0), 3);
    }

    #[test]
    fn layers_sorted_stable() {
        let cs = compile_one(
            "//Storyboard Layer 3 (Foreground)\n\
             Sprite,Centre,\"a.png\",0,0\n F,0,0,10,1,1\n\
             //Storyboard Layer 0 (Background)\n\
             Sprite,Centre,\"b.png\",0,0\n F,0,0,10,1,1\n\
             Sprite,Centre,\"c.png\",0,0\n F,0,0,10,1,1\n",
        );
        let layers: Vec<Layer> = cs.elements.iter().map(|e| e.layer).collect();
        assert_eq!(layers, vec![Layer::Background, Layer::Background, Layer::Foreground]);
        assert_eq!(cs.elements[0].path, "b.png"); // 层内保持文件顺序
        assert_eq!(cs.elements[1].path, "c.png");
    }

    /// lazer 动画帧基准 = EarliestTransformTime:帧索引按
    /// (t - 最早命令时间)/帧延迟 计算,而不是从 0 开始。
    #[test]
    fn animation_frames_relative_to_earliest_transform() {
        let cs = compile_one(
            "Animation,Centre,\"a.png\",0,0,8,90,LoopForever\n F,0,5000,60000,1,1\n",
        );
        let e = &cs.elements[0];
        // t=5090 → 局部 90ms → 第 1 帧;旧的"从 0 起算"会得到 5090/90%8=0
        assert_eq!(e.frame_at(5090.0), 1);
        assert_eq!(e.frame_at(5000.0), 0);
        // 循环组 EarliestTransformTime = LoopStartTime + min_rel_start = 1000 + 200 = 1200ms
        let cs = compile_one(
            "Animation,Centre,\"a.png\",0,0,4,100,LoopForever\n L,1000,2\n  _F,0,200,400,1,1\n",
        );
        let e = &cs.elements[0];
        assert!((e.earliest - 1200.0).abs() < 1e-3, "earliest={}", e.earliest);
        assert_eq!(e.frame_at(1200.0), 0);
        assert_eq!(e.frame_at(1350.0), 1, "局部 150ms → 第 1 帧");
    }

    /// lazer `StoryboardSprite.StartTime` 的 alpha 特例:首条 alpha 从
    /// 不可见起步(StartValue==0)时,元素推迟到第一条可见 alpha 命令出现。
    #[test]
    fn invisible_start_alpha_defers_appearance() {
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n S,0,0,1000,0,2\n F,0,5000,6000,0,1\n",
        );
        let e = &cs.elements[0];
        assert!(
            e.state_at(2000.0).is_none(),
            "alpha 0 起步 + 淡入在 5s:2s 处不应出现(earliest={})",
            e.earliest
        );
        assert!(e.state_at(5000.0).is_some(), "5s 淡入开始后可见");
        // 对照:首条 alpha 起始值可见 → 按全通道最早命令出现
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n S,0,0,1000,0,2\n F,0,5000,6000,1,1\n",
        );
        assert!(cs.elements[0].state_at(100.0).is_some(), "可见起步 → S 期间就出现");
    }

    /// lazer 闪烁技法:F 值超过 1 时按 1 取模。
    #[test]
    fn alpha_above_one_wraps() {
        let cs = compile_one("Sprite,Centre,\"x.png\",0,0\n F,0,0,1000,1.5,2.5\n F,0,1000,2000,2.5,2.5\n");
        let e = &cs.elements[0];
        assert!((e.state_at(0.0).unwrap().alpha - 0.5).abs() < 1e-4, "1.5 % 1 = 0.5");
        assert!((e.state_at(500.0).unwrap().alpha - 0.0).abs() < 1e-4, "2.0 % 1 = 0");
        assert!((e.state_at(1000.0).unwrap().alpha - 0.5).abs() < 1e-4, "2.5 % 1 = 0.5");
    }

    /// lazer beatmap 的 WidescreenStoryboard 缺省为 false。
    #[test]
    fn widescreen_defaults_false() {
        let cs = compile_one("Sprite,Centre,\"x.png\",0,0\n F,0,0,10,1,1\n");
        assert!(!cs.widescreen, "缺省应为 4:3");
    }

    #[test]
    fn easing_used_in_interpolation() {
        let cs = compile_one("Sprite,Centre,\"x.png\",0,0\n M,3,0,1000,0,0,100,0\n"); // InQuad
        let s = cs.elements[0].state_at(500.0).unwrap();
        assert!((s.x - 25.0).abs() < 1e-3, "{}", s.x);
    }

    #[test]
    fn position_before_first_command_follows_first_command() {
        // DEEP BLUE SONG 的实际模式：精灵声明在 (0,0)（Centre），淡入早于首条 M；
        // osu! 在首条位置命令开始前取其起始值 (320,240)，而不是声明的 (0,0)。
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n F,0,1000,,1\n M,0,9000,10000,320,240,170,290\n",
        );
        let e = &cs.elements[0];
        let s = e.state_at(1000.0).unwrap();
        assert!(
            (s.x - 320.0).abs() < 1e-3 && (s.y - 240.0).abs() < 1e-3,
            "首条 M 开始前应位于其起始值: {:?}",
            (s.x, s.y)
        );
        let s = e.state_at(9500.0).unwrap();
        assert!((s.x - 245.0).abs() < 1e-3, "M 期间线性插值: {}", s.x);
    }

    #[test]
    fn channel_without_commands_keeps_declared_value() {
        // 仅有 MX 时 y 通道无命令，y 保持 Sprite 行声明的值
        let cs = compile_one("Sprite,Centre,\"x.png\",0,77\n F,0,1000,,1\n MX,0,5000,6000,10,300\n");
        let s = cs.elements[0].state_at(1000.0).unwrap();
        assert!((s.x - 10.0).abs() < 1e-3, "{}", s.x);
        assert!((s.y - 77.0).abs() < 1e-3, "{}", s.y);
    }
    #[test]
    fn colour_before_first_command_takes_first_start_value() {
        let cs =
            compile_one("Sprite,Centre,\"x.png\",0,0\n F,0,0,,1\n C,0,5000,6000,255,0,0,0,255,0\n");
        let s = cs.elements[0].state_at(100.0).unwrap();
        assert!(s.colour[0] > 0.99 && s.colour[1].abs() < 1e-6, "{:?}", s.colour);
    }

    /// Kuusou Ressha(bid 1128531)sb\8/9.png 的实际写法:淡出行
    /// `F,0,39852,1,0` 的结束时间字段误写为 1(end < start)。
    /// lazer `StoryboardCommand` 钳 end=start 成零时长命令,alpha 立即
    /// 归 0;若交换 start/end,则变成 [1,39852] 的 0→0,结束值 0 被
    /// 同通道更晚结束的 F,0,37109,39852,1 覆盖,文字 39.8s 后一直
    /// 显示到谱末 —— 即"35s 处的文字没有正确消失"。
    #[test]
    fn end_before_start_clamps_to_zero_duration() {
        let cs = compile_one(
            "Sprite,Foreground,Centre,\"sb/8.png\",320,225\n \
             S,0,37109,,0.33\n \
             F,0,37109,39852,1\n \
             F,0,39852,1,0\n \
             F,0,237337,241451,1\n",
        );
        let e = &cs.elements[0];
        assert!(
            (e.start - 37109.0).abs() < 1e-3,
            "生命周期起点不得被交换前移到 1ms: {}",
            e.start
        );
        assert!(e.state_at(38000.0).unwrap().alpha > 0.99, "37.1..39.85s 应可见");
        assert!(
            e.state_at(40000.0).map_or(true, |s| s.alpha <= 0.001),
            "39852ms 瞬时命令后应消失,实际 {:?}",
            e.state_at(40000.0).map(|s| s.alpha)
        );
        assert!(e.state_at(239000.0).unwrap().alpha > 0.99, "237.3s 复现段应可见");
        // 对照:结束时间留空的正确写法(F,0,t,,1,0)不受影响
        let cs = compile_one("Sprite,Centre,\"x.png\",0,0\n F,0,1000,2000,1\n F,0,2000,,1,0\n");
        let e = &cs.elements[0];
        assert!(e.state_at(1999.0).unwrap().alpha > 0.99);
        assert!(e.state_at(2001.0).map_or(true, |s| s.alpha <= 0.001));
    }

    #[test]
    fn scale_and_vector_scale_multiply_independently() {
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n \
             F,0,0,2000,1\n \
             S,0,0,1000,2,2\n \
             V,0,500,1500,0.5,3.0,0.5,3.0\n",
        );
        let s = cs.elements[0].state_at(750.0).unwrap();
        assert!((s.scale - 2.0).abs() < 1e-4);
        assert!((s.vec_scale_x - 0.5).abs() < 1e-4);
        assert!((s.vec_scale_y - 3.0).abs() < 1e-4);
        assert!((s.scale_x - 1.0).abs() < 1e-4, "2.0 * 0.5 = 1.0, got {}", s.scale_x);
        assert!((s.scale_y - 6.0).abs() < 1e-4, "2.0 * 3.0 = 6.0, got {}", s.scale_y);
    }

    #[test]
    fn same_start_time_orders_by_end_time_asc() {
        // 长命令在前、瞬时保持命令在后：lazer `SortedList` 按 (StartTime, EndTime) 升序，
        // 瞬时命令排前面，长命令排后面并覆盖前者。
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n \
             F,0,1000,2000,1,0\n \
             F,0,1000,,1\n",
        );
        let e = &cs.elements[0];
        let mid = e.state_at(1500.0).unwrap().alpha;
        assert!((mid - 0.5).abs() < 1e-3, "长命令应覆盖同刻瞬时命令: {mid}");

        // 反过来先写瞬时再写长命令，同样由长命令胜出
        let cs2 = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n \
             F,0,1000,,1\n \
             F,0,1000,2000,1,0\n",
        );
        let mid2 = cs2.elements[0].state_at(1500.0).unwrap().alpha;
        assert!((mid2 - 0.5).abs() < 1e-3, "长命令同样应覆盖同刻瞬时命令: {mid2}");
    }

    #[test]
    fn loop_vs_toplevel_tie_breaker_matches_lazer() {
        // 循环首轮在 t=1000 开始，每轮 100ms：
        // - iter 0 在 t=1000（first_start=1000）与顶层 t=1000 冲突：顶层先入流，循环 order_id 更大 -> 循环胜出 (x=10)
        // - iter 1 在 t=1100（loop 的 first_start=1000 < 顶层 1100）：顶层 order_id 更大 -> 顶层胜出 (x=99)
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n \
             F,0,1000,1300,1\n \
             MX,0,1000,1050,50,50\n \
             MX,0,1100,1150,99,99\n \
             L,1000,2\n  \
             MX,0,0,100,10,20\n",
        );
        let e = &cs.elements[0];
        let at_1000 = e.state_at(1000.0).unwrap().x;
        let at_1100 = e.state_at(1100.0).unwrap().x;
        assert!((at_1000 - 10.0).abs() < 1e-3, "iter 0 同刻应由循环覆盖顶层: {at_1000}");
        assert!((at_1100 - 99.0).abs() < 1e-3, "iter 1 同刻应由顶层覆盖循环: {at_1100}");
    }

    #[test]
    fn negative_timestamps_evaluate_correctly() {
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n \
             F,0,-500,500,0,1\n \
             L,-1000,2\n  \
             MX,0,0,600,0,60\n",
        );
        let e = &cs.elements[0];
        let s = e.state_at(0.0).unwrap();
        assert!((s.alpha - 0.5).abs() < 1e-3, "t=0 应处于 -500..500 中点: {}", s.alpha);
        // 第 2 次迭代在 [-400, 200]：t=0 位于 400/600 处 -> x=40
        assert!((s.x - 40.0).abs() < 1e-2, "t=0 处于负时间循环第 2 轮 2/3 处: {}", s.x);
    }

    #[test]
    fn parameter_command_off_at_exact_end_time() {
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n F,0,0,500,1\n P,0,100,300,A\n",
        );
        let e = &cs.elements[0];
        assert!(e.state_at(299.9).unwrap().additive);
        assert!(!e.state_at(300.0).unwrap().additive, "t == end_time 时参数命令已结束");
    }

    #[test]
    fn colour_interpolates_in_linear_space() {
        // (255,0,0) -> (0,255,0) 中点：线性空间 (0.5, 0.5, 0) 转回 sRGB 约为 0.7354，不是 0.5
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n F,0,0,1000,1\n C,0,0,1000,255,0,0,0,255,0\n",
        );
        let c = cs.elements[0].state_at(500.0).unwrap().colour;
        assert!((c[0] - 0.73536).abs() < 1e-3 && (c[1] - 0.73536).abs() < 1e-3, "linear lerp -> sRGB: {c:?}");
    }

    #[test]
    fn origin_custom_and_adjust() {
        assert_eq!(Origin::Custom.anchor(), [0.0, 0.0]);
        assert_eq!(Origin::TopLeft.adjust(1.0, 1.0, true, false), Origin::TopRight);
        assert_eq!(Origin::TopLeft.adjust(-1.0, 1.0, false, false), Origin::TopRight);
        assert_eq!(Origin::TopLeft.adjust(-1.0, 1.0, true, false), Origin::TopLeft);
        assert_eq!(Origin::BottomCentre.adjust(1.0, -1.0, false, false), Origin::TopCentre);
    }

    #[test]
    fn video_layer_sorts_before_background() {
        let cs = compile_one(
            "Sprite,Background,Centre,\"bg.png\",0,0\n F,0,0,10,1\n\
             Sprite,Video,Centre,\"v.png\",0,0\n F,0,0,10,1\n",
        );
        assert_eq!(cs.elements[0].layer, Layer::Video);
        assert_eq!(cs.elements[1].layer, Layer::Background);
    }

    #[test]
    fn replaces_background_hides_always_visible_legacy_bg() {
        let cs = compile_one(
            "0,0,\"bg.jpg\",0,0\n\
             Sprite,Background,Centre,\"BG.JPG\",320,240\n F,0,0,1000,1\n",
        );
        assert_eq!(cs.elements.len(), 1);
        assert!(!cs.elements[0].always_visible);
    }
}
