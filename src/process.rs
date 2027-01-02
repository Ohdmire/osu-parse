//! Post-decode beatmap processing: difficulty mods, object defaults,
//! stacking and nested object creation - mirroring lazer's
//! `WorkingBeatmap.GetPlayableBeatmap` pipeline for the osu! ruleset.

use crate::beatmap::{
    calculate_scale_from_circle_size, difficulty_range, difficulty_range_int, Beatmap, Difficulty,
    RawHitObject,
};
use crate::path::{PathControlPoint, SliderPath};
use crate::vec2::Vec2;

pub const OBJECT_RADIUS: f32 = 64.0;
pub const STACK_DISTANCE: f32 = 3.0;
pub const BASE_SCORING_DISTANCE: f64 = 100.0;
pub const TAIL_LENIENCY: f64 = -36.0;

/// `OsuPlayfield.BASE_SIZE.Y`: HR reflects objects along the playfield
/// (`OsuHitObjectGenerationUtils.ReflectVerticallyAlongPlayfield`).
const PLAYFIELD_BASE_HEIGHT: f32 = 384.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NestedKind {
    Head,
    Tick,
    Repeat,
    Tail,
}

#[derive(Clone, Debug)]
pub struct NestedObj {
    pub kind: NestedKind,
    pub time: f64,
    pub span_index: usize,
    pub span_start_time: f64,
    pub path_progress: f64,
}

pub enum ProcKind {
    Circle,
    Slider {
        path: SliderPath,
        nested: Vec<NestedObj>,
        velocity: f64,
        tick_distance: f64,
        span_count: usize,
        span_duration: f64,
        duration: f64,
    },
    Spinner {
        spins_required: usize,
        maximum_bonus_spins: usize,
        /// Tick times + whether bonus (LargeBonus); len = total spins.
        ticks: Vec<f64>,
    },
}

pub struct ProcObject {
    /// Original index into `Beatmap::objects` / `SampleData::objects` before
    /// any oversized sliders (`expected_distance > 131_072.0`) are dropped.
    pub source_index: usize,
    pub start_time: f64,
    pub end_time: f64,
    pub position: Vec2,
    pub end_position: Vec2,
    pub stack_height: i32,
    pub scale: f32,
    pub radius: f32,
    pub time_preempt: f64,
    pub kind: ProcKind,
    /// Combo chain (`OsuHitObject.UpdateComboInformation`).
    pub new_combo: bool,
    pub index_in_current_combo: u32,
    /// Combo colour index without `combo_offset` (`IHasComboInformation.ComboIndex`;
    /// indexed as `index % colour_count` for user skins and Argon).
    pub combo_index: u32,
    /// Combo colour index with aggregate `combo_offset`s
    /// (`IHasComboInformation.ComboIndexWithOffsets`; indexed as
    /// `index % colour_count` for beatmap `[Colours]`).
    pub combo_index_with_offsets: u32,
}

impl ProcObject {
    pub fn is_spinner(&self) -> bool {
        matches!(self.kind, ProcKind::Spinner { .. })
    }

    pub fn is_slider(&self) -> bool {
        matches!(self.kind, ProcKind::Slider { .. })
    }

    pub fn is_circle(&self) -> bool {
        matches!(self.kind, ProcKind::Circle)
    }

    pub fn stack_offset(&self) -> Vec2 {
        Vec2::new(self.stack_height as f32 * self.scale * -6.4, self.stack_height as f32 * self.scale * -6.4)
    }

    pub fn stacked_position(&self) -> Vec2 {
        self.position + self.stack_offset()
    }
}

pub struct ProcessedBeatmap {
    pub version: i32,
    pub difficulty: Difficulty,
    pub objects: Vec<ProcObject>,
    /// `[Events]` break periods, carried through for the health
    /// processor's no-drain periods (`DrainingHealthProcessor`).
    pub breaks: Vec<(f64, f64)>,
    /// Kiai sections as `(start_ms, end_ms)` intervals (`effects & 1 != 0`).
    pub kiai_ranges: Vec<(f64, f64)>,
}

