/**
 * The browser on the left: which section is open, what is searched for, and the sample folders.
 *
 * Loading and dragging live here as well, because the same item can be double-clicked in the
 * list or dropped on the grid, the timeline, the track list and the device chain.
 */
import { defineStore } from "pinia";
import { computed, reactive, ref, watch } from "vue";

import * as api from "@/api/tauri";
import type { SampleEntry, SampleFolder, SoundMemorySummary } from "@/api/types";
import type { PluginInfo } from "@/data/plugins";
import { useI18n } from "@/i18n";
import router from "@/router";
import { useLayoutStore } from "@/stores/layout";
import { useProjectStore } from "@/stores/project";
import { useSelectionStore } from "@/stores/selection";
import { useSessionStore } from "@/stores/session";
import { useTimelineStore } from "@/stores/timeline";
import { useTransportStore } from "@/stores/transport";
import { isTauri } from "@/utils/platform";

const KEY = "ai-daw-browser";

export const SECTIONS = ["instruments", "effects", "plugins", "samples", "saved"] as const;
export type BrowserSection = (typeof SECTIONS)[number];

export type BrowserItem =
  | { kind: "plugin"; name: string; plugin: PluginInfo }
  | { kind: "sample"; name: string; path: string }
  | { kind: "sound"; name: string; sound: SoundMemorySummary };

/** Where an item was dropped. Without a track, a new one is made for it. */
export interface DropTarget {
  track: number | null;
  scene?: number;
  beat?: number;
  /** Among the devices of the track: a sample becomes its instrument. */
  device?: boolean;
}

interface Saved {
  section?: BrowserSection;
  folders?: string[];
}

function load(): Saved {
  try {
    return JSON.parse(localStorage.getItem(KEY) ?? "{}") as Saved;
  } catch {
    return {};
  }
}

/** Last part of a path, without its extension if `stem`. */
export function baseName(path: string, stem = false): string {
  const name = path.split(/[\\/]/).filter(Boolean).pop() ?? path;
  return stem ? name.replace(/\.[^.]+$/, "") : name;
}

