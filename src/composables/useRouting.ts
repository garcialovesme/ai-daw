/** What the In/Out section of a track offers and does. */
import { computed } from "vue";
import type { SelectOption } from "@/components/common/Md3Select.vue";
import type { Monitor, TapPoint, Track, TrackKind, TrackRouting } from "@/api/types";
import { useI18n } from "@/i18n";
import { useLayoutStore } from "@/stores/layout";
import { usePluginsStore } from "@/stores/plugins";
import { useProjectStore } from "@/stores/project";
import {
  connected,
  decidedKind,
  inputTrack,
  kindOf,
  midiOutput,
  monitorOf,
  routingOf,
  TAP_POINTS,
} from "@/utils/routing";

const TRACK = "track:";
const DEVICE = "device:";

export function useRouting(trackId: () => number) {
  const store = useProjectStore();
  const plugins = usePluginsStore();
  const layout = useLayoutStore();
  const i18n = useI18n();

  const track = computed(() => store.project?.tracks.find((t) => t.id === trackId()));
  const kind = computed<TrackKind>(() =>
    store.project && track.value ? kindOf(store.project, track.value) : "midi",
  );
  const routing = computed<TrackRouting>(() => (track.value ? routingOf(track.value) : {}));
  /** An instrument track takes MIDI but puts out audio. */
  const sendsAudio = computed(() => kind.value === "audio" || track.value?.instrument != null);
  /** The user can choose between audio and MIDI. An instrument settles it. */
  const canSwitchKind = computed(() => track.value !== undefined && !track.value.instrument);

  async function apply(change: Partial<TrackRouting>, output = track.value?.output ?? null) {
    if (!track.value) return;
    try {
      await store.setTrackRouting([
        { track: track.value.id, routing: { ...routing.value, ...change }, output },
      ]);
    } catch (err) {
      layout.notify(i18n.t("error.routing", { error: String(err) }));
    }
  }

  /** Tracks that can stand at the other end of a connection. */
  function partners(which: "input" | "output"): Track[] {
    const project = store.project;
    const own = track.value;
    if (!project || !own) return [];
    // A connection to a track that is already on the other side would make a loop.
    const loops = connected(project, own.id, which === "input" ? "down" : "up");
    return project.tracks.filter((t) => {
      if (t.id === own.id || loops.has(t.id)) return false;
      const other = decidedKind(project, t);
      if (other === null) return which === "output";
      if (which === "input" ? kind.value === "midi" : !sendsAudio.value) return other === "midi";
      // Anything that makes sound can be tapped, but only audio tracks and sidechains take audio.
      return which === "input"
        ? other === "audio" || t.instrument !== null
        : other === "audio" || sidechains(t).length > 0;
    });
  }

  const trackOption = (t: Track): SelectOption => ({
    id: TRACK + t.id,
    label: t.name,
    group: i18n.t("routing.tracks"),
  });

  // ---- From ----

  const inputOptions = computed<SelectOption[]>(() => [
    kind.value === "audio"
      ? { id: "external", label: i18n.t("routing.extIn") }
      : { id: "external", label: i18n.t("routing.allIns") },
    ...(kind.value === "audio"
      ? [{ id: "resampling", label: i18n.t("routing.resampling"), hint: i18n.t("routing.resamplingHint") }]
      : []),
    { id: "none", label: i18n.t("routing.noInput") },
    ...partners("input").map(trackOption),
  ]);
  const input = computed(() => {
    const from = track.value && inputTrack(track.value);
    return from ? TRACK + from.track : (routing.value.input?.from ?? "external");
  });
  const tapOptions = computed<SelectOption[]>(() =>
    input.value.startsWith(TRACK)
      ? TAP_POINTS.map((id) => ({ id, label: i18n.t(`routing.tap.${id}`), hint: i18n.t(`routing.tap.${id}.hint`) }))
      : [],
  );
  const tap = computed(() => (track.value && inputTrack(track.value)?.tap) || "post_fx");

  function setInput(id: string): Promise<void> {
    const chosen = kind.value;
    if (id.startsWith(TRACK)) {
      const source = Number(id.slice(TRACK.length));
      return apply({ kind: chosen, input: { from: "track", track: source, tap: tap.value } });
    }
    return apply({ kind: chosen, input: { from: id as "external" | "none" | "resampling" } });
  }

  function setTap(id: string): Promise<void> {
    const from = track.value && inputTrack(track.value);
    if (!from) return Promise.resolve();
    return apply({ input: { from: "track", track: from.track, tap: id as TapPoint } });
  }

  // ---- To ----

  /** Devices of a track that can take a sidechain signal. */
  function sidechains(t: Track): { index: number; name: string }[] {
    return t.effects.flatMap((fx, index) =>
      plugins.info(fx.plugin_id)?.sidechain ? [{ index, name: plugins.name(fx.plugin_id) }] : [],
    );
  }

  /** The device whose sidechain takes the output of this track, if that is all it feeds. */
  const keyed = computed(() => {
    if (kind.value !== "audio" || !routing.value.sends_only) return null;
    for (const t of store.project?.tracks ?? []) {
      const index = t.effects.findIndex((fx) => fx.sidechain?.track === track.value?.id);
      if (index >= 0) return { track: t.id, index };
    }
    return null;
  });

  const outputOptions = computed<SelectOption[]>(() => [
    ...(sendsAudio.value
      ? [
          { id: "main", label: i18n.t("routing.main") },
          { id: "sends", label: i18n.t("routing.sendsOnly") },
        ]
      : [{ id: "none", label: i18n.t("routing.noOutput") }]),
    ...partners("output").map(trackOption),
  ]);
  const output = computed(() => {
    const own = track.value;
    if (!own) return null;
    if (!sendsAudio.value) {
      const to = midiOutput(own);
      return to ? TRACK + to.track : "none";
    }
    if (keyed.value) return TRACK + keyed.value.track;
    if (routing.value.sends_only) return "sends";
    return own.output != null ? TRACK + own.output : "main";
  });

  const target = computed(() =>
    output.value?.startsWith(TRACK)
      ? store.project?.tracks.find((t) => TRACK + t.id === output.value)
      : undefined,
  );
  const channelOptions = computed<SelectOption[]>(() => {
    const to = target.value;
    if (!to || !store.project) return [];
    const trackIn = { id: "track", label: i18n.t("routing.trackIn") };
    if (!sendsAudio.value) {
      const instrument = to.instrument
        ? plugins.name(to.instrument.plugin_id)
        : i18n.t("routing.instrument");
      return [{ id: "instrument", label: instrument }, trackIn];
    }
    return [
      ...(decidedKind(store.project, to) === "midi" ? [] : [trackIn]),
      ...sidechains(to).map(({ index, name }) => ({
        id: DEVICE + index,
        label: i18n.t("routing.sidechain", { name }),
      })),
    ];
  });
  const channel = computed(() => {
    if (!track.value || !target.value) return null;
    if (!sendsAudio.value) return midiOutput(track.value)?.track_in ? "track" : "instrument";
    return keyed.value ? DEVICE + keyed.value.index : "track";
  });

  /** Unplug the sidechain this track was routed to. */
  async function releaseKey(): Promise<void> {
    if (keyed.value) await store.setEffectSidechain(keyed.value.track, keyed.value.index, null);
  }

  async function setOutput(id: string): Promise<void> {
    if (!id.startsWith(TRACK)) {
      await releaseKey();
      if (id === "none") return apply({ midi_to: undefined });
      return apply({ sends_only: id === "sends" }, null);
    }
    const to = Number(id.slice(TRACK.length));
    if (!sendsAudio.value) return apply({ kind: "midi", midi_to: { track: to } });
    const goal = store.project?.tracks.find((t) => t.id === to);
    if (goal && store.project && decidedKind(store.project, goal) === "midi") {
      const first = sidechains(goal)[0];
      return first && setKey(to, first.index);
    }
    await releaseKey();
    return apply({ sends_only: false }, to);
  }

  async function setKey(to: number, index: number): Promise<void> {
    if (!track.value) return;
    await releaseKey();
    await store.setEffectSidechain(to, index, track.value.id);
    await apply({ sends_only: true }, null);
  }

  async function setChannel(id: string): Promise<void> {
    const to = target.value;
    if (!to) return;
    if (!sendsAudio.value) return apply({ midi_to: { track: to.id, track_in: id === "track" } });
    if (id.startsWith(DEVICE)) return setKey(to.id, Number(id.slice(DEVICE.length)));
    await releaseKey();
    return apply({ sends_only: false }, to.id);
  }

  // ---- Monitor ----

  const monitor = computed<Monitor>(() =>
    store.project && track.value ? monitorOf(store.project, track.value) : "off",
  );

  function setMonitor(value: Monitor | undefined): Promise<void> {
    return apply({ monitor: value });
  }

  function switchKind(): Promise<void> {
    // The other kind has other inputs and outputs.
    const next = kind.value === "audio" ? "midi" : "audio";
    return apply({ kind: next, input: undefined, midi_to: undefined, monitor: undefined, sends_only: false });
  }

  return {
    track, kind, canSwitchKind, switchKind, sendsAudio,
    inputOptions, input, setInput, tapOptions, tap, setTap,
    outputOptions, output, setOutput, channelOptions, channel, setChannel,
    monitor, setMonitor,
  };
}
