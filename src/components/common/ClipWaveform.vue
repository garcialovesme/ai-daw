<script setup lang="ts">
/**
 * The waveform inside an audio clip on the timeline.
 *
 * The box is a window onto the material: every pixel is a beat of the project, and `clipPasses`
 * says which frame is heard there, exactly as the engine does. Dragging an edge therefore reveals
 * or hides material without moving it.
 */
import { onMounted, onUnmounted, ref, shallowRef, watch } from "vue";
import type { WaveformSlice } from "@/api/tauri";
import type { AudioSource } from "@/api/types";
import { useProjectStore } from "@/stores/project";
import { useTimelineStore } from "@/stores/timeline";
import { clipPasses, tempoCurve } from "@/utils/warp";
import { decibels, drawWave, overview, prepareCanvas } from "@/utils/waves";

const props = defineProps<{
  source: AudioSource;
  /** Beat on which the material starts: that of the clip, also while its edges are dragged. */
  sourceStart: number;
  /** The box as shown, in beats; a preview during a drag. */
  viewStart: number;
  viewLength: number;
}>();

const project = useProjectStore();
const timeline = useTimelineStore();

const canvas = ref<HTMLCanvasElement | null>(null);
const wave = shallowRef<WaveformSlice | null>(null);

function draw(): void {
  const el = canvas.value;
  const ctx = el && prepareCanvas(el);
  const transport = project.project?.transport;
  if (!ctx || !wave.value || !transport) return;

  const { source, viewStart, viewLength } = props;
  const { frames: total, sample_rate: sampleRate } = wave.value;
  const tempo = tempoCurve(transport);
  const end = viewStart + viewLength;
  const passes = clipPasses(source, total, sampleRate, props.sourceStart, end, tempo);
  const beatAt = (x: number): number => viewStart + x / timeline.zoom;
  const gain = decibels(source.gain_db ?? 0);
  const from = tempo.at(viewStart);
  const to = tempo.at(end);
  let pass = 0;
  drawWave(ctx, wave.value, {
    width: el.clientWidth,
    height: el.clientHeight,
    color: getComputedStyle(el).getPropertyValue("--wave-color").trim() || "currentColor",
    total,
    reversed: source.reverse,
    frameAt(x) {
      const beat = beatAt(x);
      while (pass + 1 < passes.length && beat >= passes[pass]!.to) pass += 1;
      // `x + 1` is asked for before `x` moves on.
      while (pass > 0 && beat < passes[pass]!.from) pass -= 1;
      const frame = passes[pass]!.timing.frameAt(beat);
      return frame < 0 || frame > total ? null : frame;
    },
    level(x) {
      const time = tempo.at(beatAt(x));
      const fadeIn = source.fade_in ? Math.min(1, (time - from) / source.fade_in) : 1;
      const fadeOut = source.fade_out ? Math.min(1, Math.max(0, to - time) / source.fade_out) : 1;
      return gain * Math.min(fadeIn, fadeOut);
    },
  });
}

async function load(): Promise<void> {
  const { path } = props.source;
  // A file that cannot be read stays blank; the clip is still there.
  const loaded = await overview(path).catch(() => null);
  if (path === props.source.path) wave.value = loaded;
}

const observer = new ResizeObserver(draw);
onMounted(() => {
  if (canvas.value) observer.observe(canvas.value);
});
onUnmounted(() => observer.disconnect());
watch(() => props.source.path, load, { immediate: true });
watch(
  () => [wave.value, { ...props }, timeline.zoom, project.project?.transport],
  draw,
  { flush: "post" },
);
</script>

<template>
  <canvas ref="canvas" class="clip-wave" aria-hidden="true" />
</template>

<style scoped>
.clip-wave {
  display: block;
  width: 100%;
  height: 100%;
}
</style>
