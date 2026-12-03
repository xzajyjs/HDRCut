import type {
  CutMode,
  CutRange,
  EditableAudioTrack,
  ExportSegment,
  MediaInfo,
  MosaicTrack,
  TimelineVideoClip,
} from '../types/media';
import { computeKeptSegments, mergeRanges, snapToNearestKeyframe } from './segments';

export interface VideoClipLayout {
  clip: TimelineVideoClip;
  index: number;
  tlStart: number;
  tlEnd: number;
  duration: number;
}

export interface TimelineSourceMapping {
  clipIndex: number;
  clip: TimelineVideoClip;
  sourceTime: number;
  tlStart: number;
  tlEnd: number;
}

export interface AudioVisualSegment {
  start: number;
  end: number;
  isFirst: boolean;
  isLast: boolean;
}

export function createVideoClipFromMedia(media: MediaInfo, id?: string): TimelineVideoClip {
  const dur = Math.max(0.1, media.duration || 0);
  return {
    id: id ?? `vclip_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
    file_path: media.file_path,
    file_name: media.file_name,
    source_duration: dur,
    source_start: 0,
    source_end: dur,
    codec_name: media.video?.codec_name,
    width: media.video?.width,
    height: media.video?.height,
    fps: media.video?.fps,
    pix_fmt: media.video?.pix_fmt ?? null,
    color_transfer: media.video?.color_transfer ?? null,
    color_primaries: media.video?.color_primaries ?? null,
    color_space: media.video?.color_space ?? null,
    hdr_format: media.video?.hdr_format ?? null,
    keyframes: media.keyframes || [],
    has_audio: (media.audio_tracks?.length || 0) > 0,
  };
}

export function computeClipLayouts(clips: TimelineVideoClip[]): {
  layouts: VideoClipLayout[];
  totalDuration: number;
} {
  const layouts: VideoClipLayout[] = [];
  let cursor = 0;
  for (let i = 0; i < clips.length; i++) {
    const c = clips[i];
    const dur = Math.max(0.05, c.source_end - c.source_start);
    layouts.push({
      clip: c,
      index: i,
      tlStart: cursor,
      tlEnd: cursor + dur,
      duration: dur,
    });
    cursor += dur;
  }
  return { layouts, totalDuration: cursor };
}

export function timelineToSource(
  tlTime: number,
  clips: TimelineVideoClip[]
): TimelineSourceMapping | null {
  if (clips.length === 0) return null;
  const { layouts, totalDuration } = computeClipLayouts(clips);
  const clamped = Math.max(0, Math.min(totalDuration, tlTime));
  for (let i = 0; i < layouts.length; i++) {
    const lay = layouts[i];
    if (clamped <= lay.tlEnd + 1e-4 || i === layouts.length - 1) {
      const local = Math.max(0, Math.min(lay.duration, clamped - lay.tlStart));
      return {
        clipIndex: i,
        clip: lay.clip,
        sourceTime: lay.clip.source_start + local,
        tlStart: lay.tlStart,
        tlEnd: lay.tlEnd,
      };
    }
  }
  const last = layouts[layouts.length - 1];
  return {
    clipIndex: layouts.length - 1,
    clip: last.clip,
    sourceTime: last.clip.source_end,
    tlStart: last.tlStart,
    tlEnd: last.tlEnd,
  };
}

export function sourceToTimeline(
  clipIndex: number,
  sourceTime: number,
  clips: TimelineVideoClip[]
): number {
  if (clips.length === 0) return Math.max(0, sourceTime);
  const { layouts } = computeClipLayouts(clips);
  const idx = Math.max(0, Math.min(layouts.length - 1, clipIndex));
  const lay = layouts[idx];
  const local = Math.max(0, Math.min(lay.duration, sourceTime - lay.clip.source_start));
  return lay.tlStart + local;
}

/**
 * Maps each clip's source keyframes into unified timeline seconds for 60fps Canvas rendering and snapping.
 */
export function buildUnifiedKeyframes(clips: TimelineVideoClip[]): number[] {
  if (clips.length === 0) return [];
  const { layouts } = computeClipLayouts(clips);
  const out: number[] = [];
  for (const lay of layouts) {
    const kfs = lay.clip.keyframes;
    if (!kfs || kfs.length === 0) continue;
    const s0 = lay.clip.source_start;
    const s1 = lay.clip.source_end;
    // Binary search first keyframe >= s0
    let lo = 0;
    let hi = kfs.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (kfs[mid] < s0 - 0.002) lo = mid + 1;
      else hi = mid;
    }
    for (let i = lo; i < kfs.length; i++) {
      const t = kfs[i];
      if (t > s1 + 0.002) break;
      out.push(lay.tlStart + (t - s0));
    }
  }
  return out;
}

/**
 * Computes clickable audio clip segments for an audio track, respecting trim_start/trim_end,
 * offset_sec, cut_ranges (deleted segments), and razor split_points.
 */
export function computeAudioSegments(
  track: EditableAudioTrack,
  timelineDuration: number
): AudioVisualSegment[] {
  const srcDur =
    track.source_duration && track.source_duration > 0.1
      ? track.source_duration
      : timelineDuration;
  const offsetSec = track.offset_sec || 0;
  const trimStart = Math.max(0, track.trim_start || 0);
  const trimEnd =
    track.trim_end !== null && track.trim_end !== undefined
      ? Math.min(srcDur, Math.max(trimStart + 0.1, track.trim_end))
      : srcDur;
  const clipStart = offsetSec + trimStart;
  const clipEnd = offsetSec + trimEnd;
  if (clipEnd <= clipStart + 0.04) return [];

  // 1. Subtract cut_ranges from [clipStart, clipEnd]
  const cuts = mergeRanges(
    (track.cut_ranges || [])
      .map((c) => ({
        start: Math.max(clipStart, c.start),
        end: Math.min(clipEnd, c.end),
      }))
      .filter((c) => c.end > c.start + 0.02)
  );

  const pieces: Array<{ start: number; end: number }> = [];
  let cursor = clipStart;
  for (const cut of cuts) {
    if (cut.start > cursor + 0.03) {
      pieces.push({ start: cursor, end: cut.start });
    }
    cursor = Math.max(cursor, cut.end);
  }
  if (clipEnd > cursor + 0.03) {
    pieces.push({ start: cursor, end: clipEnd });
  }

  // 2. Further divide by razor split_points
  const splits = [...(track.split_points || [])]
    .filter((sp) => Number.isFinite(sp) && sp > clipStart + 0.05 && sp < clipEnd - 0.05)
    .sort((a, b) => a - b);

  const finalSegs: Array<{ start: number; end: number }> = [];
  for (const p of pieces) {
    let cur = p.start;
    for (const sp of splits) {
      if (sp > cur + 0.05 && sp < p.end - 0.05) {
        finalSegs.push({ start: cur, end: sp });
        cur = sp;
      }
    }
    if (p.end > cur + 0.03) {
      finalSegs.push({ start: cur, end: p.end });
    }
  }

  return finalSegs.map((s, idx) => ({
    start: s.start,
    end: s.end,
    isFirst: idx === 0 && Math.abs(s.start - clipStart) < 0.05,
    isLast: idx === finalSegs.length - 1 && Math.abs(s.end - clipEnd) < 0.05,
  }));
}

/**
 * Razor Tool: Uniformly splits ALL tracks (V1 video clips, A1..An audio tracks, FX mosaic tracks)
 * at timeline timestamp `tlTime`.
 */
export function splitAllTracksAt(
  tlTime: number,
  clips: TimelineVideoClip[],
  audioTracks: EditableAudioTrack[],
  mosaicTracks: MosaicTrack[]
): {
  changed: boolean;
  videoClips: TimelineVideoClip[];
  audioTracks: EditableAudioTrack[];
  mosaicTracks: MosaicTrack[];
} {
  const MIN_SEG = 0.08;
  let changed = false;

  // 1. Split V1 video clip containing tlTime
  const { layouts } = computeClipLayouts(clips);
  const nextClips: TimelineVideoClip[] = [];
  for (const lay of layouts) {
    if (tlTime > lay.tlStart + MIN_SEG && tlTime < lay.tlEnd - MIN_SEG) {
      const splitSrc = lay.clip.source_start + (tlTime - lay.tlStart);
      const uid = `${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
      nextClips.push({
        ...lay.clip,
        source_end: Math.round(splitSrc * 1000) / 1000,
      });
      nextClips.push({
        ...lay.clip,
        id: `vclip_${uid}`,
        source_start: Math.round(splitSrc * 1000) / 1000,
      });
      changed = true;
    } else {
      nextClips.push(lay.clip);
    }
  }

  // 2. Split every A1..An audio track at tlTime
  const totalDur = layouts.length > 0 ? layouts[layouts.length - 1].tlEnd : 0;
  const roundedTl = Math.round(tlTime * 1000) / 1000;
  const nextAudio = audioTracks.map((tr) => {
    const segs = computeAudioSegments(tr, totalDur);
    const hitsSeg = segs.some((s) => roundedTl > s.start + MIN_SEG && roundedTl < s.end - MIN_SEG);
    if (!hitsSeg) return tr;
    const prevSplits = tr.split_points || [];
    if (prevSplits.some((p) => Math.abs(p - roundedTl) < MIN_SEG)) return tr;
    changed = true;
    return {
      ...tr,
      split_points: [...prevSplits, roundedTl].sort((a, b) => a - b),
    };
  });

  // 3. Split any FX mosaic track spanning tlTime into independent Left & Right blocks
  const nextMosaics: MosaicTrack[] = [];
  for (const mt of mosaicTracks) {
    if (roundedTl > mt.startTime + MIN_SEG && roundedTl < mt.endTime - MIN_SEG) {
      const uid = `${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 5)}`;
      nextMosaics.push({
        ...mt,
        endTime: roundedTl,
      });
      nextMosaics.push({
        ...mt,
        id: `mosaic_${uid}`,
        name: `${mt.name} (2)`,
        startTime: roundedTl,
      });
      changed = true;
    } else {
      nextMosaics.push(mt);
    }
  }

  return {
    changed,
    videoClips: nextClips,
    audioTracks: nextAudio,
    mosaicTracks: nextMosaics,
  };
}

