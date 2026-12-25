<script setup lang="ts">
/** Everything about one audio clip: its settings on the left, its material on the right. */
import { computed, reactive, ref, shallowRef, watch } from "vue";
import ContextMenu from "@/components/common/ContextMenu.vue";
import type { ContextMenuItem } from "@/components/common/contextMenu";
import Md3Knob from "@/components/common/Md3Knob.vue";
import Md3Select from "@/components/common/Md3Select.vue";
import NumberField from "@/components/common/NumberField.vue";
import { sessionEdit, type WaveformSlice } from "@/api/tauri";
import type {
  AudioSource,
  Clip,
  SampleAnalysis,
  SessionCommand,
  SessionSlot,
  WarpMode,
} from "@/api/types";
import { useI18n } from "@/i18n";
import { useLayoutStore } from "@/stores/layout";
import { useMetersStore } from "@/stores/meters";
import { useProjectStore } from "@/stores/project";
import { useSessionStore } from "@/stores/session";
import { useTransportStore } from "@/stores/transport";
import { barBeatsAt } from "@/utils/tempo";
import {
  addedMarker,
  clipPasses,
  clipTiming,
  quantizedMarkers,
  reversedSource,
  tempoCurve,
  warpCurve,
  withMarkers,
  withTempo,
} from "@/utils/warp";
import { analysis, overview } from "@/utils/waves";
import SampleView from "./SampleView.vue";

const props = defineProps<{
  track: number;
  /** An audio clip. */
  clip: Clip;
  /** Where the clip sits in the Session View; `null` for one on the timeline. */
  slot: SessionSlot | null;
  hue: number;
}>();

const project = useProjectStore();
const session = useSessionStore();
const transport = useTransportStore();
const meters = useMetersStore();
const layout = useLayoutStore();
const i18n = useI18n();

const source = computed<AudioSource>(() => props.clip.audio!);
const name = computed(
  () => props.slot?.name || (source.value.path.split(/[\\/]/).pop() ?? "").replace(/\.\w+$/, ""),
);

// ---- The file ----

const wave = shallowRef<WaveformSlice | null>(null);
const found = shallowRef<SampleAnalysis | null>(null);
const problem = ref("");

watch(
  () => source.value.path,
  async (path) => {
    wave.value = null;
    found.value = null;
    problem.value = "";
    const current = (): boolean => path === source.value.path;
    try {
      const loaded = await overview(path);
      if (current()) wave.value = loaded;
      const analyzed = await analysis(path);
      if (current()) found.value = analyzed;
    } catch (err) {
      if (current()) problem.value = String(err);
    }
  },
  { immediate: true },
);

const total = computed(() => wave.value?.frames ?? 0);
const sampleRate = computed(() => wave.value?.sample_rate ?? 48_000);
/** Hits in the direction of playback. */
const hits = computed(() => {
  const frames = found.value?.transients ?? [];
  return source.value.reverse ? frames.map((frame) => total.value - frame).reverse() : frames;
});
const endOf = (audio: AudioSource): number =>
  Math.min(total.value, audio.offset_frames + (audio.frames ?? total.value));

// ---- Its place in the project ----

const settings = computed(() => {
  const all = project.project!.transport;
  // The launcher runs at the base tempo.
  return props.slot ? { ...all, keyframes: [] } : all;
});
const tempo = computed(() => tempoCurve(settings.value));
const start = computed(() => (props.slot ? 0 : props.clip.start));
const bar = computed(() => barBeatsAt(start.value, settings.value));
const looped = computed(() =>
  props.slot ? (props.slot.looped ?? true) : (source.value.repeat ?? false),
);

const playing = computed<number | null>(() => {
  if (!wave.value) return null;
  const { length } = props.clip;
  let beat = transport.positionBeats;
  if (props.slot) {
    if (meters.launches[props.track]?.playing !== props.clip.id) return null;
    beat = (meters.progress[props.track] ?? 0) * length;
  } else if (!transport.playing || beat < start.value || beat >= start.value + length) return null;
  const audio = props.slot ? { ...source.value, repeat: false } : source.value;
  const passes = clipPasses(audio, total.value, sampleRate.value, start.value, beat, tempo.value);
  const frame = passes.at(-1)!.timing.frameAt(beat);
  return frame <= total.value ? frame : null;
});

