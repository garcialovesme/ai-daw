<script setup lang="ts">
/**
 * Session View: loops in a grid of tracks (columns) and scenes (rows), launched on the beat.
 *
 * - The triangle on a clip launches it; the square in an empty slot stops its track.
 * - Click selects, double click opens the editor, or creates a clip in an empty slot.
 * - Drag moves a clip, with Ctrl/Cmd it copies.
 * - Keyboard: arrows move, Enter launches, Delete removes, Ctrl/Cmd+C/X/V/D as usual, F2 renames.
 */
import { computed, nextTick, onMounted, onUnmounted, reactive, ref, watch } from "vue";
import { useRouter } from "vue-router";
import { ArrowsRightLeftIcon, CameraIcon, PlusIcon } from "@heroicons/vue/24/outline";
import ContextMenu from "@/components/common/ContextMenu.vue";
import type { ContextMenuItem } from "@/components/common/contextMenu";
import Md3Select from "@/components/common/Md3Select.vue";
import InOutSection from "@/components/workspace/InOutSection.vue";
import SessionStrip from "@/components/workspace/session/SessionStrip.vue";
import SlotCell from "@/components/workspace/session/SlotCell.vue";
import { pickAudioToOpen } from "@/api/dialogs";
import type { LaunchQuantize, LaunchState, SessionSlot, Track } from "@/api/types";
import { useChannelMix, type MixStrip } from "@/composables/useChannelMix";
import { useI18n } from "@/i18n";
import { useClipboardStore } from "@/stores/clipboard";
import { useLayoutStore } from "@/stores/layout";
import { useMetersStore } from "@/stores/meters";
import { useProjectStore } from "@/stores/project";
import { useSelectionStore } from "@/stores/selection";
import { useSessionStore, type Cell } from "@/stores/session";
import { useTimelineStore } from "@/stores/timeline";
import { useTransportStore } from "@/stores/transport";
import { shouldDeferToBrowser } from "@/utils/editable";
import { isMacOS } from "@/utils/platform";
import { trackHue } from "@/utils/trackColor";

const router = useRouter();
const project = useProjectStore();
const session = useSessionStore();
const selection = useSelectionStore();
const meters = useMetersStore();
const clipboard = useClipboardStore();
const layout = useLayoutStore();
const timeline = useTimelineStore();
const transport = useTransportStore();
const i18n = useI18n();
const controls = useChannelMix();

const MOD = isMacOS() ? "⌘" : "Ctrl";

onMounted(() => {
  meters.start();
  window.addEventListener("keydown", onKey);
});
onUnmounted(() => {
  meters.stop();
  window.removeEventListener("keydown", onKey);
});

// ---- Live state ----

const IDLE: LaunchState = {
  engaged: false,
  playing: null,
  queued: null,
  stop_queued: false,
  progress: 0,
};

function live(track: number): LaunchState {
  return meters.launches[track] ?? IDLE;
}

/** The track's sounding clip; `undefined` when it is silent or plays the arrangement. */
function soundingSlot(track: number): SessionSlot | undefined {
  return session.sounding.find((slot) => slot.track === track);
}

const masterStrip = computed<MixStrip>(() => ({
  id: -1,
  master: true,
  mix: project.project?.master ?? { gain_db: 0, pan: 0, mute: false, solo: false },
}));

function stripOf(track: Track): MixStrip {
  return { id: track.id, mix: track.mixer, master: false };
}

function addTrack(): void {
  void project.addTrack(i18n.t("tracks.newName", { n: session.tracks.length + 1 }));
}

// ---- Launch grid ----

const QUANTIZE: { id: string; value: LaunchQuantize }[] = [
  { id: "none", value: "none" },
  ...[8, 4, 2, 1].map((bars) => ({ id: `bars${bars}`, value: { bars } })),
  ...[2, 1, 0.5, 0.25].map((beats) => ({ id: `beats${beats}`, value: { beats } })),
];

function barsLabel(bars: number): string {
  return bars === 1 ? i18n.t("session.oneBar") : i18n.t("session.bars", { n: bars });
}

