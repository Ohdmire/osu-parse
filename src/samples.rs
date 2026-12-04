//! `.osu` sample-side data: per-timing-point sample banks/volumes and
//! per-hitobject hitSample/edgeSets overrides, mirroring lazer's
//! `ConvertHitObjectParser` sample bank reading (`readCustomSampleBanks`).
//!
//! This is the data half of hitsound synthesis; the playback/resolution
//! rules (leniency offsets, node samples, volumes) live with the audio
//! consumer.

/// `LegacySampleBank`: the three sample banks a point or object can select.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SampleBank {
    Normal,
    Soft,
    Drum,
}

impl SampleBank {
    /// `(LegacySampleBank)int`; 0 (None) and invalid values mean "not
    /// specified" for object-level banks, and Normal for timing points.
    pub fn from_legacy(v: i64) -> Option<SampleBank> {
        match v {
            1 => Some(SampleBank::Normal),
            2 => Some(SampleBank::Soft),
            3 => Some(SampleBank::Drum),
            _ => None,
        }
    }

    /// Bank directory name in a skin (`normal/`, `soft/`, `drum/`).
    pub fn as_str(self) -> &'static str {
        match self {
            SampleBank::Normal => "normal",
            SampleBank::Soft => "soft",
            SampleBank::Drum => "drum",
        }
    }
}

/// A timing point's sample settings (`LegacySampleControlPoint`).
#[derive(Clone, Copy, Debug)]
pub struct SamplePoint {
    pub time: f64,
    pub bank: SampleBank,
    /// Custom sample bank index (`sampleIndex`, the line's 5th field).
    /// ≥1 opts the point's objects into the beatmap's own sample files;
    /// ≥2 adds the numeric suffix to lookups (`normal-hitnormal2`).
    pub custom_index: i32,
    /// 0-100.
    pub volume: i32,
}

/// `ConvertHitObjectParser.SampleBankInfo`: banks/volume read from a
/// hitobject's trailing hitSample (or a slider's edgeSets entry).
#[derive(Clone, Default, Debug)]
pub struct SampleBankInfo {
    /// Bank for hitnormal; `None` = inherit from the control point.
    pub normal: Option<SampleBank>,
    /// Bank for additions; `None` = same as `normal`.
    pub additions: Option<SampleBank>,
    /// Custom sample bank index (`customIndex`, the hitSample's 3rd
    /// field); 0 = inherit from the control point.
    pub custom_index: i32,
    /// 0-100; 0 = inherit from the control point.
    pub volume: i32,
    /// Explicit sample filename (the hitSample's 5th field): replaces the
    /// hitnormal slot with this beatmap-local file (`FileHitSampleInfo`).
    pub filename: Option<String>,
}

/// Sample-side view of one hit object.
#[derive(Default)]
pub struct SampleObject {
    pub start_time: f64,
    /// Circle: start time; spinner: end time; slider: unused (node sample
    /// points are resolved from the processed object's duration).
    pub end_time: f64,
    /// Slider only: the .osu repeat field (span count).
    pub span_count: usize,
    /// HitSound bitmask: 2 whistle, 4 finish, 8 clap.
    pub sound_type: u8,
    pub bank: SampleBankInfo,
    /// Per-node (head, repeats..., tail) sound types / banks.
    pub node_types: Vec<u8>,
    pub node_banks: Vec<SampleBankInfo>,
}

/// Everything the .osu says about samples: one point per `[TimingPoints]`
/// line plus one entry per hit object, sorted to line up with the decoded
/// beatmap's objects.
#[derive(Default)]
pub struct SampleData {
    pub points: Vec<SamplePoint>,
    pub objects: Vec<SampleObject>,
}

/// `readCustomSampleBanks`. `banks_only` mirrors the slider object-level
/// call, where the trailing hitSample contributes banks only (lazer
/// returns before the customIndex/volume/filename fields).
fn read_custom_sample_banks(s: &str, info: &mut SampleBankInfo, banks_only: bool) {
    let split: Vec<&str> = s.split(':').collect();
    let parse = |v: Option<&&str>| -> i64 {
        v.and_then(|s| s.trim().parse::<i64>().ok()).unwrap_or(0)
    };
    info.normal = SampleBank::from_legacy(parse(split.first()));
    let add = SampleBank::from_legacy(parse(split.get(1)));
    info.additions = add.or(info.normal);
    if banks_only {
        return;
    }
    if split.len() > 2 {
        info.custom_index = parse(split.get(2)).clamp(0, i32::MAX as i64) as i32;
    }
    if split.len() > 3 {
        info.volume = parse(split.get(3)).max(0) as i32;
    }
    if split.len() > 4 {
        let file = split[4].trim();
        if !file.is_empty() {
            info.filename = Some(file.to_string());
        }
    }
}

