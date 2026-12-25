<script setup lang="ts">
/**
 * What a sampler plays: how the keys use the file, and which part of it.
 *
 * The handles at the top of the waveform set start, end and loop start; positions are parts of the
 * file, from 0 to 1. A change is heard while dragging (`live`) and kept on release (`commit`).
 */
import { computed, onMounted, onUnmounted, ref, shallowRef, watch } from "vue";
import Md3Select from "@/components/common/Md3Select.vue";
import type { WaveformSlice } from "@/api/tauri";
import { useI18n } from "@/i18n";
import { capturePointer } from "@/utils/pointer";
import { analysis, drawWave, overview, prepareCanvas } from "@/utils/waves";

const props = defineProps<{
  path: string;
  /** Every parameter with its current value. */
  values: Record<string, number>;
}>();
const emit = defineEmits<{
  (e: "live", param: string, value: number): void;
  (e: "commit", param: string, value: number): void;
}>();

const i18n = useI18n();

const MODES = ["sampler.classic", "sampler.oneShot", "sampler.slice"];
const CLASSIC = 0;
const SLICE = 2;
const PARTS = [0, 4, 8, 16, 32, 64];
/** Slices start on C1; there are as many as there are keys above it. */
const SLICE_KEYS = 92;
const HANDLES = 12;

const value = (id: string): number => props.values[id] ?? 0;
const mode = computed(() => value("mode"));
const looping = computed(() => mode.value === CLASSIC && value("loop") > 0);
const parts = computed(() =>
  PARTS.map((count) => ({
    id: String(count),
    label: count === 0 ? i18n.t("sampler.atHits") : i18n.t("sampler.parts", { count }),
  })),
);

// ---- The file ----

const wave = shallowRef<WaveformSlice | null>(null);
const hits = shallowRef<number[]>([]);
const problem = ref("");

watch(
  () => props.path,
  async (path) => {
    wave.value = null;
    hits.value = [];
    problem.value = "";
    try {
      const [loaded, found] = await Promise.all([overview(path), analysis(path)]);
      if (path !== props.path) return;
      wave.value = loaded;
      hits.value = found.transients;
    } catch (err) {
      if (path === props.path) problem.value = String(err);
    }
  },
  { immediate: true },
);

/** Where slices after the first begin, as the sampler counts them. */
const cuts = computed<number[]>(() => {
  if (!wave.value || mode.value !== SLICE) return [];
  const { frames, sample_rate: rate } = wave.value;
  const [start, end] = [value("start"), value("end")];
  const count = value("slices");
  const all = count
    ? Array.from({ length: count - 1 }, (_, i) => start + ((end - start) * (i + 1)) / count)
    : hits.value
        .filter((hit) => hit >= start * frames + 0.01 * rate && hit < end * frames)
        .map((hit) => hit / frames);
  return all.slice(0, SLICE_KEYS - 1);
});

// ---- Handles ----

type Handle = "start" | "end" | "loopStart";
/** Shortest part that can be set. */
const LEAST = 0.001;

/** Played backwards, the loop is entered from the other side. */
const mirrored = (at: number): number =>
  value("reverse") ? value("start") + value("end") - at : at;

const loopAt = computed(() =>
  mirrored(Math.min(value("end"), Math.max(value("start"), value("loopStart")))),
);
const placeOf = (handle: Handle): number => (handle === "loopStart" ? loopAt.value : value(handle));

const canvas = ref<HTMLCanvasElement | null>(null);
let held: Handle | null = null;
let last = 0;

function handleAt(e: PointerEvent): Handle | null {
  const width = canvas.value?.clientWidth ?? 0;
  const near = (handle: Handle): boolean => Math.abs(placeOf(handle) * width - e.offsetX) <= 7;
  if (looping.value && e.offsetY < HANDLES && near("loopStart")) return "loopStart";
  return (["end", "start"] as const).find(near) ?? null;
}

function onDown(e: PointerEvent): void {
  if (e.button !== 0) return;
  held = handleAt(e);
  if (!held) return;
  last = value(held);
  capturePointer(e.target, e.pointerId);
}

function onMove(e: PointerEvent): void {
  if (!canvas.value) return;
  if (!held) {
    canvas.value.style.cursor = handleAt(e) ? "ew-resize" : "default";
    return;
  }
  const at = Math.min(1, Math.max(0, e.offsetX / canvas.value.clientWidth));
  if (held === "start") last = Math.min(at, value("end") - LEAST);
  else if (held === "end") last = Math.max(at, value("start") + LEAST);
  else last = Math.min(value("end"), Math.max(value("start"), mirrored(at)));
  emit("live", held, last);
}

function onUp(): void {
  if (held) emit("commit", held, last);
  held = null;
}

// ---- Drawing ----