/// Applies difficulty mods to a copy of the difficulty
/// (`IApplicableToDifficulty` implementations used by legacy mod conversion).
pub fn apply_difficulty_mods(mut difficulty: Difficulty, hard_rock: bool, easy: bool) -> Difficulty {
    // ModHardRock.ApplyToDifficulty + OsuModHardRock override.
    if hard_rock {
        difficulty.hp = (difficulty.hp * 1.4).min(10.0);
        difficulty.od = (difficulty.od * 1.4).min(10.0);
        difficulty.cs = (difficulty.cs * 1.3).min(10.0);
        difficulty.ar = (difficulty.ar * 1.4).min(10.0);
    }

    // ModEasy.ApplyToDifficulty (base: CS/AR/HP) + OsuModEasy override (OD).
    if easy {
        difficulty.cs *= 0.5;
        difficulty.ar *= 0.5;
        difficulty.hp *= 0.5;
        difficulty.od *= 0.5;
    }

    difficulty
}

pub fn process(
    beatmap: &Beatmap,
    difficulty: Difficulty,
    classic_slider_behaviour: bool,
    hard_rock: bool,
) -> ProcessedBeatmap {
    // Stage 1: object defaults (ApplyDefaults) - preempt, scale, slider
    // velocity/ticks, spinner requirements.
    //
    // HR's vertical reflection (`OsuModHardRock.ApplyToHitObject`) runs in
    // lazer after ApplyDefaults and before stacking; here it is folded into
    // the same pass, which is numerically equivalent: reflection preserves
    // path length (so velocity/tick times/duration are unchanged) and no
    // default depends on position. Stacking (stage 2) still sees mirrored
    // positions, matching lazer.
    let mut objects: Vec<ProcObject> = Vec::with_capacity(beatmap.objects.len());
    let mut combo_offsets: Vec<u32> = Vec::with_capacity(beatmap.objects.len());

    for (src_idx, obj) in beatmap.objects.iter().enumerate() {
        let time_preempt = difficulty_range_int(difficulty.ar as f64, 1800.0, 1200.0, 450.0) as f64;
        let scale = calculate_scale_from_circle_size(difficulty.cs);
        let radius = OBJECT_RADIUS * scale;

        match &obj.raw {
            RawHitObject::Circle { pos } => {
                // ReflectVerticallyAlongPlayfield (spinners are centre-fixed,
                // so the reflection is a no-op there).
                let pos = if hard_rock {
                    Vec2::new(pos.x, PLAYFIELD_BASE_HEIGHT - pos.y)
                } else {
                    *pos
                };
                objects.push(ProcObject {
                    source_index: src_idx,
                    start_time: obj.start_time,
                    end_time: obj.start_time,
                    position: pos,
                    end_position: pos,
                    stack_height: 0,
                    scale,
                    radius,
                    time_preempt,
                    kind: ProcKind::Circle,
                    new_combo: obj.new_combo,
                    index_in_current_combo: 0,
                    combo_index: 0,
                    combo_index_with_offsets: 0,
                });
                combo_offsets.push(obj.combo_offset);
            }
            RawHitObject::Slider { pos, path, repeat_count } => {
                // `LegacyDecoder.ParseStreamInto` catches per-line parse
                // failures and drops the line. A slider's declared length is
                // parsed with `Parsing.ParseDouble(..., MAX_COORDINATE_VALUE
                // = 131072)`, which throws above that bound, so lazer never
                // creates such an object at all.
                if path.expected_distance.is_some_and(|distance| distance > 131_072.0) {
                    continue;
                }

                // HR: reflect head Y (`Position = (X, BASE_SIZE.Y - Y)`) and
                // negate slider control-point Ys (`reflectControlPoint`),
                // rebuilding the path — `modifySlider` in lazer.
                let pos = if hard_rock {
                    Vec2::new(pos.x, PLAYFIELD_BASE_HEIGHT - pos.y)
                } else {
                    *pos
                };
                let control_points = if hard_rock {
                    path.control_points
                        .iter()
                        .map(|cp| PathControlPoint {
                            position: Vec2::new(cp.position.x, -cp.position.y),
                            kind: cp.kind,
                        })
                        .collect()
                } else {
                    path.control_points.clone()
                };

                let timing_point = beatmap.timing_point_at(obj.start_time);
                // `TimingControlPoint.BeatLengthBindable` clamps beat length
                // to [6, 60000] ms; out-of-range values otherwise produce a
                // wildly wrong velocity (and `minDistanceFromEnd`).
                let beat_length = if timing_point.beat_length.is_nan() {
                    timing_point.beat_length
                } else {
                    timing_point.beat_length.clamp(6.0, 60_000.0)
                };

                // GetPrecisionAdjustedBeatLength (osu branch).
                let slider_velocity_as_beat_length = -100.0 / obj.slider_velocity_multiplier;
                let bpm_multiplier = if slider_velocity_as_beat_length < 0.0 {
                    let clamped = (slider_velocity_as_beat_length.abs() as f32).clamp(10.0, 1000.0);
                    clamped as f64 / 100.0
                } else {
                    1.0
                };
                let adjusted_beat_length = beat_length * bpm_multiplier;

                // `Slider.BASE_SCORING_DISTANCE` and `BeatmapDifficulty.SliderMultiplier`
                // are both `double` in osu!lazer (`Slider.cs:162`) and osu!stable.
                let velocity = BASE_SCORING_DISTANCE * difficulty.slider_multiplier / adjusted_beat_length;
                // Intentionally not BASE_SCORING_DISTANCE * SliderMultiplier (stable float compat).
                let scoring_distance = velocity * beat_length;

                let generate_ticks = beatmap.difficulty_point_at(obj.start_time).generate_ticks;
                // `OsuBeatmapConverter` multiplies tick distance by 1/SV for
                // beatmaps older than format v8 (legacy slider tick spacing).
                let tick_distance_multiplier = if beatmap.version < 8 {
                    1.0 / obj.slider_velocity_multiplier
                } else {
                    1.0
                };
                let tick_distance = if generate_ticks {
                    scoring_distance / difficulty.slider_tick_rate * tick_distance_multiplier
                } else {
                    f64::INFINITY
                };

                let path = SliderPath::new(
                    control_points,
                    path.expected_distance,
                );
                let distance = path.distance();
                let span_count = repeat_count + 1;
                let duration = span_count as f64 * distance / velocity;
                let span_duration = duration / span_count as f64;

                let nested = generate_slider_nested(obj.start_time, span_duration, velocity, tick_distance, distance, span_count);

                // EndPosition = Position + CurvePositionAt(1): mirrors for even spans.
                let span_count_f = span_count as f64;
                let mut end_p = (1.0 * span_count_f) % 1.0;
                let end_span = (1.0 * span_count_f) as i32;
                if end_span % 2 == 1 {
                    end_p = 1.0 - end_p;
                }
                let end_position = pos + path.position_at(end_p);

                objects.push(ProcObject {
                    source_index: src_idx,
                    start_time: obj.start_time,
                    end_time: obj.start_time + duration,
                    position: pos,
                    end_position,
                    stack_height: 0,
                    scale,
                    radius,
                    time_preempt,
                    kind: ProcKind::Slider { path, nested, velocity, tick_distance, span_count, span_duration, duration },
                    new_combo: obj.new_combo,
                    index_in_current_combo: 0,
                    combo_index: 0,
                    combo_index_with_offsets: 0,
                });
                combo_offsets.push(obj.combo_offset);
            }
            RawHitObject::Spinner { end_time } => {
                let duration = (*end_time - obj.start_time).max(0.0);

                let min_rps = difficulty_range(difficulty.od as f64, 90.0, 150.0, 225.0) / 60.0;
                let max_rps = difficulty_range(difficulty.od as f64, 250.0, 380.0, 430.0) / 60.0;
                let seconds_duration = duration / 1000.0;
                const DURATION_ERROR: f64 = 0.0001;

                let spins_required = (min_rps * seconds_duration + DURATION_ERROR) as i32 as usize;
                let maximum_bonus_spins = (((max_rps * seconds_duration + DURATION_ERROR) as i32
                    - spins_required as i32
                    - 2)
                    .max(0)) as usize;

                const BONUS_SPINS_GAP: usize = 2;
                let total_spins = maximum_bonus_spins + spins_required + BONUS_SPINS_GAP;

                let mut ticks = Vec::with_capacity(total_spins);
                for i in 0..total_spins {
                    let t = obj.start_time + ((i + 1) as f32 / total_spins as f32) as f64 * duration;
                    ticks.push(t);
                }

                objects.push(ProcObject {
                    source_index: src_idx,
                    start_time: obj.start_time,
                    end_time: obj.start_time + duration,
                    position: Vec2::new(256.0, 192.0),
                    end_position: Vec2::new(256.0, 192.0),
                    stack_height: 0,
                    scale,
                    radius,
                    time_preempt,
                    kind: ProcKind::Spinner { spins_required, maximum_bonus_spins, ticks },
                    new_combo: obj.new_combo,
                    index_in_current_combo: 0,
                    combo_index: 0,
                    combo_index_with_offsets: 0,
                });
                combo_offsets.push(obj.combo_offset);
            }
        }
    }

    // Objects arrive sorted by start time from the decoder.
    // Stage 2: stacking (PostProcess).
    apply_stacking(&mut objects, beatmap.version, beatmap.stack_leniency);

    // If Stage 1 dropped any oversized slider, re-run `postProcessBreaks` so
    // a dropped slider right after a break does not consume its `new_combo`.
    if objects.len() < beatmap.objects.len() && !beatmap.breaks.is_empty() {
        let mut current_break = 0usize;
        let mut force_new_combo = false;
        for obj in &mut objects {
            while current_break < beatmap.breaks.len() && beatmap.breaks[current_break].1 < obj.start_time {
                force_new_combo = true;
                current_break += 1;
            }
            if force_new_combo {
                obj.new_combo = true;
                force_new_combo = false;
            }
        }
    }

    // Stage 3: combo chain (`OsuBeatmapProcessor.PreProcess` ->
    // `UpdateComboInformation` per object, in order).
    {
        let mut index = 0u32;
        let mut index_with_offsets = 0u32;
        let mut in_current_combo = 0u32;
        let mut prev_is_spinner = false;

        for (i, obj) in objects.iter_mut().enumerate() {
            let is_spinner = obj.is_spinner();
            let forced_new = !is_spinner && (i == 0 || prev_is_spinner);
            if forced_new {
                // `OsuBeatmapProcessor.PreProcess`: keep `new_combo` synced
                // after sorting so downstream follow-point checks match.
                obj.new_combo = true;
            }
            let starts_new = !is_spinner && (obj.new_combo || forced_new);

            if starts_new {
                in_current_combo = 0;
                index += 1;
                let combo_offset = combo_offsets[i];
                index_with_offsets += combo_offset + 1;
            }

            obj.index_in_current_combo = in_current_combo;
            obj.combo_index = index;
            obj.combo_index_with_offsets = index_with_offsets;
            in_current_combo += 1;
            prev_is_spinner = is_spinner;
        }
    }

    let _ = classic_slider_behaviour;
    let last_end = objects.iter().map(|o| o.end_time).fold(0.0, f64::max);
    let kiai_ranges = beatmap.kiai_ranges(Some(last_end));

    ProcessedBeatmap {
        version: beatmap.version,
        difficulty,
        objects,
        breaks: beatmap.breaks.clone(),
        kiai_ranges,
    }
}

