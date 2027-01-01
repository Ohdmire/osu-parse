//! 从谱面目录加载 storyboard:所选难度 `.osu` 的 `[Events]` 在前、谱组共用
//! `.osb` 在后合并(与 osu! 稳定版一致),素材根目录为谱面所在目录。

use crate::storyboard::{model::Storyboard, parser};
use std::path::{Path, PathBuf};

/// 加载结果:合并后的 storyboard + 素材根目录。
pub struct LoadedStoryboard {
    pub story: Storyboard,
    pub root: PathBuf,
}

/// 解析谱面的 storyboard。无 `.osb` 时只用 `.osu` 自身的 Events;
/// 两者都空(或文件不可读)返回 `None`。
///
/// `strip_background`:剔除旧版背景行生成的常驻精灵(`always_visible`)。
/// 嵌入宿主(osu-replay-render)自己绘制谱面背景图,置 true 避免同一张
/// 背景被宿主和 storyboard 各画一遍;独立播放器置 false 保留背景。
pub fn load_beatmap(map_path: &Path, strip_background: bool) -> Option<LoadedStoryboard> {
    let root = map_path
        .parent()
        .map(|p| p.to_path_buf())
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new(".").to_path_buf());

    let osu_text = std::fs::read_to_string(map_path).ok()?;

    // 谱组共用 .osb：优先匹配 lazer `getMainStoryboardFilename`
    // (`{Artist} - {Title} ({Creator}).osb`)，未找到时回退到目录内字母序首个 .osb。
    let expected_osb = expected_main_osb_filename(&osu_text);
    let osb_paths: Vec<PathBuf> = std::fs::read_dir(&root)
        .ok()
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("osb"))
                        .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();

    let chosen_osb = expected_osb
        .as_deref()
        .and_then(|exp| {
            osb_paths.iter().find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(exp))
            })
        })
        .cloned()
        .or_else(|| osb_paths.into_iter().min_by(|a, b| a.file_name().cmp(&b.file_name())));

    let shared = chosen_osb.and_then(|p| std::fs::read_to_string(p).ok());

    let story = load_from_texts(&osu_text, shared.as_deref(), strip_background)?;
    Some(LoadedStoryboard { story, root })
}

/// 从已读入的 `.osu` / `.osb` 文本合并 storyboard —— 零拷贝宿主用
/// (osu!lazer 内容寻址库等没有真实谱面目录的场景,文件内容由宿主提供,
/// 不落地复制)。合并与剔除规则与 [`load_beatmap`] 完全一致;两者都空
/// 返回 `None`。`osb_text` 为 `None` 时只用 `.osu` 自身的 Events。
pub fn load_from_texts(osu_text: &str, osb_text: Option<&str>, strip_background: bool) -> Option<Storyboard> {
    let mut variables = Vec::new();
    let mut version: i32 = 14;
    let mut story = parser::parse_with_state(osu_text, &mut variables, &mut version).ok()?;

    if let Some(text) = osb_text {
        // 稳定版中谱面背景图由 .osb 接管:编辑器把背景写成 .osb 首个精灵并用
        // F,0,0,,0 隐藏,合并时跳过 .osu 的旧版背景行。
        if strip_background {
            story.elements.retain(|e| !e.sprite().always_visible);
        }
        if let Ok(mut shared_story) = parser::parse_with_state(text, &mut variables, &mut version) {
            let offset = story
                .elements
                .iter()
                .map(|e| e.sprite().order)
                .chain(story.videos.iter().map(|v| v.order))
                .max()
                .map_or(0, |m| m + 1);
            for el in &mut shared_story.elements {
                el.sprite_mut().order += offset;
            }
            for v in &mut shared_story.videos {
                v.order += offset;
            }
            story.elements.extend(shared_story.elements);
            story.videos.extend(shared_story.videos);
            story.samples.extend(shared_story.samples);
            if story.widescreen.is_none() {
                story.widescreen = shared_story.widescreen;
            }
            story.use_skin_sprites |= shared_story.use_skin_sprites;
        }
    }

    // 背景行剔除后可能再无元素(纯背景图谱面)——但视频元素仍值得返回
    //(lazer 的 storyboard 含 Video 层;谱面可以只有视频没有精灵)。
    if strip_background {
        story.elements.retain(|e| !e.sprite().always_visible);
    }
    if story.elements.is_empty() && story.videos.is_empty() && story.samples.is_empty() {
        return None;
    }
    Some(story)
}