export const useBrowserStore = defineStore("browser", () => {
  const project = useProjectStore();
  const selection = useSelectionStore();
  const session = useSessionStore();
  const timeline = useTimelineStore();
  const transport = useTransportStore();
  const layout = useLayoutStore();
  const i18n = useI18n();

  const saved = load();
  const section = ref<BrowserSection>(
    saved.section && SECTIONS.includes(saved.section) ? saved.section : "instruments",
  );
  const query = ref("");

  // ---- Sample folders ----

  /** Folders the user added. In a web page there is one instead: the uploads on the server. */
  const folders = ref<string[]>(Array.isArray(saved.folders) ? saved.folders : []);
  /** The way down from an added folder to the open one; empty while the added ones are listed. */
  const trail = ref<string[]>([]);
  const folder = ref<SampleFolder | null>(null);
  let request = 0;

  const places = computed<SampleEntry[]>(() =>
    folders.value.map((path) => ({ path, name: baseName(path) })),
  );

  watch([section, folders], () => {
    localStorage.setItem(
      KEY,
      JSON.stringify({ section: section.value, folders: folders.value } satisfies Saved),
    );
  });

  async function show(path: string): Promise<boolean> {
    const id = ++request;
    try {
      const listed = await api.listSamples(path);
      if (id === request) folder.value = listed;
      return true;
    } catch (err) {
      if (id === request) layout.notify(i18n.t("browserPanel.loadFailed", { error: String(err) }));
      return false;
    }
  }

  async function enter(path: string): Promise<void> {
    if (await show(path)) trail.value = [...trail.value, path];
  }

  async function leave(): Promise<void> {
    const next = trail.value.slice(0, -1);
    const parent = next[next.length - 1];
    if (parent !== undefined) await show(parent);
    else if (isTauri()) folder.value = null;
    else await show("");
    trail.value = next;
  }

  /** Read the open folder again, e.g. after an upload. */
  async function refresh(): Promise<void> {
    const open = trail.value[trail.value.length - 1];
    if (open !== undefined) await show(open);
    else if (!isTauri()) await show("");
  }

  function addFolder(path: string): void {
    if (!folders.value.includes(path)) folders.value = [...folders.value, path];
  }

  function removeFolder(path: string): void {
    folders.value = folders.value.filter((known) => known !== path);
  }

  // ---- Loading ----

  async function newTrack(name: string): Promise<number> {
    await project.addTrack(name);
    const tracks = project.project?.tracks ?? [];
    return tracks[tracks.length - 1]!.id;
  }

  function firstFreeScene(track: number): number {
    let scene = 0;
    while (session.slotAt(track, scene)) scene += 1;
    return scene;
  }

  async function place(item: BrowserItem, target: DropTarget): Promise<void> {
    const name = item.kind === "sample" ? baseName(item.path, true) : item.name;
    const track = target.track ?? (await newTrack(name));
    selection.selectTrack(track);
    switch (item.kind) {
      case "plugin":
        if (item.plugin.kind === "effect") await project.addEffect(track, item.plugin.id);
        else await project.setTrackInstrument(track, item.plugin.id);
        break;
      case "sound":
        await project.applySoundMemory(item.sound.id, track);
        break;
      case "sample":
        if (target.device) {
          await project.loadSampler(track, item.path);
        } else if (router.currentRoute.value.name === "session") {
          await session.addAudio(track, target.scene ?? firstFreeScene(track), item.path);
        } else {
          await project.importAudio(item.path, track, target.beat ?? 0);
        }
        break;
    }
  }

  async function drop(item: BrowserItem, target: DropTarget): Promise<void> {
    try {
      await place(item, target);
    } catch (err) {
      layout.notify(i18n.t("browserPanel.loadFailed", { error: String(err) }));
    }
  }

  /** Double-click or Enter: onto the selected track, samples at the cursor or the playhead. */
  function loadItem(item: BrowserItem): Promise<void> {
    const track = selection.track?.id ?? null;
    const cell = session.cursor;
    const free = cell && cell.track === track && !session.slotAt(cell.track, cell.scene);
    return drop(item, {
      track,
      scene: free ? cell.scene : undefined,
      beat: timeline.snapBeats(transport.positionBeats),
    });
  }

  // ---- Dragging ----

  /** Pixels the pointer has to travel before a press becomes a drag. */
  const DRAG_THRESHOLD = 5;
  const drag = reactive({ item: null as BrowserItem | null, moving: false, x: 0, y: 0 });
  let pressAt = { x: 0, y: 0 };
  let over: HTMLElement | null = null;

  function mark(el: HTMLElement | null): void {
    if (el === over) return;
    over?.removeAttribute("data-drop-over");
    el?.setAttribute("data-drop-over", "");
    over = el;
  }

  /** Screens mark what takes a drop: `data-drop-track` with an id, or empty for a new track. */
  function dropElement(x: number, y: number): HTMLElement | null {
    return (
      document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-scene], [data-drop-track]") ??
      null
    );
  }

  function targetOf(el: HTMLElement, x: number): DropTarget {
    const { dropTrack, track, scene } = el.dataset;
    if (scene !== undefined) return { track: Number(track), scene: Number(scene) };
    const target: DropTarget = { track: dropTrack ? Number(dropTrack) : null };
    target.device = el.dataset.dropDevices !== undefined;
    if (el.dataset.dropTimeline !== undefined) {
      const beat = (x - el.getBoundingClientRect().left) / timeline.zoom;
      target.beat = timeline.snapBeats(Math.max(0, beat));
    }
    return target;
  }

  function beginDrag(e: PointerEvent, item: BrowserItem): void {
    if (e.button !== 0) return;
    drag.item = item;
    pressAt = { x: e.clientX, y: e.clientY };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", endDrag);
    window.addEventListener("keydown", onKey, true);
  }

  function onMove(e: PointerEvent): void {
    const distance = Math.hypot(e.clientX - pressAt.x, e.clientY - pressAt.y);
    if (!drag.moving && distance < DRAG_THRESHOLD) return;
    drag.moving = true;
    drag.x = e.clientX;
    drag.y = e.clientY;
    mark(dropElement(e.clientX, e.clientY));
  }

  function onUp(e: PointerEvent): void {
    const { item, moving } = drag;
    const el = moving ? dropElement(e.clientX, e.clientY) : null;
    endDrag();
    if (item && el) void drop(item, targetOf(el, e.clientX));
  }

  function onKey(e: KeyboardEvent): void {
    if (e.key !== "Escape" || !drag.moving) return;
    e.stopPropagation();
    endDrag();
  }

  function endDrag(): void {
    drag.item = null;
    drag.moving = false;
    mark(null);
    window.removeEventListener("pointermove", onMove);
    window.removeEventListener("pointerup", onUp);
    window.removeEventListener("pointercancel", endDrag);
    window.removeEventListener("keydown", onKey, true);
  }

  return {
    section,
    query,
    folders,
    places,
    trail,
    folder,
    enter,
    leave,
    refresh,
    addFolder,
    removeFolder,
    loadItem,
    drag,
    beginDrag,
  };
});
