<script setup lang="ts">
/**
 * The material of an audio clip with everything that can be set on it by hand.
 *
 * From top to bottom: ruler, bar with the played region, hits and warp markers, waveform. A warped
 * clip is laid out in beats, so moving a marker moves the waveform under a grid that stays put; any
 * other is laid out in seconds.
 *
 * - Wheel zooms, Shift and wheel scrolls; dragging the ruler does both, double click on it fits.
 * - Double click on a hit or on the waveform adds a marker; drag it to stretch, Delete removes it.
 * - Positions snap to the grid, or to hits where there is none, unless Alt is held.
 */
import { computed, onMounted, onUnmounted, ref, shallowRef, watch } from "vue";
import { audioWaveform, type WaveformSlice } from "@/api/tauri";
import type { AudioSource } from "@/api/types";
import { useI18n } from "@/i18n";
import { capturePointer } from "@/utils/pointer";
import { addedMarker, movedMarker, warpCurve } from "@/utils/warp";
import { decibels, drawWave, prepareCanvas } from "@/utils/waves";

const props = defineProps<{
  source: AudioSource;
  /** The whole file at low resolution. */
  wave: WaveformSlice;
  /** Hits, in frames counted in the direction of playback. */
  hits: number[];
  /** Beats in a bar. */
  bar: number;
  /** The clip starts over at its end. */
  looped: boolean;
  /** Repetitions may start later than the clip. */
  loopStart: boolean;
  /** Frame being heard, if any. */
  playing: number | null;
  /** Makes a change to the clip. Settles once the clip has changed, or has not. */
  edit: (source: AudioSource) => Promise<void>;
}>();
const emit = defineEmits<{
  (e: "menu", event: MouseEvent, frame: number, marker: number | null): void;
}>();

const i18n = useI18n();

const RULER = 16;
const REGION = 14;
const MARKERS = 14;
const TOP = RULER + REGION + MARKERS;

const canvas = ref<HTMLCanvasElement | null>(null);
/** The source during a drag. */
const draft = shallowRef<AudioSource | null>(null);
const shown = computed(() => draft.value ?? props.source);
const total = computed(() => props.wave.frames);
const rate = computed(() => props.wave.sample_rate);

// ---- Axis ----

const curve = computed(() => warpCurve(shown.value, rate.value));
const unitAt = (frame: number): number => curve.value?.at(frame) ?? frame / rate.value;
const frameAt = (unit: number): number => curve.value?.inverse(unit) ?? unit * rate.value;

const width = ref(0);
/** Left edge, and units per pixel. */
const view = ref({ from: 0, scale: 0.01 });
const unitOf = (x: number): number => view.value.from + x * view.value.scale;
const xOf = (unit: number): number => (unit - view.value.from) / view.value.scale;
const xOfFrame = (frame: number): number => xOf(unitAt(frame));

function fit(): void {
  const from = unitAt(0);
  const span = unitAt(total.value) - from;
  if (width.value <= 0 || !(span > 0)) return;
  view.value = { from: from - span * 0.01, scale: (span * 1.02) / width.value };
}

function zoom(factor: number, x: number): void {
  const whole = (unitAt(total.value) - unitAt(0)) / Math.max(1, width.value);
  // From twice the file down to a few pixels per frame.
  const least = (unitAt(1) - unitAt(0)) / 8;
  const scale = Math.min(whole * 2, Math.max(least, view.value.scale * factor));
  view.value = { from: unitOf(x) - x * scale, scale };
}

function pan(pixels: number): void {
  const half = (width.value / 2) * view.value.scale;
  const from = view.value.from + pixels * view.value.scale;
  view.value = {
    ...view.value,
    from: Math.min(unitAt(total.value) - half, Math.max(unitAt(0) - half, from)),
  };
}

function onWheel(e: WheelEvent): void {
  if (e.shiftKey || Math.abs(e.deltaX) > Math.abs(e.deltaY)) pan(e.deltaX || e.deltaY);
  else zoom(1.0015 ** e.deltaY, e.offsetX);
}

// ---- Grid ----

