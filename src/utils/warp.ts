/**
 * Where the material of an audio clip falls in time. Mirrors `crates/engine/src/warp.rs`, so that
 * what is drawn is what is heard.
 */
import type { AudioSource, Transport, WarpMarker } from "@/api/types";
import { segments } from "@/utils/tempo";

type Point = readonly [x: number, y: number];

/** An increasing piecewise linear function that goes on straight beyond its first and last point. */
export class Curve {
  /** `before` and `after` are the slopes outside the points. */
  constructor(
    private readonly points: readonly Point[],
    readonly before: number,
    readonly after: number,
  ) {}

  at(x: number): number {
    const [from, slope] = this.piece(this.next(x, 0));
    return from[1] + (x - from[0]) * slope;
  }

  /** The `x` at which the curve reaches `y`. */
  inverse(y: number): number {
    const [from, slope] = this.piece(this.next(y, 1));
    return from[0] + (y - from[1]) / slope;
  }

  /** Index of the first point beyond `value`. */
  private next(value: number, axis: 0 | 1): number {
    let low = 0;
    let high = this.points.length;
    while (low < high) {
      const middle = (low + high) >> 1;
      if (this.points[middle]![axis] <= value) low = middle + 1;
      else high = middle;
    }
    return low;
  }

  /** Starting point and slope of the piece that ends at point `next`. */
  private piece(next: number): [Point, number] {
    if (next === 0) return [this.points[0]!, this.before];
    const from = this.points[next - 1]!;
    const to = this.points[next];
    return [from, to ? (to[1] - from[1]) / (to[0] - from[0]) : this.after];
  }
}

/** Beats → seconds. */
export function tempoCurve(transport: Transport): Curve {
  const parts = segments(transport);
  let seconds = 0;
  const points = parts.map((part, i): Point => {
    const last = parts[i - 1];
    if (last) seconds += ((part.startBeat - last.startBeat) * 60) / last.tempo;
    return [part.startBeat, seconds];
  });
  return new Curve(points, 60 / parts[0]!.tempo, 60 / parts.at(-1)!.tempo);
}

/** Frames of the material → beats on its own axis; `null` if the clip is not warped. */
export function warpCurve(source: AudioSource, sampleRate: number): Curve | null {
  if (!source.warp_bpm) return null;
  const slope = source.warp_bpm / (60 * sampleRate);
  const points = (source.markers ?? []).map((m): Point => [m.frame, m.beat]);
  if (points.length === 0) return new Curve([[0, 0]], slope, slope);
  const [a, b] = points;
  const before = b ? (b[1] - a![1]) / (b[0] - a![0]) : slope;
  return new Curve(points, before, slope);
}

/** The material of a clip laid out on the project's timeline. */
export interface ClipTiming {
  /** The frame heard on a beat of the project; may lie outside the material. */
  frameAt(beat: number): number;
  /** The beat of the project on which a frame is heard. */
  beatAt(frame: number): number;
  /** How long the material up to a frame lasts, in beats. */
  lengthTo(end: number): number;
}

/** `tempo` comes from `tempoCurve`; `start` is the beat on which the clip starts. */
export function clipTiming(
  source: AudioSource,
  sampleRate: number,
  start: number,
  tempo: Curve,
): ClipTiming {
  const offset = source.offset_frames;
  const rate = source.rate ?? 1;
  const warp = warpCurve(source, sampleRate);
  const origin = warp ? warp.at(offset) : tempo.at(start);
  const frameAt = (beat: number): number =>
    warp
      ? warp.inverse(origin + (beat - start) * rate)
      : offset + (tempo.at(beat) - origin) * rate * sampleRate;
  const beatAt = (frame: number): number =>
    warp
      ? start + (warp.at(frame) - origin) / rate
      : tempo.inverse(origin + (frame - offset) / (rate * sampleRate));
  const lengthTo = (end: number): number => {
    const beats = beatAt(end) - start;
    if (!warp) return beats;
    // Loops are cut to whole frames; put their length back on the grid.
    const grid = Math.round(beats * 16) / 16;
    const frame = Math.abs(beatAt(end) - beatAt(end - 1));
    return grid > 0 && Math.abs(grid - beats) <= 1.5 * frame ? grid : beats;
  };
  return { frameAt, beatAt, lengthTo };
}

/** One run through the material, from beat `from` to beat `to` of the project. */
export interface Pass {
  from: number;
  to: number;
  timing: ClipTiming;
}

/** The runs through the material that a clip consists of, up to beat `until`. */
export function clipPasses(
  source: AudioSource,
  total: number,
  sampleRate: number,
  start: number,
  until: number,
  tempo: Curve,
): Pass[] {
  const end = Math.min(total, source.offset_frames + (source.frames ?? total));
  const loop = source.loop_frame ?? source.offset_frames;
  const passes: Pass[] = [];
  let at = start;
  let pass = source;
  while (passes.length < 4096) {
    const timing = clipTiming(pass, sampleRate, at, tempo);
    const next = at + timing.lengthTo(end);
    const repeats = !!source.repeat && next > at + 1e-3;
    passes.push({ from: at, to: repeats ? next : Infinity, timing });
    if (!repeats || next >= until) break;
    pass = { ...source, offset_frames: loop < end ? loop : source.offset_frames };
    at = next;
  }
  return passes;
}