/// Parse the sample-side data out of a `.osu` file's raw text. Applies the
/// same pre-v5 `+24ms` offset as [`crate::beatmap::decode`] so `points` and
/// `objects` align with decoded hit object times, sorts `[TimingPoints]` by
/// time with same-time inherited points overriding uninherited ones (matching
/// `LegacyBeatmapDecoder.cs`), and maps explicit `sampleSet = 0` to `Normal`.
pub fn parse(content: &str) -> SampleData {
    let mut default_bank = SampleBank::Normal;
    let mut default_volume = 100i32;
    let mut raw_points: Vec<(SamplePoint, bool)> = Vec::new();
    let mut objects: Vec<SampleObject> = Vec::new();
    let mut section = "";

    let format_version: i32 = content
        .lines()
        .find_map(|l| {
            let l = l.trim().trim_start_matches('\u{feff}');
            l.strip_prefix("osu file format v")
                .and_then(|v| v.trim().parse::<i32>().ok())
        })
        .unwrap_or(14);
    let offset = if format_version < 5 { crate::beatmap::EARLY_VERSION_TIMING_OFFSET } else { 0.0 };

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = &line[1..line.len() - 1];
            continue;
        }

        match section {
            "General" => {
                let mut pair = line.splitn(2, ':');
                let key = pair.next().unwrap_or("").trim();
                let value = pair.next().unwrap_or("").trim();
                match key {
                    "SampleSet" => {
                        default_bank = match value.to_ascii_lowercase().as_str() {
                            "soft" => SampleBank::Soft,
                            "drum" => SampleBank::Drum,
                            _ => SampleBank::Normal, // normal + none + numeric 0
                        };
                    }
                    "SampleVolume" => {
                        default_volume = value.trim().parse().unwrap_or(default_volume);
                    }
                    _ => {}
                }
            }
            "TimingPoints" => {
                let split: Vec<&str> = line.split(',').collect();
                let time = split.first().and_then(|s| s.trim().parse::<f64>().ok());
                let Some(time) = time else { continue };
                let time = time + offset;
                let beat_len = split.get(1).and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0);
                // `LegacyBeatmapDecoder.cs`: uninherited field (index 6) wins when
                // present; when omitted (old format), negative beatLength = inherited.
                let inherited = match split.get(6).and_then(|s| s.trim().parse::<i64>().ok()) {
                    Some(u) => u == 0,
                    None => beat_len < 0.0,
                };
                // Field 4 (`sampleSet`): omitted falls back to `[General] SampleSet`;
                // explicit `0` (`LegacySampleBank.None`) resolves to `Normal`
                // (`LegacyBeatmapDecoder.cs:501-528`).
                let bank = match split.get(3).and_then(|s| s.trim().parse::<i64>().ok()) {
                    Some(v) => SampleBank::from_legacy(v).unwrap_or(SampleBank::Normal),
                    None => default_bank,
                };
                let volume = split
                    .get(5)
                    .and_then(|s| s.trim().parse::<i64>().ok())
                    .unwrap_or(default_volume as i64)
                    .clamp(0, 100) as i32;
                let custom_index = split
                    .get(4)
                    .and_then(|s| s.trim().parse::<i64>().ok())
                    .unwrap_or(0)
                    .clamp(0, i32::MAX as i64) as i32;
                let point = SamplePoint { time, bank, custom_index, volume };
                raw_points.push((point, inherited));
            }
            "HitObjects" => {
                let split: Vec<&str> = line.split(',').collect();
                if split.len() < 5 {
                    continue;
                }
                let start_time = split[2].trim().parse::<f64>().unwrap_or(0.0) + offset;
                let obj_type = split[3].trim().parse::<i64>().unwrap_or(0);
                let sound_type = split[4].trim().parse::<i64>().unwrap_or(0).max(0) as u8;
                let mut bank = SampleBankInfo::default();

                if obj_type & 1 != 0 {
                    // Circle: x,y,time,type,hitSound,hitSample
                    if let Some(s) = split.get(5) {
                        read_custom_sample_banks(s, &mut bank, false);
                    }
                    objects.push(SampleObject {
                        start_time,
                        end_time: start_time,
                        span_count: 0,
                        sound_type,
                        bank,
                        node_types: Vec::new(),
                        node_banks: Vec::new(),
                    });
                } else if obj_type & 2 != 0 {
                    // Slider: ...,path,repeats,pixelLength,edgeSounds,
                    // edgeSets,hitSample (hitSample is banks-only).
                    if let Some(s) = split.get(10) {
                        read_custom_sample_banks(s, &mut bank, true);
                    }
                    let span_count = split.get(5 + 1).and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(1);
                    let nodes = span_count + 1;
                    let mut node_banks = vec![bank.clone(); nodes];
                    if let Some(sets) = split.get(9).filter(|s| !s.is_empty()) {
                        for (i, set) in sets.split('|').enumerate() {
                            if i >= nodes {
                                break;
                            }
                            read_custom_sample_banks(set, &mut node_banks[i], false);
                        }
                    }
                    let mut node_types = vec![sound_type; nodes];
                    if let Some(adds) = split.get(8).filter(|s| !s.is_empty()) {
                        for (i, add) in adds.split('|').enumerate() {
                            if i >= nodes {
                                break;
                            }
                            if let Ok(v) = add.trim().parse::<i64>() {
                                node_types[i] = v.max(0) as u8;
                            }
                        }
                    }
                    objects.push(SampleObject {
                        start_time,
                        end_time: start_time,
                        span_count,
                        sound_type,
                        bank,
                        node_types,
                        node_banks,
                    });
                } else if obj_type & 8 != 0 {
                    // Spinner: x,y,time,type,hitSound,endTime,hitSample
                    let end_time = split
                        .get(5)
                        .and_then(|s| s.trim().parse::<f64>().ok())
                        .map(|t| t + offset)
                        .unwrap_or(start_time);
                    if let Some(s) = split.get(6) {
                        read_custom_sample_banks(s, &mut bank, false);
                    }
                    objects.push(SampleObject {
                        start_time,
                        end_time: end_time.max(start_time),
                        span_count: 0,
                        sound_type,
                        bank,
                        node_types: Vec::new(),
                        node_banks: Vec::new(),
                    });
                }
            }
            _ => {}
        }
    }

    // Sort timing points by (time, inherited) so `points` is monotonic for
    // binary search and same-time inherited lines always override uninherited
    // lines regardless of file order (preserving file order within same kind).
    raw_points.sort_by(|a, b| a.0.time.total_cmp(&b.0.time).then(a.1.cmp(&b.1)));
    let mut points: Vec<SamplePoint> = Vec::with_capacity(raw_points.len());
    for (pt, _) in raw_points {
        if points.last().is_some_and(|p| p.time == pt.time) {
            points.pop();
        }
        points.push(pt);
    }

    // Match the decoder's ordering so indices line up with the processed
    // objects: stable sort by start time.
    objects.sort_by(|a, b| a.start_time.total_cmp(&b.start_time));
    SampleData { points, objects }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_points_sorted_inherited_wins_and_explicit_zero_is_normal() {
        let map = "osu file format v14\n\
                   [General]\nSampleSet: Soft\n\
                   [TimingPoints]\n\
                   2000,500,4,0,0,70,1,0\n\
                   1000,-100,4,3,0,80,0,0\n\
                   1000,500,4,2,0,50,1,0\n";
        let d = parse(map);
        assert_eq!(d.points.len(), 2);
        // Sorted by time; at t=1000 inherited (Drum, 80) beats uninherited (Soft, 50)
        // even though uninherited appeared later in the file.
        assert_eq!(d.points[0].time, 1000.0);
        assert_eq!(d.points[0].bank, SampleBank::Drum);
        assert_eq!(d.points[0].volume, 80);
        // Explicit sampleSet = 0 resolves to Normal (not [General] SampleSet: Soft).
        assert_eq!(d.points[1].time, 2000.0);
        assert_eq!(d.points[1].bank, SampleBank::Normal);
    }

    #[test]
    fn pre_v5_applies_24ms_offset() {
        let map = "osu file format v4\n\
                   [TimingPoints]\n100,500,4,2,0,60,1,0\n\
                   [HitObjects]\n256,192,1000,1,0\n256,192,2000,8,0,3000\n";
        let d = parse(map);
        assert_eq!(d.points[0].time, 124.0);
        assert_eq!(d.objects[0].start_time, 1024.0);
        assert_eq!(d.objects[1].start_time, 2024.0);
        assert_eq!(d.objects[1].end_time, 3024.0);
    }
}