/** Distances between lines, finest first. */
const steps = computed(() =>
  curve.value
    ? [1 / 32, 1 / 16, 1 / 8, 1 / 4, 1 / 2, 1, ...[1, 2, 4, 8, 16, 32, 64].map((n) => n * props.bar)]
    : [0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1, 5, 10, 30, 60, 300],
);
function stepOf(pixels: number): number {
  return steps.value.find((step) => step / view.value.scale >= pixels) ?? steps.value.at(-1)!;
}

function label(unit: number, step: number): string {
  if (!curve.value) return step < 1 ? unit.toFixed(step < 0.1 ? 3 : 1) : String(Math.round(unit));
  const beat = Math.round(unit * 1024) / 1024;
  const bar = Math.floor(beat / props.bar);
  const inBar = beat - bar * props.bar;
  const parts = [bar < 0 ? bar : bar + 1];
  if (inBar > 0 || step < props.bar) parts.push(Math.floor(inBar) + 1);
  if (step < 1) parts.push(Math.floor((inBar % 1) * 4) + 1);
  return parts.join(".");
}

/** The unit under the pointer: on the grid for a warped clip, on hits within reach otherwise. */
function snapped(e: PointerEvent, x: number): number {
  if (e.altKey) return unitOf(x);
  if (curve.value) {
    const step = stepOf(12);
    return Math.round(unitOf(x) / step) * step;
  }
  const hit = hitNear(x);
  return hit === null ? unitOf(x) : unitAt(hit);
}

function nearest(frames: number[], x: number, reach: number): number | null {
  let best: number | null = null;
  let distance = reach;
  frames.forEach((frame, i) => {
    const d = Math.abs(xOfFrame(frame) - x);
    if (d <= distance) [best, distance] = [i, d];
  });
  return best;
}

function hitNear(x: number): number | null {
  const index = nearest(props.hits, x, 6);
  return index === null ? null : props.hits[index]!;
}

// ---- Handles ----

const markers = computed(() => (curve.value ? (shown.value.markers ?? []) : []));
const chosen = ref<number | null>(null);
const endOf = (source: AudioSource): number =>
  Math.min(total.value, source.offset_frames + (source.frames ?? total.value));

type Grip =
  | { kind: "start" | "end" | "loop" | "region" | "ruler" }
  | { kind: "marker"; index: number };

function gripAt(x: number, y: number): Grip | null {
  if (y < RULER) return { kind: "ruler" };
  const source = shown.value;
  const start = xOfFrame(source.offset_frames);
  const end = xOfFrame(endOf(source));
  if (y < RULER + REGION) {
    if (Math.abs(x - end) <= 7) return { kind: "end" };
    if (props.loopStart && source.loop_frame !== undefined) {
      if (Math.abs(x - xOfFrame(source.loop_frame)) <= 6) return { kind: "loop" };
    }
    if (Math.abs(x - start) <= 7) return { kind: "start" };
    return x > start && x < end ? { kind: "region" } : null;
  }
  const index = nearest(markers.value.map((m) => m.frame), x, 6);
  return index === null ? null : { kind: "marker", index };
}

let grip: Grip | null = null;
let press = { x: 0, y: 0, unit: 0, moved: false };

function onDown(e: PointerEvent): void {
  if (e.button !== 0) return;
  grip = gripAt(e.offsetX, e.offsetY);
  chosen.value = grip?.kind === "marker" ? grip.index : null;
  press = { x: e.offsetX, y: e.offsetY, unit: unitOf(e.offsetX), moved: false };
  capturePointer(e.target, e.pointerId);
}

function onMove(e: PointerEvent): void {
  const { offsetX: x, offsetY: y } = e;
  if (!(e.buttons & 1)) {
    const kind = gripAt(x, y)?.kind;
    if (canvas.value) canvas.value.style.cursor = kind ? CURSORS[kind] : "default";
    return;
  }
  if (!press.moved && Math.hypot(x - press.x, y - press.y) < 3) return;
  press.moved = true;
  if (!grip || grip.kind === "ruler") {
    if (grip) zoom(1.01 ** (press.y - y), x);
    pan(press.x - x);
    press.x = x;
    press.y = y;
    return;
  }
  draft.value = dragged(e, grip, x);
}