function quantizeLabel(value: LaunchQuantize): string {
  if (value === "none") return i18n.t("common.none");
  return "bars" in value ? barsLabel(value.bars) : `1/${4 / value.beats}`;
}

const quantizeOptions = computed(() =>
  QUANTIZE.map(({ id, value }) => ({ id, label: quantizeLabel(value) })),
);
const quantizeId = computed(
  () => QUANTIZE.find((q) => JSON.stringify(q.value) === JSON.stringify(session.quantize))?.id ?? null,
);

function chooseQuantize(id: string): void {
  const chosen = QUANTIZE.find((q) => q.id === id);
  if (chosen) void session.setQuantize(chosen.value);
}

// ---- Cells ----

const board = ref<HTMLElement | null>(null);
/** Clip or scene whose name is being typed. */
const renamingClip = ref<number | null>(null);
const renamingScene = ref<number | null>(null);

function isCursor(track: number, scene: number): boolean {
  return session.cursor?.track === track && session.cursor.scene === scene;
}

function openEditor(slot: SessionSlot): void {
  selection.selectClip(slot.track, slot.clip.id);
  if (slot.clip.audio) layout.openClip();
  else void router.push("/edit");
}

async function openCell(track: number, scene: number): Promise<void> {
  const slot = session.slotAt(track, scene) ?? (await session.createClip(track, scene));
  if (slot) openEditor(slot);
}

async function importAudio(track: number, scene: number): Promise<void> {
  const path = await pickAudioToOpen();
  if (path !== null) await session.addAudio(track, scene, path);
}

function onClipNamed(slot: SessionSlot, name: string | null): void {
  renamingClip.value = null;
  if (name !== null) void session.rename(slot, name === session.clipName(slot) ? (slot.name ?? "") : name);
}

function onSceneNamed(scene: number, e: Event): void {
  if (renamingScene.value !== scene) return;
  renamingScene.value = null;
  const name = (e.target as HTMLInputElement).value.trim();
  void session.renameScene(scene, name === String(scene + 1) ? "" : name);
}

async function renameScene(scene: number): Promise<void> {
  renamingScene.value = scene;
  await nextTick();
  board.value?.querySelector<HTMLInputElement>(".scene input")?.select();
}

// Keep the keyboard cursor in view.
watch(
  () => session.cursor,
  async (cell) => {
    if (!cell) return;
    await nextTick();
    board.value
      ?.querySelector(`[data-track="${cell.track}"][data-scene="${cell.scene}"]`)
      ?.scrollIntoView({ block: "nearest", inline: "nearest" });
  },
);

// ---- Dragging clips ----

/** Pixels the pointer has to travel before a press becomes a drag. */
const DRAG_THRESHOLD = 5;

const drag = reactive({
  slot: null as SessionSlot | null,
  moving: false,
  copy: false,
  x: 0,
  y: 0,
  target: null as Cell | null,
});
let pressAt = { x: 0, y: 0 };

function onCellPointerDown(e: PointerEvent, track: number, scene: number): void {
  if (e.button !== 0) return;
  session.focus(track, scene);
  const slot = session.slotAt(track, scene);
  if (!slot) return;
  drag.slot = slot;
  drag.moving = false;
  pressAt = { x: e.clientX, y: e.clientY };
  window.addEventListener("pointermove", onDragMove);
  window.addEventListener("pointerup", onDragEnd);
  window.addEventListener("pointercancel", cancelDrag);
}

function cellUnder(x: number, y: number): Cell | null {
  const el = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-scene]");
  if (!el?.dataset.track) return null;
  return { track: Number(el.dataset.track), scene: Number(el.dataset.scene) };
}

function onDragMove(e: PointerEvent): void {
  const distance = Math.hypot(e.clientX - pressAt.x, e.clientY - pressAt.y);
  if (!drag.moving && distance < DRAG_THRESHOLD) return;
  drag.moving = true;
  drag.x = e.clientX;
  drag.y = e.clientY;
  drag.copy = e.ctrlKey || e.metaKey;
  drag.target = cellUnder(e.clientX, e.clientY);
}