/** Mirrors the window and the markers of a source, for playing it the other way round. */
export function reversedSource(source: AudioSource, total: number, sampleRate: number): AudioSource {
  const { loop_frame: _, ...rest } = source;
  const frames = source.frames ?? total - source.offset_frames;
  const out: AudioSource = {
    ...rest,
    reverse: !source.reverse,
    offset_frames: Math.max(0, total - source.offset_frames - frames),
    frames,
  };
  const warp = warpCurve(source, sampleRate);
  if (warp) {
    const markers = source.markers?.length ? source.markers : [{ frame: 0, beat: 0 }];
    out.markers = markers
      .map((m): WarpMarker => ({ frame: Math.max(0, total - m.frame), beat: -m.beat }))
      .reverse();
    out.warp_bpm = warp.before * 60 * sampleRate;
  }
  return out;
}

/** Changes the tempo of the material as a whole: markers keep their proportions. */
export function withTempo(source: AudioSource, bpm: number): AudioSource {
  const factor = bpm / (source.warp_bpm ?? bpm);
  return {
    ...source,
    warp_bpm: bpm,
    markers: source.markers?.map((m) => ({ ...m, beat: m.beat * factor })),
  };
}

/**
 * Pins every hit to the nearest multiple of `grid` beats, and `end`, where the clip stops, to the
 * beat it is on: a loop keeps its length even if its last hits move.
 */
export function quantizedMarkers(
  hits: number[],
  end: number,
  warp: Curve,
  grid: number,
  sampleRate: number,
): WarpMarker[] {
  const markers: WarpMarker[] = [];
  for (const frame of hits) {
    const exact = warp.at(frame);
    const beat = Math.round(exact / grid) * grid;
    const last = markers.at(-1);
    if (last && beat <= last.beat) {
      // Two hits for one place: the nearer one gets it.
      if (Math.abs(warp.at(last.frame) - beat) <= Math.abs(exact - beat)) continue;
      markers.pop();
    }
    const before = markers.at(-1);
    // Leave out what would mean playing more than eight times slower or faster.
    if (before) {
      const speed = (beat - before.beat) / (warp.at(frame) - warp.at(before.frame));
      if (speed < 1 / 8 || speed > 8 || frame - before.frame < sampleRate * 0.01) continue;
    }
    markers.push({ frame, beat });
  }
  const last = { frame: end, beat: warp.at(end) };
  const tooClose = (m: WarpMarker): boolean => {
    const speed = (last.beat - m.beat) / (last.beat - warp.at(m.frame));
    return !(speed >= 1 / 8 && speed <= 8) || end - m.frame < sampleRate * 0.01;
  };
  while (markers.length > 0 && tooClose(markers.at(-1)!)) markers.pop();
  if (markers.length > 0) markers.push(last);
  return markers;
}

/**
 * Replaces the markers of a warped source. Start, end and loop point stay on the beats they are
 * on, so that the clip keeps its place on the grid while the material moves underneath.
 */
export function withMarkers(
  source: AudioSource,
  markers: WarpMarker[],
  bpm: number,
  total: number,
  sampleRate: number,
): AudioSource {
  const next: AudioSource = { ...source, markers, warp_bpm: bpm };
  const before = warpCurve(source, sampleRate);
  const after = warpCurve(next, sampleRate);
  if (!before || !after) return next;
  const keep = (frame: number): number =>
    Math.min(total, Math.max(0, Math.round(after.inverse(before.at(frame)))));
  const end = keep(source.offset_frames + (source.frames ?? total - source.offset_frames));
  next.offset_frames = Math.min(keep(source.offset_frames), end - 1);
  next.frames = end - next.offset_frames;
  if (source.loop_frame !== undefined) next.loop_frame = Math.min(keep(source.loop_frame), end - 1);
  return next;
}

/** Moves marker `index` to `beat`, as far as its neighbours allow. */
export function movedMarker(
  source: AudioSource,
  index: number,
  beat: number,
  total: number,
  sampleRate: number,
): AudioSource {
  const markers = (source.markers ?? []).map((m) => ({ ...m }));
  const own = markers[index]!;
  const previous = markers[index - 1];
  const following = markers[index + 1];
  if (previous) beat = Math.max(beat, previous.beat + (own.beat - previous.beat) / 8);
  if (following) beat = Math.min(beat, following.beat - (following.beat - own.beat) / 8);
  own.beat = beat;
  // What comes after the last marker goes on at the speed of the stretch before it.
  const bpm =
    previous && !following
      ? ((own.beat - previous.beat) / (own.frame - previous.frame)) * 60 * sampleRate
      : source.warp_bpm!;
  return withMarkers(source, markers, bpm, total, sampleRate);
}

/** Pins a frame to the beat it is on. The first marker brings one at the start of the clip. */
export function addedMarker(source: AudioSource, frame: number, sampleRate: number): AudioSource {
  const curve = warpCurve(source, sampleRate);
  if (!curve || source.markers?.some((m) => m.frame === frame)) return source;
  const markers = [...(source.markers ?? []), { frame, beat: curve.at(frame) }];
  const start = source.offset_frames;
  if (markers.length === 1 && frame !== start) markers.push({ frame: start, beat: curve.at(start) });
  return { ...source, markers: markers.sort((a, b) => a.frame - b.frame) };
}