function dragged(e: PointerEvent, held: Grip, x: number): AudioSource {
  const source = props.source;
  // Positions are read off the axis as it was: it changes along with a marker.
  if (held.kind === "marker") {
    return movedMarker(source, held.index, snapped(e, x), total.value, rate.value);
  }
  const clamp = (frame: number, low: number, high: number): number =>
    Math.round(Math.min(high, Math.max(low, frame)));
  const at = frameAt(snapped(e, x));
  const start = source.offset_frames;
  const end = endOf(source);
  if (held.kind === "loop") return { ...source, loop_frame: clamp(at, 0, end - 1) };
  if (held.kind === "end") {
    const low = Math.max(start, props.loopStart ? (source.loop_frame ?? 0) : 0) + 1;
    return { ...source, frames: clamp(at, low, total.value) - start };
  }
  if (held.kind === "start") {
    const from = clamp(at, 0, end - 1);
    return { ...source, offset_frames: from, frames: end - from };
  }
  // The region as a whole keeps its length on the axis.
  const step = e.altKey || !curve.value ? 0 : stepOf(12);
  let shift = unitOf(x) - press.unit;
  if (step) shift = Math.round(shift / step) * step;
  shift = Math.min(unitAt(total.value) - unitAt(end), Math.max(unitAt(0) - unitAt(start), shift));
  const moved = (frame: number): number => clamp(frameAt(unitAt(frame) + shift), 0, total.value);
  const next = { ...source, offset_frames: moved(start), frames: moved(end) - moved(start) };
  if (source.loop_frame !== undefined) next.loop_frame = moved(source.loop_frame);
  return next;
}

async function onUp(): Promise<void> {
  grip = null;
  const next = draft.value;
  if (!next) return;
  await props.edit(next);
  if (draft.value === next) draft.value = null;
}

function cancel(): void {
  grip = null;
  draft.value = null;
}

watch(
  () => props.source,
  () => {
    if (chosen.value !== null && chosen.value >= markers.value.length) chosen.value = null;
  },
);

function onDoubleClick(e: MouseEvent): void {
  const held = gripAt(e.offsetX, e.offsetY);
  if (held?.kind === "ruler") fit();
  else if (e.offsetY > RULER + REGION && curve.value) {
    if (held?.kind === "marker") return removeMarker(held.index);
    const frame = hitNear(e.offsetX) ?? Math.round(frameAt(unitOf(e.offsetX)));
    if (frame >= 0 && frame < total.value) {
      void props.edit(addedMarker(props.source, frame, rate.value));
    }
  }
}

function removeMarker(index: number): void {
  chosen.value = null;
  void props.edit({ ...props.source, markers: markers.value.filter((_, i) => i !== index) });
}

function onMenu(e: MouseEvent): void {
  const held = gripAt(e.offsetX, e.offsetY);
  const marker = held?.kind === "marker" ? held.index : null;
  const frame = marker === null ? null : markers.value[marker]!.frame;
  const under = frame ?? hitNear(e.offsetX) ?? Math.round(frameAt(unitOf(e.offsetX)));
  emit("menu", e, Math.min(total.value - 1, Math.max(0, under)), marker);
}

function onKey(e: KeyboardEvent): void {
  if (chosen.value === null) return;
  const marker = markers.value[chosen.value];
  if (!marker) return;
  if (e.key === "Delete" || e.key === "Backspace") removeMarker(chosen.value);
  else if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
    const step = (e.altKey ? view.value.scale : stepOf(12)) * (e.key === "ArrowLeft" ? -1 : 1);
    const beat = marker.beat + step;
    void props.edit(movedMarker(props.source, chosen.value, beat, total.value, rate.value));
  } else if (e.key === "Escape") chosen.value = null;
  else return;
  e.preventDefault();
}

const CURSORS: Record<Grip["kind"], string> = {
  start: "ew-resize",
  end: "ew-resize",
  loop: "ew-resize",
  region: "grab",
  ruler: "zoom-in",
  marker: "ew-resize",
};

// ---- Close-ups: peaks of just the visible part ----

const detail = shallowRef<WaveformSlice | null>(null);
let timer = 0;