// ---- Changing it ----

function onePass(audio: AudioSource): number {
  const timing = clipTiming(audio, sampleRate.value, start.value, tempo.value);
  return timing.lengthTo(endOf(audio));
}

/** Applies a changed source, and the length that follows from it, as one edit. */
async function edit(next: AudioSource): Promise<void> {
  const { track, clip } = props;
  const commands: SessionCommand[] = [{ SetClipAudio: { track, clip: clip.id, audio: next } }];
  const pass = onePass(next);
  let length = pass;
  if (!props.slot) {
    if (next.repeat) length = clip.length;
    // Ends where it did, unless the material is over before that.
    else if (source.value.repeat) length = Math.min(clip.length, pass);
  }
  if (total.value > 0 && Math.abs(length - clip.length) > 1e-9) {
    commands.push({ ResizeClip: { track, clip: clip.id, length } });
  }
  try {
    await project.edit(() => sessionEdit(commands));
  } catch (err) {
    layout.notify(i18n.t("error.clip", { error: String(err) }));
  }
}

function change(patch: Partial<AudioSource>): void {
  void edit({ ...source.value, ...patch });
}

function toggleLoop(): void {
  if (props.slot) void session.setLooped(props.slot, !looped.value);
  else change({ repeat: !looped.value, loop_frame: undefined });
}

const warped = computed(() => !!source.value.warp_bpm);

/** The tempo the material seems to have. */
const ownTempo = computed(() => found.value?.bpm ?? settings.value.tempo);

function toggleWarp(): void {
  if (warped.value) return change({ warp_bpm: undefined });
  // Markers from before are still there; the tempo goes with them.
  const [a, b] = (source.value.markers ?? []).slice(-2);
  const kept = a && b && ((b.beat - a.beat) / (b.frame - a.frame)) * 60 * sampleRate.value;
  change({ warp_bpm: kept || ownTempo.value, rate: undefined });
}

const bpm = computed(() => Math.round((source.value.warp_bpm ?? ownTempo.value) * 100) / 100);

function setTempo(value: number): void {
  void edit(withTempo(source.value, value));
}

const MODES: WarpMode[] = ["beats", "tones", "texture", "re_pitch", "complex"];
const modeOptions = computed(() =>
  MODES.map((mode) => ({ id: mode, label: i18n.t(`clip.mode.${mode}`) })),
);

function reverse(): void {
  void edit(reversedSource(source.value, total.value, sampleRate.value));
}

// ---- Knobs: shown while turning, applied on release ----

const turning = reactive<{ transpose?: number; detune?: number; gain?: number }>({});
const transpose = computed(() => Math.round(source.value.pitch_semitones ?? 0));
const detune = computed(() =>
  Math.round(((source.value.pitch_semitones ?? 0) - transpose.value) * 100),
);
const gain = computed(() => source.value.gain_db ?? 0);
const signed = (value: number, unit: string): string => `${value > 0 ? "+" : ""}${value} ${unit}`;

async function release(knob: keyof typeof turning, value: number): Promise<void> {
  if (knob === "gain") await edit({ ...source.value, gain_db: value });
  else {
    const semitones = knob === "transpose" ? value : transpose.value;
    const cents = knob === "detune" ? value : detune.value;
    const pitch = Math.min(24, Math.max(-24, semitones + cents / 100));
    await edit({ ...source.value, pitch_semitones: pitch });
  }
  delete turning[knob];
}

// ---- Menus ----

interface Entry extends Omit<ContextMenuItem, "children"> {
  run: () => unknown;
}
const menu = reactive({ open: false, x: 0, y: 0, items: [] as Entry[] });

function openMenu(e: MouseEvent, items: Entry[]): void {
  Object.assign(menu, { open: true, x: e.clientX, y: e.clientY, items });
}

function onSelect(id: string): void {
  menu.open = false;
  void menu.items.find((item) => item.id === id)?.run();
}

/** Note values, in beats. */
const GRIDS = [1, 1 / 2, 1 / 4, 1 / 8];
const gridName = (beats: number): string => `1/${4 / beats}`;