function onDragEnd(): void {
  const { slot, moving, copy, target } = drag;
  cancelDrag();
  if (slot && moving && target) void session.transfer(slot, target, copy);
}

function cancelDrag(): void {
  drag.slot = null;
  drag.moving = false;
  drag.target = null;
  window.removeEventListener("pointermove", onDragMove);
  window.removeEventListener("pointerup", onDragEnd);
  window.removeEventListener("pointercancel", cancelDrag);
}
onUnmounted(cancelDrag);

function isDropTarget(track: number, scene: number): boolean {
  return drag.moving && drag.target?.track === track && drag.target.scene === scene;
}

// ---- Context menus ----

interface MenuEntry extends Omit<ContextMenuItem, "children"> {
  run?: () => unknown;
  children?: MenuEntry[];
}

const menu = reactive({ open: false, x: 0, y: 0, items: [] as MenuEntry[] });

function openMenu(e: MouseEvent, items: MenuEntry[]): void {
  e.preventDefault();
  Object.assign(menu, { open: true, x: e.clientX, y: e.clientY, items });
}

function onMenuSelect(id: string): void {
  const all = menu.items.flatMap((item) => [item, ...(item.children ?? [])]);
  all.find((item) => item.id === id)?.run?.();
}

function pasteEntry(track: number, scene: number): MenuEntry {
  return {
    id: "paste",
    label: i18n.t("common.paste"),
    keys: [MOD, "V"],
    disabled: clipboard.payload?.kind !== "clip",
    run: () => session.paste(track, scene),
  };
}

function clipMenu(slot: SessionSlot): MenuEntry[] {
  const { track, scene, clip } = slot;
  const barBeats = timeline.barBeatsAt(0);
  const looped = slot.looped ?? true;
  const warped = clip.audio?.warp_bpm !== undefined;
  const entries: MenuEntry[] = [
    { id: "edit", label: i18n.t("session.edit"), run: () => openEditor(slot) },
    {
      id: "rename",
      label: i18n.t("common.rename"),
      keys: ["F2"],
      run: () => (renamingClip.value = clip.id),
    },
    {
      id: "loop",
      label: i18n.t("session.loop"),
      checked: looped,
      divided: true,
      run: () => session.setLooped(slot, !looped),
    },
  ];
  if (clip.audio) {
    entries.push({
      id: "warp",
      label: i18n.t("session.warp"),
      checked: warped,
      run: () => session.setWarped(slot, !warped),
    });
  } else {
    entries.push({
      id: "length",
      label: i18n.t("session.length"),
      children: [1, 2, 4, 8, 16].map((bars) => ({
        id: `length${bars}`,
        label: barsLabel(bars),
        checked: Math.abs(clip.length - bars * barBeats) < 1e-6,
        run: () => project.resizeClip(track, clip.id, bars * barBeats),
      })),
    });
  }
  entries.push(
    {
      id: "arrange",
      label: i18n.t("session.toArrangement"),
      run: () => session.toArrangement(slot, timeline.snapBeats(transport.positionBeats)),
    },
    {
      id: "cut",
      label: i18n.t("common.cut"),
      keys: [MOD, "X"],
      divided: true,
      run: () => cut(slot),
    },
    { id: "copy", label: i18n.t("common.copy"), keys: [MOD, "C"], run: () => session.copy(slot) },
    pasteEntry(track, scene),
    {
      id: "duplicate",
      label: i18n.t("session.duplicate"),
      keys: [MOD, "D"],
      run: () => session.duplicate(slot),
    },
    {
      id: "delete",
      label: i18n.t("common.delete"),
      keys: ["Del"],
      danger: true,
      divided: true,
      run: () => session.removeSlot(track, scene),
    },
  );
  return entries;
}

function onCellMenu(e: MouseEvent, track: number, scene: number): void {
  session.focus(track, scene);
  const slot = session.slotAt(track, scene);
  openMenu(
    e,
    slot
      ? clipMenu(slot)
      : [
          {
            id: "new",
            label: i18n.t("session.newClip"),
            run: () => session.createClip(track, scene),
          },
          {
            id: "audio",
            label: i18n.t("session.importAudio"),
            run: () => importAudio(track, scene),
          },
          pasteEntry(track, scene),
        ],
  );
}

