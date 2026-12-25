<script setup lang="ts">
/** "In/Out" of a track: where its signal comes from, when it is heard, and where it goes. */
import Md3Select from "@/components/common/Md3Select.vue";
import { useRouting } from "@/composables/useRouting";
import { useI18n } from "@/i18n";
import { MONITORS } from "@/utils/routing";

const props = defineProps<{ trackId: number; /** Side by side instead of one below the other. */ wide?: boolean }>();
const i18n = useI18n();
const io = useRouting(() => props.trackId);
const { track, kind, canSwitchKind, sendsAudio, monitor } = io;
const { inputOptions, input, tapOptions, tap } = io;
const { outputOptions, output, channelOptions, channel } = io;
</script>

<template>
  <div v-if="track" class="io" :class="{ wide }" @click.stop @dblclick.stop>
    <button
      class="label from"
      type="button"
      :disabled="!canSwitchKind"
      :title="canSwitchKind ? i18n.t('routing.switchKind') : undefined"
      @click="io.switchKind()"
    >
      {{ i18n.t(kind === "audio" ? "routing.audioFrom" : "routing.midiFrom") }}
    </button>
    <div class="pair from">
      <div class="pick">
        <Md3Select
          :model-value="input"
          :options="inputOptions"
          :label="i18n.t('routing.fromNamed', { name: track.name })"
          @select="io.setInput"
        />
      </div>
      <div class="pick" :class="{ idle: tapOptions.length === 0 }">
        <Md3Select
          :model-value="tap"
          :options="tapOptions"
          :disabled="tapOptions.length === 0"
          :label="i18n.t('routing.tapNamed', { name: track.name })"
          placeholder=""
          @select="io.setTap"
        />
      </div>
    </div>
    <div
      class="monitor"
      role="radiogroup"
      :aria-label="i18n.t('routing.monitorNamed', { name: track.name })"
      :title="i18n.t('routing.monitorHint')"
      @keydown.delete.stop="io.setMonitor(undefined)"
    >
      <button
        v-for="mode in MONITORS"
        :key="mode"
        type="button"
        role="radio"
        :class="[mode, { on: monitor === mode }]"
        :aria-checked="monitor === mode"
        @click="io.setMonitor(mode)"
      >
        {{ i18n.t(`routing.monitor.${mode}`) }}
      </button>
    </div>
    <span class="label to">{{ i18n.t(sendsAudio ? "routing.audioTo" : "routing.midiTo") }}</span>
    <div class="pair to">
      <div class="pick">
        <Md3Select
          :model-value="output"
          :options="outputOptions"
          :label="i18n.t('routing.toNamed', { name: track.name })"
          @select="io.setOutput"
        />
      </div>
      <div class="pick" :class="{ idle: channelOptions.length === 0 }">
        <Md3Select
          :model-value="channel"
          :options="channelOptions"
          :disabled="channelOptions.length === 0"
          :label="i18n.t('routing.channelNamed', { name: track.name })"
          placeholder=""
          @select="io.setChannel"
        />
      </div>
    </div>
  </div>
</template>

<style scoped>
.io {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 5px 6px 6px;
  cursor: default;
}
.label {
  padding: 0;
  border: 0;
  background: transparent;
  color: rgb(var(--md-on-surface-variant));
  font-size: 10px;
  line-height: 14px;
  text-align: start;
  white-space: nowrap;
}
button.label:not(:disabled) {
  cursor: pointer;
}
button.label:not(:disabled):hover {
  color: rgb(var(--md-on-surface));
  text-decoration: underline dotted;
}
.label.to {
  margin-top: 2px;
}
.pair {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.pick {
  min-width: 0;
}
.pick.idle {
  opacity: 0.35;
}
.pick :deep(.md3-select) {
  height: 18px;
  gap: 2px;
  padding-inline: 6px 3px;
  border: 0;
  border-radius: 2px;
  background-color: rgb(var(--md-on-surface) / 0.08);
  font-size: 10.5px;
}
.pick :deep(.md3-select:hover:not(:disabled)) {
  background-color: rgb(var(--md-on-surface) / 0.15);
}
.pick :deep(.caret) {
  width: 10px;
  height: 10px;
}
.pick.idle :deep(.caret) {
  visibility: hidden;
}
.monitor {
  display: flex;
  gap: 1px;
  margin-top: 2px;
}
.monitor button {
  flex: 1;
  min-width: 0;
  height: 17px;
  padding: 0;
  border: 0;
  background-color: rgb(var(--md-on-surface) / 0.08);
  color: rgb(var(--md-on-surface-variant));
  font-size: 10px;
  cursor: pointer;
  overflow: hidden;
}
.monitor button:first-child {
  border-radius: 2px 0 0 2px;
}
.monitor button:last-child {
  border-radius: 0 2px 2px 0;
}
.monitor button:hover {
  background-color: rgb(var(--md-on-surface) / 0.18);
}
.monitor button.on {
  background-color: rgb(var(--md-primary));
  color: rgb(var(--md-on-primary));
}
/* The input takes the place of the clips: worth noticing. */
.monitor button.in.on {
  background-color: rgb(232 146 48);
  color: rgb(24 14 0);
}
button:focus-visible {
  outline: 2px solid rgb(var(--md-primary));
  outline-offset: -1px;
}

/* Three lines that fit the height of a lane. */
.wide {
  display: grid;
  grid-template-columns: 58px minmax(0, 1fr);
  gap: 2px 4px;
  align-content: center;
  padding: 0 6px 0 0;
}
.wide .pair {
  flex-direction: row;
}
.wide .pick {
  flex: 1;
}
.wide .pick.idle {
  display: none;
}
.wide .label {
  margin: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  line-height: 18px;
}
.wide .monitor {
  grid-column: 2;
  margin: 0;
}
</style>
