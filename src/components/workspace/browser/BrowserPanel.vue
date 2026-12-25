<script setup lang="ts">
/**
 * The browser: sections on the left, their contents on the right, search on top.
 *
 * Double-click (or Enter) loads an item on the selected track, dragging puts it anywhere.
 */
import { computed, nextTick, onUnmounted, ref, watch } from "vue";
import {
  AdjustmentsHorizontalIcon,
  BookmarkIcon,
  ChevronLeftIcon,
  FolderIcon,
  MagnifyingGlassIcon,
  MusicalNoteIcon,
  PlayIcon,
  PlusIcon,
  PuzzlePieceIcon,
  SpeakerWaveIcon,
  StopIcon,
  XMarkIcon,
} from "@heroicons/vue/24/outline";
import { pickAudioToOpen, pickDirectory } from "@/api/dialogs";
import { readImportFile } from "@/api/tauri";
import type { PluginInfo } from "@/data/plugins";
import { useI18n } from "@/i18n";
import {
  baseName,
  SECTIONS,
  useBrowserStore,
  type BrowserItem,
  type BrowserSection,
} from "@/stores/browser";
import { useLayoutStore } from "@/stores/layout";
import { usePluginsStore } from "@/stores/plugins";
import { useSoundMemoriesStore } from "@/stores/soundMemories";
import { isTauri } from "@/utils/platform";

const browser = useBrowserStore();
const plugins = usePluginsStore();
const sounds = useSoundMemoriesStore();
const layout = useLayoutStore();
const i18n = useI18n();

const ICONS = {
  instruments: MusicalNoteIcon,
  effects: AdjustmentsHorizontalIcon,
  plugins: PuzzlePieceIcon,
  samples: SpeakerWaveIcon,
  saved: BookmarkIcon,
} satisfies Record<BrowserSection, unknown>;

interface Group {
  title: string;
  items: BrowserItem[];
}

const needle = computed(() => browser.query.trim().toLowerCase());

function found(...texts: string[]): boolean {
  return needle.value === "" || texts.some((text) => text.toLowerCase().includes(needle.value));
}

/** VST3, CLAP and AU plug-ins; imported SoundFonts are listed with the instruments. */
function isHosted(plugin: PluginInfo): boolean {
  return !plugin.builtin && !plugin.tags.includes("soundfont");
}

function pluginGroups(accept: (plugin: PluginInfo) => boolean): Group[] {
  const groups = new Map<string, BrowserItem[]>();
  for (const plugin of plugins.all) {
    if (!plugin.loadable || !accept(plugin)) continue;
    if (!found(plugin.name, plugin.category, ...plugin.tags)) continue;
    const items = groups.get(plugin.category) ?? [];
    items.push({ kind: "plugin", name: plugin.name, plugin });
    groups.set(plugin.category, items);
  }
  return [...groups].map(([title, items]) => ({ title, items }));
}

const savedItems = computed<BrowserItem[]>(() =>
  sounds.items
    .filter((sound) => !sound.voice && found(sound.name, ...sound.tags))
    .map((sound) => ({ kind: "sound", name: sound.name, sound })),
);

const sampleItems = computed<BrowserItem[]>(() =>
  (browser.folder?.files ?? [])
    .filter((file) => found(file.name))
    .map((file) => ({ kind: "sample", name: file.name, path: file.path })),
);

/** Folders shown in the samples section: the added ones, or those inside the open folder. */
const subfolders = computed(() =>
  (browser.folder?.folders ?? browser.places).filter((entry) => found(entry.name)),
);
const atPlaces = computed(() => browser.folder === null);

const groups = computed<Group[]>(() => {
  switch (browser.section) {
    case "instruments":
      return pluginGroups((p) => p.kind === "instrument" && !isHosted(p));
    case "effects":
      return pluginGroups((p) => p.kind === "effect" && !isHosted(p));
    case "plugins":
      return pluginGroups(isHosted);
    case "saved":
      return [{ title: "", items: savedItems.value }];
    case "samples":
      return [{ title: "", items: sampleItems.value }];
  }
  return [];
});

const isEmpty = computed(
  () =>
    groups.value.every((group) => group.items.length === 0) &&
    (browser.section !== "samples" || subfolders.value.length === 0),
);

watch(
  () => browser.section,
  (section) => {
    if (section === "saved") void sounds.refresh();
    if (section === "samples") void browser.refresh();
  },
  { immediate: true },
);

function keyOf(item: BrowserItem): string {
  if (item.kind === "plugin") return item.plugin.id;
  return item.kind === "sample" ? item.path : item.sound.id;
}

function formatOf(item: BrowserItem): string {
  return item.kind === "plugin" ? (item.plugin.format ?? "") : "";
}

// ---- Samples ----

async function addSamples(): Promise<void> {
  try {
    if (isTauri()) {
      const path = await pickDirectory();
      if (path) browser.addFolder(path);
    } else if (await pickAudioToOpen()) {
      await browser.refresh();
    }
  } catch (err) {
    layout.notify(i18n.t("browserPanel.loadFailed", { error: String(err) }));
  }
}