function visible(): [number, number] {
  const clamp = (frame: number): number => Math.min(total.value, Math.max(0, frame));
  const from = clamp(frameAt(unitOf(0)));
  const to = clamp(frameAt(unitOf(width.value)));
  const { reverse } = props.source;
  return reverse ? [total.value - to, total.value - from] : [from, to];
}

function covers(slice: WaveformSlice | null, [from, to]: [number, number]): boolean {
  return !!slice && slice.offset_frames <= from && slice.offset_frames + slice.frames >= to;
}

function refine(): void {
  window.clearTimeout(timer);
  const [from, to] = visible();
  const shownFrames = to - from;
  const coarse = total.value / (props.wave.peaks.length / 2);
  if (shownFrames <= 0 || shownFrames / Math.max(1, width.value) > coarse / 1.5) return;
  const fine = detail.value && (detail.value.frames * 2) / detail.value.peaks.length;
  if (covers(detail.value, [from, to]) && fine! <= (shownFrames / width.value) * 1.5) return;
  timer = window.setTimeout(async () => {
    // A bit more than is visible, for scrolling.
    const start = Math.max(0, Math.floor(from - shownFrames / 2));
    const frames = Math.min(total.value - start, Math.ceil(shownFrames * 2));
    const buckets = Math.max(2, Math.min(frames, Math.round(width.value * 2)));
    const { path } = props.source;
    const slice = await audioWaveform(path, buckets, start, frames).catch(() => null);
    if (slice && path === props.source.path) detail.value = slice;
  }, 60);
}

// ---- Drawing ----

function draw(): void {
  const el = canvas.value;
  const ctx = el && prepareCanvas(el);
  if (!ctx) return;
  const w = el.clientWidth;
  const h = el.clientHeight;
  const style = getComputedStyle(el);
  const color = (name: string, alpha = 1): string =>
    `rgb(${style.getPropertyValue(`--md-${name}`).trim()} / ${alpha})`;
  const wave = style.getPropertyValue("--wave-color").trim();
  const source = shown.value;
  const x = (frame: number): number => Math.round(xOfFrame(frame));
  const start = x(source.offset_frames);
  const end = x(endOf(source));

  // Grid
  ctx.font = "10px sans-serif";
  ctx.textBaseline = "middle";
  const step = stepOf(12);
  const strong = curve.value ? (step < 1 ? 1 : props.bar) : step * 10;
  for (let i = Math.ceil(unitOf(0) / step); i * step < unitOf(w); i += 1) {
    const major = Math.abs(((i * step) / strong) % 1) < 1e-6;
    ctx.fillStyle = color("outline-variant", major ? 0.7 : 0.28);
    ctx.fillRect(Math.round(xOf(i * step)), RULER, 1, h - RULER);
  }
  // Labels go down to sixteenths.
  const wide = curve.value ? Math.max(1 / 4, stepOf(44)) : stepOf(52);
  ctx.fillStyle = color("on-surface-variant");
  for (let i = Math.ceil(unitOf(-60) / wide); i * wide < unitOf(w); i += 1) {
    ctx.fillText(label(i * wide, wide), Math.round(xOf(i * wide)) + 3, RULER / 2 + 1);
  }

  // Waveform
  const slice = covers(detail.value, visible()) ? detail.value! : props.wave;
  ctx.save();
  ctx.translate(0, TOP);
  ctx.fillStyle = color("outline-variant", 0.6);
  ctx.fillRect(0, Math.floor((h - TOP) / 2), w, 1);
  const gain = decibels(source.gain_db ?? 0);
  drawWave(ctx, slice, {
    width: w,
    height: h - TOP,
    color: wave || color("primary"),
    total: total.value,
    reversed: source.reverse,
    frameAt(px) {
      const frame = frameAt(unitOf(px));
      return frame < 0 || frame > total.value ? null : frame;
    },
    level: () => gain,
  });
  ctx.restore();

  // What is not played is dimmed.
  const loop = props.loopStart && source.loop_frame !== undefined ? x(source.loop_frame) : start;
  ctx.fillStyle = color("surface", 0.62);
  const first = Math.min(start, loop);
  if (first > 0) ctx.fillRect(0, TOP, first, h - TOP);
  if (end < w) ctx.fillRect(end, TOP, w - end, h - TOP);

  // Region
  ctx.fillStyle = color("primary", props.looped ? 0.85 : 0.35);
  ctx.fillRect(loop, RULER + 3, Math.max(1, end - loop), REGION - 6);
  if (loop > start) {
    ctx.fillStyle = color("primary", 0.35);
    ctx.fillRect(start, RULER + 3, loop - start, REGION - 6);
  }
  ctx.fillStyle = color("on-surface");
  flag(ctx, start, 1);
  flag(ctx, end, -1);
  if (loop !== start) ctx.fillRect(loop - 1, RULER + 1, 3, REGION - 2);
  ctx.fillRect(start, TOP - 2, 1, h);
  ctx.fillRect(end, TOP - 2, 1, h);

  // Hits and markers
  const middle = RULER + REGION + MARKERS / 2;
  ctx.fillStyle = color("on-surface-variant", 0.75);
  for (const hit of props.hits) {
    const at = x(hit);
    if (at >= -3 && at <= w + 3) ctx.fillRect(at, middle - 3, 1, 6);
  }
  markers.value.forEach((marker, i) => {
    const at = x(marker.frame);
    const selected = i === chosen.value;
    ctx.fillStyle = selected ? color("on-surface") : MARKER;
    ctx.fillRect(at, middle, 1, h);
    ctx.beginPath();
    ctx.moveTo(at - 5, middle - 6);
    ctx.lineTo(at + 6, middle - 6);
    ctx.lineTo(at + 6, middle);
    ctx.lineTo(at + 0.5, middle + 6);
    ctx.lineTo(at - 5, middle);
    ctx.fill();
  });

  if (props.playing !== null) {
    ctx.fillStyle = color("on-surface");
    ctx.fillRect(x(props.playing), RULER, 1, h);
  }
}