/**
 * Deletes a selected V1 video clip segment (magnetic ripple delete) and keeps all synced audio
 * split points / cuts and mosaic tracks tightly aligned to the updated timeline!
 */
export function deleteVideoClipRipple(
  clipId: string,
  clips: TimelineVideoClip[],
  audioTracks: EditableAudioTrack[],
  mosaicTracks: MosaicTrack[]
): {
  deleted: boolean;
  removedStart: number;
  removedDuration: number;
  videoClips: TimelineVideoClip[];
  audioTracks: EditableAudioTrack[];
  mosaicTracks: MosaicTrack[];
} {
  if (clips.length <= 1) {
    return {
      deleted: false,
      removedStart: 0,
      removedDuration: 0,
      videoClips: clips,
      audioTracks,
      mosaicTracks,
    };
  }
  const { layouts } = computeClipLayouts(clips);
  const target = layouts.find((l) => l.clip.id === clipId);
  if (!target) {
    return {
      deleted: false,
      removedStart: 0,
      removedDuration: 0,
      videoClips: clips,
      audioTracks,
      mosaicTracks,
    };
  }

  const delStart = target.tlStart;
  const delEnd = target.tlEnd;
  const delDur = target.duration;
  const nextClips = clips.filter((c) => c.id !== clipId);

  const shiftTime = (t: number): number => {
    if (t <= delStart) return t;
    if (t >= delEnd) return t - delDur;
    return delStart;
  };

  // Shift audio split_points & cut_ranges cleanly across the removed span
  const nextAudio = audioTracks.map((tr) => {
    const nextSplits = (tr.split_points || [])
      .filter((sp) => sp < delStart - 0.02 || sp > delEnd + 0.02)
      .map((sp) => (sp > delEnd ? Math.round((sp - delDur) * 1000) / 1000 : sp));

    const nextCuts: CutRange[] = [];
    for (const c of tr.cut_ranges || []) {
      if (c.end <= delStart + 0.02) {
        nextCuts.push(c);
      } else if (c.start >= delEnd - 0.02) {
        nextCuts.push({
          ...c,
          start: Math.max(0, Math.round((c.start - delDur) * 1000) / 1000),
          end: Math.max(0, Math.round((c.end - delDur) * 1000) / 1000),
        });
      } else {
        // Overlapping cut range: trim out the deleted middle portion
        const ns = shiftTime(c.start);
        const ne = shiftTime(c.end);
        if (ne > ns + 0.05) {
          nextCuts.push({ ...c, start: ns, end: ne });
        }
      }
    }

    // Also clamp audio trim_end if synced to video so visual bar matches new timeline duration cleanly
    const newTotal = layouts[layouts.length - 1].tlEnd - delDur;
    let nextTrimEnd = tr.trim_end;
    if (tr.sync_with_video !== false && nextTrimEnd !== null && nextTrimEnd !== undefined) {
      nextTrimEnd = Math.min(nextTrimEnd, Math.max(0.1, newTotal));
    }

    return {
      ...tr,
      split_points: nextSplits,
      cut_ranges: nextCuts,
      trim_end: nextTrimEnd,
    };
  });

  // Remove mosaics entirely inside [delStart, delEnd], clamp & shift others
  const nextMosaics: MosaicTrack[] = [];
  for (const mt of mosaicTracks) {
    if (mt.startTime >= delStart - 0.02 && mt.endTime <= delEnd + 0.02) {
      continue;
    }
    const ns = shiftTime(mt.startTime);
    const ne = shiftTime(mt.endTime);
    if (ne <= ns + 0.05) continue;
    const nextKfs = mt.keyframes
      .filter((k) => k.time <= delStart + 0.01 || k.time >= delEnd - 0.01)
      .map((k) => ({
        ...k,
        time: k.time >= delEnd ? Math.round((k.time - delDur) * 1000) / 1000 : k.time,
      }));
    nextMosaics.push({
      ...mt,
      startTime: Math.round(ns * 1000) / 1000,
      endTime: Math.round(ne * 1000) / 1000,
      keyframes: nextKfs.length > 0 ? nextKfs : mt.keyframes,
    });
  }

  return {
    deleted: true,
    removedStart: delStart,
    removedDuration: delDur,
    videoClips: nextClips,
    audioTracks: nextAudio,
    mosaicTracks: nextMosaics,
  };
}

