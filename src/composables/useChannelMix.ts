/**
 * Fader, pan, mute and solo handling shared by the mixer and the Session View.
 *
 * Dragging only changes what is heard (`monitorMix`); letting go commits one edit, so a drag is
 * a single undo step.
 */
import { onMounted, onUnmounted, reactive, ref } from "vue";
import type { MixerChannel } from "@/api/types";
import { useI18n } from "@/i18n";
import { useLayoutStore } from "@/stores/layout";
import { useProjectStore } from "@/stores/project";
import { capturePointer } from "@/utils/pointer";

/** 与引擎 `MixerChannel` 的夹紧范围保持一致。 */
const MIN_DB = -60;
const MAX_DB = 12;
/** 推子的量化步长（dB）。 */
const STEP_DB = 0.5;

export interface MixStrip {
  /** Track id; any negative number for the master. */
  id: number;
  mix: MixerChannel;
  master: boolean;
}

export function useChannelMix() {
  const store = useProjectStore();
  const layout = useLayoutStore();
  const i18n = useI18n();

  // ---- 推子拖动 ----

  /** 正在拖动的通道；拖动期间显示草稿值而不是工程值。 */
  const dragging = ref<number | null>(null);
  /** Strip whose fader is held. */
  let held: MixStrip | null = null;
  const draft = reactive({ gain_db: 0, pan: 0 });

  function shownGain(s: MixStrip): number {
    return dragging.value === s.id ? draft.gain_db : s.mix.gain_db;
  }

  /** 拖动中的声像草稿（否则滑块的把手不会跟手）。 */
  function shownPan(s: MixStrip): number {
    return dragging.value === s.id ? draft.pan : s.mix.pan;
  }

  /** 增益（dB）→ 推子位置（0..1）。 */
  function faderRatio(db: number): number {
    const clamped = Math.min(MAX_DB, Math.max(MIN_DB, db));
    return (clamped - MIN_DB) / (MAX_DB - MIN_DB);
  }

  function clampDb(db: number): number {
    return Math.min(MAX_DB, Math.max(MIN_DB, Math.round(db / STEP_DB) * STEP_DB));
  }

  /** 相对拖动的起点：记录按下时的指针位置与增益，避免按下瞬间跳变。 */
  const dragBase = reactive({ startY: 0, gain_db: 0, height: 1 });

  /** 把草稿值推给音频线程（只影响监听，不写工程）。 */
  function monitor(s: MixStrip): void {
    if (s.master) return;
    void store.monitorMix(s.id, {
      gain_db: draft.gain_db,
      pan: draft.pan,
      mute: s.mix.mute,
      solo: s.mix.solo,
    });
  }

  function beginGainDrag(e: PointerEvent, s: MixStrip): void {
    if (e.button !== 0) return;
    const el = e.currentTarget as HTMLElement;
    capturePointer(el, e.pointerId);
    dragging.value = s.id;
    held = s;
    draft.gain_db = s.mix.gain_db;
    draft.pan = s.mix.pan;
    dragBase.startY = e.clientY;
    dragBase.gain_db = s.mix.gain_db;
    dragBase.height = Math.max(1, el.getBoundingClientRect().height);
  }

  function applyGainPointer(s: MixStrip, clientY: number): void {
    // 相对拖动：指针上移 = 增益变大。推子不因按下位置而跳变（与主流 DAW 一致）。
    const delta = ((dragBase.startY - clientY) / dragBase.height) * (MAX_DB - MIN_DB);
    const next = clampDb(dragBase.gain_db + delta);
    if (next === draft.gain_db) return;
    draft.gain_db = next;
    monitor(s);
  }

  function onGainMove(e: PointerEvent, s: MixStrip): void {
    if (dragging.value !== s.id) return;
    applyGainPointer(s, e.clientY);
  }

  async function endGainDrag(): Promise<void> {
    const s = held;
    if (!s) return;
    try {
      if (draft.gain_db === s.mix.gain_db) return;
      if (s.master) await store.setMasterGain(draft.gain_db);
      else await store.setGain(s.id, draft.gain_db);
    } catch (err) {
      layout.notify(i18n.t("error.setGain", { error: String(err) }));
    } finally {
      dragging.value = null;
      held = null;
    }
  }

  /** Double click on a fader: back to 0 dB. */
  async function resetGain(s: MixStrip): Promise<void> {
    try {
      if (s.master) await store.setMasterGain(0);
      else await store.setGain(s.id, 0);
    } catch (err) {
      layout.notify(i18n.t("error.setGain", { error: String(err) }));
    }
  }

  // 指针可能在推子之外松开（尤其在捕获失败时），因此结束事件挂在 window 上。
  onMounted(() => {
    window.addEventListener("pointerup", endGainDrag);
    window.addEventListener("pointercancel", endGainDrag);
  });
  onUnmounted(() => {
    window.removeEventListener("pointerup", endGainDrag);
    window.removeEventListener("pointercancel", endGainDrag);
  });

  /** 声像滑块：拖动时监听，松手提交。 */
  function onPanInput(s: MixStrip, value: number): void {
    dragging.value = s.id;
    draft.gain_db = s.mix.gain_db;
    draft.pan = value;
    monitor(s);
  }

  async function onPanCommit(s: MixStrip, value: number): Promise<void> {
    try {
      await store.setPan(s.id, value);
    } catch (err) {
      layout.notify(i18n.t("error.setPan", { error: String(err) }));
    } finally {
      dragging.value = null;
    }
  }

  async function toggleMute(s: MixStrip): Promise<void> {
    try {
      await store.setMute(s.id, !s.mix.mute);
    } catch (err) {
      layout.notify(i18n.t("error.toggleMute", { error: String(err) }));
    }
  }

  async function toggleSolo(s: MixStrip): Promise<void> {
    try {
      await store.setSolo(s.id, !s.mix.solo);
    } catch (err) {
      layout.notify(i18n.t("error.toggleSolo", { error: String(err) }));
    }
  }

  return {
    MIN_DB,
    MAX_DB,
    shownGain,
    shownPan,
    faderRatio,
    beginGainDrag,
    onGainMove,
    resetGain,
    onPanInput,
    onPanCommit,
    toggleMute,
    toggleSolo,
  };
}
