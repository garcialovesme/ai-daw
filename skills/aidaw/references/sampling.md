# 域：采样与 warp（sampling）

让音频片段跟随速度、对齐节奏、变调、倒放、切片，或变成能弹的乐器。

| 工具 | 参数 | 说明 |
| --- | --- | --- |
| `analyze_sample` | `path` | 只读：时长、`bpm`（估计）、`loop_beats`（是整拍循环时的拍数）、敲击点（帧，最多列 256 个）。 |
| `set_clip_audio` | `track`,`clip`, 其余全部可选 | 片段的采样设置，见下表。省略 = 不变；一次调用 = 一个撤销步。 |
| `slice_clip` | `track`,`clip`, `at` / `grid` / `beats` 三选一 | 把时间线片段一次切成多段：`at="hits"`（敲击点）、`at="markers"`（warp 标记）、`grid=1`（每拍一刀）、`beats=[…]`（绝对拍）。 |
| `load_sampler` | `track`,`path` | 把文件装进轨道的采样器（换掉原乐器）。 |
| `clip_to_sampler` | `track`,`clip` | 音频片段 → 新的采样器轨道（每个切片一个琴键）+ 照原样演奏的 MIDI 片段。原片段不动；原片段还会响，要替换就静音或删掉它。 |

## `set_clip_audio` 的字段

| 字段 | 作用 |
| --- | --- |
| `warp` / `warp_bpm` | 跟随工程速度，**变速不变调**。`warp_bpm` 是**素材自己的**速度；只给 `warp=true` 时自动估计。 |
| `warp_mode` | `beats` 鼓、打击 · `tones` 人声、贝斯、单音旋律 · `texture` 铺底、噪声 · `re_pitch` 像唱机，音高随速度变（此时 `pitch_semitones` 无效）· `complex` 整首混音（最耗 CPU）。 |
| `quantize` | 把每个敲击点吸到这么多拍的网格（1 = 四分，0.25 = 十六分）。需要先开 warp。 |
| `markers` | 直接给 warp 标记 `[{frame, beat}]`（整体替换，空数组 = 清除）：把素材的某一帧钉在某一拍。 |
| `pitch_semitones` | 移调 -24..24，可带小数（0.5 = 50 音分），不改时长。 |
| `gain_db` / `fade_in` / `fade_out` | 片段音量；淡入淡出（**秒**）。 |
| `reverse` | 倒放。 |
| `repeat` | 素材播完从头重复，直到片段结束。先开它，再用 `resize_clip` 把片段拉长。Session 格子里改用 `session_update_clip(looped=…)`。 |

**要点**
- **loop 的速度不对**：`import_audio` 按原速导入，不会自动跟随。先 `analyze_sample` 看 `bpm`，再
  `set_clip_audio(warp=true)`；估计成一半或两倍时直接给正确的 `warp_bpm`。
  （`session_add_clip(path=…)` 会自动识别循环并开启 warp。）
- **别用 `set_clip_rate` 对速度**：那是改固定倍率，工程速度一变就又对不上。
- 改完采样设置，片段长度会跟着素材走（`repeat` 时不变）；返回值里的 `length` 与 `source` 是结果。
- 节奏松的鼓 loop：`warp=true, warp_mode="beats", quantize=0.25` 一次写完。
- 切片后重排：`slice_clip(at="hits")` 得到按时间排好的 `clips`，再用 `move_clip` / `remove_clip`。
  想用音符重新编鼓点，用 `clip_to_sampler` 更方便。

## 采样器

乐器 id 是 `sampler:<文件路径>`，**参数用 `set_params(track, params)` 改**：

| 参数 | 范围（缺省） | 说明 |
| --- | --- | --- |
| `mode` | 0 / 1 / 2 (0) | 0 按住才响 · 1 一次放完（鼓）· 2 切片，每个琴键一段 |
| `slices` | 0..64 (0) | 切片模式：0 = 按敲击点，其余 = 等分成这么多段 |
| `start` / `end` | 0..1 (0 / 1) | 只用素材的这一段（占全长的比例） |
| `loop` / `loopStart` | 0 / 1 (0) · 0..1 (0) | 按住时循环，以及循环起点 |
| `root` | 0..127 (60) | 哪个键播放原音高 |
| `transpose` / `detune` | ±48 半音 / ±50 音分 (0) | 移调 |
| `attack` / `decay` / `sustain` / `release` | 秒 / 秒 / 0..1 / 秒 (0 / 0.6 / 1 / 0.05) | 音量包络 |
| `cutoff` / `resonance` | 0..1 (1 / 0) | 低通滤波 |
| `velocity` | 0..1 (0.6) | 力度影响音量的程度 |
| `gain` | -36..24 dB (0) | 音量 |
| `voices` | 1..32 (16) | 复音数；1 = 单音 |
| `reverse` | 0 / 1 (0) | 倒放 |

- 切片模式**第一片在 MIDI 36**，往上每键一片。鼓循环用 `load_sampler` 会自动进入切片模式。
- 普通素材不知道音高时，先 `transcribe_audio` 或问用户，再把 `root` 设成原音，否则旋律会整体偏。
