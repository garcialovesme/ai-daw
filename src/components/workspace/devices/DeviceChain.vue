<script setup lang="ts">
/** The instrument and effects of the selected track, left to right in the order of the signal. */
import { computed, onUnmounted, reactive, ref } from "vue";
import { monitorParam } from "@/api/tauri";
import { usePluginInterface } from "@/composables/usePluginInterface";
import { useI18n } from "@/i18n";
import { useLayoutStore } from "@/stores/layout";
import { useParamBrowserStore } from "@/stores/paramBrowser";
import { useProjectStore } from "@/stores/project";
import { useSelectionStore } from "@/stores/selection";
import { trackHue } from "@/utils/trackColor";
import DeviceCard from "./DeviceCard.vue";

const store = useProjectStore();
const selection = useSelectionStore();
const layout = useLayoutStore();
const paramBrowser = useParamBrowserStore();
const pluginInterface = usePluginInterface();
const i18n = useI18n();

const track = computed(() => selection.track);
const hue = computed(() =>
  trackHue((store.project?.tracks ?? []).findIndex((t) => t.id === track.value?.id)),
);

function trackName(id: number | undefined): string | null {
  return store.project?.tracks.find((t) => t.id === id)?.name ?? null;
}

async function run(work: Promise<unknown>): Promise<void> {
  try {
    await work;
  } catch (err) {
    layout.notify(String(err));
  }
}

// ---- Knobs ----

let pending: (() => Promise<void>) | null = null;
let frame = 0;

/** Sends the latest value of the knob being turned, at most once per frame. */
function live(trackId: number, effect: number | null, param: string, value: number): void {
  pending = () => monitorParam(trackId, effect, param, value);
  if (frame) return;
  frame = requestAnimationFrame(() => {
    frame = 0;
    void pending?.();
  });
}
onUnmounted(() => cancelAnimationFrame(frame));

// ---- Reordering ----

const chain = ref<HTMLElement | null>(null);
/** `to` is the gap the device would land in, counted before it is taken out. */
const drag = reactive({ from: -1, to: -1 });
let pressX = 0;

function grab(e: PointerEvent, index: number): void {
  if (e.button !== 0) return;
  drag.from = index;
  drag.to = -1;
  pressX = e.clientX;
  window.addEventListener("pointermove", onMove);
  window.addEventListener("pointerup", onRelease);
  window.addEventListener("pointercancel", letGo);
}

function onMove(e: PointerEvent): void {
  if (drag.to < 0 && Math.abs(e.clientX - pressX) < 5) return;
  const cards = [...(chain.value?.querySelectorAll<HTMLElement>("[data-effect]") ?? [])];
  const after = cards.findIndex((card) => {
    const box = card.getBoundingClientRect();
    return e.clientX < box.left + box.width / 2;
  });
  drag.to = after < 0 ? cards.length : after;
}

function onRelease(): void {
  const { from, to } = drag;
  letGo();
  const target = to > from ? to - 1 : to;
  if (track.value && to >= 0 && target !== from) {
    void run(store.moveEffect(track.value.id, from, target));
  }
}

function letGo(): void {
  drag.from = -1;
  drag.to = -1;
  window.removeEventListener("pointermove", onMove);
  window.removeEventListener("pointerup", onRelease);
  window.removeEventListener("pointercancel", letGo);
}
onUnmounted(letGo);
</script>

<template>
  <section class="devices" dir="ltr" :aria-label="i18n.t('devices.title')">
    <p v-if="!track" class="hint">{{ i18n.t("devices.noTrack") }}</p>
    <template v-else>
      <div class="owner" :style="{ '--track-hue': String(hue) }" :title="track.name">
        <span>{{ track.name }}</span>
      </div>
      <div ref="chain" :key="track.id" class="chain" :data-drop-track="track.id">
        <DeviceCard
          v-if="track.instrument"
          :plugin-id="track.instrument.plugin_id"
          :values="track.instrument.params"
          :enabled="null"
          @live="(param, value) => live(track!.id, null, param, value)"
          @commit="(param, value) => run(store.setParam(track!.id, param, value))"
          @open="pluginInterface.open(track.id, track.instrument.plugin_id)"
          @params="paramBrowser.open({ trackId: track.id, pluginId: track.instrument.plugin_id })"
          @remove="run(store.setTrackInstrument(track.id, ''))"
        />
        <div v-else class="empty">{{ i18n.t("devices.noInstrument") }}</div>

        <div
          v-for="(fx, i) in track.effects"
          :key="`${i}:${fx.plugin_id}`"
          class="slot"
          :class="{ before: drag.to === i, held: drag.from === i && drag.to >= 0 }"
          data-effect
        >
          <DeviceCard
            :plugin-id="fx.plugin_id"
            :values="fx.params"
            :enabled="fx.enabled !== false"
            :sidechain="trackName(fx.sidechain?.track)"
            @grab="grab($event, i)"
            @live="(param, value) => live(track!.id, i, param, value)"
            @commit="(param, value) => run(store.setEffectParam(track!.id, i, param, value))"
            @toggle="run(store.setEffectEnabled(track.id, i, fx.enabled === false))"
            @open="pluginInterface.openEffect(track.id, fx.plugin_id)"
            @params="paramBrowser.open({ trackId: track.id, pluginId: fx.plugin_id })"
            @remove="run(store.removeEffect(track.id, i))"
          />
        </div>
        <div class="empty end" :class="{ before: drag.to === track.effects.length }">
          {{ i18n.t("devices.dropHere") }}
        </div>
      </div>
    </template>
  </section>
</template>

<style scoped>
.devices {
  flex: 0 0 186px;
  display: flex;
  min-width: 0;
  border-top: 1px solid rgb(var(--md-outline-variant) / 0.5);
  background-color: var(--app-card);
}
.owner {
  flex: 0 0 22px;
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
  background-color: hsl(var(--track-hue) 45% 42%);
  color: white;
  font-size: 11px;
  font-weight: 600;
}
.owner span {
  max-height: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  writing-mode: vertical-rl;
  transform: rotate(180deg);
}
.chain {
  flex: 1;
  min-width: 0;
  display: flex;
  gap: 6px;
  padding: 6px;
  overflow-x: auto;
}
.slot {
  position: relative;
  flex: 0 0 auto;
}
.held {
  opacity: 0.5;
}
.before::before {
  content: "";
  position: absolute;
  top: 0;
  bottom: 0;
  left: -4px;
  width: 2px;
  background-color: rgb(var(--md-primary));
}
.empty {
  position: relative;
  display: flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 150px;
  padding: 0 12px;
  border: 1px dashed rgb(var(--md-outline-variant) / 0.8);
  border-radius: 3px;
  color: rgb(var(--md-on-surface-muted));
  font-size: 11.5px;
  text-align: center;
}
.end {
  flex: 1 0 150px;
}
.hint {
  margin: auto;
  color: rgb(var(--md-on-surface-muted));
  font-size: 12px;
}
</style>
