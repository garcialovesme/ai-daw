<script setup lang="ts">
/** Along the bottom: the selected audio clip, or the devices of the selected track. */
import { computed } from "vue";
import { useI18n } from "@/i18n";
import { useLayoutStore } from "@/stores/layout";
import { useProjectStore } from "@/stores/project";
import { useSelectionStore } from "@/stores/selection";
import { trackHue } from "@/utils/trackColor";
import PanelResizer from "./PanelResizer.vue";
import ClipPanel from "./clip/ClipPanel.vue";
import DeviceChain from "./devices/DeviceChain.vue";

const layout = useLayoutStore();
const project = useProjectStore();
const selection = useSelectionStore();
const i18n = useI18n();

const clip = computed(() => (selection.clip?.audio ? selection.clip : null));
const shown = computed(() => (clip.value ? layout.bottomView : "devices"));
const hue = computed(() =>
  trackHue((project.project?.tracks ?? []).findIndex((t) => t.id === selection.trackId)),
);
const VIEWS = ["clip", "devices"] as const;
</script>

<template>
  <div class="bottom">
    <PanelResizer v-if="shown === 'clip'" side="bottom" @resize="layout.resizeClipPanel" />
    <div class="body" dir="ltr" :style="shown === 'clip' ? { height: `${layout.clipPanelHeight}px` } : {}">
      <div v-if="clip" class="views" role="tablist">
        <button
          v-for="view in VIEWS"
          :key="view"
          role="tab"
          :aria-selected="shown === view"
          @click="layout.bottomView = view"
        >
          <span>{{ i18n.t(`${view}.title`) }}</span>
        </button>
      </div>
      <ClipPanel
        v-if="clip && shown === 'clip'"
        :key="clip.id"
        :track="selection.trackId!"
        :clip="clip"
        :slot="selection.slot"
        :hue="hue"
      />
      <DeviceChain v-else />
    </div>
  </div>
</template>

<style scoped>
.bottom {
  flex: 0 0 auto;
  min-width: 0;
}
.body {
  display: flex;
  min-width: 0;
  border-top: 1px solid rgb(var(--md-outline-variant) / 0.5);
  background-color: var(--app-card);
}
.views {
  flex: 0 0 22px;
  display: flex;
  flex-direction: column;
  border-inline-end: 1px solid rgb(var(--md-outline-variant) / 0.5);
}
.views button {
  flex: 1;
  min-height: 0;
  overflow: hidden;
  color: rgb(var(--md-on-surface-variant));
  font-size: 11px;
  cursor: pointer;
}
.views span {
  writing-mode: vertical-rl;
  transform: rotate(180deg);
}
.views button[aria-selected="true"] {
  background-color: rgb(var(--md-primary) / 0.16);
  color: rgb(var(--md-on-surface));
  font-weight: 600;
}
.views button:focus-visible {
  outline: 2px solid rgb(var(--md-primary));
  outline-offset: -2px;
}
</style>