/**
 * Deletes a single split audio segment [segStart, segEnd] on a specific audio track
 * by adding a cut_range (mutes in live playback + export without touching V1 video!).
 */
export function deleteAudioSegment(
  track: EditableAudioTrack,
  segStart: number,
  segEnd: number
): EditableAudioTrack {
  const merged = mergeRanges([
    ...(track.cut_ranges || []),
    { start: segStart, end: segEnd },
  ]).map((r, i) => ({
    id: `acut_${Date.now()}_${i}_${Math.random().toString(36).slice(2, 5)}`,
    start: Math.round(r.start * 1000) / 1000,
    end: Math.round(r.end * 1000) / 1000,
  }));

  const remainingSplits = (track.split_points || []).filter(
    (sp) => sp < segStart - 0.03 || sp > segEnd + 0.03
  );

  return {
    ...track,
    cut_ranges: merged,
    split_points: remainingSplits,
  };
}

export interface TimelineExportPlan {
  isMultiSource: boolean;
  keptSegments: ExportSegment[];
  isFullFile: boolean;
  exportVideoClips: Array<{
    file_path: string;
    source_start: number;
    source_end: number;
    codec_name?: string;
    width?: number;
    height?: number;
    fps?: number;
    pix_fmt?: string | null;
    color_transfer?: string | null;
    keyframes: number[];
    has_audio: boolean;
  }>;
  expectedDuration: number;
}