/// 对应 lazer `WorkingBeatmapCache.getMainStoryboardFilename`：
/// `(Artist.len > 0 ? "{Artist} - {Title}" : AudioFileStem) + (Creator.len > 0 ? " ({Creator})" : "") + ".osb"`，
/// 并剔除非法文件名字符。
fn expected_main_osb_filename(osu_text: &str) -> Option<String> {
    let mut section = "";
    let mut artist = String::new();
    let mut title = String::new();
    let mut creator = String::new();
    let mut audio_file = String::new();

    for raw in osu_text.strip_prefix('\u{feff}').unwrap_or(osu_text).lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed;
            continue;
        }
        if section.eq_ignore_ascii_case("[General]") {
            if let Some((k, v)) = trimmed.split_once(':') {
                if k.trim().eq_ignore_ascii_case("AudioFilename") {
                    audio_file = v.trim().to_string();
                }
            }
        } else if section.eq_ignore_ascii_case("[Metadata]") {
            if let Some((k, v)) = trimmed.split_once(':') {
                match k.trim() {
                    k if k.eq_ignore_ascii_case("Artist") => artist = v.trim().to_string(),
                    k if k.eq_ignore_ascii_case("Title") => title = v.trim().to_string(),
                    k if k.eq_ignore_ascii_case("Creator") => creator = v.trim().to_string(),
                    _ => {}
                }
            }
        }
    }

    let base = if !artist.is_empty() {
        format!("{artist} - {title}")
    } else {
        let stem = Path::new(&audio_file)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if stem.is_empty() {
            return None;
        }
        stem.to_string()
    };

    let full = if !creator.is_empty() {
        format!("{base} ({creator}).osb")
    } else {
        format!("{base}.osb")
    };
    Some(sanitize_filename(&full))
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .filter(|&c| (c as u32) >= 0x20 && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storyboard::timeline::CompiledStoryboard;

    #[test]
    fn omitted_widescreen_defaults_to_false_on_compile() {
        let osu = "[General]\nAudioFilename: a.mp3\n[Events]\nSprite,Background,Centre,\"a.png\",320,240\n F,0,0,100,1\n";
        let story = load_from_texts(osu, None, false).unwrap();
        assert_eq!(story.widescreen, None);
        let compiled = CompiledStoryboard::compile(story);
        assert!(!compiled.widescreen);
    }

    #[test]
    fn osu_variables_apply_inside_shared_osb() {
        let osu = "[Variables]\n$img=sb/shared.png\n[Events]\n";
        let osb = "[Events]\nSprite,Background,Centre,\"$img\",320,240\n F,0,0,100,1\n";
        let story = load_from_texts(osu, Some(osb), false).unwrap();
        assert_eq!(story.elements[0].sprite().path, "sb/shared.png");
    }

    #[test]
    fn load_beatmap_prefers_matching_main_osb_filename() {
        let dir = std::env::temp_dir().join(format!("osu_parse_loader_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let osu_path = dir.join("map.osu");
        std::fs::write(
            &osu_path,
            "[General]\nAudioFilename: audio.mp3\n\
             [Metadata]\nTitle: Song\nArtist: Composer\nCreator: Mapper\n\
             [Events]\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("aaa_other.osb"),
            "[Events]\nSprite,Background,Centre,\"wrong.png\",320,240\n F,0,0,100,1\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("Composer - Song (Mapper).osb"),
            "[Events]\nSprite,Background,Centre,\"right.png\",320,240\n F,0,0,100,1\n",
        )
        .unwrap();

        let loaded = load_beatmap(&osu_path, true).unwrap();
        assert_eq!(loaded.story.elements[0].sprite().path, "right.png");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn osu_format_version_propagates_to_shared_osb_animations() {
        let osu = "osu file format v5\n[General]\nAudioFilename: a.mp3\n[Events]\n";
        let osb = "[Events]\nAnimation,Background,Centre,\"a.png\",320,240,4,100,LoopForever\n F,0,0,1000,1\n";
        let story = load_from_texts(osu, Some(osb), false).unwrap();
        let crate::storyboard::model::Element::Animation(a) = &story.elements[0] else {
            panic!("expected animation");
        };
        let expected = (0.015f64 * 100.0).round_ties_even() * 1.186 * (1000.0 / 60.0f32 as f64);
        assert!((a.frame_delay - expected).abs() < 1e-6, "got {}, expected {expected}", a.frame_delay);
    }

    #[test]
    fn sample_only_storyboard_loads() {
        let story = load_from_texts(
            "[Events]\n0,0,\"bg.jpg\",0,0\nSample,1000,0,\"voice.wav\",100\n",
            None,
            true,
        )
        .expect("sample-only storyboard should load");
        assert!(story.elements.is_empty());
        assert!(story.videos.is_empty());
        assert_eq!(story.samples.len(), 1);
        assert_eq!(story.samples[0].path, "voice.wav");
    }
}
