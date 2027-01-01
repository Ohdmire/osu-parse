# osu-parse

osu! 文件解析共享库：`.osu` 谱面、`.osb` 故事板与 `.osr` 回放，供 [osu-replay-judge](https://github.com/Ohdmire/osu-replay-judge)、[osu-replay-render](https://github.com/Ohdmire/osu-replay-render) 与 [osu-storyboard-render](https://github.com/Ohdmire/osu-storyboard-render) 共用。

## 模块

| 模块 | 内容 |
|---|---|
| `clean_filename` | 路径分隔符标准化（折叠连续 `\` 并转为 `/`） |
| `beatmap` | `.osu` 全 section 解析（含 `Background` / `Colour` 关键字、红绿点分离、难度控制点排序去重、AR 回落 OD、Kiai 提取） |
| `storyboard` | `.osb` / `.osu [Events]` 解析（含嵌套 `L`/`T` 刷写、无钳制 `C` 染色、`Video` / `Sample`、33 种缓动、独立 S/V 通道与纯音效故事板加载） |
| `replay` | `.osr` 二进制解析（.NET 字符串 / LZMA 帧 / 随机种子 / stable 帧修正） |
| `samples` | 逐 timing point bank/音量与物件 `hitSample` / `edgeSets` 覆盖 |
| `process` | 解码后处理（HR/EZ 难度 mod、新旧版堆叠含 v<6 滑条终点对齐、嵌套物件生成） |
| `path` | `SliderPath` + `PathApproximator`（线性 / 完美圆 / 贝塞尔 / B-spline / Catmull） |
| `vec2` / `mods` | `f32` 向量与 legacy mod 位标志（`DT/NC/HT/HR/EZ/HD/FL/RX/AP/AT/SO/NF/SD/PF` 等） |

唯一外部依赖：`lzma-rs`。

## 用法

```rust
use osu_parse::{beatmap, replay, storyboard};

let map = beatmap::decode(&std::fs::read_to_string("map.osu")?)?;
let rep = replay::decode_file("replay.osr", map.version)?;
let loaded = storyboard::loader::load_beatmap(std::path::Path::new("map.osu"), true);
```

## 测试

```sh
cargo test
```

包含 **113** 个单元测试。

## 许可

[MIT](LICENSE)