/**
 * Converts V1 `videoClips` (+ optional legacy CutListPanel `ranges`) into the optimal lossless export plan:
 * - Single-source edits (splits, trims, deletions): collapses contiguous splits and feeds directly into
 *   the zero-temp-copy single-file lossless / Smart Cut pipeline!
 * - Multi-source appended clips: emits `exportVideoClips` for the multi-clip lossless concat pipeline!
 */
export function computeTimelineExportPlan(
  clips: TimelineVideoClip[],
  primaryFilePath: string,
  primaryDuration: number,
  primaryKeyframes: number[],
  ranges: CutRange[],
  cutMode: CutMode,
  snapKeyframes: boolean
): TimelineExportPlan {
  if (clips.length === 0) {
    const legacy = computeKeptSegments(ranges, cutMode, primaryDuration, primaryKeyframes, snapKeyframes);
    return {
      isMultiSource: false,
      keptSegments: legacy.segments,
      isFullFile: legacy.isFullFile,
      exportVideoClips: [],
      expectedDuration: legacy.segments.reduce((acc, s) => acc + Math.max(0, s.end - s.start), 0),
    };
  }

  const isMultiSource = clips.some((c) => c.file_path !== primaryFilePath);
  const { layouts, totalDuration } = computeClipLayouts(clips);

  // Compute timeline-level kept windows from legacy CutListPanel ranges (if user also added any)
  const unifiedKfs = buildUnifiedKeyframes(clips);
  const tlKept =
    ranges.length > 0
      ? computeKeptSegments(ranges, cutMode, totalDuration, unifiedKfs, snapKeyframes).segments
      : [{ start: 0, end: totalDuration }];

  // Project timeline kept windows onto each video clip's source coordinates
  const projectedClips: Array<{
    clip: TimelineVideoClip;
    source_start: number;
    source_end: number;
  }> = [];

  for (const win of tlKept) {
    for (const lay of layouts) {
      const ovStart = Math.max(win.start, lay.tlStart);
      const ovEnd = Math.min(win.end, lay.tlEnd);
      if (ovEnd <= ovStart + 0.04) continue;
      let srcStart = lay.clip.source_start + (ovStart - lay.tlStart);
      let srcEnd = lay.clip.source_start + (ovEnd - lay.tlStart);
      if (snapKeyframes && lay.clip.keyframes && lay.clip.keyframes.length > 0) {
        srcStart =
          srcStart <= 0.05
            ? 0
            : snapToNearestKeyframe(srcStart, lay.clip.keyframes, lay.clip.source_duration, 'nearest');
        srcEnd =
          srcEnd >= lay.clip.source_duration - 0.05
            ? lay.clip.source_duration
            : snapToNearestKeyframe(srcEnd, lay.clip.keyframes, lay.clip.source_duration, 'nearest');
      }
      if (srcEnd > srcStart + 0.04) {
        projectedClips.push({ clip: lay.clip, source_start: srcStart, source_end: srcEnd });
      }
    }
  }

  // Merge adjacent contiguous pieces from the same source file (zero re-encode across un-deleted splits!)
  const mergedClips: typeof projectedClips = [];
  for (const item of projectedClips) {
    const prev = mergedClips[mergedClips.length - 1];
    if (
      prev &&
      prev.clip.file_path === item.clip.file_path &&
      Math.abs(item.source_start - prev.source_end) < 0.05
    ) {
      prev.source_end = Math.max(prev.source_end, item.source_end);
    } else {
      mergedClips.push({ ...item });
    }
  }

  const expectedDuration = mergedClips.reduce(
    (acc, c) => acc + Math.max(0, c.source_end - c.source_start),
    0
  );

  if (!isMultiSource) {
    const keptSegments: ExportSegment[] = mergedClips.map((c) => ({
      start: c.source_start,
      end: c.source_end,
    }));
    const isFullFile =
      keptSegments.length === 1 &&
      keptSegments[0].start <= 0.05 &&
      keptSegments[0].end >= primaryDuration - 0.05;
    return {
      isMultiSource: false,
      keptSegments,
      isFullFile,
      exportVideoClips: [],
      expectedDuration,
    };
  }

  return {
    isMultiSource: true,
    keptSegments: [{ start: 0, end: expectedDuration }],
    isFullFile: false,
    exportVideoClips: mergedClips.map((c) => ({
      file_path: c.clip.file_path,
      source_start: c.source_start,
      source_end: c.source_end,
      codec_name: c.clip.codec_name,
      width: c.clip.width,
      height: c.clip.height,
      fps: c.clip.fps,
      pix_fmt: c.clip.pix_fmt ?? null,
      color_transfer: c.clip.color_transfer ?? null,
      keyframes: c.clip.keyframes || [],
      has_audio: c.clip.has_audio !== false,
    })),
    expectedDuration,
  };
}
