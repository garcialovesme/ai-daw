<script setup lang="ts">
/**
 * One device of the chain: a title bar and its main parameters as knobs.
 *
 * A knob is heard while it turns (`live`); letting go makes one edit (`commit`).
 */
import { computed, ref, watch } from "vue";
import { ArrowTopRightOnSquareIcon, XMarkIcon } from "@heroicons/vue/24/outline";
import Md3Knob from "@/components/common/Md3Knob.vue";
import { canonicalPluginId, mainParams, samplePath, type ParamSpec } from "@/data/plugins";
import { useI18n } from "@/i18n";
import { usePluginsStore } from "@/stores/plugins";
import SamplerView from "./SamplerView.vue";

const props = defineProps<{
  pluginId: string;
  values: Record<string, number>;
  /** Instruments cannot be bypassed: `null` leaves the switch out. */
  enabled: boolean | null;
  sidechain?: string | null;
}>();

const emit = defineEmits<{
  (e: "live", param: string, value: number): void;
  (e: "commit", param: string, value: number): void;
  (e: "toggle"): void;
  (e: "open"): void;
  (e: "params"): void;
  (e: "remove"): void;
  (e: "grab", event: PointerEvent): void;
}>();

const plugins = usePluginsStore();
const i18n = useI18n();

watch(
  () => props.pluginId,
  (id) => void plugins.ensureParams(id),
  { immediate: true },
);

const all = computed(() => plugins.paramsOf(props.pluginId).filter((p) => !p.isHidden && !p.isBypass));
const shownParams = computed(() => mainParams(canonicalPluginId(props.pluginId), all.value));
/** The file a sampler plays; `null` for any other device. */
const sample = computed(() => samplePath(props.pluginId));
const title = computed(() => plugins.name(props.pluginId));

/** Why the device stays silent, if it could not be loaded. */
const problem = computed(() => plugins.problems[canonicalPluginId(props.pluginId)]);

/** Values of knobs that are being turned, until the project has caught up. */
const drafts = ref<Record<string, number>>({});
watch(() => props.values, () => (drafts.value = {}));

function valueOf(spec: ParamSpec): number {
  return drafts.value[spec.id] ?? props.values[spec.id] ?? spec.default;
}

function text(spec: ParamSpec): string {
  const value = valueOf(spec);
  const label = spec.valueLabels?.[Math.round(value - spec.min)];
  if (label) return label;
  const unit = spec.unit?.trim() ?? "";
  return `${value.toFixed(spec.digits ?? 2)}${unit && !unit.startsWith(":") ? " " : ""}${unit}`;
}

const current = computed(() =>
  Object.fromEntries(all.value.map((spec) => [spec.id, valueOf(spec)])),
);

function turn(param: string, value: number): void {
  drafts.value = { ...drafts.value, [param]: value };
  emit("live", param, value);
}
</script>

