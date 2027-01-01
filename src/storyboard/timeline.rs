//! 把 `Storyboard` 编译为可直接求值的时间轴：
//! - 展开 `L` 命令循环为绝对时间命令；
//! - 按通道（透明度、x、y、缩放、旋转、颜色、参数）分桶并按开始时间排序；
//! - 提供 `state_at(t)` 对任意时刻求值。
//!
//! `T` 触发器组只解析不自动激活（渲染器无法产生游戏事件），保留计数用于摘要。

use crate::storyboard::model::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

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

#[derive(Clone, Copy)]
struct HeapEntry {
    cmd: Command,
    order_id: u64,
    remaining_repeats: u32,
    iter_dur: f64,
}

impl HeapEntry {
    fn cmp_key(&self, other: &Self) -> std::cmp::Ordering {
        self.cmd
            .start_time
            .total_cmp(&other.cmd.start_time)
            .then_with(|| self.order_id.cmp(&other.order_id))
            .then_with(|| self.cmd.end_time.total_cmp(&other.cmd.end_time))
    }
}

impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.cmp_key(other).is_eq()
    }
}

impl Eq for HeapEntry {}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.cmp_key(other)
    }
}

#[derive(Default)]
struct PendingChannels {
    alpha: BinaryHeap<Reverse<HeapEntry>>,
    pos_x: BinaryHeap<Reverse<HeapEntry>>,
    pos_y: BinaryHeap<Reverse<HeapEntry>>,
    scale: BinaryHeap<Reverse<HeapEntry>>,
    vec_scale: BinaryHeap<Reverse<HeapEntry>>,
    rotation: BinaryHeap<Reverse<HeapEntry>>,
    colour: BinaryHeap<Reverse<HeapEntry>>,
    flip_h: BinaryHeap<Reverse<HeapEntry>>,
    flip_v: BinaryHeap<Reverse<HeapEntry>>,
    additive: BinaryHeap<Reverse<HeapEntry>>,
}

impl PendingChannels {
    fn push(&mut self, cmd: Command, order_id: u64, remaining_repeats: u32, iter_dur: f64) {
        let entry = Reverse(HeapEntry { cmd, order_id, remaining_repeats, iter_dur });
        match cmd.effect {
            Effect::Fade { .. } => self.alpha.push(entry),
            Effect::Move { .. } => {
                self.pos_x.push(entry);
                self.pos_y.push(entry);
            }
            Effect::MoveX { .. } => self.pos_x.push(entry),
            Effect::MoveY { .. } => self.pos_y.push(entry),
            Effect::Scale { .. } => self.scale.push(entry),
            Effect::VecScale { .. } => self.vec_scale.push(entry),
            Effect::Rotate { .. } => self.rotation.push(entry),
            Effect::Colour { .. } => self.colour.push(entry),
            Effect::Parameter { param, .. } => match param {
                Parameter::FlipHorizontal => self.flip_h.push(entry),
                Parameter::FlipVertical => self.flip_v.push(entry),
                Parameter::AdditiveBlending => self.additive.push(entry),
            },
        }
    }

    fn expand_into(self, out: &mut Channels) -> usize {
        fn expand_one(mut heap: BinaryHeap<Reverse<HeapEntry>>, dst: &mut Vec<TimedCommand>) {
            while let Some(Reverse(cur)) = heap.pop() {
                dst.push(TimedCommand { cmd: cur.cmd, order_id: cur.order_id });
                if cur.remaining_repeats > 0 {
                    // 对齐 osu-framework `TargetGroupingTransformTracker`：
                    // 若同一属性上有更晚激活的命令严格早于当前迭代结束（next.start < cur.end），
                    // 当前活跃 Transform 会被提前置为 AppliedToEnd，后续循环迭代被永久打断。
                    let interrupted = heap
                        .peek()
                        .is_some_and(|Reverse(next)| next.cmd.start_time < cur.cmd.end_time);
                    if !interrupted {
                        let mut next_cmd = cur.cmd;
                        next_cmd.start_time += cur.iter_dur;
                        next_cmd.end_time += cur.iter_dur;
                        if next_cmd.end_time < next_cmd.start_time {
                            next_cmd.end_time = next_cmd.start_time;
                        }
                        heap.push(Reverse(HeapEntry {
                            cmd: next_cmd,
                            order_id: cur.order_id,
                            remaining_repeats: cur.remaining_repeats - 1,
                            iter_dur: cur.iter_dur,
                        }));
                    }
                }
            }
        }

        expand_one(self.alpha, &mut out.alpha);
        expand_one(self.pos_x, &mut out.pos_x);
        expand_one(self.pos_y, &mut out.pos_y);
        expand_one(self.scale, &mut out.scale);
        expand_one(self.vec_scale, &mut out.vec_scale);
        expand_one(self.rotation, &mut out.rotation);
        expand_one(self.colour, &mut out.colour);
        expand_one(self.flip_h, &mut out.flip_h);
        expand_one(self.flip_v, &mut out.flip_v);
        expand_one(self.additive, &mut out.additive);

        out.alpha.len()
            + out.pos_x.len()
            + out.pos_y.len()
            + out.scale.len()
            + out.vec_scale.len()
            + out.rotation.len()
            + out.colour.len()
            + out.flip_h.len()
            + out.flip_v.len()
            + out.additive.len()
    }
}

