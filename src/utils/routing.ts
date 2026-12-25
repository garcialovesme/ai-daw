/** Rules of the In/Out section. The engine follows the same ones (`crates/ipc/src/model/routing.rs`). */
import type { MidiOutput, Monitor, Project, TapPoint, Track, TrackKind, TrackRouting } from "@/api/types";

export const TAP_POINTS: TapPoint[] = ["pre_fx", "post_fx", "post_mixer"];
export const MONITORS: Monitor[] = ["in", "auto", "off"];

export function routingOf(track: Track): TrackRouting {
  return track.routing ?? {};
}

/** Whether a track takes audio or MIDI; `null` while neither the user nor the content decides. */
export function decidedKind(project: Project, track: Track): TrackKind | null {
  if (track.instrument) return "midi";
  const chosen = routingOf(track).kind;
  if (chosen) return chosen;
  const slots = (project.session?.slots ?? []).filter((s) => s.track === track.id);
  const clips = [...track.clips, ...slots.map((s) => s.clip)];
  if (clips.length > 0) return clips.some((c) => c.audio) ? "audio" : "midi";
  const isBus =
    track.effects.length > 0 ||
    project.tracks.some(
      (t) => t.output === track.id || (t.sends ?? []).some((s) => s.target === track.id),
    );
  return isBus ? "audio" : null;
}

export function kindOf(project: Project, track: Track): TrackKind {
  return decidedKind(project, track) ?? "midi";
}

export function monitorOf(project: Project, track: Track): Monitor {
  return routingOf(track).monitor ?? (kindOf(project, track) === "audio" ? "off" : "auto");
}

/** Track whose signal a track listens to. */
export function inputTrack(track: Track): { track: number; tap: TapPoint } | null {
  const input = routingOf(track).input;
  if (input?.from !== "track") return null;
  return { track: input.track, tap: input.tap ?? "post_fx" };
}

/** Where a track sends its notes; one with an instrument plays them itself. */
export function midiOutput(track: Track): MidiOutput | null {
  return track.instrument ? null : (routingOf(track).midi_to ?? null);
}

/** Every track whose signal reaches `track` ("up"), or that its signal reaches ("down"). */
export function connected(project: Project, track: number, direction: "up" | "down"): Set<number> {
  const next = new Map<number, number[]>();
  const link = (from: number, to: number): void => {
    const [at, other] = direction === "down" ? [from, to] : [to, from];
    const known = next.get(at);
    if (known) known.push(other);
    else next.set(at, [other]);
  };
  for (const t of project.tracks) {
    if (t.output != null) link(t.id, t.output);
    for (const send of t.sends ?? []) link(t.id, send.target);
    const notes = midiOutput(t);
    if (notes) link(t.id, notes.track);
    const source = inputTrack(t);
    if (source) link(source.track, t.id);
  }
  const seen = new Set<number>();
  const stack = [track];
  while (stack.length > 0) {
    for (const id of next.get(stack.pop()!) ?? []) {
      if (seen.has(id)) continue;
      seen.add(id);
      stack.push(id);
    }
  }
  return seen;
}

/** Whether a track records something from inside the project rather than a device. */
export function recordsInside(project: Project, track: Track): boolean {
  const input = routingOf(track).input?.from;
  if (kindOf(project, track) === "audio") return input === "track" || input === "resampling";
  return (
    input === "track" ||
    project.tracks.some((t) => {
      const to = midiOutput(t);
      return to?.track === track.id && to.track_in === true;
    })
  );
}

/** Tracks that hear the MIDI keyboard. */
export function keyboardTracks(project: Project): Track[] {
  return project.tracks.filter((t) => {
    if (kindOf(project, t) !== "midi" || (routingOf(t).input?.from ?? "external") !== "external") {
      return false;
    }
    const monitor = monitorOf(project, t);
    return monitor === "in" || (monitor === "auto" && routingOf(t).armed === true);
  });
}
