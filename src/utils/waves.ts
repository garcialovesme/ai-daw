/** Loading and drawing the waveforms of audio files. */
import { analyzeSample, audioWaveform, type WaveformSlice } from "@/api/tauri";
import type { SampleAnalysis } from "@/api/types";

/** Resolution of the overview kept for each file. */
const BUCKETS = 8192;

function remembered<T>(load: (path: string) => Promise<T>): (path: string) => Promise<T> {
  const known = new Map<string, Promise<T>>();
  return (path) => {
    let value = known.get(path);
    if (!value) {
      value = load(path);
      known.set(path, value);
      // A file that is missing now may be back later.
      value.catch(() => known.delete(path));
    }
    return value;
  };
}

/** The whole file at a fixed resolution. */
export const overview = remembered((path) => audioWaveform(path, BUCKETS));

/** Hits and tempo of a file. */
export const analysis: (path: string) => Promise<SampleAnalysis> = remembered(analyzeSample);

export interface WaveLook {
  width: number;
  height: number;
  color: string;
  /** Frame (counted in the direction of playback) at a horizontal position; `null` = nothing. */
  frameAt(x: number): number | null;
  /** Volume at a horizontal position. */
  level?(x: number): number;
  /** The file is played backwards; `total` is its length in frames. */
  reversed?: boolean;
  total: number;
}

/** Draws the peaks as one column per pixel, each covering all the material that falls into it. */
export function drawWave(ctx: CanvasRenderingContext2D, wave: WaveformSlice, look: WaveLook): void {
  const buckets = Math.floor(wave.peaks.length / 2);
  if (buckets === 0 || wave.frames === 0) return;
  const { width, height, total } = look;
  const middle = height / 2;
  const scale = middle - 1;
  const perFrame = buckets / wave.frames;
  const bucketOf = (frame: number): number =>
    ((look.reversed ? total - frame : frame) - wave.offset_frames) * perFrame;

  ctx.fillStyle = look.color;
  for (let x = 0; x < width; x += 1) {
    const from = look.frameAt(x);
    if (from === null) continue;
    let a = bucketOf(from);
    let b = bucketOf(look.frameAt(x + 1) ?? from);
    if (b < a) [a, b] = [b, a];
    if (b < 0 || a >= buckets) continue;
    const first = Math.max(0, Math.floor(a));
    // At a loop point the next column belongs elsewhere; keep to this one.
    const last = b - a > buckets / 4 ? first + 1 : Math.min(buckets, Math.max(first + 1, Math.ceil(b)));
    let low = Infinity;
    let high = -Infinity;
    for (let i = first; i < last; i += 1) {
      low = Math.min(low, wave.peaks[i * 2]!);
      high = Math.max(high, wave.peaks[i * 2 + 1]!);
    }
    if (low > high) continue;
    const gain = look.level?.(x) ?? 1;
    const top = middle - Math.min(1, high * gain) * scale;
    const bottom = middle - Math.max(-1, low * gain) * scale;
    ctx.fillRect(x, top, 1, Math.max(1, bottom - top));
  }
}

/** Fits the canvas to its size on screen and clears it; `null` while it is not visible. */
export function prepareCanvas(canvas: HTMLCanvasElement): CanvasRenderingContext2D | null {
  const { clientWidth: width, clientHeight: height } = canvas;
  const ctx = canvas.getContext("2d");
  if (!ctx || width === 0 || height === 0) return null;
  const ratio = window.devicePixelRatio || 1;
  const w = Math.round(width * ratio);
  const h = Math.round(height * ratio);
  if (canvas.width !== w || canvas.height !== h) {
    canvas.width = w;
    canvas.height = h;
  }
  ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
  ctx.clearRect(0, 0, width, height);
  return ctx;
}

export const decibels = (gain: number): number => 10 ** (gain / 20);