/** Hits in the part of the file that is played, always including its start. */
function playedHits(): number[] {
  const { offset_frames: from, loop_frame: loop = from } = source.value;
  const end = endOf(source.value);
  return hits.value.filter((frame) => frame >= Math.min(from, loop) && frame < end - 1);
}

function quantize(grid: number): void {
  const curve = warpCurve(source.value, sampleRate.value);
  if (!curve) return;
  const frames = playedHits();
  const markers = quantizedMarkers(frames, endOf(source.value), curve, grid, sampleRate.value);
  if (markers.length < 3) return layout.notify(i18n.t("clip.noHits"));
  const { warp_bpm: tempoAfter } = source.value;
  void edit(withMarkers(source.value, markers, tempoAfter!, total.value, sampleRate.value));
}

function openQuantize(e: MouseEvent): void {
  openMenu(
    e,
    GRIDS.map((grid) => ({ id: gridName(grid), label: gridName(grid), run: () => quantize(grid) })),
  );
}

const MAX_SLICES = 256;

async function slice(beats: number[]): Promise<void> {
  const from = props.clip.start;
  const to = from + props.clip.length;
  const inside = beats.filter((beat) => beat > from + 1e-3 && beat < to - 1e-3);
  if (inside.length === 0) return layout.notify(i18n.t("clip.noHits"));
  if (inside.length > MAX_SLICES) return layout.notify(i18n.t("clip.tooManySlices"));
  try {
    await project.sliceClip(props.track, props.clip.id, inside);
  } catch (err) {
    layout.notify(i18n.t("error.clip", { error: String(err) }));
  }
}

async function toSampler(): Promise<void> {
  try {
    await project.clipToSampler(props.track, props.clip.id);
  } catch (err) {
    layout.notify(i18n.t("error.clip", { error: String(err) }));
  }
}

/** Beats of the timeline on which any of `frames` is heard, repetitions included. */
function beatsOf(frames: number[]): number[] {
  const { clip } = props;
  const to = clip.start + clip.length;
  return clipPasses(source.value, total.value, sampleRate.value, clip.start, to, tempo.value).flatMap(
    (pass) =>
      frames
        .map((frame) => pass.timing.beatAt(frame))
        .filter((beat) => beat >= pass.from - 1e-6 && beat < pass.to - 1e-6),
  );
}

function every(step: number): number[] {
  const { start: from, length } = props.clip;
  const first = Math.floor(from / step) + 1;
  const count = Math.max(0, Math.ceil((from + length) / step) - first);
  return Array.from({ length: Math.min(count, MAX_SLICES + 1) }, (_, i) => (first + i) * step);
}

function openSlice(e: MouseEvent): void {
  const markers = source.value.markers ?? [];
  // Clips in the grid cannot be cut: there is no room for the pieces.
  const disabled = !!props.slot;
  openMenu(e, [
    { id: "hits", label: i18n.t("clip.sliceHits"), disabled, run: () => slice(beatsOf(playedHits())) },
    {
      id: "markers",
      label: i18n.t("clip.sliceMarkers"),
      disabled: disabled || !warped.value || markers.length === 0,
      run: () => slice(beatsOf(markers.map((m) => m.frame))),
    },
    {
      id: "bar",
      label: i18n.t("session.oneBar"),
      disabled,
      divided: true,
      run: () => slice(every(bar.value)),
    },
    ...GRIDS.slice(0, 3).map((grid) => ({
      id: gridName(grid),
      label: gridName(grid),
      disabled,
      run: () => slice(every(grid)),
    })),
    { id: "sampler", label: i18n.t("clip.toSampler"), divided: true, run: toSampler },
  ]);
}