function onSceneMenu(e: MouseEvent, scene: number): void {
  openMenu(e, [
    { id: "launch", label: launchSceneLabel(scene), run: () => session.launchScene(scene) },
    { id: "rename", label: i18n.t("common.rename"), run: () => renameScene(scene) },
    {
      id: "insert",
      label: i18n.t("session.insertScene"),
      divided: true,
      run: () => session.insertScene(scene + 1),
    },
    {
      id: "duplicate",
      label: i18n.t("session.duplicateScene"),
      run: () => session.duplicateScene(scene),
    },
    {
      id: "delete",
      label: i18n.t("session.deleteScene"),
      danger: true,
      divided: true,
      run: () => session.removeScene(scene),
    },
  ]);
}

function launchSceneLabel(scene: number): string {
  return i18n.t("session.launchScene", { name: session.sceneName(scene) });
}

// ---- Keyboard ----

function cut(slot: SessionSlot): void {
  session.copy(slot);
  void session.removeSlot(slot.track, slot.scene);
}

function moveCursor(columns: number, rows: number): void {
  const tracks = session.tracks;
  if (tracks.length === 0) return;
  const at = session.cursor ?? { track: tracks[0]!.id, scene: 0 };
  const column = tracks.findIndex((t) => t.id === at.track) + columns;
  const track = tracks[Math.min(tracks.length - 1, Math.max(0, column))]!;
  session.focus(track.id, Math.min(session.rows - 1, Math.max(0, at.scene + rows)));
}

/** What a key does; `undefined` when it is not one of ours. */
function keyAction(e: KeyboardEvent): (() => unknown) | undefined {
  const cell = session.cursor;
  const slot = cell ? session.slotAt(cell.track, cell.scene) : undefined;
  if (e.metaKey || e.ctrlKey) {
    if (e.shiftKey || e.altKey) return undefined;
    switch (e.key.toLowerCase()) {
      case "c":
        return slot && (() => session.copy(slot));
      case "x":
        return slot && (() => cut(slot));
      case "d":
        return slot && (() => session.duplicate(slot));
      case "v":
        return cell && clipboard.payload?.kind === "clip"
          ? () => session.paste(cell.track, cell.scene)
          : undefined;
    }
    return undefined;
  }
  switch (e.key) {
    case "ArrowLeft":
      return () => moveCursor(-1, 0);
    case "ArrowRight":
      return () => moveCursor(1, 0);
    case "ArrowUp":
      return () => moveCursor(0, -1);
    case "ArrowDown":
      return () => moveCursor(0, 1);
    case "Enter":
      if (!cell) return undefined;
      return () => (slot ? session.launchSlot(slot) : session.stopTrack(cell.track));
    case "F2":
      return slot && (() => (renamingClip.value = slot.clip.id));
    case "Delete":
    case "Backspace":
      return slot && (() => session.removeSlot(slot.track, slot.scene));
  }
  return undefined;
}

function onKey(e: KeyboardEvent): void {
  if (menu.open || shouldDeferToBrowser(e)) return;
  // Sliders and buttons handle these keys themselves while they have the focus.
  const focused = e.target instanceof HTMLElement ? e.target : null;
  if (focused?.closest("[role=slider], [role=dialog], [role=listbox], button")) return;
  const action = keyAction(e);
  if (!action) return;
  e.preventDefault();
  action();
}
</script>

