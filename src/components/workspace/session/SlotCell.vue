<script setup lang="ts">
/**
 * One cell of the clip grid: a clip with its launch button, or an empty slot with a stop button.
 *
 * Takes plain values only, so that Vue skips the cells that did not change while clips play.
 */
import { nextTick, ref, watch } from "vue";
import type { SessionSlot } from "@/api/types";
import { useI18n } from "@/i18n";

const props = defineProps<{
  slotData?: SessionSlot;
  name: string;
  trackName: string;
  playing: boolean;
  queued: boolean;
  /** The sounding clip will stop at the next grid line. */
  stopping: boolean;
  /** Something of this track is sounding or about to. */
  active: boolean;
  selected: boolean;
  dropTarget: boolean;
  renaming: boolean;
}>();

const emit = defineEmits<{
  (e: "launch"): void;
  (e: "stop"): void;
  (e: "rename", name: string | null): void;
}>();

const i18n = useI18n();
const input = ref<HTMLInputElement | null>(null);

watch(
  () => props.renaming,
  async (on) => {
    if (!on) return;
    await nextTick();
    input.value?.select();
  },
);

function finish(commit: boolean): void {
  if (props.renaming) emit("rename", commit ? (input.value?.value.trim() ?? null) : null);
}
</script>

<template>
  <div class="cell" :class="{ filled: slotData, playing, queued, selected, drop: dropTarget }">
    <template v-if="slotData">
      <button
        class="launch"
        :class="{ blink: queued || stopping }"
        tabindex="-1"
        :aria-label="i18n.t('session.launch', { name })"
        @pointerdown.stop
        @dblclick.stop
        @click.stop="emit('launch')"
      >
        <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M2 1 L9 5 L2 9 Z" /></svg>
      </button>
      <input
        v-if="renaming"
        ref="input"
        class="name-input"
        :value="name"
        :aria-label="i18n.t('common.rename')"
        @pointerdown.stop
        @dblclick.stop
        @keydown.enter.stop="finish(true)"
        @keydown.esc.stop="finish(false)"
        @blur="finish(true)"
      />
      <span v-else class="name" :title="name">{{ name }}</span>
      <span
        v-if="slotData.looped === false"
        class="once"
        :title="i18n.t('session.playsOnce')"
        aria-hidden="true"
        >1×</span
      >
    </template>
    <button
      v-else
      class="stop"
      :class="{ active }"
      tabindex="-1"
      :aria-label="i18n.t('session.stopTrack', { name: trackName })"
      @pointerdown.stop
      @dblclick.stop
      @click.stop="emit('stop')"
    >
      <span aria-hidden="true" />
    </button>
  </div>
</template>

<style scoped>
.cell {
  position: relative;
  display: flex;
  align-items: center;
  height: var(--slot-h);
  border-radius: 3px;
  background-color: rgb(var(--md-on-surface) / 0.035);
  color: rgb(var(--md-on-surface-variant));
  user-select: none;
  touch-action: none;
}
.cell:not(.filled):hover {
  background-color: rgb(var(--md-on-surface) / 0.07);
}
.cell.filled {
  background-color: hsl(var(--track-hue) var(--track-clip-bg-s) var(--track-clip-bg-l));
  color: rgb(var(--md-on-surface));
}
.cell.playing {
  background-color: hsl(var(--track-hue) var(--track-live-s) var(--track-live-l));
}
.cell.selected {
  box-shadow: inset 0 0 0 1.5px rgb(var(--md-on-surface) / 0.85);
}
.cell.drop {
  box-shadow: inset 0 0 0 2px rgb(var(--md-primary));
}
.launch,
.stop {
  flex: 0 0 auto;
  width: 24px;
  height: 100%;
  display: grid;
  place-items: center;
  padding: 0;
  border: 0;
  background: transparent;
  cursor: pointer;
}
.launch {
  border-radius: 3px 0 0 3px;
  color: hsl(var(--track-hue) var(--track-blip-s) var(--track-blip-l));
}
.launch:hover {
  background-color: rgb(var(--md-on-surface) / 0.16);
}
.launch svg {
  width: 10px;
  height: 10px;
  fill: currentColor;
}
.cell.playing .launch,
.cell.queued .launch {
  color: rgb(var(--live));
}
.blink svg {
  animation: blink 0.4s steps(2, jump-none) infinite;
}
@keyframes blink {
  from {
    opacity: 1;
  }
  to {
    opacity: 0.15;
  }
}
.stop span {
  width: 7px;
  height: 7px;
  border-radius: 1px;
  background-color: rgb(var(--md-on-surface) / 0.18);
}
.stop.active span {
  background-color: rgb(var(--md-on-surface) / 0.55);
}
.stop:hover span {
  background-color: rgb(var(--md-on-surface));
}
.name {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  font-size: 11.5px;
  font-weight: 500;
}
.name-input {
  flex: 1 1 auto;
  min-width: 0;
  height: 20px;
  margin-inline-end: 4px;
  padding: 0 4px;
  border: 0;
  border-radius: 2px;
  outline: 1px solid rgb(var(--md-primary));
  background-color: rgb(var(--md-surface));
  color: rgb(var(--md-on-surface));
  font-size: 11.5px;
}
.once {
  padding: 0 5px;
  font-size: 9.5px;
  opacity: 0.7;
}
@media (prefers-reduced-motion: reduce) {
  .blink svg {
    animation-duration: 1.2s;
  }
}
</style>