/// Port of `SliderEventGenerator.Generate` (skipping LegacyLastTick).
fn generate_slider_nested(
    start_time: f64,
    span_duration: f64,
    velocity: f64,
    tick_distance: f64,
    total_distance: f64,
    span_count: usize,
) -> Vec<NestedObj> {
    const MAX_LENGTH: f64 = 100000.0;

    let length = MAX_LENGTH.min(total_distance);
    let tick_distance = tick_distance.clamp(0.0, length);
    let min_distance_from_end = velocity * 10.0;

    let mut events: Vec<NestedObj> = Vec::new();

    events.push(NestedObj {
        kind: NestedKind::Head,
        time: start_time,
        span_index: 0,
        span_start_time: start_time,
        path_progress: 0.0,
    });

    for span in 0..span_count {
        let span_start_time = start_time + span as f64 * span_duration;
        let reversed = span % 2 == 1;

        if tick_distance != 0.0 {
            let mut ticks: Vec<NestedObj> = Vec::new();

            let mut d = tick_distance;
            while d <= length {
                if d >= length - min_distance_from_end {
                    break;
                }

                let path_progress = d / length;
                let time_progress = if reversed { 1.0 - path_progress } else { path_progress };

                ticks.push(NestedObj {
                    kind: NestedKind::Tick,
                    time: span_start_time + time_progress * span_duration,
                    span_index: span,
                    span_start_time,
                    path_progress,
                });

                d += tick_distance;
            }

            if reversed {
                ticks.reverse();
            }

            events.extend(ticks);
        }

        if span < span_count - 1 {
            events.push(NestedObj {
                kind: NestedKind::Repeat,
                time: span_start_time + span_duration,
                span_index: span,
                span_start_time: start_time + span as f64 * span_duration,
                path_progress: ((span + 1) % 2) as f64,
            });
        }
    }

    let total_duration = span_count as f64 * span_duration;

    events.push(NestedObj {
        kind: NestedKind::Tail,
        time: start_time + total_duration,
        span_index: span_count - 1,
        span_start_time: start_time + (span_count - 1) as f64 * span_duration,
        path_progress: (span_count % 2) as f64,
    });

    // Nested objects are sorted by start time (HitObject.ApplyDefaults).
    events.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap());

    events
}