<template>
  <div class="session" dir="ltr">
    <div class="toolbar">
      <span class="tool-label">{{ i18n.t("session.quantize") }}</span>
      <div class="quantize">
        <Md3Select
          :model-value="quantizeId"
          :options="quantizeOptions"
          :label="i18n.t('session.quantize')"
          @select="chooseQuantize"
        />
      </div>
      <button
        class="tool"
        :disabled="session.sounding.length === 0"
        :title="i18n.t('session.captureHint')"
        @click="session.captureScene()"
      >
        <CameraIcon />
        {{ i18n.t("session.capture") }}
      </button>
      <button
        class="tool"
        :class="{ on: layout.showInOut }"
        :aria-pressed="layout.showInOut"
        :title="i18n.t('routing.toggle')"
        @click="layout.showInOut = !layout.showInOut"
      >
        <ArrowsRightLeftIcon />
        {{ i18n.t("routing.title") }}
      </button>
    </div>

    <div ref="board" class="board" data-drop-track>
      <section
        v-for="(track, index) in session.tracks"
        :key="track.id"
        class="column"
        :data-drop-track="track.id"
        :class="{ chosen: selection.trackId === track.id }"
        :style="{ '--track-hue': String(trackHue(index)) }"
      >
        <button class="head" :title="track.name" @click="selection.selectTrack(track.id)">
          <span class="head-name">{{ track.name }}</span>
        </button>
        <div class="cells">
          <SlotCell
            v-for="scene in session.rows"
            :key="scene"
            :data-track="track.id"
            :data-scene="scene - 1"
            :slot-data="session.slotAt(track.id, scene - 1)"
            :name="
              session.slotAt(track.id, scene - 1)
                ? session.clipName(session.slotAt(track.id, scene - 1)!)
                : ''
            "
            :track-name="track.name"
            :playing="
              live(track.id).playing !== null &&
              live(track.id).playing === session.slotAt(track.id, scene - 1)?.clip.id
            "
            :queued="
              live(track.id).queued !== null &&
              live(track.id).queued === session.slotAt(track.id, scene - 1)?.clip.id
            "
            :stopping="
              live(track.id).stop_queued &&
              live(track.id).playing === session.slotAt(track.id, scene - 1)?.clip.id
            "
            :active="live(track.id).playing !== null || live(track.id).queued !== null"
            :selected="isCursor(track.id, scene - 1)"
            :drop-target="isDropTarget(track.id, scene - 1)"
            :renaming="
              renamingClip !== null &&
              renamingClip === session.slotAt(track.id, scene - 1)?.clip.id
            "
            @launch="session.launchSlot(session.slotAt(track.id, scene - 1)!)"
            @stop="session.stopTrack(track.id)"
            @rename="onClipNamed(session.slotAt(track.id, scene - 1)!, $event)"
            @pointerdown="onCellPointerDown($event, track.id, scene - 1)"
            @dblclick="openCell(track.id, scene - 1)"
            @contextmenu="onCellMenu($event, track.id, scene - 1)"
          />
        </div>
        <footer class="foot">
          <div class="status">
            <button
              class="stop-track"
              :class="{ blink: live(track.id).stop_queued }"
              :title="i18n.t('session.stopTrack', { name: track.name })"
              :aria-label="i18n.t('session.stopTrack', { name: track.name })"
              @click="session.stopTrack(track.id)"
            >
              <span aria-hidden="true" />
            </button>
            <div v-if="soundingSlot(track.id)" class="progress" aria-hidden="true">
              <span :style="{ transform: `scaleX(${meters.progress[track.id] ?? 0})` }" />
            </div>
            <button
              v-else-if="live(track.id).engaged"
              class="track-back"
              :title="i18n.t('session.backHint')"
              @click="session.backToArrangement(track.id)"
            >
              {{ i18n.t("session.stopped") }}
            </button>
          </div>
          <InOutSection v-if="layout.showInOut" class="in-out" :track-id="track.id" />
          <SessionStrip :strip="stripOf(track)" :name="track.name" :controls="controls" />
        </footer>
      </section>

      <button class="add-track" :title="i18n.t('tracks.add')" @click="addTrack">
        <PlusIcon />
        <span class="sr-only">{{ i18n.t("tracks.add") }}</span>
      </button>

      <section class="column scenes">
        <div class="head">
          <span class="head-name">{{ i18n.t("session.scenes") }}</span>
        </div>
        <div class="cells">
          <div
            v-for="scene in session.rows"
            :key="scene"
            class="scene"
            :class="{ unused: scene > session.usedRows }"
            @contextmenu="onSceneMenu($event, scene - 1)"
            @dblclick="renameScene(scene - 1)"
          >
            <button
              class="scene-launch"
              :title="launchSceneLabel(scene - 1)"
              :aria-label="launchSceneLabel(scene - 1)"
              @dblclick.stop
              @click="session.launchScene(scene - 1)"
            >
              <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M2 1 L9 5 L2 9 Z" /></svg>
            </button>
            <input
              v-if="renamingScene === scene - 1"
              :value="session.sceneName(scene - 1)"
              :aria-label="i18n.t('common.rename')"
              @dblclick.stop
              @keydown.enter.stop="onSceneNamed(scene - 1, $event)"
              @keydown.esc.stop="renamingScene = null"
              @blur="onSceneNamed(scene - 1, $event)"
            />
            <span v-else class="scene-name">{{ session.sceneName(scene - 1) }}</span>
          </div>
        </div>
        <footer class="foot">
          <div class="status">
            <button class="stop-all" @click="session.stopAll()">
              <span aria-hidden="true" />
              {{ i18n.t("session.stopAll") }}
            </button>
          </div>
          <div v-if="layout.showInOut" class="in-out" />
          <SessionStrip :strip="masterStrip" :name="i18n.t('mix.master')" :controls="controls" />
        </footer>
      </section>
    </div>

    <div
      v-if="drag.moving && drag.slot"
      class="drag-label"
      :style="{ transform: `translate(${drag.x + 12}px, ${drag.y + 10}px)` }"
      aria-hidden="true"
    >
      {{ drag.copy ? "+ " : "" }}{{ session.clipName(drag.slot) }}
    </div>

    <ContextMenu
      :open="menu.open"
      :x="menu.x"
      :y="menu.y"
      :items="menu.items"
      @select="onMenuSelect"
      @close="menu.open = false"
    />
  </div>