function draw(): void {
  const el = canvas.value;
  const ctx = el && prepareCanvas(el);
  if (!ctx || !wave.value) return;
  const { clientWidth: width, clientHeight: height } = el;
  const style = getComputedStyle(el);
  const color = (name: string, alpha = 1): string => `rgb(${style.getPropertyValue(name)} / ${alpha})`;
  const total = wave.value.frames;
  const [start, end] = [value("start") * width, value("end") * width];

  ctx.save();
  ctx.translate(0, HANDLES);
  drawWave(ctx, wave.value, {
    width,
    height: height - HANDLES,
    color: color("--md-on-surface", 0.8),
    total,
    frameAt: (x) => (x / width) * total,
  });
  ctx.restore();

  ctx.fillStyle = color("--md-primary", 0.75);
  for (const cut of cuts.value) ctx.fillRect(Math.round(cut * width), HANDLES, 1, height);
  if (looping.value) {
    const at = loopAt.value * width;
    const [from, to] = value("reverse") ? [start, at] : [at, end];
    ctx.fillStyle = color("--md-primary", 0.18);
    ctx.fillRect(from, HANDLES, to - from, height);
    ctx.fillStyle = color("--md-primary");
    ctx.fillRect(from, 4, to - from, 4);
    ctx.fillRect(at - 3, 1, 6, 10);
  }

  // What is not played recedes.
  ctx.fillStyle = color("--md-surface", 0.65);
  ctx.fillRect(0, HANDLES, start, height);
  ctx.fillRect(end, HANDLES, width - end, height);
  ctx.fillStyle = color("--md-on-surface");
  for (const [x, inward] of [[start, 1], [end, -1]] as const) {
    ctx.fillRect(Math.min(width - 1, Math.round(x)), 0, 1, height);
    ctx.beginPath();
    ctx.moveTo(x, 0);
    ctx.lineTo(x + inward * 8, 0);
    ctx.lineTo(x, 9);
    ctx.fill();
  }
}

const observer = new ResizeObserver(draw);
onMounted(() => {
  if (canvas.value) observer.observe(canvas.value);
});
onUnmounted(() => observer.disconnect());
watch([wave, hits, () => ({ ...props.values })], draw, { flush: "post" });
</script>

<template>
  <div class="sampler">
    <div class="bar">
      <div class="modes" role="group" :aria-label="i18n.t('sampler.mode')">
        <button
          v-for="(key, i) in MODES"
          :key="key"
          :aria-pressed="mode === i"
          @click="emit('commit', 'mode', i)"
        >
          {{ i18n.t(key) }}
        </button>
      </div>
      <div v-if="mode === SLICE" class="parts">
        <Md3Select
          :model-value="String(value('slices'))"
          :options="parts"
          :label="i18n.t('sampler.slices')"
          @update:model-value="(count) => emit('commit', 'slices', Number(count))"
        />
      </div>
      <button
        v-if="mode === CLASSIC"
        class="toggle"
        :aria-pressed="looping"
        @click="emit('commit', 'loop', looping ? 0 : 1)"
      >
        {{ i18n.t("clip.loop") }}
      </button>
      <button
        class="toggle"
        :aria-pressed="value('reverse') > 0"
        @click="emit('commit', 'reverse', value('reverse') ? 0 : 1)"
      >
        {{ i18n.t("clip.reverse") }}
      </button>
    </div>
    <p v-if="problem" class="problem">{{ problem }}</p>
    <canvas
      ref="canvas"
      :aria-label="i18n.t('sampler.title')"
      @pointerdown="onDown"
      @pointermove="onMove"
      @pointerup="onUp"
      @pointercancel="onUp"
    />
  </div>
</template>

<style scoped>
.sampler {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 4px;
  flex: 0 0 380px;
  min-height: 0;
  padding: 5px 6px;
}
.bar {
  display: flex;
  align-items: center;
  gap: 6px;
  flex: 0 0 22px;
}
.modes {
  display: flex;
  gap: 1px;
}
button {
  height: 20px;
  padding: 0 8px;
  border: 0;
  border-radius: 2px;
  background-color: rgb(var(--md-on-surface) / 0.1);
  color: rgb(var(--md-on-surface));
  font-size: 11px;
  white-space: nowrap;
  cursor: pointer;
}
button:hover {
  background-color: rgb(var(--md-on-surface) / 0.18);
}
button[aria-pressed="true"] {
  background-color: rgb(var(--md-primary));
  color: rgb(var(--md-on-primary));
}
.parts {
  flex: 0 1 130px;
  min-width: 0;
}
.parts :deep(.md3-select) {
  height: 22px;
  font-size: 11px;
}
canvas {
  flex: 1;
  width: 100%;
  min-height: 0;
  border-radius: 2px;
  background-color: rgb(var(--md-on-surface) / 0.05);
  touch-action: none;
}
.problem {
  position: absolute;
  inset: 40px 12px auto;
  margin: 0;
  color: rgb(var(--md-on-surface-muted));
  font-size: 11px;
}
</style>