<template>
  <article class="device" :class="{ off: enabled === false }">
    <header @pointerdown="emit('grab', $event)" @dblclick="emit('open')">
      <button
        v-if="enabled !== null"
        class="power"
        :aria-pressed="enabled"
        :aria-label="i18n.t(enabled ? 'insert.bypass' : 'insert.enable')"
        :title="i18n.t(enabled ? 'insert.bypass' : 'insert.enable')"
        @pointerdown.stop
        @dblclick.stop
        @click="emit('toggle')"
      >
        <span aria-hidden="true" />
      </button>
      <span class="name" :title="title">{{ title }}</span>
      <span v-if="sidechain" class="sidechain" :title="i18n.t('insert.sidechainFrom', { source: sidechain })">
        SC
      </span>
      <button
        class="icon"
        :aria-label="i18n.t('inspector.openInterface', { name: title })"
        :title="i18n.t('panel.openEditor')"
        @pointerdown.stop
        @dblclick.stop
        @click="emit('open')"
      >
        <ArrowTopRightOnSquareIcon />
      </button>
      <button
        class="icon"
        :aria-label="`${i18n.t('common.remove')}: ${title}`"
        :title="i18n.t('common.remove')"
        @pointerdown.stop
        @dblclick.stop
        @click="emit('remove')"
      >
        <XMarkIcon />
      </button>
    </header>
    <div class="body">
      <SamplerView
        v-if="sample !== null && all.length > 0"
        :path="sample"
        :values="current"
        @live="turn"
        @commit="(param, value) => emit('commit', param, value)"
      />
      <p v-if="problem" class="problem" role="alert">{{ problem }}</p>
      <div v-else class="knobs">
        <Md3Knob
          v-for="spec in shownParams"
          :key="spec.id"
          :model-value="valueOf(spec)"
          :min="spec.min"
          :max="spec.max"
          :step="spec.step"
          :default="spec.default"
          :size="34"
          :label="spec.name"
          :display="text(spec)"
          @update:model-value="turn(spec.id, $event)"
          @commit="emit('commit', spec.id, $event)"
        />
        <p v-if="shownParams.length === 0" class="none">{{ i18n.t("params.empty") }}</p>
      </div>
    </div>
    <button v-if="all.length > shownParams.length" class="more" @click="emit('params')">
      {{ i18n.t("devices.allParams", { count: all.length }) }}
    </button>
  </article>
</template>

<style scoped>
.device {
  display: flex;
  flex-direction: column;
  flex: 0 0 auto;
  min-width: 150px;
  height: 100%;
  border-radius: 3px;
  background-color: rgb(var(--md-on-surface) / 0.06);
}
header {
  display: flex;
  align-items: center;
  gap: 6px;
  flex: 0 0 24px;
  padding: 0 4px 0 8px;
  border-radius: 3px 3px 0 0;
  background-color: rgb(var(--md-on-surface) / 0.1);
  font-size: 11.5px;
  user-select: none;
}
.name {
  /* The knobs decide how wide the device is, not its name. */
  flex: 1 1 0;
  width: 0;
  overflow: hidden;
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.power {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 16px;
  height: 20px;
  margin-inline-start: -4px;
  padding: 0;
  border: 0;
  background: transparent;
  cursor: pointer;
}
.power span {
  width: 10px;
  height: 10px;
  border-radius: 50%;
  background-color: rgb(var(--md-primary));
}
.off .power span {
  background-color: rgb(var(--md-on-surface) / 0.3);
}
.off .name,
.off .body {
  opacity: 0.5;
}
.sidechain {
  padding: 0 3px;
  border-radius: 3px;
  background-color: rgb(var(--md-primary));
  color: rgb(var(--md-on-primary));
  font-size: 9px;
  font-weight: 700;
}
.icon {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  padding: 0;
  border: 0;
  background: transparent;
  color: rgb(var(--md-on-surface-variant));
  cursor: pointer;
}
.icon:hover {
  color: rgb(var(--md-on-surface));
}
.icon svg {
  width: 13px;
  height: 13px;
}
.body {
  flex: 1;
  min-height: 0;
  display: flex;
}
.knobs {
  flex: 1;
  min-height: 0;
  display: grid;
  grid-auto-flow: column;
  grid-template-rows: repeat(2, minmax(0, 1fr));
  grid-auto-columns: 70px;
  align-items: center;
  justify-content: start;
  padding: 4px 6px;
}
.none {
  grid-row: 1 / -1;
  width: 140px;
  margin: 0 4px;
  color: rgb(var(--md-on-surface-muted));
  font-size: 11px;
}
.problem {
  width: 260px;
  margin: 0;
  padding: 8px 10px;
  overflow-y: auto;
  font-size: 11px;
  color: rgb(var(--md-error));
  line-height: 1.4;
}
.more {
  flex: 0 0 20px;
  padding: 0 8px;
  border: 0;
  border-top: 1px solid rgb(var(--md-outline-variant) / 0.4);
  background: transparent;
  color: rgb(var(--md-on-surface-variant));
  font-size: 10.5px;
  text-align: start;
  cursor: pointer;
}
.more:hover {
  color: rgb(var(--md-on-surface));
}
</style>