/// Port of `OsuBeatmapProcessor.ApplyStacking`.
fn apply_stacking(objects: &mut Vec<ProcObject>, version: i32, stack_leniency: f32) {
    if objects.is_empty() {
        return;
    }

    for obj in objects.iter_mut() {
        obj.stack_height = 0;
    }

    if version >= 6 {
        let end = objects.len().saturating_sub(1);
        apply_stacking_new(objects, 0, end, stack_leniency);
    } else {
        apply_stacking_old(objects, stack_leniency);
    }
}

fn stack_threshold(obj: &ProcObject, stack_leniency: f32) -> f32 {
    obj.time_preempt as i32 as f32 * stack_leniency
}

fn apply_stacking_new(objects: &mut [ProcObject], start_index: usize, end_index: usize, stack_leniency: f32) {
    let mut extended_end_index = end_index;

    if end_index < objects.len() - 1 {
        // Extend the end index to include objects they are stacked on.
        for i in (start_index..=end_index).rev() {
            let mut stack_base_index = i;

            let mut n = stack_base_index + 1;
            while n < objects.len() {
                if objects[stack_base_index].is_spinner() {
                    break;
                }
                if objects[n].is_spinner() {
                    n += 1;
                    continue;
                }

                let end_time = objects[stack_base_index].end_time;
                let threshold = stack_threshold(&objects[n], stack_leniency) as f64;

                if objects[n].start_time - end_time > threshold {
                    break;
                }

                if Vec2::distance(objects[stack_base_index].position, objects[n].position) < STACK_DISTANCE
                    || (objects[stack_base_index].is_slider()
                        && Vec2::distance(objects[stack_base_index].end_position, objects[n].position)
                            < STACK_DISTANCE)
                {
                    stack_base_index = n;
                    // HitObjects after the specified update range haven't been reset yet.
                    objects[n].stack_height = 0;
                }

                n += 1;
            }

            if stack_base_index > extended_end_index {
                extended_end_index = stack_base_index;
                if extended_end_index == objects.len() - 1 {
                    break;
                }
            }
        }
    }

    // Reverse pass for stack calculation.
    let mut extended_start_index = start_index;

    for i in (start_index + 1..=extended_end_index).rev() {
        if objects[i].stack_height != 0 || objects[i].is_spinner() {
            continue;
        }

        let threshold = stack_threshold(&objects[i], stack_leniency) as f64;
        let is_circle = objects[i].is_circle();

        if is_circle {
            let mut object_i = i;
            let mut n = i;
            while n > 0 {
                n -= 1;
                if objects[n].is_spinner() {
                    continue;
                }

                let end_time = objects[n].end_time;

                // Truncation to integer is required to match stable.
                if objects[object_i].start_time as i64 - end_time as i64 > threshold as i64 {
                    // We are no longer within stacking range of the previous object.
                    break;
                }

                // HitObjects before the specified update range haven't been reset yet.
                if n < extended_start_index {
                    objects[n].stack_height = 0;
                    extended_start_index = n;
                }

                /* Special case: circles under the last slider get negative stacks. */
                if objects[n].is_slider()
                    && Vec2::distance(objects[n].end_position, objects[object_i].position) < STACK_DISTANCE
                {
                    let offset = objects[object_i].stack_height - objects[n].stack_height + 1;

                    for j in n + 1..=i {
                        if Vec2::distance(objects[n].end_position, objects[j].position) < STACK_DISTANCE {
                            objects[j].stack_height -= offset;
                        }
                    }

                    // We have hit a slider. Restart calculation using this as the new base.
                    break;
                }

                if Vec2::distance(objects[n].position, objects[object_i].position) < STACK_DISTANCE {
                    // Keep processing as if there are no sliders.
                    let height = objects[object_i].stack_height + 1;
                    objects[n].stack_height = height;
                    // objectI = objectN
                    object_i = n;
                }
            }
        } else if objects[i].is_slider() {
            let mut object_i = i;
            let mut n = i;
            while n > start_index {
                n -= 1;
                if objects[n].is_spinner() {
                    continue;
                }

                if objects[object_i].start_time - objects[n].start_time > threshold {
                    break;
                }

                if Vec2::distance(objects[n].end_position, objects[object_i].position) < STACK_DISTANCE {
                    let height = objects[object_i].stack_height + 1;
                    objects[n].stack_height = height;
                    // objectI = objectN
                    object_i = n;
                }
            }
        }
    }
}