</template>

<style scoped>
.session {
  --slot-h: 28px;
  --live: 96 214 128;
  --panel: var(--app-inset);
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  color: rgb(var(--md-on-surface));
}
:global(html:not(.dark) .session) {
  --live: 0 128 62;
}
.toolbar {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  gap: 8px;
  height: 34px;
  padding: 0 8px;
  border-bottom: 1px solid rgb(var(--md-outline-variant) / 0.4);
}
.tool-label {
  white-space: nowrap;
  font-size: 12px;
  color: rgb(var(--md-on-surface-variant));
}
.quantize {
  width: 104px;
}
.quantize :deep(.md3-select) {
  height: 24px;
}
.tool {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 24px;
  padding: 0 10px;
  border: 0;
  border-radius: 3px;
  white-space: nowrap;
  background-color: rgb(var(--md-on-surface) / 0.08);
  color: rgb(var(--md-on-surface));
  font-size: 12px;
  cursor: pointer;
}
.tool:hover:not(:disabled) {
  background-color: rgb(var(--md-on-surface) / 0.15);
}
.tool:disabled {
  opacity: 0.4;
  cursor: default;
}
.tool.on {
  background-color: rgb(var(--md-primary) / 0.22);
}
/* The same height in every column keeps the rows above in line. */
.in-out {
  height: 144px;
  border-bottom: 1px solid rgb(var(--md-outline-variant) / 0.4);
}
.tool svg {
  width: 14px;
  height: 14px;
}

