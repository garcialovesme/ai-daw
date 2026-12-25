/**
 * 通道电平表：30 Hz 轮询 + 前端弹道。
 *
 * 后端的语义是「上次读取以来的峰值」——每次 `mixer_meters()` 取走并清零，所以轮询再慢也
 * 不会漏掉峰值，只是时间分辨率变粗。真正的表头观感（回落速度、峰值保持、削波锁存）都在这里：
 * 后端不理解「表」，它只报数。
 *
 * 为什么是轮询而不是事件推送：电平是**高频、可丢**的数据，走事件会把 IPC 通道淹掉；
 * 30 Hz 的小载荷（每轨 20 字节）比一条推送管线便宜得多。页面不可见时停表。
 */
import { defineStore } from "pinia";
import { computed, ref, shallowRef } from "vue";
import { clearMeterClip, mixerMeters } from "@/api/tauri";
import type { EngineLoad, LaunchState, MeterValue, TrackMeter } from "@/api/types";

/** 一轮轮询的间隔（毫秒）：30 Hz 足够看出「跳」，又不会把主线程拖慢。 */
const POLL_MS = 33;
/** Interval while nothing but the transport bar is watching. */
const IDLE_POLL_MS = 250;
/** 峰值回落速度（dB/秒）。 */
const FALL_DB_PER_SEC = 20;
/** 峰值保持时长（毫秒）。 */
const HOLD_MS = 1_200;

/** 一条通道的显示状态（全部是**线性**峰值，渲染时再换算 dB）。 */
export interface ChannelLevel {
  /** 当前电平（左 / 右）。 */
  l: number;
  r: number;
  /** 峰值保持（左 / 右）。 */
  holdL: number;
  holdR: number;
  /** 峰值保持的到期时间（`performance.now()` 毫秒）。 */
  holdUntil: number;
  /** 增益衰减（dB，正数 = 压下去多少）。 */
  gr: number;
  /** 削波锁存（点表头清除）。 */
  clipped: boolean;
}

function emptyLevel(): ChannelLevel {
  return { l: 0, r: 0, holdL: 0, holdR: 0, holdUntil: 0, gr: 0, clipped: false };
}

/** 按实际经过的毫秒数算回落系数（20 dB/s ≈ 0.926 / 33 ms）。 */
function fallOver(ms: number): number {
  return Math.pow(10, (-FALL_DB_PER_SEC * (ms / 1000)) / 20);
}

function step(prev: ChannelLevel, value: MeterValue, now: number, fall: number): ChannelLevel {
  const next: ChannelLevel = {
    l: Math.max(value.peak_l, prev.l * fall),
    r: Math.max(value.peak_r, prev.r * fall),
    holdL: prev.holdL,
    holdR: prev.holdR,
    holdUntil: prev.holdUntil,
    gr: value.gr_db,
    clipped: prev.clipped || value.clipped,
  };
  // 峰值保持：新峰值顶上去并续期，到期后跟着回落。
  if (value.peak_l >= next.holdL || now >= prev.holdUntil) {
    next.holdL = Math.max(value.peak_l, next.l);
    next.holdUntil = now + HOLD_MS;
  }
  if (value.peak_r >= next.holdR || now >= prev.holdUntil) {
    next.holdR = Math.max(value.peak_r, next.r);
  }
  if (next.holdL < next.l) next.holdL = next.l;
  if (next.holdR < next.r) next.holdR = next.r;
  if (next.holdL < 1e-5) next.holdL = 0;
  if (next.holdR < 1e-5) next.holdR = 0;
  return next;
}

