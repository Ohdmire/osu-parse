# osu-parse

osu! 文件解析共享库：`.osu` 谱面、`.osb` 故事板、`.osr` 回放，全部为 osu!lazer 解码器的逐行对齐移植，供 [osu-replay-judge](https://github.com/Ohdmire/osu-replay-judge)、[osu-replay-render](https://github.com/Ohdmire/osu-replay-render) 与 [osu-storyboard-render](https://github.com/Ohdmire/osu-storyboard-render) 共用。

## 模块

| 模块 | 内容 |
|---|---|
| `beatmap` | `.osu` 全 section 解析（General / Editor / Metadata / Difficulty / TimingPoints / Colours / Events / HitObjects）、红绿点分离、难度控制点排序去重、AR 回落 OD、Kiai 时间段提取 |
| `storyboard` | `.osb` / `.osu [Events]` 解析（`parser` / `model`）、33 种缓动（`easing`）、独立 S/V 通道与循环展开求值（`timeline`）、`.osu` + 共用 `.osb` 合并加载（`loader`） |
| `replay` | `.osr` 二进制解析（`LegacyScoreDecoder`：.NET 字符串 / LZMA 帧 / 随机种子 / stable 帧修正） |
| `samples` | 采样侧数据：逐 timing point 的 bank/音量、物件 `hitSample` / `edgeSets` 覆盖 |
| `process` | 解码后处理（HR/EZ 难度 mod、新旧两版堆叠含 v<6 滑条终点对齐、嵌套物件生成） |
| `path` | `SliderPath` + `PathApproximator`（线性 / 完美圆 / 贝塞尔 / B-spline / Catmull） |
| `vec2` / `mods` | `f32` 向量（osuTK 语义）、legacy mod 位标志（含 `DT/NC/HT/HR/EZ/HD/FL/RX/AP/AT/SO/NF/SD/PF` 等） |

唯一外部依赖：`lzma-rs`（纯 Rust，用于 `.osr` 回放解压）。

## 用法

```rust
use osu_parse::{beatmap, replay, storyboard};

let map = beatmap::decode(&std::fs::read_to_string("map.osu")?)?;
// map.metadata.title / map.general.audio_filename / map.background
// map.objects / map.timing_points / map.kiai_ranges() / map.sample_data ...

let rep = replay::decode_file("replay.osr", map.version)?;

// storyboard：合并所选难度 Events 与同目录共享 .osb
let loaded = storyboard::loader::load_beatmap(std::path::Path::new("map.osu"), true);
```

## 测试

```sh
cargo test
```

包含 **77** 个单元测试，覆盖 `.osu` / `.osb` / `.osr` 解码、时间线与缓动求值、控制点排序继承以及新旧两版堆叠等后处理逻辑。