function onSampleMenu(e: MouseEvent, frame: number, marker: number | null): void {
  const audio = source.value;
  const curve = warpCurve(audio, sampleRate.value);
  const markers = audio.markers ?? [];
  const end = endOf(audio);
  const warpItems: Entry[] = curve
    ? [
        marker === null
          ? {
              id: "add",
              label: i18n.t("clip.addMarker"),
              run: () => edit(addedMarker(audio, frame, sampleRate.value)),
            }
          : {
              id: "remove",
              label: i18n.t("clip.removeMarker"),
              run: () => change({ markers: markers.filter((_, i) => i !== marker) }),
            },
        {
          id: "clear",
          label: i18n.t("clip.clearMarkers"),
          disabled: markers.length === 0,
          run: () => change({ markers: undefined }),
        },
        {
          id: "first",
          label: i18n.t("clip.firstBeat"),
          run: () => {
            const pinned = addedMarker(audio, frame, sampleRate.value);
            const shift = curve.at(frame);
            return edit({
              ...pinned,
              markers: pinned.markers?.map((m) => ({ ...m, beat: m.beat - shift })),
            });
          },
        },
      ]
    : [];
  openMenu(e, [
    ...warpItems,
    {
      id: "start",
      label: i18n.t("clip.startHere"),
      divided: warpItems.length > 0,
      disabled: frame >= end,
      run: () => change({ offset_frames: frame, frames: end - frame }),
    },
    {
      id: "end",
      label: i18n.t("clip.endHere"),
      disabled: frame <= audio.offset_frames,
      run: () => change({ frames: frame - audio.offset_frames }),
    },
    {
      id: "loop",
      label: i18n.t("clip.loopHere"),
      disabled: !!props.slot || !audio.repeat || frame >= end,
      run: () => change({ loop_frame: frame }),
    },
  ]);
}
</script>

<template>
  <section class="clip-panel" dir="ltr" :aria-label="i18n.t('clip.title')" :style="{ '--track-hue': String(hue) }">
    <div class="controls">
      <div class="head" :title="source.path">{{ name }}</div>

      <div class="row">
        <button class="toggle" :aria-pressed="warped" :disabled="!wave" @click="toggleWarp">
          {{ i18n.t("clip.warp") }}
        </button>
        <template v-if="warped">
          <NumberField
            :model-value="bpm"
            :sr-label="i18n.t('clip.tempo')"
            :title="i18n.t('clip.tempo')"
            :min="10"
            :max="999"
            :decimals="2"
            input-width="48px"
            @update:model-value="setTempo"
          />
          <button class="small" :title="i18n.t('clip.half')" :aria-label="i18n.t('clip.half')" @click="setTempo(source.warp_bpm! / 2)">÷2</button>
          <button class="small" :title="i18n.t('clip.double')" :aria-label="i18n.t('clip.double')" @click="setTempo(source.warp_bpm! * 2)">×2</button>
        </template>
        <template v-else>
          <span class="caption">{{ i18n.t("inspector.rate") }}</span>
          <NumberField
            :model-value="source.rate ?? 1"
            :sr-label="i18n.t('inspector.rate')"
            :min="0.25"
            :max="4"
            :step="0.01"
            :decimals="2"
            @update:model-value="(rate) => change({ rate })"
          />
        </template>
      </div>

      <div class="row">
        <Md3Select
          class="mode"
          :model-value="source.warp_mode ?? 'tones'"
          :options="modeOptions"
          :label="i18n.t('clip.mode')"
          :title="i18n.t(`clip.mode.${source.warp_mode ?? 'tones'}.hint`)"
          @update:model-value="(mode) => change({ warp_mode: mode as WarpMode })"
        />
        <button class="small wide" :disabled="!warped || !found" @click="openQuantize">
          {{ i18n.t("clip.quantize") }}
        </button>
      </div>

      <div class="row">
        <button class="toggle" :aria-pressed="looped" @click="toggleLoop">
          {{ i18n.t("clip.loop") }}
        </button>
        <button class="toggle" :aria-pressed="!!source.reverse" :disabled="!wave" @click="reverse">
          {{ i18n.t("clip.reverse") }}
        </button>
        <button
          class="small wide"
          :disabled="!found"
          @click="openSlice"
        >
          {{ i18n.t("clip.slice") }}
        </button>
      </div>

      <div class="row fades">
        <label v-for="edge in (['fade_in', 'fade_out'] as const)" :key="edge">
          <span class="caption">{{ i18n.t(`clip.${edge}`) }}</span>
          <NumberField
            :model-value="Math.round((source[edge] ?? 0) * 1000)"
            :sr-label="i18n.t(`clip.${edge}`)"
            :max="60000"
            :step="10"
            @update:model-value="(ms) => change({ [edge]: ms / 1000 })"
          />
        </label>
      </div>
    </div>

    <div class="knobs">
      <Md3Knob
        :model-value="turning.transpose ?? transpose"
        :min="-24"
        :max="24"
        :step="1"
        :default="0"
        :size="40"
        :label="i18n.t('clip.transpose')"
        :display="signed(turning.transpose ?? transpose, 'st')"
        :disabled="source.warp_mode === 're_pitch'"
        @update:model-value="(v) => (turning.transpose = v)"
        @commit="(v) => release('transpose', v)"
      />
      <Md3Knob
        :model-value="turning.detune ?? detune"
        :min="-50"
        :max="50"
        :step="1"
        :default="0"
        :size="40"
        :label="i18n.t('clip.detune')"
        :display="signed(turning.detune ?? detune, 'ct')"
        :disabled="source.warp_mode === 're_pitch'"
        @update:model-value="(v) => (turning.detune = v)"
        @commit="(v) => release('detune', v)"
      />
      <Md3Knob
        :model-value="turning.gain ?? gain"
        :min="-36"
        :max="24"
        :step="0.5"
        :default="0"
        :size="40"
        :label="i18n.t('clip.gain')"
        :display="signed(turning.gain ?? gain, 'dB')"
        @update:model-value="(v) => (turning.gain = v)"
        @commit="(v) => release('gain', v)"
      />
    </div>

    <div class="material">
      <SampleView
        v-if="wave"
        :key="clip.id"
        :source="turning.gain === undefined ? source : { ...source, gain_db: turning.gain }"
        :wave="wave"
        :hits="hits"
        :bar="bar"
        :looped="looped"
        :loop-start="!slot && !!source.repeat"
        :playing="playing"
        :edit="edit"
        @menu="onSampleMenu"
      />
      <p v-else class="hint">{{ problem || i18n.t("clip.loading") }}</p>
    </div>

    <ContextMenu
      :open="menu.open"
      :x="menu.x"
      :y="menu.y"
      :items="menu.items"
      @select="onSelect"
      @close="menu.open = false"
    />
  </section>