/** The sample being previewed; plays beside the project, not through it. */
const previewing = ref<string | null>(null);
const player = new Audio();
player.onended = stopPreview;
let previewUrl = "";

function stopPreview(): void {
  previewing.value = null;
  player.pause();
  if (previewUrl) URL.revokeObjectURL(previewUrl);
  previewUrl = "";
}
onUnmounted(stopPreview);

async function preview(path: string): Promise<void> {
  const again = previewing.value === path;
  stopPreview();
  if (again) return;
  previewing.value = path;
  try {
    const bytes = await readImportFile(path);
    if (previewing.value !== path) return;
    previewUrl = URL.createObjectURL(new Blob([new Uint8Array(bytes)]));
    player.src = previewUrl;
    await player.play();
  } catch (err) {
    if (previewing.value !== path) return;
    stopPreview();
    layout.notify(i18n.t("browserPanel.previewFailed", { error: String(err) }));
  }
}

// ---- Keyboard ----

const list = ref<HTMLElement | null>(null);

/** Up and Down walk through the rows of the list, folders included. */
function step(e: KeyboardEvent, by: number): void {
  const rows = [...(list.value?.querySelectorAll<HTMLElement>(".item") ?? [])];
  const next = rows[rows.indexOf(e.currentTarget as HTMLElement) + by];
  next?.focus();
}

async function focusList(): Promise<void> {
  await nextTick();
  list.value?.querySelector<HTMLElement>(".item")?.focus();
}
</script>

<template>
  <aside class="browser" :aria-label="i18n.t('browserPanel.title')">
    <div class="search">
      <MagnifyingGlassIcon aria-hidden="true" />
      <input
        v-model="browser.query"
        type="text"
        spellcheck="false"
        :placeholder="i18n.t('common.search')"
        :aria-label="i18n.t('common.search')"
        @keydown.down.prevent="focusList"
        @keydown.esc="browser.query = ''"
      />
      <button
        v-if="browser.query"
        class="icon"
        :aria-label="i18n.t('browser.clearSearch')"
        @click="browser.query = ''"
      >
        <XMarkIcon />
      </button>
    </div>

    <nav class="sections">
      <button
        v-for="section in SECTIONS"
        :key="section"
        class="section"
        :class="{ on: browser.section === section }"
        :aria-pressed="browser.section === section"
        @click="browser.section = section"
      >
        <component :is="ICONS[section]" aria-hidden="true" />
        <span>{{ i18n.t(`browserPanel.${section}`) }}</span>
      </button>
    </nav>

    <div ref="list" class="list" :title="i18n.t('browserPanel.hint')">
      <template v-if="browser.section === 'samples'">
        <button
          v-if="browser.trail.length > 0"
          class="item folder"
          :aria-label="i18n.t('browserPanel.back')"
          @click="browser.leave()"
          @keydown.down.prevent="step($event, 1)"
        >
          <ChevronLeftIcon aria-hidden="true" />
          <span class="item-name">{{ baseName(browser.trail[browser.trail.length - 1]!) }}</span>
        </button>
        <div v-for="entry in subfolders" :key="entry.path" class="row">
          <button
            class="item folder"
            :title="entry.path"
            @click="browser.enter(entry.path)"
            @keydown.down.prevent="step($event, 1)"
            @keydown.up.prevent="step($event, -1)"
          >
            <FolderIcon aria-hidden="true" />
            <span class="item-name">{{ entry.name }}</span>
          </button>
          <button
            v-if="atPlaces"
            class="icon remove"
            :title="i18n.t('browserPanel.removeFolder')"
            :aria-label="i18n.t('browserPanel.removeFolder')"
            @click="browser.removeFolder(entry.path)"
          >
            <XMarkIcon />
          </button>
        </div>
      </template>

      <section v-for="group in groups" :key="group.title">
        <h3 v-if="group.title && group.items.length > 0">{{ group.title }}</h3>
        <div v-for="item in group.items" :key="keyOf(item)" class="row">
          <button
            v-if="item.kind === 'sample'"
            class="icon play"
            :class="{ on: previewing === item.path }"
            :aria-label="i18n.t('browserPanel.preview', { name: item.name })"
            @click="preview(item.path)"
          >
            <StopIcon v-if="previewing === item.path" />
            <PlayIcon v-else />
          </button>
          <button
            class="item"
            @pointerdown="browser.beginDrag($event, item)"
            @dblclick="browser.loadItem(item)"
            @keydown.enter.prevent="browser.loadItem(item)"
            @keydown.down.prevent="step($event, 1)"
            @keydown.up.prevent="step($event, -1)"
          >
            <span class="item-name">{{ item.name }}</span>
            <span v-if="formatOf(item)" class="format">{{ formatOf(item) }}</span>
          </button>
        </div>
      </section>

      <p v-if="browser.folder?.truncated && browser.section === 'samples'" class="note">
        {{ i18n.t("browserPanel.truncated") }}
      </p>
      <p v-if="isEmpty" class="note">
        {{
          i18n.t(
            browser.section === "plugins" && !browser.query
              ? "browserPanel.noPlugins"
              : "browserPanel.empty",
          )
        }}
      </p>
    </div>

    <button v-if="browser.section === 'samples'" class="action" @click="addSamples">
      <PlusIcon aria-hidden="true" />
      {{ i18n.t(isTauri() ? "browserPanel.addFolder" : "browserPanel.upload") }}
    </button>
    <button
      v-else-if="browser.section === 'plugins'"
      class="action"
      :disabled="plugins.loading"
      @click="plugins.rescan()"
    >
      <PuzzlePieceIcon aria-hidden="true" />
      {{ i18n.t(plugins.loading ? "browserPanel.scanning" : "browserPanel.scan") }}
    </button>

    <Teleport to="body">
      <div
        v-if="browser.drag.moving && browser.drag.item"
        class="browser-drag"
        :style="{ transform: `translate(${browser.drag.x + 12}px, ${browser.drag.y + 10}px)` }"
      >
        {{ browser.drag.item.name }}
      </div>
    </Teleport>
  </aside>