impl Channels {
    fn push_trigger(&mut self, cmd: Command, order_id: u64) {
        let tc = TimedCommand { cmd, order_id };
        // 对齐 osu-framework `TargetGroupingTransformTracker.AddTransform`：
        // 触发时插入的命令会移除该属性上所有更晚开始的待执行命令。
        let insert = |list: &mut Vec<TimedCommand>| {
            list.retain(|existing| existing.cmd.start_time <= cmd.start_time);
            list.push(tc);
        };
        match cmd.effect {
            Effect::Fade { .. } => insert(&mut self.alpha),
            Effect::Move { .. } => {
                insert(&mut self.pos_x);
                insert(&mut self.pos_y);
            }
            Effect::MoveX { .. } => insert(&mut self.pos_x),
            Effect::MoveY { .. } => insert(&mut self.pos_y),
            Effect::Scale { .. } => insert(&mut self.scale),
            Effect::VecScale { .. } => insert(&mut self.vec_scale),
            Effect::Rotate { .. } => insert(&mut self.rotation),
            Effect::Colour { .. } => insert(&mut self.colour),
            Effect::Parameter { param, .. } => match param {
                Parameter::FlipHorizontal => insert(&mut self.flip_h),
                Parameter::FlipVertical => insert(&mut self.flip_v),
                Parameter::AdditiveBlending => insert(&mut self.additive),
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
    pub frame_delay: f64,
    pub loop_type: LoopType,
}

#[derive(Clone, Copy)]
struct InitialValues {
    alpha: f32,
    x: f32,
    y: f32,
    scale: f32,
    vec_scale: [f32; 2],
    rotation: f32,
    colour: [f32; 3],
    flip_h: bool,
    flip_v: bool,
    additive: bool,
}

/// 编译后的单个元素。
pub struct CompiledElement {
    /// 声明顺序（跨 `Sprite`/`Animation`/`Video` 全局递增）。
    pub order: usize,
    pub layer: Layer,
    pub origin: Origin,
    pub path: String,
    pub start_pos: [f32; 2],
    pub animation: Option<AnimationInfo>,
    /// 旧版背景行生成的常驻精灵：不受命令时间窗约束。
    pub always_visible: bool,
    pub start: f64,
    pub end: f64,
    /// 最早命令时间(lazer `EarliestTransformTime`:顶层命令最早与各循环
    /// 组头时间的最小值)。动画帧的播放位置以此为基准
    /// (`PlaybackPosition = time - EarliestTransformTime`),与显示用的
    /// `start`(含 alpha 可见性特例)分开。
    pub earliest: f64,
    pub trigger_count: usize,
    triggers: Vec<CompiledTrigger>,
    next_order_id: u64,
    initial: InitialValues,
    ch: Channels,
}

/// 一条 `T` 组。命令时间相对触发时刻（`BeginDelayedSequence`）。
#[derive(Debug, Clone)]
pub struct CompiledTrigger {
    pub name: String,
    pub start: f64,
    pub end: f64,
    pub commands: Vec<Command>,
}

/// 游戏事件。窗口内才会激活对应的 `T` 组。
#[derive(Debug, Clone)]
pub struct TriggerEvent {
    pub time: f64,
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
    pub fn state_at(&self, t: f64) -> Option<SpriteState> {
        if !self.always_visible && !(t >= self.start && t < self.end) {
            return None;
        }
        // osu! 语义（lazer `StoryboardCommand.ApplyInitialValue`）：命令在其开始时间
        // 之前钳制为起始值，因此某通道首条命令开始前，属性 = 首条命令的起始值；
        // Sprite 行声明的 x/y 仅在该通道没有任何命令时生效。
        // 触发器命令不调用 ApplyInitialValue，故初值快照在触发前固化。
        let scale = sample_f32(&self.ch.scale, t, self.initial.scale, |c| c.uniform_scale());
        let vec_scale = sample_vec2(
            &self.ch.vec_scale,
            t,
            self.initial.vec_scale,
            |c| c.vector_scale(),
        );
        let mut state = SpriteState {
            x: sample_f32(&self.ch.pos_x, t, self.initial.x, |c| c.x()),
            y: sample_f32(&self.ch.pos_y, t, self.initial.y, |c| c.y()),
            scale_x: scale * vec_scale[0],
            scale_y: scale * vec_scale[1],
            scale,
            vec_scale_x: vec_scale[0],
            vec_scale_y: vec_scale[1],
            rotation: sample_f32(&self.ch.rotation, t, self.initial.rotation, |c| c.rotation()),
            colour: sample_colour(&self.ch.colour, t, self.initial.colour),
            alpha: sample_f32(&self.ch.alpha, t, self.initial.alpha, |c| c.alpha()),
            flip_h: active_with_initial(&self.ch.flip_h, t, self.initial.flip_h),
            flip_v: active_with_initial(&self.ch.flip_v, t, self.initial.flip_v),
            additive: active_with_initial(&self.ch.additive, t, self.initial.additive),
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
    pub fn frame_at(&self, t: f64) -> usize {
        let count = self.animation.as_ref().map_or(1, |a| a.frame_count as usize);
        self.frame_at_with_count(t, count)
    }

    /// 按显式帧数求动画帧索引（`UseSkinSprites` 时皮肤帧数可覆盖 `.osb` 声明的 `frame_count`）。
    pub fn frame_at_with_count(&self, t: f64, frame_count: usize) -> usize {
        let Some(a) = &self.animation else { return 0 };
        if frame_count == 0 || a.frame_delay <= 0.0 {
            // lazer `Animation.cs`：无帧或帧间隔 <= 0 时停在第 0 帧
            return 0;
        }
        let count = frame_count as i64;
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
    /// 触发命令按事件时间顺序应用，移除同通道中更晚开始的待执行命令，且不修改触发前初值。
    pub fn apply_triggers(&mut self, events: &[TriggerEvent]) {
        let triggers = std::mem::take(&mut self.triggers);
        if triggers.is_empty() || events.is_empty() {
            return;
        }
        let mut firings: Vec<(f64, usize, usize)> = Vec::new();
        for (trig_idx, trig) in triggers.iter().enumerate() {
            for (ev_idx, ev) in events.iter().enumerate() {
                if ev.time < trig.start || ev.time > trig.end {
                    continue;
                }
                if !trigger_matches(&trig.name, &ev.kind) {
                    continue;
                }
                firings.push((ev.time, ev_idx, trig_idx));
            }
        }
        firings.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for (ev_time, _, trig_idx) in firings {
            let mut sorted_cmds = triggers[trig_idx].commands.clone();
            sorted_cmds.sort_by(|a, b| {
                a.start_time
                    .total_cmp(&b.start_time)
                    .then_with(|| a.end_time.total_cmp(&b.end_time))
            });
            for c in &sorted_cmds {
                let mut a = *c;
                a.start_time += ev_time;
                a.end_time += ev_time;
                if a.end_time < a.start_time {
                    a.end_time = a.start_time;
                }
                self.next_order_id += 1;
                self.ch.push_trigger(a, self.next_order_id);
            }
        }
        self.ch.finish();
    }
}

/// 编译后的视频元素（对齐 lazer `StoryboardVideo` / `DrawableStoryboardVideo`）。
pub struct CompiledVideo {
    /// 声明顺序（跨 `Sprite`/`Animation`/`Video` 全局递增）。
    pub order: usize,
    pub start_time: f64,
    pub path: String,
    /// 对齐 lazer `DrawableStoryboardVideo`: `!video.Commands.Scale.Any()`
    /// 决定相对铺满视口（`false`）还是按视频原始像素尺寸乘缩放（`true`）。
    pub has_scale_command: bool,
    pub element: CompiledElement,
}

impl CompiledVideo {
    pub fn apply_triggers(&mut self, events: &[TriggerEvent]) {
        self.element.apply_triggers(events);
    }

    /// 求值视频在时刻 `t` 的状态。非 alpha 通道按 `element` 正常求值；
    /// alpha 对齐 lazer `DrawableStoryboardVideo`：`Alpha = 0` → `ApplyTransforms`
    /// → `LoadComplete` 在 `start_time` 处覆盖 `FadeIn(500)`、并在
    /// `start_time + video_duration_ms - 500` 处覆盖 `FadeOut(500)`。
    /// `DrawableVideo` 不执行精灵的 `Alpha > 1 -> Alpha %= 1` 闪烁取模。
    pub fn state_at(&self, t: f64, video_duration_ms: f64) -> Option<SpriteState> {
        let mut st = self.element.state_at(t)?;
        let alpha = if t < self.start_time {
            sample_f32(&self.element.ch.alpha, t, self.element.initial.alpha, |c| c.alpha())
        } else if video_duration_ms > 0.0 && t >= self.start_time + video_duration_ms {
            0.0
        } else {
            let pre_alpha_at_start = sample_f32_until(
                &self.element.ch.alpha,
                self.start_time,
                self.element.initial.alpha,
                self.start_time,
                |c| c.alpha(),
            );
            let fade_in = |u: f64| {
                let p = ((u - self.start_time) / 500.0).clamp(0.0, 1.0) as f32;
                pre_alpha_at_start + (1.0 - pre_alpha_at_start) * p
            };
            let mut a = fade_in(t);
            if video_duration_ms > 0.0 {
                let end = self.start_time + video_duration_ms;
                let fade_out_start = end - 500.0;
                if t >= fade_out_start {
                    let base = if fade_out_start < self.start_time + 500.0 {
                        fade_in(fade_out_start.max(self.start_time))
                    } else {
                        1.0
                    };
                    let p_out = ((end - t) / 500.0).clamp(0.0, 1.0) as f32;
                    a = base * p_out;
                }
            }
            a
        };
        st.alpha = alpha;
        Some(st)
    }
}

pub struct CompiledStoryboard {
    /// 按层序（Background→Fail/Pass→Foreground→Overlay）稳定排序后的元素。
    pub elements: Vec<CompiledElement>,
    /// 编译后的视频元素（含变换命令/循环/触发器）。
    pub compiled_videos: Vec<CompiledVideo>,
    /// 最后一条命令的结束时间（毫秒）。
    pub duration: f64,
    pub total_commands: usize,
    pub loop_iterations: usize,
    pub videos: usize,
    pub samples: Vec<crate::storyboard::model::Sample>,
    /// WidescreenStoryboard：true = 640×480 向两侧扩展；false = 固定 4:3（宽窗口加黑边）。
    pub widescreen: bool,
    /// `[General] UseSkinSprites: 1`。渲染器仅在此为 true 时优先查当前皮肤贴图。
    pub use_skin_sprites: bool,
}

fn compile_command_lists(
    commands: &[Command],
    loops: &[CommandLoop],
    triggers: &[CommandTrigger],
    start_pos: [f32; 2],
    default_alpha: f32,
) -> (Channels, InitialValues, f64, f64, u64, usize, usize, Vec<CompiledTrigger>, usize) {
    #[derive(Clone, Copy)]
    enum EntryKind {
        TopLevel { cmd: Command },
        Loop { cmd: Command, loop_start: f64, iter_dur: f64, total_iterations: u32 },
    }
    struct PendingEntry {
        first_start: f64,
        kind: EntryKind,
    }

    let mut ch = Channels::default();
    let mut pending_ch = PendingChannels::default();
    let mut earliest = f64::MAX;
    let mut display_end = f64::MIN;
    let mut pending: Vec<PendingEntry> = Vec::new();
    let mut loop_iterations = 0usize;

    let mut top_cmds: Vec<Command> = commands.iter().map(|c| normalize_range(*c)).collect();
    top_cmds.sort_by(|a, b| {
        a.start_time
            .total_cmp(&b.start_time)
            .then_with(|| a.end_time.total_cmp(&b.end_time))
    });
    for c in top_cmds {
        earliest = earliest.min(c.start_time);
        display_end = display_end.max(c.end_time);
        pending.push(PendingEntry {
            first_start: c.start_time,
            kind: EntryKind::TopLevel { cmd: c },
        });
    }

    for l in loops {
        if l.commands.is_empty() {
            continue;
        }
        let mut l_cmds: Vec<Command> = l.commands.iter().map(|c| normalize_range(*c)).collect();
        let min_start = l_cmds.iter().map(|c| c.start_time).fold(f64::MAX, f64::min);
        let max_end = l_cmds.iter().map(|c| c.end_time).fold(f64::MIN, f64::max);
        let iter_dur = (max_end - min_start).max(0.0);
        // lazer `StoryboardLoopingGroup.StartTime` = LoopStartTime + min_rel_start
        earliest = earliest.min(l.start_time + min_start);
        // lazer `StoryboardSprite.EndTimeForDisplay`
        let loop_end = if iter_dur == 0.0 {
            l.start_time + max_end
        } else {
            l.start_time + min_start + iter_dur * l.total_iterations as f64
        };
        display_end = display_end.max(loop_end);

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
                pending_ch.push(cmd, order_id, 0, 0.0);
            }
            EntryKind::Loop { cmd, loop_start, iter_dur, total_iterations } => {
                // lazer `StoryboardLoopingGroup.ApplyTransforms`:
                // Duration == 0 时不循环，只执行一次。
                let remaining_repeats = if iter_dur == 0.0 {
                    0
                } else {
                    total_iterations.saturating_sub(1)
                };
                let mut first = cmd;
                first.start_time += loop_start;
                first.end_time += loop_start;
                if first.end_time < first.start_time {
                    first.end_time = first.start_time;
                }
                pending_ch.push(first, order_id, remaining_repeats, iter_dur);
            }
        }
    }

    let trigger_count = triggers.iter().map(|t| t.commands.len()).sum::<usize>();
    let compiled_triggers = triggers
        .iter()
        .map(|t| CompiledTrigger {
            name: t.trigger_name.clone(),
            start: t.start_time,
            end: t.end_time,
            commands: t.commands.clone(),
        })
        .collect();

    let count = pending_ch.expand_into(&mut ch);
    ch.finish();

    let initial = InitialValues {
        alpha: initial(&ch.alpha, |c| c.alpha(), default_alpha),
        x: initial(&ch.pos_x, |c| c.x(), start_pos[0]),
        y: initial(&ch.pos_y, |c| c.y(), start_pos[1]),
        scale: initial(&ch.scale, |c| c.uniform_scale(), 1.0),
        vec_scale: initial_vec2(&ch.vec_scale, |c| c.vector_scale(), [1.0, 1.0]),
        rotation: initial(&ch.rotation, |c| c.rotation(), 0.0),
        colour: initial_colour(&ch.colour),
        flip_h: ch
            .flip_h
            .first()
            .is_some_and(|tc| tc.cmd.end_time <= tc.cmd.start_time && tc.cmd.parameter().is_some()),
        flip_v: ch
            .flip_v
            .first()
            .is_some_and(|tc| tc.cmd.end_time <= tc.cmd.start_time && tc.cmd.parameter().is_some()),
        additive: ch
            .additive
            .first()
            .is_some_and(|tc| tc.cmd.end_time <= tc.cmd.start_time && tc.cmd.parameter().is_some()),
    };

    (ch, initial, earliest, display_end, next_order_id, count, loop_iterations, compiled_triggers, trigger_count)
}

impl CompiledStoryboard {
    pub fn compile(sb: Storyboard) -> CompiledStoryboard {
        use std::collections::HashSet;

        let norm_path = |p: &str| crate::clean_filename(p).to_lowercase();
        let bg_layer_paths: HashSet<String> = sb
            .elements
            .iter()
            .filter(|e| !e.sprite().always_visible && e.sprite().layer == Layer::Background)
            .map(|e| norm_path(&e.sprite().path))
            .collect();

        let mut elements = Vec::new();
        let mut total_commands = 0usize;
        let mut loop_iterations = 0usize;
        let mut duration = 0.0f64;
        let video_count = sb.videos.len();

        for element in sb.elements {
            let sprite = element.sprite();
            if sprite.always_visible && bg_layer_paths.contains(&norm_path(&sprite.path)) {
                continue;
            }

            let (ch, initial, earliest, display_end, next_order_id, count, el_iters, triggers, trigger_count) =
                compile_command_lists(
                    &sprite.commands,
                    &sprite.loops,
                    &sprite.triggers,
                    [sprite.x, sprite.y],
                    1.0,
                );
            loop_iterations += el_iters;

            let mut start = f64::MAX;
            let mut end = display_end;
            let all: [&[TimedCommand]; 10] = [
                &ch.alpha, &ch.pos_x, &ch.pos_y, &ch.scale, &ch.vec_scale,
                &ch.rotation, &ch.colour, &ch.flip_h, &ch.flip_v, &ch.additive,
            ];
            for cmds in all {
                for tc in cmds {
                    start = start.min(tc.cmd.start_time);
                }
            }
            if sprite.always_visible {
                // 旧版背景行(0,0,"bg.jpg"):宿主把它当作谱面背景绘制,
                // 独立播放器里也常驻显示。
                start = 0.0;
                end = f64::INFINITY;
            } else if count == 0 {
                // 无任何命令的精灵:lazer 的空命令组 StartTime=MaxValue、
                // EndTimeForDisplay=MinValue,ShouldBeAlive 永远为 false,
                // **从不绘制**(world.execute(me); 的裸背景副本 → 纯黑背景,
                // 与 stable 的"裸精灵永久铺底"不同——以 lazer 为准)。
                start = f64::INFINITY;
                end = f64::NEG_INFINITY;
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
                order: sprite.order,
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
                initial,
                ch,
            });
        }

        let mut compiled_videos = Vec::with_capacity(sb.videos.len());
        for v in sb.videos {
            let has_scale_command = v
                .commands
                .iter()
                .any(|c| matches!(c.effect, Effect::Scale { .. }));
            let (ch, initial, earliest, display_end, next_order_id, count, v_iters, triggers, trigger_count) =
                compile_command_lists(&v.commands, &v.loops, &v.triggers, [0.0, 0.0], 0.0);
            loop_iterations += v_iters;
            total_commands += count;
            if display_end.is_finite() {
                duration = duration.max(display_end);
            }
            let element = CompiledElement {
                order: v.order,
                layer: Layer::Video,
                origin: Origin::Centre,
                path: v.path.clone(),
                start_pos: [0.0, 0.0],
                animation: None,
                always_visible: true,
                start: f64::NEG_INFINITY,
                end: f64::INFINITY,
                earliest,
                trigger_count,
                triggers,
                next_order_id,
                initial,
                ch,
            };
            compiled_videos.push(CompiledVideo {
                order: v.order,
                start_time: v.start_time,
                path: v.path,
                has_scale_command,
                element,
            });
        }

        // 稳定排序：层内保持文件顺序，层间按渲染顺序
        elements.sort_by_key(|e| e.layer as u8);

        let only_videos = elements.iter().all(|e| e.always_visible) && video_count > 0;
        CompiledStoryboard {
            elements,
            compiled_videos,
            duration,
            total_commands,
            loop_iterations,
            videos: video_count,
            samples: sb.samples,
            widescreen: sb.widescreen.unwrap_or(false) || only_videos,
            use_skin_sprites: sb.use_skin_sprites,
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
    t: f64,
    default: f32,
    pick: impl Fn(&Command) -> Option<(f32, f32)>,
) -> f32 {
    sample_f32_until(cmds, t, default, f64::INFINITY, pick)
}

fn sample_f32_until(
    cmds: &[TimedCommand],
    t: f64,
    default: f32,
    max_start: f64,
    pick: impl Fn(&Command) -> Option<(f32, f32)>,
) -> f32 {
    let mut value = default;
    for tc in cmds {
        let c = &tc.cmd;
        if c.start_time > t || c.start_time > max_start {
            break;
        }
        let Some((from, to)) = pick(c) else { continue };
        if t >= c.end_time {
            value = to;
        } else if t <= c.start_time {
            value = from;
        } else {
            let span = (c.end_time - c.start_time).max(1e-9);
            let p = c.easing.apply((t - c.start_time) / span);
            value = (f64::from(from) + (f64::from(to) - f64::from(from)) * p) as f32;
        }
    }
    value
}

fn sample_vec2(
    cmds: &[TimedCommand],
    t: f64,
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
            let span = (c.end_time - c.start_time).max(1e-9);
            let p = c.easing.apply((t - c.start_time) / span) as f32;
            value = [from[0] + (to[0] - from[0]) * p, from[1] + (to[1] - from[1]) * p];
        }
    }
    value
}

fn sample_colour(cmds: &[TimedCommand], t: f64, default: [f32; 3]) -> [f32; 3] {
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
            let span = (c.end_time - c.start_time).max(1e-9);
            // osu-framework `Interpolation.ValueAt(..., Color4, ...)`:
            // 线性空间插值后转回 sRGB，且进度钳在 [0, 1]。
            let v = (c.easing.apply((t - c.start_time) / span) as f32).clamp(0.0, 1.0);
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
/// - 原始 `startTime == endTime`（如 `P,...,,A`）：end_active=true，从命令时刻起永久生效；
///   作为通道首条命令时经 `ApplyInitialValue` 甚至先于其开始时间生效；
/// - 原始 `endTime != startTime`：仅 `t < end_time` 内生效，到 `end_time`（含 `end < start`
///   钳位成零时长的情形）起回退关闭（end_active=false）。
/// 后启动的命令覆盖先启动的。
fn active_with_initial(cmds: &[TimedCommand], t: f64, initial: bool) -> bool {
    let mut value = initial;
    for tc in cmds {
        let c = &tc.cmd;
        if c.start_time > t {
            break;
        }
        let Some((_, end_active)) = c.parameter() else { continue };
        value = if t < c.end_time { true } else { end_active };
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

    #[test]
    fn loop_interrupted_mid_iteration_stops_subsequent_repeats() {
        // 循环 M 在 1000..1200/1200..1400/1400..1600 执行 (0,0)->(100,100)；
        // 顶层 MX 在 t=1100 (严格早于首轮结束 1200) 覆盖 X 轴：
        // X 轴循环被永久打断，后续不再跳回循环；Y 轴不受影响继续循环。
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n \
             F,0,1000,1600,1\n \
             L,1000,3\n  M,0,0,200,0,0,100,100\n \
             MX,0,1100,1150,50,50\n",
        );
        let e = &cs.elements[0];
        let s = e.state_at(1300.0).unwrap();
        assert!((s.x - 50.0).abs() < 1e-3, "X 轴循环应已被打断停留在 50: {}", s.x);
        assert!((s.y - 50.0).abs() < 1e-3, "Y 轴循环不应受 MX 影响 (1300 为第 2 轮中点): {}", s.y);
    }

    #[test]
    fn apply_triggers_removes_later_commands_without_polluting_initial() {
        let mut cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n \
             F,0,0,3000,1\n \
             MX,0,1000,1500,10,20\n \
             MX,0,2000,2500,100,200\n \
             T,HitObjectHit,0,3000\n  MX,0,0,100,50,60\n",
        );
        let e = &mut cs.elements[0];
        e.apply_triggers(&[TriggerEvent {
            time: 500.0,
            kind: TriggerKind::HitObjectHit,
        }]);
        // 触发前初值仍是原首条 MX 的起始值 10，而非触发器命令的 50
        assert!((e.state_at(100.0).unwrap().x - 10.0).abs() < 1e-3);
        // 触发时处于 500..600 -> 550 为中点 55
        assert!((e.state_at(550.0).unwrap().x - 55.0).abs() < 1e-3);
        // 原先在 1000..1500 与 2000..2500 的 MX 已被移除，停留在触发结束值 60
        assert!((e.state_at(1250.0).unwrap().x - 60.0).abs() < 1e-3);
        assert!((e.state_at(2250.0).unwrap().x - 60.0).abs() < 1e-3);
    }

    #[test]
    fn zero_frame_delay_stays_on_first_frame() {
        let cs = compile_one(
            "Animation,Centre,\"a.png\",0,0,4,0,LoopForever\n F,0,1000,2000,1\n",
        );
        assert_eq!(cs.elements[0].frame_at(1500.0), 0);
        assert_eq!(cs.elements[0].frame_at_with_count(1500.0, 0), 0);
    }

    #[test]
    fn use_skin_sprites_and_video_only_widescreen_propagate() {
        let cs = compile_one(
            "[General]\nWidescreenStoryboard: 0\nUseSkinSprites: 1\n\
             [Events]\nVideo,0,\"v.mp4\"\n",
        );
        assert!(cs.use_skin_sprites);
        assert!(cs.widescreen, "仅含视频时对齐 lazer 强制 16:9");
    }

    #[test]
    fn parameter_command_end_before_start_turns_off_at_start() {
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n F,0,1000,3000,1\n P,0,2000,1000,A\n",
        );
        let e = &cs.elements[0];
        assert!(e.state_at(1500.0).unwrap().additive);
        assert!(!e.state_at(2000.0).unwrap().additive);
        assert!(!e.state_at(2500.0).unwrap().additive);
    }

    #[test]
    fn high_timestamp_f64_precision() {
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n \
             F,0,10000000,10000001,0,1\n",
        );
        let e = &cs.elements[0];
        let mid = e.state_at(10_000_000.5).unwrap().alpha;
        assert!((mid - 0.5).abs() < 1e-6, "f64 时间戳中点应精确为 0.5: {mid}");
    }

    #[test]
    fn compiled_video_default_fade_in_and_out() {
        let cs = compile_one("Video,1000,\"v.mp4\"\n");
        assert_eq!(cs.compiled_videos.len(), 1);
        let cv = &cs.compiled_videos[0];
        assert!(!cv.has_scale_command);
        assert!((cv.state_at(500.0, 5000.0).unwrap().alpha - 0.0).abs() < 1e-6);
        assert!((cv.state_at(1250.0, 5000.0).unwrap().alpha - 0.5).abs() < 1e-4);
        assert!((cv.state_at(3000.0, 5000.0).unwrap().alpha - 1.0).abs() < 1e-6);
        assert!((cv.state_at(5750.0, 5000.0).unwrap().alpha - 0.5).abs() < 1e-4);
        assert!((cv.state_at(6000.0, 5000.0).unwrap().alpha - 0.0).abs() < 1e-6);
    }

    #[test]
    fn compiled_video_transforms_scale_move_rotate_colour_flip_and_additive() {
        let cs = compile_one(
            "Video,1000,\"v.mp4\"\n \
             S,0,1000,2000,1,2\n \
             V,0,1000,2000,0.5,1.5,0.5,1.5\n \
             M,0,1000,2000,10,20,30,40\n \
             R,0,1000,2000,0,1\n \
             C,0,1000,2000,255,0,0,255,0,0\n \
             P,0,1000,2000,A\n \
             P,0,1000,2000,H\n \
             L,1000,2\n  \
             MY,0,0,500,10,30\n",
        );
        let cv = &cs.compiled_videos[0];
        assert!(cv.has_scale_command);
        let st = cv.state_at(1500.0, 5000.0).unwrap();
        assert!((st.scale - 1.5).abs() < 1e-4);
        assert!((st.vec_scale_x - 0.5).abs() < 1e-4);
        assert!((st.vec_scale_y - 1.5).abs() < 1e-4);
        assert!((st.x - 20.0).abs() < 1e-4);
        // L,1000,2 的 MY (0..500, 10->30) 在 t=1000 与 M 同刻但后入流，order_id 更大 -> 覆盖 y；
        // t=1500 正好处于第 2 轮起点 (y=10)，t=1750 处于第 2 轮中点 (y=20)
        assert!((st.y - 10.0).abs() < 1e-4);
        assert!((cv.state_at(1750.0, 5000.0).unwrap().y - 20.0).abs() < 1e-4);
        assert!((st.rotation - 0.5).abs() < 1e-4);
        assert!((st.colour[0] - 1.0).abs() < 1e-4 && st.colour[1].abs() < 1e-4);
        assert!(st.additive && st.flip_h);
    }

    #[test]
    fn compiled_video_without_scale_keeps_relative_mode() {
        let cs = compile_one(
            "Video,0,\"v.mp4\"\n \
             V,0,0,1000,1,2,1,2\n \
             M,0,0,1000,10,20,10,20\n",
        );
        let cv = &cs.compiled_videos[0];
        assert!(!cv.has_scale_command);
        let st = cv.state_at(500.0, 5000.0).unwrap();
        assert!((st.vec_scale_y - 2.0).abs() < 1e-4);
        assert!((st.x - 10.0).abs() < 1e-4 && (st.y - 20.0).abs() < 1e-4);
    }

    #[test]
    fn multi_video_and_video_layer_sprites_preserve_interleaved_order() {
        let osu = "\
osu file format v14
[Events]
Video,0,\"v0.mp4\"
Sprite,Video,Centre,\"s0.png\",320,240
 F,0,0,1000,1
";
        let osb = "\
[Events]
Video,500,\"v1.mp4\"
Sprite,Video,Centre,\"s1.png\",320,240
 F,0,500,1500,1
";
        let sb = crate::storyboard::loader::load_from_texts(osu, Some(osb), true).unwrap();
        let cs = CompiledStoryboard::compile(sb);
        assert_eq!(cs.compiled_videos.len(), 2);
        assert_eq!(cs.elements.len(), 2);
        assert!(
            cs.compiled_videos[0].order < cs.elements[0].order
                && cs.elements[0].order < cs.compiled_videos[1].order
                && cs.compiled_videos[1].order < cs.elements[1].order,
            "expected v0 < s0 < v1 < s1, got v0={} s0={} v1={} s1={}",
            cs.compiled_videos[0].order,
            cs.elements[0].order,
            cs.compiled_videos[1].order,
            cs.elements[1].order,
        );
    }

    #[test]
    fn colour_overrange_interpolates_in_linear_space() {
        let cs = compile_one(
            "Sprite,Centre,\"x.png\",0,0\n F,0,0,1000,1\n C,0,0,1000,500,500,500,0,0,0\n",
        );
        let c = cs.elements[0].state_at(500.0).unwrap().colour;
        assert!(
            (c[0] - 1.45513).abs() < 1e-3 && (c[1] - 1.45513).abs() < 1e-3 && (c[2] - 1.45513).abs() < 1e-3,
            "expected unclamped linear lerp -> sRGB ~1.45513, got {c:?}"
        );
    }

    #[test]
    fn replaces_background_matches_double_backslash_paths() {
        let cs = compile_one(
            "0,0,\"sb\\\\bg.jpg\",0,0\n\
             Sprite,Background,Centre,\"sb/bg.jpg\",320,240\n F,0,0,1000,1\n",
        );
        assert_eq!(cs.elements.len(), 1);
        assert!(!cs.elements[0].always_visible);

        // Manually construct raw double-backslash paths to exercise CompiledStoryboard::compile's norm_path directly.
        let sb = Storyboard {
            elements: vec![
                Element::Sprite(Sprite {
                    order: 0,
                    layer: Layer::Background,
                    origin: Origin::TopLeft,
                    path: "sb\\\\bg.jpg".to_string(),
                    x: 0.0,
                    y: 0.0,
                    always_visible: true,
                    commands: Vec::new(),
                    loops: Vec::new(),
                    triggers: Vec::new(),
                }),
                Element::Sprite(Sprite {
                    order: 1,
                    layer: Layer::Background,
                    origin: Origin::Centre,
                    path: "sb/bg.jpg".to_string(),
                    x: 320.0,
                    y: 240.0,
                    always_visible: false,
                    commands: vec![Command {
                        easing: crate::storyboard::easing::Easing(0),
                        start_time: 0.0,
                        end_time: 1000.0,
                        effect: Effect::Fade { from: 1.0, to: 1.0 },
                    }],
                    loops: Vec::new(),
                    triggers: Vec::new(),
                }),
            ],
            ..Storyboard::default()
        };
        let compiled = CompiledStoryboard::compile(sb);
        assert_eq!(compiled.elements.len(), 1);
        assert!(!compiled.elements[0].always_visible);
    }
}