</template>

<style scoped>
.clip-panel {
  flex: 1;
  display: flex;
  min-width: 0;
}
.controls {
  flex: 0 0 262px;
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 6px 8px;
  overflow-y: auto;
}
.head {
  overflow: hidden;
  padding: 2px 6px;
  border-radius: 2px;
  background-color: hsl(var(--track-hue) 45% 42%);
  color: white;
  font-size: 11.5px;
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.row {
  display: flex;
  align-items: center;
  gap: 5px;
}
.row :deep(.step) {
  height: 26px;
}
.row :deep(.step-btn) {
  height: 20px;
}
.mode {
  flex: 1;
  height: 26px;
}
.toggle,
.small {
  height: 26px;
  padding: 0 9px;
  border: 1px solid rgb(var(--md-outline-variant));
  border-radius: 3px;
  background-color: rgb(var(--md-surface-container-high));
  color: rgb(var(--md-on-surface));
  font-size: 11.5px;
  cursor: pointer;
}
.toggle {
  flex: 0 1 auto;
}
.toggle[aria-pressed="true"] {
  border-color: transparent;
  background-color: rgb(var(--md-primary));
  color: rgb(var(--md-on-primary));
}
.small {
  padding: 0 6px;
}
.wide {
  flex: 1;
}
.toggle:hover:not(:disabled),
.small:hover:not(:disabled) {
  filter: brightness(1.08);
}
.toggle:disabled,
.small:disabled {
  opacity: 0.45;
  cursor: default;
}
.toggle:focus-visible,
.small:focus-visible {
  outline: 2px solid rgb(var(--md-primary));
  outline-offset: 1px;
}
.caption {
  color: rgb(var(--md-on-surface-variant));
  font-size: 11px;
}
.fades {
  justify-content: space-between;
}
.fades label {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.knobs {
  flex: 0 0 72px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: space-evenly;
  border-inline: 1px solid rgb(var(--md-outline-variant) / 0.5);
}
.material {
  flex: 1;
  min-width: 0;
  display: flex;
  --wave-color: hsl(var(--track-hue) 50% 52%);
  background-color: rgb(var(--md-surface));
}
.hint {
  margin: auto;
  color: rgb(var(--md-on-surface-muted));
  font-size: 12px;
}
</style>