const MARKER = "#e0a100";

/** A triangle pointing into the region. */
function flag(ctx: CanvasRenderingContext2D, x: number, direction: 1 | -1): void {
  ctx.beginPath();
  ctx.moveTo(x, RULER + 1);
  ctx.lineTo(x + 8 * direction, RULER + REGION / 2);
  ctx.lineTo(x, RULER + REGION - 1);
  ctx.fill();
}

let frame = 0;
function redraw(): void {
  cancelAnimationFrame(frame);
  frame = requestAnimationFrame(draw);
}

const observer = new ResizeObserver(() => {
  const before = width.value;
  width.value = canvas.value?.clientWidth ?? 0;
  if (before === 0) fit();
  redraw();
});
// The theme is a class on the root element.
const theme = new MutationObserver(redraw);
onMounted(() => {
  if (canvas.value) observer.observe(canvas.value);
  theme.observe(document.documentElement, { attributes: true });
});
onUnmounted(() => {
  observer.disconnect();
  theme.disconnect();
  cancelAnimationFrame(frame);
  window.clearTimeout(timer);
});

watch(
  () => [shown.value, view.value, props.wave, props.hits, props.looped, props.playing,
    props.bar, chosen.value, detail.value],
  redraw,
);
watch([view, () => props.wave, width, curve], refine);
// Turning warping on or off changes what the axis counts; so does the direction.
watch([() => !!curve.value, () => !!props.source.reverse], fit);
</script>

<template>
  <canvas
    ref="canvas"
    class="sample"
    tabindex="0"
    role="application"
    data-keys="Delete Backspace ArrowLeft ArrowRight Escape"
    :aria-label="i18n.t('clip.waveform')"
    @pointerdown="onDown"
    @pointermove="onMove"
    @pointerup="onUp"
    @pointercancel="cancel"
    @dblclick="onDoubleClick"
    @contextmenu.prevent="onMenu"
    @wheel.prevent="onWheel"
    @keydown="onKey"
  />
</template>

<style scoped>
.sample {
  display: block;
  width: 100%;
  height: 100%;
  outline: none;
  touch-action: none;
}
.sample:focus-visible {
  box-shadow: inset 0 0 0 1px rgb(var(--md-primary));
}
</style>
