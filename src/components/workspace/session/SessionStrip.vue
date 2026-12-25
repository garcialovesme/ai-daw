<script setup lang="ts">
/** Compact channel strip below a column of the clip grid. */
import { computed } from "vue";
import ChannelMeter from "@/components/common/ChannelMeter.vue";
import Md3Slider from "@/components/common/Md3Slider.vue";
import type { useChannelMix, MixStrip } from "@/composables/useChannelMix";
import { useI18n } from "@/i18n";
import { useMetersStore } from "@/stores/meters";
import { useProjectStore } from "@/stores/project";

const props = defineProps<{
  strip: MixStrip;
  name: string;
  controls: ReturnType<typeof useChannelMix>;
}>();

const i18n = useI18n();
const meters = useMetersStore();

const project = useProjectStore();

const armed = computed(
  () => project.project?.tracks.find((t) => t.id === props.strip.id)?.routing?.armed === true,
);
const gain = computed(() => props.controls.shownGain(props.strip));
const position = computed(() => `${props.controls.faderRatio(gain.value) * 100}%`);
const level = computed(() =>
  props.strip.master ? meters.master : meters.track(props.strip.id),
);
</script>

<template>
  <div class="strip" :class="{ muted: strip.mix.mute }">
    <Md3Slider
      v-if="!strip.master"
      class="pan"
      :model-value="controls.shownPan(strip)"
      :min="-1"
      :max="1"
      :step="0.02"
      :label="i18n.t('mix.panNamed', { name })"
      @update:model-value="(v: number) => controls.onPanInput(strip, v)"
      @commit="(v: number) => controls.onPanCommit(strip, v)"
    />
    <div v-else class="pan" />
    <div class="levels">
      <div class="side">
        <span class="gain tabular" :title="i18n.t('mix.volume')">{{ gain.toFixed(1) }}</span>
        <template v-if="!strip.master">
          <button
            class="toggle mute"
            :class="{ on: strip.mix.mute }"
            :aria-pressed="strip.mix.mute"
            :aria-label="i18n.t('mix.muteNamed', { name })"
            :title="strip.mix.mute ? i18n.t('tracks.unmute') : i18n.t('tracks.mute')"
            @click="controls.toggleMute(strip)"
          >
            M
          </button>
          <button
            class="toggle solo"
            :class="{ on: strip.mix.solo }"
            :aria-pressed="strip.mix.solo"
            :aria-label="i18n.t('mix.soloNamed', { name })"
            :title="strip.mix.solo ? i18n.t('tracks.unsolo') : i18n.t('tracks.solo')"
            @click="controls.toggleSolo(strip)"
          >
            S
          </button>
          <button
            class="toggle arm"
            :class="{ on: armed }"
            :aria-pressed="armed"
            :aria-label="i18n.t('tracks.armNamed', { name })"
            :title="i18n.t(armed ? 'tracks.disarm' : 'tracks.arm')"
            @click="project.toggleArmed(strip.id, $event.ctrlKey || $event.metaKey)"
          >
            ●
          </button>
        </template>
      </div>
      <div
        class="fader"
        role="slider"
        tabindex="0"
        :aria-label="i18n.t('mix.gainNamed', { name })"
        :aria-valuemin="controls.MIN_DB"
        :aria-valuemax="controls.MAX_DB"
        :aria-valuenow="strip.mix.gain_db"
        @pointerdown="controls.beginGainDrag($event, strip)"
        @pointermove="controls.onGainMove($event, strip)"
        @dblclick="controls.resetGain(strip)"
      >
        <span class="rail" />
        <span class="zero" :style="{ bottom: `${controls.faderRatio(0) * 100}%` }" />
        <span class="knob" :style="{ bottom: position }" />
      </div>
      <ChannelMeter :value="level" :label="name" @reset="meters.clearClip()" />
    </div>
  </div>
</template>

<style scoped>
.strip {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 6px 8px 8px;
}
.strip.muted .fader,
.strip.muted .pan {
  opacity: 0.45;
}
.pan {
  height: 18px;
}
.levels {
  display: flex;
  justify-content: space-between;
  height: 128px;
}
.side {
  display: flex;
  flex-direction: column;
  gap: 4px;
  width: 36px;
}
.gain {
  height: 18px;
  border-radius: 2px;
  background-color: rgb(var(--md-on-surface) / 0.07);
  font-size: 10.5px;
  line-height: 18px;
  text-align: center;
}
.toggle {
  height: 20px;
  padding: 0;
  border: 0;
  border-radius: 2px;
  background-color: rgb(var(--md-on-surface) / 0.1);
  color: rgb(var(--md-on-surface-variant));
  font-size: 10.5px;
  font-weight: 700;
  cursor: pointer;
}
.toggle:hover {
  background-color: rgb(var(--md-on-surface) / 0.18);
}
.toggle.mute.on {
  background-color: rgb(var(--md-error));
  color: rgb(var(--md-on-error));
}
.toggle.solo.on {
  background-color: rgb(var(--md-primary));
  color: rgb(var(--md-on-primary));
}
.toggle.arm {
  color: rgb(var(--md-error));
}
.toggle.arm.on {
  background-color: rgb(var(--md-error));
  color: rgb(var(--md-on-error));
}
.fader {
  position: relative;
  width: 24px;
  margin: 6px 0;
  cursor: ns-resize;
  touch-action: none;
}
.rail,
.zero,
.knob {
  position: absolute;
  left: 50%;
}
.rail {
  top: 0;
  bottom: 0;
  width: 3px;
  margin-left: -1.5px;
  border-radius: 1.5px;
  background-color: rgb(var(--md-on-surface) / 0.16);
}
.zero {
  width: 14px;
  height: 1px;
  margin-left: -7px;
  background-color: rgb(var(--md-on-surface) / 0.4);
}
.knob {
  width: 18px;
  height: 10px;
  margin: 0 0 -5px -9px;
  border-radius: 2px;
  background: linear-gradient(
    rgb(var(--md-on-surface) / 0.75) 45%,
    rgb(var(--md-surface)) 45% 55%,
    rgb(var(--md-on-surface) / 0.75) 55%
  );
}
.fader:focus-visible {
  outline: 2px solid rgb(var(--md-primary));
  outline-offset: 2px;
}
</style>