</template>

<style scoped>
.browser {
  display: flex;
  flex-direction: column;
  min-height: 0;
  background-color: var(--app-card);
  user-select: none;
}
.search {
  display: flex;
  align-items: center;
  gap: 6px;
  height: 28px;
  margin: 6px;
  padding: 0 8px;
  border-radius: 3px;
  background-color: rgb(var(--md-on-surface) / 0.07);
}
.search:focus-within {
  box-shadow: 0 0 0 1px rgb(var(--md-primary));
}
.search input {
  flex: 1;
  min-width: 0;
  border: 0;
  outline: none;
  background: transparent;
  color: rgb(var(--md-on-surface));
  font-size: 12px;
}
svg {
  width: 14px;
  height: 14px;
  flex: 0 0 auto;
}
.sections {
  display: flex;
  flex-direction: column;
  padding-bottom: 6px;
  border-bottom: 1px solid rgb(var(--md-outline-variant) / 0.4);
}
.section,
.item,
.action {
  display: flex;
  align-items: center;
  gap: 8px;
  height: 24px;
  padding: 0 12px;
  border: 0;
  background: transparent;
  color: rgb(var(--md-on-surface-variant));
  font-size: 12px;
  text-align: start;
  cursor: pointer;
}
.section:hover,
.row:hover,
.item.folder:hover {
  background-color: rgb(var(--md-on-surface) / 0.05);
}
.section.on {
  background-color: rgb(var(--md-on-surface) / 0.12);
  color: rgb(var(--md-on-surface));
}
.list {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 4px 0;
}
h3 {
  margin: 8px 12px 3px;
  color: rgb(var(--md-on-surface-muted));
  font-size: 10.5px;
  font-weight: 600;
}
.row {
  display: flex;
  align-items: center;
  /* A sample folder can hold thousands of files. */
  content-visibility: auto;
  contain-intrinsic-size: auto 22px;
}
.item {
  flex: 1;
  min-width: 0;
  width: 100%;
  height: 22px;
  color: rgb(var(--md-on-surface));
}
.play + .item {
  padding-left: 4px;
}
.item:focus-visible,
.item:active {
  outline: none;
  background-color: rgb(var(--md-primary) / 0.25);
}
.item-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.format {
  color: rgb(var(--md-on-surface-muted));
  font-size: 9.5px;
  text-transform: uppercase;
}
.icon {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 22px;
  height: 22px;
  padding: 0;
  border: 0;
  background: transparent;
  color: rgb(var(--md-on-surface-variant));
  cursor: pointer;
}
.icon:hover,
.play.on {
  color: rgb(var(--md-primary));
}
.play {
  margin-inline-start: 6px;
}
.play svg {
  width: 12px;
  height: 12px;
}
.remove {
  margin-inline-end: 6px;
  opacity: 0;
}
.row:hover .remove,
.remove:focus-visible {
  opacity: 1;
}
.note {
  margin: 10px 12px;
  color: rgb(var(--md-on-surface-muted));
  font-size: 11.5px;
  line-height: 1.5;
}
.action {
  height: 30px;
  border-top: 1px solid rgb(var(--md-outline-variant) / 0.4);
}
.action:hover:not(:disabled) {
  color: rgb(var(--md-on-surface));
}
.browser-drag {
  position: fixed;
  top: 0;
  left: 0;
  z-index: 200;
  max-width: 220px;
  padding: 3px 8px;
  overflow: hidden;
  border-radius: 3px;
  background-color: rgb(var(--md-primary));
  color: rgb(var(--md-on-primary));
  font-size: 11.5px;
  text-overflow: ellipsis;
  white-space: nowrap;
  pointer-events: none;
}
</style>
