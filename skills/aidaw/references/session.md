# 域：Session 视图（session）

时间线旁边的**片段格子**：列 = 轨道，行 = 场景（scene）。每个格子放一个片段，随时启动、停止，
起点自动对齐到网格。适合试段落、即兴、先攒 loop 再排成整首曲子。

| 工具 | 参数 | 说明 |
| --- | --- | --- |
| `session_add_clip` | `track`,`scene`,`path?`,`from_clip?`,`from_track?`,`length?`,`name?`,`looped?` | 往格子里放片段。什么都不给 = 空 MIDI 片段（缺省一小节）；`path` = 音频文件；`from_clip` = 复制已有片段。格子里原有的片段会被替换（返回 `replaced_clip`）。 |
| `session_update_clip` | `track`,`scene`,`name?`,`looped?`,`to_track?`,`to_scene?` | 改名、循环 / 只放一遍、移到别的格子。 |
| `session_edit_scene` | `action`,`scene`,`name?` | `insert`（插入空行）/ `duplicate`（整行复制到下一行）/ `rename` / `remove`（连同片段）。 |
| `session_set_quantize` | `bars?`,`beats?` | 启动量化。缺省 1 小节；都不给 = 立即启动。 |
| `session_launch` | `scene?` 或 `tracks?` 或 `stop_all?` | 启动整个场景 / 只动列出的轨道（`{track, scene?}`，省略 `scene` = 停掉该轨）/ 全部停止。 |
| `session_back_to_arrangement` | `track?` | 让轨道放下 Session 片段，重新播放时间线。 |
| `session_to_arrangement` | `scene`,`track?`,`start`,`length?` | 把场景（或其中一轨）复制到时间线的 `start` 拍；给 `length` 时循环片段重复铺满、末尾裁齐。 |

**要点**
- **`scene` 从 0 数起**，界面上显示的行号是它 + 1。跟用户说话用界面行号或场景名。
- **格子里的片段就是普通片段**：返回的 `clip` id 可以直接交给 `add_notes` / `quantize_notes` /
  `get_clip_notes` / `resize_clip` / `set_clip_audio` / `remove_clip`。例外：`slice_clip` / `split_clip` /
  `move_clip` 只对时间线有意义；格子里要拆素材用 `clip_to_sampler`。
- 看现状：`get_project_overview` 的 `session`（启动量化、场景名、每个格子的片段）；
  看此刻在响什么：`get_levels` 每条轨道的 `session`（`playing` / `queued` / `stop_queued` / `progress`）。
- **一条轨道同时只响一个片段**。启动 Session 片段后，这条轨道的时间线内容会让位，直到
  `session_back_to_arrangement`。启动整个场景时，这一行没有片段的轨道会停下。
- `session_launch` 在没播放时会同时开始走带；`transport_stop` 停掉一切。
- 音频文件若是整拍循环，会自动跟随工程速度并循环；长录音按原速只放一遍。
- 启动、停止是现场动作，不写工程、不进撤销；其余工具每次调用是一个撤销步。
- **导出只看时间线**：`export_wav` / `export_stems` 不含格子里的片段，先 `session_to_arrangement`。
- 录音总是落在时间线上，不能直接录进格子；录完用 `session_add_clip(from_clip=...)` 放进去。

**从 loop 到整首曲子**
1. 每条轨道放几个格子：`session_add_clip` + `add_notes`，或直接 `path`。
2. 一行就是一个段落：`session_edit_scene(action="duplicate")` 复制后做变化，`rename` 成 Verse / Drop。
3. `session_launch(scene=0)` 试听，换场景比较。
4. 逐段铺到时间线：`session_to_arrangement(scene=0, start=0, length=32)`、
   `session_to_arrangement(scene=1, start=32, length=32)`……
5. `session_back_to_arrangement`，再听整首、写自动化、导出。
