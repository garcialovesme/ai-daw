/**
 * Session View: the clip grid (tracks × scenes), launching, and the edits behind it.
 *
 * What plays right now comes from the audio thread by way of the meter poll
 * (`stores/meters.launches`); the contents of the grid are part of the project.
 */
import { defineStore } from "pinia";
import { computed, ref } from "vue";
import * as api from "@/api/tauri";
import { useI18n } from "@/i18n";
import { useClipboardStore } from "@/stores/clipboard";
import { useLayoutStore } from "@/stores/layout";
import { useMetersStore } from "@/stores/meters";
import { useProjectStore } from "@/stores/project";
import { useSelectionStore } from "@/stores/selection";
import type {
  Clip,
  LaunchQuantize,
  SessionCommand,
  SessionSlot,
  SlotContent,
} from "@/api/types";

/** One place in the grid. */
export interface Cell {
  track: number;
  scene: number;
}

/** Rows shown even when the grid is empty. */
const MIN_ROWS = 8;

const cellKey = (track: number, scene: number): string => `${track}:${scene}`;

function contentOf(slot: SessionSlot): SlotContent {
  return { clip: slot.clip, name: slot.name ?? "", looped: slot.looped ?? true };
}

export const useSessionStore = defineStore("session", () => {
  const project = useProjectStore();
  const selection = useSelectionStore();
  const meters = useMetersStore();
  const clipboard = useClipboardStore();
  const layout = useLayoutStore();
  const i18n = useI18n();

  /** Cell the keyboard acts on. */
  const cursor = ref<Cell | null>(null);

  const tracks = computed(() => project.project?.tracks ?? []);
  const slots = computed(() => project.project?.session?.slots ?? []);
  const scenes = computed(() => project.project?.session?.scenes ?? []);
  const quantize = computed<LaunchQuantize>(
    () => project.project?.session?.quantize ?? { bars: 1 },
  );

  const byCell = computed(
    () => new Map(slots.value.map((slot) => [cellKey(slot.track, slot.scene), slot])),
  );

  /** Highest row in use, counted from 1. */
  const usedRows = computed(() =>
    slots.value.reduce((rows, slot) => Math.max(rows, slot.scene + 1), scenes.value.length),
  );
  /** Rows on screen: always one free row below the last used one. */
  const rows = computed(() => Math.max(MIN_ROWS, usedRows.value + 1));

  function slotAt(track: number, scene: number): SessionSlot | undefined {
    return byCell.value.get(cellKey(track, scene));
  }

  function sceneName(scene: number): string {
    return scenes.value[scene]?.name || String(scene + 1);
  }

  /** Name shown on a clip: its own, or that of its track with the row number. */
  function clipName(slot: SessionSlot): string {
    if (slot.name) return slot.name;
    const track = tracks.value.find((t) => t.id === slot.track);
    return `${track?.name ?? ""} ${slot.scene + 1}`.trim();
  }

  async function guarded<T>(run: () => Promise<T>): Promise<T | undefined> {
    try {
      return await run();
    } catch (err) {
      layout.notify(i18n.t("error.session", { error: String(err) }));
      return undefined;
    }
  }

  function edit(commands: SessionCommand[]): Promise<void> {
    if (commands.length === 0) return Promise.resolve();
    return guarded(() => project.edit(() => api.sessionEdit(commands))).then(() => undefined);
  }

  // ---- Launching ----

  function launch(items: [number, number | null][]): Promise<void> {
    return guarded(() => api.sessionLaunch(items)).then(() => undefined);
  }

  function launchSlot(slot: SessionSlot): Promise<void> {
    return launch([[slot.track, slot.clip.id]]);
  }

  /** Start a whole row. Tracks without a clip in it stop. */
  function launchScene(scene: number): Promise<void> {
    return launch(tracks.value.map((t) => [t.id, slotAt(t.id, scene)?.clip.id ?? null]));
  }

  function stopTrack(track: number): Promise<void> {
    return launch([[track, null]]);
  }

  function stopAll(): Promise<void> {
    return launch(tracks.value.map((t) => [t.id, null]));
  }

  function backToArrangement(track: number | null = null): Promise<void> {
    return guarded(() => api.sessionBackToArrangement(track)).then(() => undefined);
  }

  function setQuantize(value: LaunchQuantize): Promise<void> {
    return edit([{ SetLaunchQuantize: value }]);
  }

  // ---- Cells ----

  /** Move the cursor to a cell and select what is in it. */
  function focus(track: number, scene: number): void {
    cursor.value = { track, scene };
    const slot = slotAt(track, scene);
    if (slot) selection.selectClip(track, slot.clip.id);
    else selection.selectTrack(track);
  }

  function put(track: number, scene: number, slot: SlotContent | null): Promise<void> {
    return edit([{ SetSlot: { track, scene, slot } }]);
  }

  /** New empty MIDI clip, one bar long. Resolves to the slot it went into. */
  async function createClip(track: number, scene: number): Promise<SessionSlot | undefined> {
    const transport = project.project?.transport;
    const bar = transport ? (transport.time_sig_num * 4) / transport.time_sig_den : 4;
    const clip: Clip = { id: 0, start: 0, length: bar, notes: [] };
    await put(track, scene, { clip, name: "", looped: true });
    focus(track, scene);
    return slotAt(track, scene);
  }

  async function addAudio(track: number, scene: number, path: string): Promise<void> {
    await guarded(() => project.edit(() => api.sessionAddAudio(track, scene, path)));
    focus(track, scene);
  }

  async function removeSlot(track: number, scene: number): Promise<void> {
    if (slotAt(track, scene)) await put(track, scene, null);
    focus(track, scene);
  }

  function rename(slot: SessionSlot, name: string): Promise<void> {
    if ((slot.name ?? "") === name) return Promise.resolve();
    return put(slot.track, slot.scene, { ...contentOf(slot), name });
  }

  function setLooped(slot: SessionSlot, looped: boolean): Promise<void> {
    return put(slot.track, slot.scene, { ...contentOf(slot), looped });
  }

  /** Tempo of clips that stopped following the song, for when they are told to follow it again. */
  const ownTempo = new Map<number, number>();

  /** Follow the song tempo, or play at the material's own speed. */
  function setWarped(slot: SessionSlot, warped: boolean): Promise<void> {
    const { id, audio } = slot.clip;
    if (audio?.warp_bpm) ownTempo.set(id, audio.warp_bpm);
    const bpm = warped ? (ownTempo.get(id) ?? project.project?.transport.tempo ?? 120) : null;
    return edit([{ SetClipWarp: { track: slot.track, clip: id, bpm } }]);
  }

  async function transfer(from: Cell, to: Cell, copy: boolean): Promise<void> {
    const slot = slotAt(from.track, from.scene);
    if (!slot || (from.track === to.track && from.scene === to.scene)) return;
    if (copy) await put(to.track, to.scene, contentOf(slot));
    else {
      await edit([
        {
          MoveSlot: {
            track: from.track,
            scene: from.scene,
            toTrack: to.track,
            toScene: to.scene,
          },
        },
      ]);
    }
    focus(to.track, to.scene);
  }

  /** Copy a clip into the next free slot below it. */
  function duplicate(slot: SessionSlot): Promise<void> {
    let scene = slot.scene + 1;
    while (slotAt(slot.track, scene)) scene += 1;
    return transfer(slot, { track: slot.track, scene }, true);
  }

  function copy(slot: SessionSlot): void {
    clipboard.copyClip(slot.clip, clipName(slot));
  }

  async function paste(track: number, scene: number): Promise<void> {
    const held = clipboard.payload;
    if (held?.kind !== "clip") return;
    const clip: Clip = { id: 0, start: 0, length: held.length, notes: held.notes, audio: held.audio };
    await put(track, scene, { clip, name: held.name ?? "", looped: true });
    focus(track, scene);
  }

  /** Put a copy of a clip on the timeline. */
  function toArrangement(slot: SessionSlot, beat: number): Promise<void> {
    return edit([timelineClip(slot.track, slot.clip, beat)]);
  }

  // ---- Scenes ----

  function insertScene(at: number): Promise<void> {
    return edit([{ InsertScene: { at } }]);
  }

  function removeScene(at: number): Promise<void> {
    return edit([{ RemoveScene: { at } }]);
  }

  function renameScene(scene: number, name: string): Promise<void> {
    if ((scenes.value[scene]?.name ?? "") === name) return Promise.resolve();
    return edit([{ RenameScene: { scene, name } }]);
  }

  /** Insert a row at `at` holding copies of the given slots. */
  function insertCopies(at: number, copies: SessionSlot[]): Promise<void> {
    return edit([
      { InsertScene: { at } },
      ...copies.map((slot) => ({
        SetSlot: { track: slot.track, scene: at, slot: contentOf(slot) },
      })),
    ]);
  }

  function duplicateScene(scene: number): Promise<void> {
    return insertCopies(
      scene + 1,
      slots.value.filter((slot) => slot.scene === scene),
    );
  }

  /** Clips sounding at the moment. */
  const sounding = computed(() =>
    slots.value.filter((slot) => meters.launches[slot.track]?.playing === slot.clip.id),
  );

  /** Keep the current combination of clips as a new row, below the cursor or at the end. */
  function captureScene(): Promise<void> {
    if (sounding.value.length === 0) return Promise.resolve();
    const below = cursor.value ? cursor.value.scene + 1 : usedRows.value;
    return insertCopies(Math.min(below, usedRows.value), sounding.value);
  }

  return {
    cursor,
    tracks,
    slots,
    quantize,
    rows,
    usedRows,
    sounding,
    slotAt,
    sceneName,
    clipName,
    launchSlot,
    launchScene,
    stopTrack,
    stopAll,
    backToArrangement,
    setQuantize,
    focus,
    createClip,
    addAudio,
    removeSlot,
    rename,
    setLooped,
    setWarped,
    transfer,
    duplicate,
    copy,
    paste,
    toArrangement,
    insertScene,
    removeScene,
    renameScene,
    duplicateScene,
    captureScene,
  };
});

/** The command that puts a copy of a clip, with all its settings, on the timeline. */
export function timelineClip(
  track: number,
  clip: Pick<Clip, "length" | "notes" | "audio">,
  start: number,
): SessionCommand {
  const { length, notes, audio } = clip;
  return audio
    ? { AddAudioClip: { track, start, length, source: audio } }
    : { AddMidiClip: { track, start, length, notes } };
}