export const useMetersStore = defineStore("meters", () => {
  const levels = ref<Record<number, ChannelLevel>>({});
  const master = ref<ChannelLevel>(emptyLevel());
  const polling = ref(false);
  /** Session View state per track. Entries are only replaced when something other than the
   *  progress changed, so the clip grid does not redraw with every poll. */
  const launches = shallowRef<Record<number, LaunchState>>({});
  /** Position within the sounding session clip, per track (0..1). */
  const progress = shallowRef<Record<number, number>>({});
  const engine = shallowRef<EngineLoad | null>(null);
  /** Some track plays from the Session View instead of its arrangement. */
  const sessionEngaged = computed(() => Object.values(launches.value).some((l) => l.engaged));

  /** 正在看表的组件数：>0 才轮询（两个面板同时开着也只跑一条定时器）。 */
  let subscribers = 0;
  let watchers = 0;
  let period = 0;
  let lastPoll = 0;
  let timer: number | null = null;

  /** 某条轨道的表；没数据时返回一张空表（模板里不必判空）。 */
  function track(id: number): ChannelLevel {
    return levels.value[id] ?? emptyLevel();
  }

  async function poll(): Promise<void> {
    let snapshot;
    try {
      snapshot = await mixerMeters();
    } catch {
      return;
    }
    const now = performance.now();
    const fall = fallOver(now - lastPoll);
    lastPoll = now;
    const next: Record<number, ChannelLevel> = {};
    for (const entry of snapshot.tracks) {
      next[entry.track] = step(levels.value[entry.track] ?? emptyLevel(), entry.value, now, fall);
    }
    levels.value = next;
    master.value = step(master.value, snapshot.master, now, fall);
    engine.value = snapshot.engine;
    updateLaunches(snapshot.tracks);
  }

  function updateLaunches(tracks: TrackMeter[]): void {
    const nextLaunches: Record<number, LaunchState> = {};
    const nextProgress: Record<number, number> = {};
    let changed = tracks.length !== Object.keys(launches.value).length;
    for (const { track: id, launch } of tracks) {
      const old = launches.value[id];
      const same =
        old !== undefined &&
        old.engaged === launch.engaged &&
        old.playing === launch.playing &&
        old.queued === launch.queued &&
        old.stop_queued === launch.stop_queued;
      changed ||= !same;
      nextLaunches[id] = same ? old : launch;
      nextProgress[id] = launch.progress;
    }
    if (changed) launches.value = nextLaunches;
    progress.value = nextProgress;
  }

  /** (Re)start the timer at the pace the current watchers need. */
  function schedule(): void {
    const wanted = subscribers > 0 ? POLL_MS : watchers > 0 ? IDLE_POLL_MS : 0;
    if (wanted === period) return;
    if (timer !== null) window.clearInterval(timer);
    timer = null;
    period = wanted;
    polling.value = wanted > 0;
    if (wanted === 0) return;
    void poll();
    timer = window.setInterval(() => {
      if (document.visibilityState !== "hidden") void poll();
    }, wanted);
  }

  /** Follow the engine load and the session state at a slow pace (transport bar). */
  function watchEngine(): void {
    watchers += 1;
    schedule();
  }

  function unwatchEngine(): void {
    watchers = Math.max(0, watchers - 1);
    schedule();
  }

  /** 开始轮询（引用计数）。 */
  function start(): void {
    subscribers += 1;
    schedule();
  }

  /** 停止轮询（引用计数归零时真的停）。 */
  function stop(): void {
    subscribers = Math.max(0, subscribers - 1);
    schedule();
  }

  /** 清掉削波锁存（点表头）。 */
  async function clearClip(): Promise<void> {
    master.value = { ...master.value, clipped: false };
    const next: Record<number, ChannelLevel> = {};
    for (const [id, level] of Object.entries(levels.value)) {
      next[Number(id)] = { ...level, clipped: false };
    }
    levels.value = next;
    try {
      await clearMeterClip();
    } catch {
      // 清不掉也不影响界面（下一轮会把后端的锁存重新带回来）。
    }
  }

  /** 主输出的表。 */
  const masterLevel = computed(() => master.value);

  return {
    levels,
    master,
    masterLevel,
    launches,
    progress,
    engine,
    sessionEngaged,
    polling,
    track,
    start,
    stop,
    watchEngine,
    unwatchEngine,
    clearClip,
  };
});
