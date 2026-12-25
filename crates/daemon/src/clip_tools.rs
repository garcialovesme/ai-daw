//! MCP tools for sampling and the Session View. Registered, like all others, in [`crate::mcp`].

use ai_daw_engine::model::{
    AudioSource, Clip, ClipId, LaunchQuantize, Project, Slot, SlotContent, Track, TrackId,
    WarpMarker,
};
use ai_daw_engine::tempo::TempoMap;
use ai_daw_engine::transients::transients;
use ai_daw_engine::warp::{
    passes, played, quantized_markers, reversed_source, warp_curve, with_markers, with_tempo,
    ClipTiming,
};
use ai_daw_engine::command::Command;
use ai_daw_engine::event::Actor;
use serde::Deserialize;
use serde_json::json;

use crate::commands;
use crate::mcp::tools::{clip_of, clip_summary, json_s, parse_word, track_or_err};
use crate::state::AppState;

/// 音频片段在一次调用里最多切成这么多段。
const MAX_SLICES: usize = 256;
/// `session_to_arrangement` 一次最多铺这么多片段。
const MAX_COPIES: usize = 1000;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct SamplePathArgs {
    /// 音频文件路径。
    path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct MarkerArgs {
    /// 素材帧（播放方向；倒放时从素材末尾数起）。
    frame: u64,
    /// 这一帧钉在素材自身时间轴的第几拍（只有相互之差有意义）。
    beat: f64,
}

/// `set_clip_audio` 的参数。省略的字段保持原样。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct ClipAudioArgs {
    /// 轨道 id。
    track: u64,
    /// 音频片段 id（时间线或 Session 格子里的都行）。
    clip: u64,
    /// `true` = 跟随工程速度（变速不变调），`false` = 按素材原速播放。
    #[serde(default)]
    warp: Option<bool>,
    /// 素材自身的速度（BPM，20..400）；给了就等于 `warp=true`。开启 warp 又不给时自动估计。
    #[serde(default)]
    warp_bpm: Option<f64>,
    /// 拉伸算法：`beats`（鼓/打击）/ `tones`（单音旋律、贝斯）/ `texture`（铺底、噪声）/ `re_pitch`（像唱机，速度和音高一起变）/ `complex`（整首混音，最耗 CPU）。
    #[serde(default)]
    warp_mode: Option<String>,
    /// 把素材里的每个敲击点吸附到这么多拍的网格（1 = 四分音符，0.25 = 十六分）。会重写 warp 标记。
    #[serde(default)]
    quantize: Option<f64>,
    /// 直接给出全部 warp 标记（整体替换；空数组 = 清除）。不能与 `quantize` 同用。
    #[serde(default)]
    markers: Option<Vec<MarkerArgs>>,
    /// 移调（半音，-24..24，可带小数），不改时长。
    #[serde(default)]
    pitch_semitones: Option<f64>,
    /// 片段音量（dB）。
    #[serde(default)]
    gain_db: Option<f64>,
    /// 倒放。
    #[serde(default)]
    reverse: Option<bool>,
    /// 素材播完后从头重复，直到片段结束（仅时间线；Session 格子用 `session_update_clip` 的 `looped`）。
    #[serde(default)]
    repeat: Option<bool>,
    /// 淡入（秒）。
    #[serde(default)]
    fade_in: Option<f64>,
    /// 淡出（秒）。
    #[serde(default)]
    fade_out: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct SliceClipArgs {
    /// 轨道 id。
    track: u64,
    /// 时间线上的片段 id。
    clip: u64,
    /// 切在哪里：`hits`（素材里的敲击点）/ `markers`（warp 标记）。
    #[serde(default)]
    at: Option<String>,
    /// 或者：每隔这么多拍切一刀（对齐到工程网格）。
    #[serde(default)]
    grid: Option<f64>,
    /// 或者：直接给出切点（工程的绝对拍）。
    #[serde(default)]
    beats: Option<Vec<f64>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct AudioClipRefArgs {
    /// 轨道 id。
    track: u64,
    /// 音频片段 id。
    clip: u64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct LoadSamplerArgs {
    /// 轨道 id；该轨原有的乐器会被换掉。
    track: u64,
    /// 音频文件路径。
    path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct SessionAddClipArgs {
    /// 轨道 id。
    track: u64,
    /// 场景（行），从 0 数起；界面上显示的行号是它 + 1。格子里已有的片段会被替换。
    scene: usize,
    /// 装入一个音频文件。
    #[serde(default)]
    path: Option<String>,
    /// 或者：复制一个已有片段（时间线或格子里的）。
    #[serde(default)]
    from_clip: Option<u64>,
    /// `from_clip` 所在的轨道；省略 = `track`。
    #[serde(default)]
    from_track: Option<u64>,
    /// 空 MIDI 片段的长度（拍）；省略 = 一小节。只在不给 `path` / `from_clip` 时有效。
    #[serde(default)]
    length: Option<f64>,
    /// 片段名。
    #[serde(default)]
    name: Option<String>,
    /// 循环播放（缺省 true；长录音缺省 false）。
    #[serde(default)]
    looped: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct SessionUpdateClipArgs {
    /// 轨道 id。
    track: u64,
    /// 场景（从 0 数起）。
    scene: usize,
    /// 新名字。
    #[serde(default)]
    name: Option<String>,
    /// 循环播放，还是只放一遍。
    #[serde(default)]
    looped: Option<bool>,
    /// 移到这条轨道。
    #[serde(default)]
    to_track: Option<u64>,
    /// 移到这个场景；目标格子里原有的片段会被替换。
    #[serde(default)]
    to_scene: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct SessionSceneArgs {
    /// `insert`（在 `scene` 处插入空行）/ `duplicate`（把这一行复制到下一行）/ `rename` / `remove`（连同其中的片段）。
    action: String,
    /// 场景（从 0 数起）。
    scene: usize,
    /// 场景名（`rename` 必填，`insert` 可选）。
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct SessionQuantizeArgs {
    /// 每几小节一个启动点（缺省设置是 1）。
    #[serde(default)]
    bars: Option<u8>,
    /// 或者：每几拍一个启动点（0.25 = 十六分）。两个都不给 = 立即启动。
    #[serde(default)]
    beats: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct LaunchItemArgs {
    /// 轨道 id。
    track: u64,
    /// 启动这个场景里的片段；省略 = 停掉这条轨道。
    #[serde(default)]
    scene: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct SessionLaunchArgs {
    /// 启动整个场景（从 0 数起）；这一行没有片段的轨道会停下。
    #[serde(default)]
    scene: Option<usize>,
    /// 或者：只动列出的这些轨道，其余照常。
    #[serde(default)]
    tracks: Option<Vec<LaunchItemArgs>>,
    /// 或者：停掉所有片段。
    #[serde(default)]
    stop_all: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct SessionBackArgs {
    /// 轨道 id；省略 = 全部轨道。
    #[serde(default)]
    track: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct SessionToArrangementArgs {
    /// 场景（从 0 数起）。
    scene: usize,
    /// 只取这条轨道；省略 = 整个场景。
    #[serde(default)]
    track: Option<u64>,
    /// 放到时间线的第几拍。
    start: f64,
    /// 占多少拍：循环的片段会重复铺满并在末尾裁齐。省略 = 每个片段放一遍。
    #[serde(default)]
    length: Option<f64>,
}

fn snapshot(state: &AppState) -> Project {
    state.engine.lock().unwrap().project().clone()
}

fn slot_or_err(project: &Project, track: u64, scene: usize) -> Result<&Slot, String> {
    let row = track_or_err(project, track)?;
    project.session.slot(row.id, scene).ok_or_else(|| {
        let filled: Vec<String> = project
            .session
            .slots
            .iter()
            .filter(|slot| slot.track == row.id)
            .map(|slot| slot.scene.to_string())
            .collect();
        format!(
            "轨道 {track} 的场景 {scene} 是空的（场景从 0 数起；这条轨道有片段的场景：{}）",
            if filled.is_empty() { "无".into() } else { filled.join("、") }
        )
    })
}

fn slot_summary(project: &Project, slot: &Slot) -> Result<serde_json::Value, String> {
    let mut summary = clip_summary(project, slot.track.0, slot.clip.id.0)?;
    summary["scene"] = json!(slot.scene);
    summary["name"] = json!(slot.name);
    summary["looped"] = json!(slot.looped);
    Ok(summary)
}

fn audio_of(clip: &Clip) -> Result<&AudioSource, String> {
    clip.audio.as_ref().ok_or_else(|| format!("片段 {} 不是音频片段", clip.id.0))
}

/// Where a clip starts, and the tempo it plays at: the launcher runs at the base tempo.
fn place_of(project: &Project, clip: &Clip, in_slot: bool) -> (f64, TempoMap) {
    let mut transport = project.transport.clone();
    if in_slot {
        transport.keyframes.clear();
    }
    (if in_slot { 0.0 } else { clip.start }, TempoMap::from_transport(&transport))
}

/// Hits in the part of the material that is played, in the direction of playback. The start of
/// that part always counts as one.
fn played_hits(source: &AudioSource, hits: &[u64], total: u64) -> Vec<u64> {
    let (offset, end) = played(source, total);
    let start = source.loop_frame.map_or(offset, |frame| frame.min(offset));
    let mut frames: Vec<u64> = hits.to_vec();
    if source.reverse {
        frames = frames.iter().rev().map(|frame| total.saturating_sub(*frame)).collect();
    }
    frames.retain(|frame| *frame > start && *frame + 1 < end);
    frames.insert(0, start);
    frames
}

pub(crate) fn analyze_sample(state: &AppState, args: SamplePathArgs) -> Result<String, String> {
    let audio = state.assets.load(&args.path)?;
    let tempo = snapshot(state).transport.tempo;
    let found = crate::samples::analyze(&args.path, &audio, tempo);
    json_s(&json!({
        "path": args.path,
        "seconds": found.frames as f64 / found.sample_rate,
        "sample_rate": found.sample_rate,
        "bpm": found.bpm,
        "loop_beats": found.beats,
        "hit_count": found.transients.len(),
        "hits": &found.transients[..found.transients.len().min(MAX_SLICES)],
    }))
}

pub(crate) fn set_clip_audio(
    state: &AppState,
    actor: &Actor,
    args: ClipAudioArgs,
) -> Result<String, String> {
    let project = snapshot(state);
    let clip = clip_of(&project, args.track, args.clip)?;
    let old = audio_of(&clip)?;
    let (track, id) = (TrackId(args.track), ClipId(args.clip));
    let in_slot = project.session.slot_of_clip(track, id).is_some();
    if in_slot && args.repeat.is_some() {
        return Err("Session 格子里的片段整体循环，请用 session_update_clip 的 looped".into());
    }
    if args.quantize.is_some() && args.markers.is_some() {
        return Err("quantize 与 markers 只能给一个".into());
    }
    let mode = parse_word("warp_mode", args.warp_mode)?;

    let audio = state.assets.load(&old.path)?;
    let (total, rate) = (audio.frames() as u64, audio.sample_rate);
    let (start, tempo) = place_of(&project, &clip, in_slot);

    let mut next = old.clone();
    next.warp_mode = mode.unwrap_or(next.warp_mode);
    next.pitch_semitones = args.pitch_semitones.unwrap_or(next.pitch_semitones);
    next.gain_db = args.gain_db.unwrap_or(next.gain_db);
    next.fade_in = args.fade_in.unwrap_or(next.fade_in);
    next.fade_out = args.fade_out.unwrap_or(next.fade_out);
    if let Some(repeat) = args.repeat {
        next.repeat = repeat;
        next.loop_frame = next.loop_frame.filter(|_| repeat);
    }
    match (args.warp, args.warp_bpm) {
        (Some(false), Some(_)) => return Err("warp=false 时不能给 warp_bpm".into()),
        (Some(false), None) => next.warp_bpm = None,
        (_, Some(bpm)) if !(20.0..=400.0).contains(&bpm) => {
            return Err(format!("warp_bpm 必须在 20..400 之间，收到 {bpm}"));
        }
        (_, Some(bpm)) => next = with_tempo(&next, bpm),
        (Some(true), None) if next.warp_bpm.is_none() => {
            let found = crate::samples::analyze(&next.path, &audio, project.transport.tempo).bpm;
            next = with_tempo(&next, found.unwrap_or(project.transport.tempo));
            next.markers.clear();
        }
        _ => {}
    }
    if old.warp_bpm.is_none() && next.warp_bpm.is_some() {
        next.rate = 1.0;
    }
    if args.reverse.is_some_and(|reverse| reverse != next.reverse) {
        next = reversed_source(&next, total, rate);
    }
    let given = args.markers.map(|markers| {
        let markers =
            markers.into_iter().map(|m| WarpMarker { frame: m.frame, beat: m.beat }).collect();
        AudioSource::normalize_markers(markers)
    });
    if given.is_some() || args.quantize.is_some() {
        let curve = warp_curve(&next, rate)
            .ok_or("先开启 warp（warp=true 或给出 warp_bpm），标记和量化才有意义")?;
        let markers = match (given, args.quantize) {
            (Some(markers), _) => markers,
            (None, Some(grid)) if grid.is_finite() && grid >= 1.0 / 32.0 => {
                let hits = played_hits(&next, &transients(&audio), total);
                let markers = quantized_markers(&hits, played(&next, total).1, &curve, grid, rate);
                if markers.len() < 3 {
                    return Err("素材里没有找到可以对齐的敲击点".into());
                }
                markers
            }
            _ => return Err("quantize 是网格的拍数，例如 0.25（最小 1/32）".into()),
        };
        next = with_markers(&next, markers, total, rate);
    }
    let next = next.normalize();

    // The clip ends with its material, unless that repeats; as in the sample editor.
    let end = played(&next, total).1;
    let pass = ClipTiming::new(&next, rate, start, &tempo).length_to(end as f64);
    let length = match (in_slot, next.repeat, old.repeat) {
        (false, true, _) => clip.length,
        (false, false, true) => clip.length.min(pass),
        _ => pass,
    };
    let mut commands = vec![Command::SetClipAudio { track, clip: id, audio: Some(next) }];
    if (length - clip.length).abs() > 1e-9 {
        commands.push(Command::ResizeClip { track, clip: id, length });
    }
    let (project, _) = commands::run_daemon(state, actor.clone(), commands);
    json_s(&clip_summary(&project, args.track, args.clip)?)
}

pub(crate) fn slice_clip(
    state: &AppState,
    actor: &Actor,
    args: SliceClipArgs,
) -> Result<String, String> {
    let project = snapshot(state);
    let clip = clip_of(&project, args.track, args.clip)?;
    let track = TrackId(args.track);
    if project.session.slot_of_clip(track, clip.id).is_some() {
        return Err("Session 格子里的片段不能切开；用 clip_to_sampler，或先放到时间线".into());
    }
    let end = clip.start + clip.length;
    let mut beats = match (args.at.as_deref(), args.grid, args.beats) {
        (None, None, Some(beats)) => beats,
        (None, Some(grid), None) if grid.is_finite() && grid >= 1.0 / 32.0 => {
            let first = (clip.start / grid).floor() + 1.0;
            (0..=MAX_SLICES).map(|i| (first + i as f64) * grid).collect()
        }
        (None, Some(_), None) => return Err("grid 是拍数，例如 1 或 0.25（最小 1/32）".into()),
        (Some(at @ ("hits" | "markers")), None, None) => {
            let source = audio_of(&clip)?;
            let audio = state.assets.load(&source.path)?;
            let (total, rate) = (audio.frames() as u64, audio.sample_rate);
            let frames: Vec<u64> = if at == "hits" {
                played_hits(source, &transients(&audio), total)
            } else {
                source.markers.iter().map(|marker| marker.frame).collect()
            };
            let (start, tempo) = place_of(&project, &clip, false);
            let last = played(source, total).1;
            passes(source, (last, rate), (start, end), &tempo)
                .iter()
                .flat_map(|pass| {
                    let beats = frames.iter().map(|frame| pass.timing.beat_at(*frame as f64));
                    beats.filter(|beat| (pass.from - 1e-6..pass.to - 1e-6).contains(beat))
                })
                .collect()
        }
        _ => return Err("at（hits / markers）、grid、beats 三选一".into()),
    };
    beats.retain(|beat| *beat > clip.start + 1e-3 && *beat < end - 1e-3);
    if beats.is_empty() {
        return Err("片段内部没有切点".into());
    }
    if beats.len() > MAX_SLICES {
        return Err(format!("切点太多（最多 {MAX_SLICES} 个），请换粗一点的网格"));
    }
    let before: Vec<ClipId> = track_or_err(&project, args.track)?.clips.iter().map(|c| c.id).collect();
    let (project, _) =
        commands::slice_clip_as(state, actor.clone(), args.track, args.clip, beats)?;
    let mut parts: Vec<&Clip> = track_or_err(&project, args.track)?
        .clips
        .iter()
        .filter(|c| c.id == clip.id || !before.contains(&c.id))
        .collect();
    parts.sort_by(|a, b| a.start.total_cmp(&b.start));
    let parts: Vec<_> = parts
        .iter()
        .map(|c| json!({ "clip": c.id.0, "start": c.start, "length": c.length }))
        .collect();
    json_s(&json!({ "track": args.track, "count": parts.len(), "clips": parts }))
}

fn sampler_track(track: &Track) -> serde_json::Value {
    json!({
        "track": track.id.0,
        "name": track.name,
        "instrument": track.instrument.as_ref().map(|i| json!({ "id": i.plugin_id, "params": i.params })),
    })
}

pub(crate) fn load_sampler(
    state: &AppState,
    actor: &Actor,
    args: LoadSamplerArgs,
) -> Result<String, String> {
    track_or_err(&snapshot(state), args.track)?;
    let project = commands::load_sampler_as(state, actor.clone(), args.track, &args.path)?;
    json_s(&sampler_track(track_or_err(&project, args.track)?))
}

pub(crate) fn clip_to_sampler(
    state: &AppState,
    actor: &Actor,
    args: AudioClipRefArgs,
) -> Result<String, String> {
    let before = snapshot(state);
    clip_of(&before, args.track, args.clip)?;
    let (track, clip) = (TrackId(args.track), ClipId(args.clip));
    let project = commands::clip_to_sampler_as(state, actor.clone(), track, clip)?;
    let added = project
        .tracks
        .iter()
        .find(|t| before.track(t.id).is_none())
        .ok_or("没有生成新轨道")?;
    let mut out = sampler_track(added);
    let in_slot = project.session.slots.iter().find(|slot| slot.track == added.id);
    if let Some(clip) = added.clips.first().or(in_slot.map(|slot| &slot.clip)) {
        out["clip"] = json!(clip.id.0);
        out["note_count"] = json!(clip.notes.len());
        out["scene"] = json!(in_slot.map(|slot| slot.scene));
    }
    json_s(&out)
}

/// The Session View as `get_project_overview` shows it.
pub(crate) fn session_overview(project: &Project) -> serde_json::Value {
    let session = &project.session;
    let mut slots: Vec<&Slot> = session.slots.iter().collect();
    slots.sort_by_key(|slot| (slot.scene, slot.track.0));
    json!({
        "launch_quantize": session.quantize,
        "scenes": session.scenes.iter().map(|scene| &scene.name).collect::<Vec<_>>(),
        "slots": slots.iter().map(|slot| json!({
            "track": slot.track.0,
            "scene": slot.scene,
            "clip": slot.clip.id.0,
            "name": slot.name,
            "kind": if slot.clip.is_audio() { "audio" } else { "midi" },
            "length": slot.clip.length,
            "notes": slot.clip.notes.len(),
            "looped": slot.looped,
        })).collect::<Vec<_>>(),
    })
}

fn check_scene(scene: usize) -> Result<(), String> {
    let max = ai_daw_engine::model::Session::MAX_SCENES;
    (scene < max).then_some(()).ok_or_else(|| format!("场景必须小于 {max}，收到 {scene}"))
}

pub(crate) fn session_add_clip(
    state: &AppState,
    actor: &Actor,
    args: SessionAddClipArgs,
) -> Result<String, String> {
    check_scene(args.scene)?;
    let project = snapshot(state);
    let track = track_or_err(&project, args.track)?.id;
    let replaced = project.session.slot(track, args.scene).map(|slot| slot.clip.id.0);
    let mut content = match (&args.path, args.from_clip) {
        (Some(_), Some(_)) => return Err("path 与 from_clip 只能给一个".into()),
        (Some(path), None) => commands::audio_slot(state, path)?,
        (None, Some(clip)) => {
            let from = args.from_track.unwrap_or(args.track);
            let clip = clip_of(&project, from, clip)?;
            let slot = project.session.slot_of_clip(TrackId(from), clip.id);
            SlotContent {
                name: slot.map(|slot| slot.name.clone()).unwrap_or_default(),
                looped: slot.is_none_or(|slot| slot.looped),
                clip: Clip { id: ClipId(0), ..clip },
            }
        }
        (None, None) => {
            let length = args.length.unwrap_or_else(|| project.transport.bar_beats());
            if !(length.is_finite() && length > 0.0) {
                return Err(format!("length 必须是正数（拍），收到 {length}"));
            }
            let clip = Clip { id: ClipId(0), start: 0.0, length, notes: vec![], audio: None };
            SlotContent { clip, name: String::new(), looped: true }
        }
    };
    content.name = args.name.unwrap_or(content.name);
    content.looped = args.looped.unwrap_or(content.looped);
    let command = Command::SetSlot { track, scene: args.scene, slot: Some(content) };
    let (project, _) = commands::run_daemon(state, actor.clone(), vec![command]);
    let mut out = slot_summary(&project, slot_or_err(&project, args.track, args.scene)?)?;
    out["replaced_clip"] = json!(replaced);
    json_s(&out)
}

pub(crate) fn session_update_clip(
    state: &AppState,
    actor: &Actor,
    args: SessionUpdateClipArgs,
) -> Result<String, String> {
    let project = snapshot(state);
    let slot = slot_or_err(&project, args.track, args.scene)?;
    let to = (args.to_track.unwrap_or(args.track), args.to_scene.unwrap_or(args.scene));
    track_or_err(&project, to.0)?;
    check_scene(to.1)?;
    let mut commands = Vec::new();
    if args.name.is_some() || args.looped.is_some() {
        let content = SlotContent {
            clip: slot.clip.clone(),
            name: args.name.unwrap_or_else(|| slot.name.clone()),
            looped: args.looped.unwrap_or(slot.looped),
        };
        commands.push(Command::SetSlot { track: slot.track, scene: slot.scene, slot: Some(content) });
    }
    if to != (args.track, args.scene) {
        commands.push(Command::MoveSlot {
            track: slot.track,
            scene: slot.scene,
            to_track: TrackId(to.0),
            to_scene: to.1,
        });
    }
    if commands.is_empty() {
        return Err("没有要改的：给 name、looped、to_track 或 to_scene".into());
    }
    let (project, _) = commands::run_daemon(state, actor.clone(), commands);
    json_s(&slot_summary(&project, slot_or_err(&project, to.0, to.1)?)?)
}

pub(crate) fn session_edit_scene(
    state: &AppState,
    actor: &Actor,
    args: SessionSceneArgs,
) -> Result<String, String> {
    check_scene(args.scene)?;
    let scene = args.scene;
    let project = snapshot(state);
    let commands = match args.action.as_str() {
        "insert" => {
            let name = args.name.map(|name| Command::RenameScene { scene, name });
            [Command::InsertScene { at: scene }].into_iter().chain(name).collect()
        }
        "duplicate" => {
            check_scene(scene + 1)?;
            let copies = project.session.slots.iter().filter(|slot| slot.scene == scene);
            let copies = copies.map(|slot| Command::SetSlot {
                track: slot.track,
                scene: scene + 1,
                slot: Some(SlotContent {
                    clip: slot.clip.clone(),
                    name: slot.name.clone(),
                    looped: slot.looped,
                }),
            });
            let name = args.name.map(|name| Command::RenameScene { scene: scene + 1, name });
            [Command::InsertScene { at: scene + 1 }].into_iter().chain(copies).chain(name).collect()
        }
        "rename" => {
            let name = args.name.ok_or("rename 必须给出 name")?;
            vec![Command::RenameScene { scene, name }]
        }
        "remove" => vec![Command::RemoveScene { at: scene }],
        other => {
            return Err(format!("未知 action「{other}」，只支持 insert / duplicate / rename / remove"))
        }
    };
    let (project, _) = commands::run_daemon(state, actor.clone(), commands);
    json_s(&session_overview(&project))
}

pub(crate) fn session_set_quantize(
    state: &AppState,
    actor: &Actor,
    args: SessionQuantizeArgs,
) -> Result<String, String> {
    let quantize = match (args.bars, args.beats) {
        (Some(_), Some(_)) => return Err("bars 与 beats 只能给一个".into()),
        (Some(bars), None) => LaunchQuantize::Bars(bars),
        (None, Some(beats)) => LaunchQuantize::Beats(beats),
        (None, None) => LaunchQuantize::None,
    };
    let command = Command::SetLaunchQuantize(quantize);
    let (project, _) = commands::run_daemon(state, actor.clone(), vec![command]);
    json_s(&json!({ "launch_quantize": project.session.quantize }))
}

/// The tracks a launch concerns, each with the clip to start or `None` to stop.
fn launch_items(
    project: &Project,
    args: &SessionLaunchArgs,
) -> Result<Vec<(u64, Option<u64>)>, String> {
    let clip_in = |track: TrackId, scene| project.session.slot(track, scene).map(|s| s.clip.id.0);
    match (args.scene, &args.tracks, args.stop_all) {
        (Some(scene), None, false) => {
            if !project.session.slots.iter().any(|slot| slot.scene == scene) {
                return Err(format!("场景 {scene} 里没有片段（场景从 0 数起）"));
            }
            Ok(project.tracks.iter().map(|t| (t.id.0, clip_in(t.id, scene))).collect())
        }
        (None, Some(items), false) if !items.is_empty() => items
            .iter()
            .map(|item| {
                track_or_err(project, item.track)?;
                let clip = match item.scene {
                    Some(scene) => Some(slot_or_err(project, item.track, scene)?.clip.id.0),
                    None => None,
                };
                Ok((item.track, clip))
            })
            .collect(),
        (None, None, true) => Ok(project.tracks.iter().map(|t| (t.id.0, None)).collect()),
        _ => Err("scene、tracks、stop_all 三选一".into()),
    }
}

pub(crate) fn session_launch(state: &AppState, args: SessionLaunchArgs) -> Result<String, String> {
    let items = launch_items(&snapshot(state), &args)?;
    commands::session_launch_impl(state, &items)?;
    let started: Vec<_> = items
        .iter()
        .filter_map(|(track, clip)| clip.map(|clip| json!({ "track": track, "clip": clip })))
        .collect();
    let stopped: Vec<u64> =
        items.iter().filter(|(_, clip)| clip.is_none()).map(|(track, _)| *track).collect();
    json_s(&json!({ "started": started, "stopped_tracks": stopped }))
}

pub(crate) fn session_back_to_arrangement(
    state: &AppState,
    args: SessionBackArgs,
) -> Result<String, String> {
    if let Some(track) = args.track {
        track_or_err(&snapshot(state), track)?;
    }
    commands::session_back_to_arrangement_impl(state, args.track)?;
    Ok("已回到时间线".into())
}

pub(crate) fn session_to_arrangement(
    state: &AppState,
    actor: &Actor,
    args: SessionToArrangementArgs,
) -> Result<String, String> {
    let project = snapshot(state);
    let slots: Vec<&Slot> = match args.track {
        Some(track) => vec![slot_or_err(&project, track, args.scene)?],
        None => project.session.slots.iter().filter(|slot| slot.scene == args.scene).collect(),
    };
    if slots.is_empty() {
        return Err(format!("场景 {} 里没有片段（场景从 0 数起）", args.scene));
    }
    if !(args.start.is_finite() && args.start >= 0.0) {
        return Err(format!("start 必须 ≥ 0（拍），收到 {}", args.start));
    }
    if args.length.is_some_and(|length| !(length.is_finite() && length > 0.0)) {
        return Err("length 必须是正数（拍）".into());
    }
    let mut commands = Vec::new();
    for slot in slots {
        let (track, clip) = (slot.track, &slot.clip);
        let mut at = 0.0;
        while args.length.map_or(at == 0.0, |length| at < length - 1e-6) {
            let left = args.length.map_or(clip.length, |length| clip.length.min(length - at));
            commands.push(timeline_copy(state, &project, track, clip, args.start + at, left)?);
            if commands.len() > MAX_COPIES {
                return Err(format!("一次最多铺 {MAX_COPIES} 个片段，请缩短 length"));
            }
            at += clip.length;
            if !slot.looped {
                break;
            }
        }
    }
    let count = commands.len();
    commands::run_daemon(state, actor.clone(), commands);
    json_s(&json!({ "added_clips": count, "scene": args.scene, "start": args.start }))
}

/// The command that puts the first `length` beats of a clip on the timeline.
fn timeline_copy(
    state: &AppState,
    project: &Project,
    track: TrackId,
    clip: &Clip,
    start: f64,
    length: f64,
) -> Result<Command, String> {
    let Some(source) = &clip.audio else {
        let mut notes = clip.notes.clone();
        notes.retain(|note| note.start < length);
        for note in &mut notes {
            note.duration = note.duration.min(length - note.start);
        }
        return Ok(Command::AddMidiClip { track, start, length, notes });
    };
    let mut source = source.clone();
    if length < clip.length - 1e-9 {
        // Cut the material as well, so that lengthening the clip later does not stretch it.
        let audio = state.assets.load(&source.path)?;
        let (offset, end) = played(&source, audio.frames() as u64);
        let tempo = TempoMap::from_transport(&project.transport);
        let timing = ClipTiming::new(&source, audio.sample_rate, start, &tempo);
        let last = timing.frame_at(start + length).round().max(0.0) as u64;
        source.offset_frames = offset;
        source.frames = Some(last.clamp((offset + 1).min(end), end) - offset);
    }
    Ok(Command::AddAudioClip { track, start, length, source })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const BEAT: usize = 24_000; // at 120 BPM and 48 kHz

    /// Two bars of clicks at 120 BPM, each a little late, in a file of their own.
    fn loop_file(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("aidaw-clip-tools-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}_120bpm.wav"));
        let samples: Vec<f32> = (0..8 * BEAT)
            .map(|i| {
                let late = if i / BEAT == 0 { 0 } else { 1_500 };
                let since = (i % BEAT) as i64 - late;
                if since < 0 {
                    return 0.0;
                }
                (0.7 * (since as f64 * 0.21).sin() * (-since as f64 / 800.0).exp()) as f32
            })
            .collect();
        crate::yue_transcribe::write_wav(&path, &samples, 1, 48_000.0).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn state() -> AppState {
        // Two empty tracks.
        let state = AppState::new("t");
        for track in snapshot(&state).tracks {
            commands::run_one(&state, Command::RemoveTrack(track.id));
        }
        for name in ["A", "B"] {
            commands::run_one(&state, Command::AddTrack { name: name.into() });
        }
        state
    }

    fn args<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).unwrap()
    }

    fn json(text: Result<String, String>) -> Value {
        serde_json::from_str(&text.unwrap()).unwrap()
    }

    const ME: Actor = Actor::Human;

    #[test]
    fn a_loop_goes_from_the_grid_to_the_timeline_and_into_a_sampler() {
        let state = state();
        let track = snapshot(&state).tracks[0].id.0;
        let path = loop_file("grid");

        let found = json(analyze_sample(&state, args(json!({ "path": path }))));
        assert_eq!(found["loop_beats"], 8.0);
        assert_eq!(found["hit_count"], 8);

        let slot = json(session_add_clip(
            &state,
            &ME,
            args(json!({ "track": track, "scene": 1, "path": path })),
        ));
        assert_eq!(slot["length"], 8.0);
        assert_eq!(slot["looped"], true);
        let clip = slot["clip"].as_u64().unwrap();

        // Quantizing puts every click on its beat.
        let set = args(json!({ "track": track, "clip": clip, "quantize": 1.0, "gain_db": -3.0 }));
        let done = json(set_clip_audio(&state, &ME, set));
        assert_eq!(done["source"]["gain_db"], -3.0);
        let beats: Vec<f64> = done["source"]["markers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|marker| marker["beat"].as_f64().unwrap())
            .collect();
        assert_eq!(beats, [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
        assert_eq!(done["length"], 8.0);

        // Twelve beats: once in full, and the first half again.
        let place = args(json!({ "scene": 1, "start": 4.0, "length": 12.0 }));
        assert_eq!(json(session_to_arrangement(&state, &ME, place))["added_clips"], 2);
        let project = snapshot(&state);
        let clips = &project.tracks[0].clips;
        assert_eq!(clips.len(), 2);
        assert!((clips[1].start + clips[1].length - 16.0).abs() < 1e-6);
        let half = clips[1].audio.as_ref().unwrap().frames.unwrap() as f64;
        // The fifth click is 1500 frames into its beat, and that is where its beat now begins.
        assert!((half - 97_500.0).abs() < 200.0, "{half}");

        let whole = clips[0].id.0;
        let cut = args(json!({ "track": track, "clip": whole, "at": "hits" }));
        let cut = json(slice_clip(&state, &ME, cut));
        assert_eq!(cut["count"], 8);
        assert!((cut["clips"][3]["start"].as_f64().unwrap() - 7.0).abs() < 1e-3, "{cut}");

        let rack = json(clip_to_sampler(&state, &ME, args(json!({ "track": track, "clip": clip }))));
        assert_eq!(rack["note_count"], 8);
        assert_eq!(rack["scene"], 1);
        assert_ne!(rack["track"], track);

        // Each of these was one step.
        for _ in 0..5 {
            assert!(state.engine.lock().unwrap().undo());
        }
        assert!(snapshot(&state).session.slots.is_empty());
    }

    #[test]
    fn reversing_twice_changes_nothing_and_warping_finds_the_tempo() {
        let state = state();
        let track = snapshot(&state).tracks[0].id.0;
        let source = AudioSource { path: loop_file("turn"), ..Default::default() };
        let clip = Command::AddAudioClip { track: TrackId(track), start: 0.0, length: 8.0, source };
        let clip = commands::run_one(&state, clip).tracks[0].clips[0].id.0;
        let mut set = |change: Value| {
            let mut all = json!({ "track": track, "clip": clip });
            all.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            set_clip_audio(&state, &ME, args(all))
        };
        assert!(set(json!({ "quantize": 1.0 })).is_err(), "nothing to pin without warping");
        let warped = json(set(json!({ "warp": true, "warp_mode": "beats" })));
        assert_eq!(warped["source"]["warp_bpm"], 120.0);
        let turned = json(set(json!({ "reverse": true })));
        assert_eq!(turned["source"]["reverse"], true);
        assert_eq!(turned["length"], 8.0);
        json(set(json!({ "reverse": false })));
        let back = snapshot(&state).tracks[0].clips[0].audio.clone().unwrap();
        assert_eq!((back.offset_frames, back.frames), (0, Some(8 * BEAT as u64)));
        assert!((back.warp_bpm.unwrap() - 120.0).abs() < 1e-9);
        // Twice the tempo of the material takes twice the beats.
        assert_eq!(json(set(json!({ "warp_bpm": 240.0 })))["length"], 16.0);
        assert!(set(json!({ "warp_mode": "nope" })).is_err());
    }

    #[test]
    fn scenes_are_edited_and_launched_by_row() {
        let state = state();
        let project = snapshot(&state);
        let (a, b) = (project.tracks[0].id.0, project.tracks[1].id.0);
        let add = args(json!({ "track": a, "scene": 0, "name": "riff", "length": 8 }));
        let riff = json(session_add_clip(&state, &ME, add))["clip"].as_u64().unwrap();
        let double = args(json!({ "action": "duplicate", "scene": 0, "name": "Drop" }));
        let grid = json(session_edit_scene(&state, &ME, double));
        assert_eq!(grid["scenes"], json!(["", "Drop"]));
        assert_eq!(grid["slots"][1]["name"], "riff");
        assert_ne!(grid["slots"][1]["clip"], riff);

        let shift = args(json!({ "track": a, "scene": 1, "to_track": b, "looped": false }));
        let moved = json(session_update_clip(&state, &ME, shift));
        assert_eq!((&moved["track"], &moved["looped"]), (&json!(b), &json!(false)));

        let project = snapshot(&state);
        let items = |value: Value| launch_items(&project, &args(value));
        assert_eq!(items(json!({ "scene": 0 })).unwrap(), [(a, Some(riff)), (b, None)]);
        assert_eq!(items(json!({ "tracks": [{ "track": b }] })).unwrap(), [(b, None)]);
        assert!(items(json!({ "scene": 7 })).is_err());
        assert!(items(json!({ "scene": 0, "stop_all": true })).is_err());

        json(session_set_quantize(&state, &ME, args(json!({ "beats": 0.25 }))));
        assert_eq!(snapshot(&state).session.quantize, LaunchQuantize::Beats(0.25));
    }
}