/* One scroll container; heads, footers and the scene column stay in place. */
.board {
  flex: 1;
  min-height: 0;
  display: flex;
  align-items: stretch;
  gap: 2px;
  overflow: auto;
  scroll-padding: 34px 150px 354px 0;
}
.column {
  flex: 0 0 122px;
  display: flex;
  flex-direction: column;
  /* Grow with the grid, but never end above the bottom of the view. */
  height: max-content;
  min-height: 100%;
  background-color: var(--panel);
}
.head {
  position: sticky;
  top: 0;
  z-index: 2;
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  height: 30px;
  padding: 0 8px;
  border: 0;
  border-top: 3px solid hsl(var(--track-hue) 60% 55%);
  background-color: var(--app-card);
  color: rgb(var(--md-on-surface));
  text-align: start;
  cursor: pointer;
}
.chosen .head {
  background: linear-gradient(rgb(var(--md-on-surface) / 0.14) 0 0), var(--app-card);
}
.head-name {
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  font-size: 12px;
  font-weight: 600;
}
.cells {
  flex: 1 0 auto;
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 2px;
}
.foot {
  position: sticky;
  bottom: 0;
  z-index: 2;
  background-color: var(--panel);
  border-top: 1px solid rgb(var(--md-outline-variant) / 0.5);
}
.status {
  display: flex;
  align-items: center;
  gap: 4px;
  height: 24px;
  padding-inline-end: 8px;
}
.stop-track,
.stop-all {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  height: 100%;
  border: 0;
  background: transparent;
  color: rgb(var(--md-on-surface-variant));
  font-size: 11px;
  cursor: pointer;
}
.stop-track {
  flex: 0 0 26px;
}
.stop-all {
  gap: 8px;
  padding: 0 9px;
}
.stop-track span,
.stop-all span {
  width: 8px;
  height: 8px;
  border-radius: 1px;
  background-color: rgb(var(--md-on-surface) / 0.55);
}
.stop-track:hover span,
.stop-all:hover span {
  background-color: rgb(var(--md-on-surface));
}
.stop-track.blink span {
  animation: blink 0.4s steps(2, jump-none) infinite;
}
@keyframes blink {
  to {
    opacity: 0.15;
  }
}
.progress {
  flex: 1;
  height: 4px;
  border-radius: 2px;
  background-color: rgb(var(--md-on-surface) / 0.12);
  overflow: hidden;
}
.progress span {
  display: block;
  height: 100%;
  background-color: rgb(var(--live));
  transform-origin: left;
}
.track-back {
  min-width: 0;
  padding: 0;
  border: 0;
  background: transparent;
  color: rgb(var(--md-on-surface-muted));
  font-size: 10.5px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  cursor: pointer;
}
.track-back:hover {
  color: rgb(var(--md-on-surface));
}
.add-track {
  flex: 0 0 30px;
  position: sticky;
  top: 0;
  align-self: flex-start;
  height: 30px;
  display: grid;
  place-items: center;
  padding: 0;
  border: 0;
  border-radius: 3px;
  background: transparent;
  color: rgb(var(--md-on-surface-variant));
  cursor: pointer;
}
.add-track:hover {
  background-color: rgb(var(--md-on-surface) / 0.1);
}
.add-track svg {
  width: 16px;
  height: 16px;
}

/* Scenes: pinned to the right edge */
.scenes {
  flex-basis: 140px;
  position: sticky;
  right: 0;
  z-index: 3;
  margin-inline-start: auto;
  box-shadow: -1px 0 0 rgb(var(--md-outline-variant) / 0.6);
}
.scenes .head {
  border-top-color: transparent;
  cursor: default;
}
.scene {
  display: flex;
  align-items: center;
  height: var(--slot-h);
  border-radius: 3px;
  background-color: rgb(var(--md-on-surface) / 0.09);
  font-size: 11.5px;
  user-select: none;
}
.scene.unused {
  background-color: rgb(var(--md-on-surface) / 0.035);
  color: rgb(var(--md-on-surface-muted));
}
.scene-launch {
  flex: 0 0 26px;
  height: 100%;
  display: grid;
  place-items: center;
  padding: 0;
  border: 0;
  border-radius: 3px 0 0 3px;
  background: transparent;
  color: inherit;
  cursor: pointer;
}
.scene-launch:hover {
  background-color: rgb(var(--md-on-surface) / 0.16);
}
.scene-launch:active {
  color: rgb(var(--live));
}
.scene-launch svg {
  width: 10px;
  height: 10px;
  fill: currentColor;
}
.scene-name {
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.scene input {
  flex: 1;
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
.drag-label {
  position: fixed;
  top: 0;
  left: 0;
  z-index: 50;
  padding: 4px 10px;
  border-radius: 3px;
  background-color: rgb(var(--md-inverse-surface));
  color: rgb(var(--md-inverse-on-surface));
  font-size: 11.5px;
  pointer-events: none;
}
button:focus-visible {
  outline: 2px solid rgb(var(--md-primary));
  outline-offset: -2px;
}
</style>