/// Port of `OsuBeatmapProcessor.applyStackingOld` (beatmap version < 6).
fn apply_stacking_old(objects: &mut [ProcObject], stack_leniency: f32) {
    for i in 0..objects.len() {
        if objects[i].stack_height != 0 && !objects[i].is_slider() {
            continue;
        }

        let mut start_time = objects[i].end_time;
        let mut slider_stack = 0;

        let position = objects[i].position;
        let position2 = match &objects[i].kind {
            ProcKind::Slider { path, .. } => objects[i].position + path.position_at(1.0),
            _ => objects[i].position,
        };

        let threshold = stack_threshold(&objects[i], stack_leniency) as f64;

        for j in i + 1..objects.len() {
            if objects[j].start_time - threshold > start_time {
                break;
            }

            if Vec2::distance(objects[j].position, position) < STACK_DISTANCE {
                objects[i].stack_height += 1;
                start_time = objects[j].start_time;
            } else if Vec2::distance(objects[j].position, position2) < STACK_DISTANCE {
                // Case for sliders - bump notes down and right.
                slider_stack += 1;
                objects[j].stack_height -= slider_stack;
                start_time = objects[j].start_time;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beatmap::{Beatmap, Difficulty, DifficultyPoint, ParsedObject, TimingPoint};
    use crate::path::{PathControlPoint, PathType};

    fn test_beatmap() -> Beatmap {
        Beatmap {
            version: 14,
            stack_leniency: 0.7,
            difficulty: Difficulty::default(),
            timing_points: vec![TimingPoint { time: 0.0, beat_length: 500.0 }],
            difficulty_points: vec![DifficultyPoint {
                time: 0.0,
                slider_velocity: 1.0,
                generate_ticks: true,
                effects: 0,
            }],
            objects: vec![
                ParsedObject {
                    start_time: 1000.0,
                    new_combo: true,
                    raw: RawHitObject::Circle { pos: Vec2::new(200.0, 100.0) },
                    slider_velocity_multiplier: 1.0,
                    combo_offset: 0,
                },
                ParsedObject {
                    start_time: 2000.0,
                    new_combo: true,
                    raw: RawHitObject::Slider {
                        pos: Vec2::new(100.0, 100.0),
                        path: SliderPath::new(
                            vec![
                                PathControlPoint { position: Vec2::ZERO, kind: Some(PathType::LINEAR) },
                                PathControlPoint { position: Vec2::new(100.0, 50.0), kind: None },
                            ],
                            None,
                        ),
                        repeat_count: 0,
                    },
                    slider_velocity_multiplier: 1.0,
                    combo_offset: 0,
                },
            ],
            combo_colours: Vec::new(),
            breaks: Vec::new(),
            ..Default::default()
        }
    }

    /// `OsuModHardRock.ApplyToHitObject` -> `ReflectVerticallyAlongPlayfield`:
    /// head `Y -> BASE_SIZE.Y - Y`, slider control points `Y -> -Y` (path
    /// rebuilt), end position follows.
    #[test]
    fn hard_rock_reflects_objects_vertically() {
        let map = test_beatmap();
        let processed = process(&map, map.difficulty, false, true);

        let circle = &processed.objects[0];
        assert_eq!(circle.position, Vec2::new(200.0, 384.0 - 100.0));

        let slider = &processed.objects[1];
        assert_eq!(slider.position, Vec2::new(100.0, 384.0 - 100.0));
        match &slider.kind {
            ProcKind::Slider { path, .. } => {
                assert_eq!(path.control_points[1].position, Vec2::new(100.0, -50.0));
            }
            _ => panic!("expected slider"),
        }
        // Original end (200, 150) reflects to (200, 234).
        assert_eq!(slider.end_position, Vec2::new(200.0, 384.0 - 150.0));
    }

    #[test]
    fn without_hard_rock_positions_are_unchanged() {
        let map = test_beatmap();
        let processed = process(&map, map.difficulty, false, false);

        assert_eq!(processed.objects[0].position, Vec2::new(200.0, 100.0));
        match &processed.objects[1].kind {
            ProcKind::Slider { path, .. } => {
                assert_eq!(path.control_points[1].position, Vec2::new(100.0, 50.0));
            }
            _ => panic!("expected slider"),
        }
    }

    /// `ModEasy` halves CS/AR/HP, `OsuModEasy` additionally halves OD.
    #[test]
    fn easy_halves_all_difficulty_values() {
        let d = apply_difficulty_mods(
            Difficulty { hp: 6.0, cs: 5.0, od: 8.0, ar: 9.0, ..Difficulty::default() },
            false,
            true,
        );
        assert_eq!(d.cs, 2.5);
        assert_eq!(d.ar, 4.5);
        assert_eq!(d.hp, 3.0);
        assert_eq!(d.od, 4.0);
    }

    /// Port of osu!lazer `LegacyBeatmapDecoderTest.TestDecodeBeatmapComboOffsetsOsu`
    /// (`hitobject-combo-offset.osu`).
    #[test]
    fn combo_indices_match_lazer_hitobject_combo_offset_fixture() {
        let osu = "\
osu file format v14
[HitObjects]
255,193,1000,49,0,0:0:0:0:
256,192,2000,12,0,2000,0:0:0:0:
255,193,3000,1,0,0:0:0:0:
256,192,4000,8,0,5000,0:0:0:0:
255,193,6000,1,0,0:0:0:0:
256,192,7000,8,0,8000,0:0:0:0:
255,193,9000,5,0,0:0:0:0:
256,192,10000,28,0,11000,0:0:0:0:
255,193,12000,53,0,0:0:0:0:
256,192,13000,44,0,14000,0:0:0:0:
256,192,15000,8,0,16000,0:0:0:0:
255,193,17000,1,0,0:0:0:0:
";
        let map = crate::beatmap::decode(osu).unwrap();
        let processed = process(&map, map.difficulty, false, false);
        let with_offsets: Vec<(usize, u32)> = [0, 2, 4, 6, 8, 11]
            .into_iter()
            .map(|i| (i, processed.objects[i].combo_index_with_offsets))
            .collect();
        assert_eq!(with_offsets, vec![(0, 1), (2, 2), (4, 3), (6, 4), (8, 8), (11, 9)]);

        let without_offsets: Vec<(usize, u32)> = [0, 2, 4, 6, 8, 11]
            .into_iter()
            .map(|i| (i, processed.objects[i].combo_index))
            .collect();
        assert_eq!(without_offsets, vec![(0, 1), (2, 2), (4, 3), (6, 4), (8, 5), (11, 6)]);
    }

    /// Port of osu!lazer `LegacyBeatmapDecoderTest.TestSpinnerNewComboBetweenObjects`
    /// (`spinner-between-objects.osu`).
    #[test]
    fn combo_indices_match_lazer_spinner_between_objects_fixture() {
        let osu = "\
osu file format v14
[General]
Mode: 0
[TimingPoints]
0,571.428571428571,4,2,1,5,1,0
[HitObjects]
104,95,0,5,0,0:0:0:0:
256,192,1000,12,0,2000,0:0:0:0:
178,171,3000,5,0,0:0:0:0:
178,171,4000,1,0,0:0:0:0:
256,192,5000,12,0,6000,0:0:0:0:
178,171,7000,5,0,0:0:0:0:
178,171,8000,1,0,0:0:0:0:
256,192,9000,8,0,10000,0:0:0:0:
178,171,11000,5,0,0:0:0:0:
178,171,12000,1,0,0:0:0:0:
256,192,13000,8,0,14000,0:0:0:0:
178,171,15000,1,0,0:0:0:0:
178,171,16000,5,0,0:0:0:0:
256,192,17000,8,0,18000,0:0:0:0:
178,171,19000,1,0,0:0:0:0:
178,171,20000,5,0,0:0:0:0:
256,192,21000,12,0,22000,0:0:0:0:
178,171,23000,1,0,0:0:0:0:
";
        let map = crate::beatmap::decode(osu).unwrap();
        let processed = process(&map, map.difficulty, false, false);
        let expected = vec![
            (0, 1), (2, 2), (3, 2), (5, 3), (6, 3), (8, 4),
            (9, 4), (11, 5), (12, 6), (14, 7), (15, 8), (17, 9),
        ];
        let actual: Vec<(usize, u32)> = expected
            .iter()
            .map(|&(i, _)| (i, processed.objects[i].combo_index_with_offsets))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn oversized_slider_drop_keeps_combo_offsets_breaks_and_source_indices_aligned() {
        let osu = "\
osu file format v14
[Events]
2,1500,2500
[TimingPoints]
0,500,4,1,0,100,1,0
[HitObjects]
100,100,1000,1,1,0:0:0:0:
150,100,2600,2,2,L|250:100,1,200000,0|0,0:0|0:0,0:0:0:0:
200,100,3000,1,4,0:0:0:0:
300,100,4000,21,8,0:0:0:0:
400,100,5000,2,2,L|500:100,1,300000,0|0,0:0|0:0,0:0:0:0:
500,100,6000,37,2,0:0:0:0:
";
        let map = crate::beatmap::decode(osu).unwrap();
        // Raw decode keeps all 6 objects for Aspire geometry compatibility.
        assert_eq!(map.objects.len(), 6);
        assert_eq!(map.sample_data.objects.len(), 6);

        let processed = process(&map, map.difficulty, false, false);
        assert_eq!(processed.objects.len(), 4);
        assert_eq!(
            processed.objects.iter().map(|o| o.source_index).collect::<Vec<_>>(),
            vec![0, 2, 3, 5]
        );
        // Oversized slider at 2600 was dropped, so break [1500, 2500] still forces NC on object at 3000.
        assert!(processed.objects[1].new_combo);
        // Combo offsets stay aligned to surviving objects:
        // obj0 (1000, NC): idx=1, off=1
        // obj1 (3000, break NC): idx=2, off=2
        // obj2 (4000, NC + offset 1): idx=3, off=4
        // obj3 (6000, NC + offset 2): idx=4, off=7
        assert_eq!(processed.objects[0].combo_index_with_offsets, 1);
        assert_eq!(processed.objects[1].combo_index_with_offsets, 2);
        assert_eq!(processed.objects[2].combo_index_with_offsets, 4);
        assert_eq!(processed.objects[3].combo_index_with_offsets, 7);
    }

    #[test]
    fn slider_velocity_uses_f64_slider_multiplier() {
        let osu = "\
osu file format v14
[General]
Mode: 0
[Difficulty]
HPDrainRate:5
CircleSize:4
OverallDifficulty:8
ApproachRate:9
SliderMultiplier:2.1
SliderTickRate:1
[TimingPoints]
0,285.714285714286,4,1,0,100,1,0
1000,-166.666666666667,4,1,0,100,0,0
[HitObjects]
100,100,2000,2,0,L|320:100,1,220.499993270874,0|0,0:0|0:0,0:0:0:0:
";
        let map = crate::beatmap::decode(osu).unwrap();
        let processed = process(&map, map.difficulty, false, false);
        let velocity = match &processed.objects[0].kind {
            ProcKind::Slider { velocity, .. } => *velocity,
            _ => panic!("expected slider"),
        };
        let expected = (100.0 * 2.1) / (285.714285714286 * (166.66667f32 as f64 / 100.0));
        assert!((velocity - expected).abs() < 1e-15, "velocity={velocity} expected={expected}");
        assert!(220.499993270874 / velocity <= 500.0);
    }

    #[test]
    fn slider_exposes_tick_distance_for_modern_legacy_and_nan() {
        let make_map = |ver: i32, tp_extra: &str| {
            format!(
                "osu file format v{ver}\n\
                 [General]\nMode: 0\n\
                 [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:2\n\
                 [TimingPoints]\n0,500,4,1,0,100,1,0\n{tp_extra}\
                 [HitObjects]\n100,100,2000,2,0,L|400:100,1,300,0|0,0:0|0:0,0:0:0:0:\n"
            )
        };

        // v14 with SV=2.0 (-50): scoring_distance = velocity * beat_length = (100*1.4/250)*500 = 280, tick_distance = 140.
        let m14 = crate::beatmap::decode(&make_map(14, "1000,-50,4,1,0,100,0,0\n")).unwrap();
        let p14 = process(&m14, m14.difficulty, false, false);
        let td14 = match &p14.objects[0].kind {
            ProcKind::Slider { tick_distance, .. } => *tick_distance,
            _ => panic!("expected slider"),
        };
        assert!((td14 - 140.0).abs() < 1e-9, "td14={td14}");

        // v7 (< 8) with SV=2.0: tick_distance multiplied by 1/SV -> 70.
        let m7 = crate::beatmap::decode(&make_map(7, "1000,-50,4,1,0,100,0,0\n")).unwrap();
        let p7 = process(&m7, m7.difficulty, false, false);
        let td7 = match &p7.objects[0].kind {
            ProcKind::Slider { tick_distance, .. } => *tick_distance,
            _ => panic!("expected slider"),
        };
        assert!((td7 - 70.0).abs() < 1e-9, "td7={td7}");

        // Inherited NaN beat length -> generate_ticks = false -> f64::INFINITY.
        let mnan = crate::beatmap::decode(&make_map(14, "1500,NaN,4,1,0,100,0,0\n")).unwrap();
        let pnan = process(&mnan, mnan.difficulty, false, false);
        let td_nan = match &pnan.objects[0].kind {
            ProcKind::Slider { tick_distance, .. } => *tick_distance,
            _ => panic!("expected slider"),
        };
        assert!(td_nan.is_infinite(), "td_nan={td_nan}");
    }
}
