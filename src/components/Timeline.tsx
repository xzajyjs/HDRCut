import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ZoomIn,
  ZoomOut,
  Crosshair,
  Magnet,
  Maximize2,
  ScanEye,
  Film,
  Volume2,
  Headphones,
  Link2,
  Unlink2,
  Scissors,
  RotateCcw,
  Layers,
  ScanSearch,
  MousePointer2,
  Plus,
  Trash2,
  X,
} from 'lucide-react';
import type {
  CutMode,
  CutRange,
  EditableAudioTrack,
  ExportSegment,
  MixedAudioTrackConfig,
  MosaicTrack,
  TimelineSelection,
  TimelineTool,
  TimelineVideoClip,
} from '../types/media';
import { formatTimecode } from '../utils/timecode';
import { snapToNearestKeyframe } from '../utils/segments';
import { computeAudioSegments, computeClipLayouts } from '../utils/timelineClips';
import { useI18n } from '../i18n';

const RAZOR_CURSOR_STYLE: React.CSSProperties = {
  cursor: `url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='24' height='24' viewBox='0 0 24 24' fill='none' stroke='%23fb7185' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'%3E%3Ccircle cx='6' cy='6' r='3'/%3E%3Ccircle cx='6' cy='18' r='3'/%3E%3Cline x1='20' y1='4' x2='8.12' y2='15.88'/%3E%3Cline x1='14.47' y1='14.48' x2='20' y2='20'/%3E%3Cline x1='8.12' y1='8.12' x2='12' y2='12'/%3E%3C/svg%3E") 12 12, crosshair`,
};

interface TimelineProps {
  height: number;
  duration: number;
  currentTime: number;
  keyframes: number[];
  cutMode: CutMode;
  ranges: CutRange[];
  keptSegments: ExportSegment[];
  draftIn: number | null;
  draftOut: number | null;
  smartCut: boolean;
  skimmingEnabled: boolean;
  videoClips: TimelineVideoClip[];
  activeTool: TimelineTool;
  selectedItem: TimelineSelection;
  audioTracks: EditableAudioTrack[];
  mixedTracks: MixedAudioTrackConfig[];
  mosaicTracks?: MosaicTrack[];
  selectedMosaicId?: string | null;
  audioWaveforms: Record<string, number[]>;
  mediaFilePath: string;
  supportsAudioEdit: boolean;
  activePreviewAid: number;
  activePreviewMixId: string | null;
  onChangeTool: (tool: TimelineTool) => void;
  onSelectItem: (item: TimelineSelection) => void;
  onAddVideoClip: () => void;
  onTrimVideoClip: (
    clipId: string,
    patch: { source_start?: number; source_end?: number },
    isLiveDrag?: boolean
  ) => void;
  onSplitAllTracksAt: (tlTime: number) => void;
  onDeleteSelected: () => void;
  onToggleSmartCut: () => void;
  onToggleSkimming: () => void;
  onSkimMove: (seconds: number) => void;
  onSkimEnd: (restoreFrame?: boolean) => void;
  onSkimCommit: (seconds: number) => void;
  onSeek: (seconds: number, exact: boolean) => void;
  onUpdateRange: (id: string, start: number, end: number) => void;
  onUpdateAudioTrackTimeline: (
    id: string,
    patch: Partial<EditableAudioTrack>,
    isLiveDrag?: boolean
  ) => void;
  onResetAudioTrackTimeline: (id: string) => void;
  onCutAudioTrackRange: (id: string, start: number, end: number) => void;
  onRemoveAudioTrackCut: (id: string, cutId: string) => void;
  onPreviewAudioTrack: (mpvAid: number) => void;
  onPreviewMixedTrack: (mix: MixedAudioTrackConfig) => void;
  onSelectMosaicTrack?: (id: string, jumpToStart?: boolean) => void;
  onUpdateMosaicTrackTimeline?: (
    id: string,
    patch: Partial<Pick<MosaicTrack, 'startTime' | 'endTime'>>,
    isLiveDrag?: boolean
  ) => void;
}

type VideoDragMode =
  | { kind: 'playhead' }
  | { kind: 'range-start'; id: string }
  | { kind: 'range-end'; id: string };

type VideoClipTrimState = {
  clipId: string;
  mode: 'trim-start' | 'trim-end';
  startClientX: number;
  origSourceStart: number;
  origSourceEnd: number;
  sourceDuration: number;
  tlStart: number;
  tlEnd: number;
  clipKeyframes: number[];
  hasRecordedHistory: boolean;
  lastTlEdge: number;
};

type AudioDragState = {
  trackId: string;
  mode: 'move' | 'trim-start' | 'trim-end';
  startClientX: number;
  origOffset: number;
  origTrimStart: number;
  origTrimEnd: number;
  srcDur: number;
  didMove: boolean;
};

type MosaicDragState = {
  trackId: string;
  mode: 'trim-start' | 'trim-end';
  startClientX: number;
  origStart: number;
  origEnd: number;
  origKfStart: number | null;
  origKfEnd: number | null;
  origPlayhead: number;
  hasRecordedHistory: boolean;
  lastEdgeTime: number;
};

const TRACK_HEADER_W = 168;
const PAD_X = 10;

interface AudioWaveformCanvasProps {
  peaks?: number[];
  widthPx: number;
  srcDur: number;
  offsetSec: number;
  visTimeStart: number;
  visTimeEnd: number;
  color: string;
}

/** Renders real audio waveform peaks sliced accurately to the visible trimmed & offset clip window. */
const AudioWaveformCanvas: React.FC<AudioWaveformCanvasProps> = ({
  peaks,
  widthPx,
  srcDur,
  offsetSec,
  visTimeStart,
  visTimeEnd,
  color,
}) => {
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const w = Math.max(2, Math.floor(widthPx));
    const h = 34;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = w * dpr;
    canvas.height = h * dpr;
    canvas.style.width = `${w}px`;
    canvas.style.height = `${h}px`;

    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, w, h);

    const midY = h / 2;
    if (!peaks || peaks.length === 0 || srcDur <= 0.01 || visTimeEnd <= visTimeStart) {
      // Subtle center baseline while waveform extracts in background
      ctx.fillStyle = color;
      ctx.globalAlpha = 0.25;
      ctx.fillRect(0, midY - 0.5, w, 1);
      return;
    }

    const n = peaks.length;
    const barStep = 2; // crisp 1.5px bar + 0.5px gap every 2px
    const barW = 1.5;
    const span = visTimeEnd - visTimeStart;
    ctx.fillStyle = color;

    for (let x = 0; x < w; x += barStep) {
      const t0 = visTimeStart + (x / w) * span;
      const t1 = visTimeStart + (Math.min(w, x + barStep) / w) * span;
      const src0 = t0 - offsetSec;
      const src1 = t1 - offsetSec;
      if (src1 < 0 || src0 > srcDur) continue;

      const idx0 = Math.max(0, Math.min(n - 1, Math.floor((src0 / srcDur) * n)));
      const idx1 = Math.max(idx0, Math.min(n - 1, Math.ceil((src1 / srcDur) * n)));
      let peak = 0;
      for (let i = idx0; i <= idx1; i++) {
        if (peaks[i] > peak) peak = peaks[i];
      }
      const amp = Math.max(1, peak * (h * 0.44));
      ctx.globalAlpha = 0.35 + peak * 0.55;
      ctx.fillRect(x, midY - amp, barW, amp * 2);
    }
  }, [peaks, widthPx, srcDur, offsetSec, visTimeStart, visTimeEnd, color]);

  return (
    <canvas
      ref={canvasRef}
      className="pointer-events-none absolute inset-0 w-full h-full"
    />
  );
};

/**
 * Multi-Track Hardware-Accelerated NLE Timeline:
 * - Video Track (V1): 60fps Canvas 2D with 10,000+ I-frame ticks, kept/removed ranges & edge handles.
 * - Audio Tracks (A1..An): Interactive per-track timeline clips supporting drag-to-shift offset,
 *   left/right edge trimming, individual track cuts, and default sync-with-video cutting toggle.
 * - Mixed Audio Tracks (M1..Mn): Live mix audition indicators aligned with the timeline.
 */
export const Timeline: React.FC<TimelineProps> = ({
  height,
  duration,
  currentTime,
  keyframes,
  cutMode,
  ranges,
  keptSegments,
  draftIn,
  draftOut,
  smartCut,
  skimmingEnabled,
  videoClips,
  activeTool,
  selectedItem,
  audioTracks,
  mixedTracks,
  mosaicTracks = [],
  selectedMosaicId = null,
  audioWaveforms,
  mediaFilePath,
  supportsAudioEdit,
  activePreviewAid,
  activePreviewMixId,
  onChangeTool,
  onSelectItem,
  onAddVideoClip,
  onTrimVideoClip,
  onSplitAllTracksAt,
  onDeleteSelected,
  onToggleSmartCut,
  onToggleSkimming,
  onSkimMove,
  onSkimEnd,
  onSkimCommit,
  onSeek,
  onUpdateRange,
  onUpdateAudioTrackTimeline,
  onResetAudioTrackTimeline,
  onCutAudioTrackRange,
  onRemoveAudioTrackCut,
  onPreviewAudioTrack,
  onPreviewMixedTrack,
  onSelectMosaicTrack,
  onUpdateMosaicTrackTimeline,
}) => {
  const { t } = useI18n();
  const rulerCanvasRef = useRef<HTMLCanvasElement>(null);
  const videoCanvasRef = useRef<HTMLCanvasElement>(null);
  const trackAreaRef = useRef<HTMLDivElement>(null);

  const [zoom, setZoom] = useState(1);
  const [viewStart, setViewStart] = useState(0);
  const [hoverTime, setHoverTime] = useState<number | null>(null);
  const [trackWidth, setTrackWidth] = useState(800);
  const [activeVideoClipDrag, setActiveVideoClipDrag] = useState<{
    clipId: string;
    mode: 'trim-start' | 'trim-end';
    label: string;
    edgeTime: number;
  } | null>(null);
  const [activeAudioDrag, setActiveAudioDrag] = useState<{
    trackId: string;
    label: string;
  } | null>(null);
  const [activeMosaicDrag, setActiveMosaicDrag] = useState<{
    trackId: string;
    mode: 'trim-start' | 'trim-end';
    label: string;
    edgeTime: number;
  } | null>(null);

  const videoDragRef = useRef<VideoDragMode | null>(null);
  const videoClipTrimRef = useRef<VideoClipTrimState | null>(null);
  const videoClipJustDraggedRef = useRef(false);
  const audioDragRef = useRef<AudioDragState | null>(null);
  const audioJustDraggedRef = useRef(false);
  const mosaicDragRef = useRef<MosaicDragState | null>(null);
  const mosaicJustDraggedRef = useRef(false);
  const lastSeekRef = useRef(0);

  const { layouts: videoClipLayouts } = useMemo(
    () => computeClipLayouts(videoClips),
    [videoClips]
  );

  const viewDuration = duration > 0 ? duration / zoom : 1;
  const maxViewStart = Math.max(0, duration - viewDuration);
  const clampedViewStart = Math.min(Math.max(0, viewStart), maxViewStart);

  // Refs so auto-follow ONLY fires when currentTime itself moves — NEVER fighting trackpad horizontal panning!
  const viewportRef = useRef({
    zoom,
    duration,
    clampedViewStart,
    viewDuration,
    maxViewStart,
  });
  viewportRef.current = { zoom, duration, clampedViewStart, viewDuration, maxViewStart };
  const prevCurrentTimeRef = useRef(currentTime);

  // Reset zoom ONLY when a new primary video file loads (NOT during edge trims or clip deletes!)
  useEffect(() => {
    setZoom(1);
    setViewStart(0);
  }, [mediaFilePath]);

  // Measure right track lane width via ResizeObserver
  useEffect(() => {
    const el = trackAreaRef.current;
    if (!el) return;
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        setTrackWidth(Math.max(200, Math.floor(entry.contentRect.width)));
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Smart NLE playhead auto-follow while zoomed in:
  // - Never triggers on manual trackpad horizontal scrolling (clampedViewStart is NOT a dependency!)
  // - Follows when playhead was visible and advances past the viewport edge during playback
  // - Follows on explicit large seeks/jumps (e.g. Shift+Arrow / Jump-to-Start), while respecting manual off-screen pan
  useEffect(() => {
    const prevT = prevCurrentTimeRef.current;
    prevCurrentTimeRef.current = currentTime;
    const delta = Math.abs(currentTime - prevT);
    if (delta < 1e-4) return;

    const vp = viewportRef.current;
    if (
      vp.zoom <= 1 ||
      vp.duration <= 0 ||
      videoDragRef.current ||
      audioDragRef.current ||
      mosaicDragRef.current ||
      videoClipTrimRef.current
    ) {
      return;
    }

    const visStart = vp.clampedViewStart;
    const visEnd = visStart + vp.viewDuration;
    const wasVisible = prevT >= visStart - 0.05 && prevT <= visEnd + 0.05;
    const isExplicitJump = delta > 0.35;

    if (wasVisible && (currentTime > visStart + vp.viewDuration * 0.96 || currentTime < visStart)) {
      const next = Math.min(vp.maxViewStart, Math.max(0, currentTime - vp.viewDuration * 0.15));
      setViewStart(next);
    } else if (isExplicitJump && (currentTime < visStart || currentTime > visEnd)) {
      const next = Math.min(vp.maxViewStart, Math.max(0, currentTime - vp.viewDuration * 0.25));
      setViewStart(next);
    }
  }, [currentTime]);

  const usableWidth = Math.max(1, trackWidth - PAD_X * 2);

  const timeToX = useCallback(
    (sec: number) => {
      if (viewDuration <= 0) return PAD_X;
      return PAD_X + ((sec - clampedViewStart) / viewDuration) * usableWidth;
    },
    [clampedViewStart, viewDuration, usableWidth]
  );

  const xToTime = useCallback(
    (x: number) => {
      if (duration <= 0 || usableWidth <= 0) return 0;
      const ratio = Math.min(1, Math.max(0, (x - PAD_X) / usableWidth));
      return Math.min(duration, Math.max(0, clampedViewStart + ratio * viewDuration));
    },
    [duration, usableWidth, clampedViewStart, viewDuration]
  );

  // Compute global removed timeline intervals for visual overlays on synced audio tracks
  const globalRemovedIntervals = React.useMemo(() => {
    if (duration <= 0 || ranges.length === 0) return [] as Array<{ start: number; end: number }>;
    if (cutMode === 'remove') {
      return ranges.map((r) => ({ start: r.start, end: r.end }));
    }
    // Keep mode: complement of keptSegments
    const removed: Array<{ start: number; end: number }> = [];
    let cursor = 0;
    for (const seg of keptSegments) {
      if (seg.start > cursor + 0.01) {
        removed.push({ start: cursor, end: seg.start });
      }
      cursor = Math.max(cursor, seg.end);
    }
    if (cursor < duration - 0.01) {
      removed.push({ start: cursor, end: duration });
    }
    return removed;
  }, [duration, ranges, cutMode, keptSegments]);

  // 1) Render Time Ruler Canvas (22px tall)
  useEffect(() => {
    const canvas = rulerCanvasRef.current;
    if (!canvas) return;
    const dpr = window.devicePixelRatio || 1;
    const rulerH = 22;
    canvas.width = trackWidth * dpr;
    canvas.height = rulerH * dpr;
    canvas.style.width = `${trackWidth}px`;
    canvas.style.height = `${rulerH}px`;

    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.scale(dpr, dpr);

    ctx.fillStyle = '#0f131d';
    ctx.fillRect(0, 0, trackWidth, rulerH);
    ctx.strokeStyle = 'rgba(255,255,255,0.06)';
    ctx.beginPath();
    ctx.moveTo(0, rulerH - 0.5);
    ctx.lineTo(trackWidth, rulerH - 0.5);
    ctx.stroke();

    if (duration <= 0) return;

    const targetTickPx = 95;
    const rawStep = (viewDuration / trackWidth) * targetTickPx;
    const niceSteps = [0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600];
    const step = niceSteps.find((s) => s >= rawStep) || 3600;
    const firstTick = Math.ceil(clampedViewStart / step) * step;

    ctx.fillStyle = '#71717a';
    ctx.font = '10px "SF Mono", ui-monospace, monospace';
    for (let sec = firstTick; sec <= clampedViewStart + viewDuration; sec += step) {
      const x = timeToX(sec);
      ctx.strokeStyle = 'rgba(255,255,255,0.14)';
      ctx.beginPath();
      ctx.moveTo(x, rulerH - 6);
      ctx.lineTo(x, rulerH);
      ctx.stroke();
      ctx.fillText(formatTimecode(sec, step < 1), x + 4, 14);
    }
  }, [trackWidth, duration, clampedViewStart, viewDuration, timeToX]);

  // 2) Render Video Track Canvas (56px tall: 42px track + 10px I-frame keyframe strip)
  useEffect(() => {
    const canvas = videoCanvasRef.current;
    if (!canvas) return;
    const dpr = window.devicePixelRatio || 1;
    const canvasH = 56;
    canvas.width = trackWidth * dpr;
    canvas.height = canvasH * dpr;
    canvas.style.width = `${trackWidth}px`;
    canvas.style.height = `${canvasH}px`;

    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.scale(dpr, dpr);

    ctx.fillStyle = '#0b0e15';
    ctx.fillRect(0, 0, trackWidth, canvasH);

    if (duration <= 0) {
      ctx.fillStyle = 'rgba(255,255,255,0.22)';
      ctx.font = '11px -apple-system, sans-serif';
      ctx.fillText(t('tl.emptyHint'), 14, 32);
      return;
    }

    const trackY = 4;
    const trackH = 38;

    // Base discarded background
    ctx.fillStyle = '#171b26';
    ctx.fillRect(PAD_X, trackY, usableWidth, trackH);

    // Kept segments in emerald/cyan
    for (const seg of keptSegments) {
      const x1 = Math.max(PAD_X, timeToX(seg.start));
      const x2 = Math.min(PAD_X + usableWidth, timeToX(seg.end));
      if (x2 <= x1) continue;
      const grad = ctx.createLinearGradient(0, trackY, 0, trackY + trackH);
      grad.addColorStop(0, 'rgba(16, 185, 129, 0.34)');
      grad.addColorStop(1, 'rgba(6, 182, 212, 0.22)');
      ctx.fillStyle = grad;
      ctx.fillRect(x1, trackY, x2 - x1, trackH);
      ctx.strokeStyle = 'rgba(52, 211, 153, 0.75)';
      ctx.lineWidth = 1;
      ctx.strokeRect(x1 + 0.5, trackY + 0.5, Math.max(1, x2 - x1 - 1), trackH - 1);
    }

    // User CutRanges (red stripes in remove mode, handles in both modes)
    for (const r of ranges) {
      const x1 = timeToX(r.start);
      const x2 = timeToX(r.end);
      if (x2 < PAD_X || x1 > PAD_X + usableWidth) continue;
      const cx1 = Math.max(PAD_X, x1);
      const cx2 = Math.min(PAD_X + usableWidth, x2);

      if (cutMode === 'remove') {
        ctx.fillStyle = 'rgba(244, 63, 94, 0.34)';
        ctx.fillRect(cx1, trackY, cx2 - cx1, trackH);

        ctx.save();
        ctx.beginPath();
        ctx.rect(cx1, trackY, cx2 - cx1, trackH);
        ctx.clip();
        ctx.strokeStyle = 'rgba(251, 113, 133, 0.28)';
        ctx.lineWidth = 1.5;
        for (let sx = cx1 - trackH; sx < cx2 + trackH; sx += 10) {
          ctx.beginPath();
          ctx.moveTo(sx, trackY + trackH);
          ctx.lineTo(sx + trackH, trackY);
          ctx.stroke();
        }
        ctx.restore();
      }

      const handleColor = cutMode === 'remove' ? '#fb7185' : '#38bdf8';
      ctx.fillStyle = handleColor;
      if (x1 >= -4 && x1 <= trackWidth + 4) {
        ctx.fillRect(x1 - 2, trackY, 4, trackH);
      }
      if (x2 >= -4 && x2 <= trackWidth + 4) {
        ctx.fillRect(x2 - 2, trackY, 4, trackH);
      }
    }

    // Draft [I] / [O] markers
    if (draftIn !== null) {
      const x = timeToX(draftIn);
      if (x >= 0 && x <= trackWidth) {
        ctx.strokeStyle = '#22d3ee';
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.moveTo(x, trackY - 2);
        ctx.lineTo(x, trackY + trackH + 2);
        ctx.stroke();
      }
    }
    if (draftOut !== null) {
      const x = timeToX(draftOut);
      if (x >= 0 && x <= trackWidth) {
        ctx.strokeStyle = '#fbbf24';
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.moveTo(x, trackY - 2);
        ctx.lineTo(x, trackY + trackH + 2);
        ctx.stroke();
      }
    }
    if (draftIn !== null && draftOut !== null && draftOut > draftIn) {
      const x1 = Math.max(0, timeToX(draftIn));
      const x2 = Math.min(trackWidth, timeToX(draftOut));
      ctx.fillStyle = 'rgba(56, 189, 248, 0.22)';
      ctx.fillRect(x1, trackY, Math.max(0, x2 - x1), trackH);
    }

    // Keyframe I-frame ticks
    if (keyframes.length > 0) {
      const kfY = trackY + trackH + 3;
      const kfH = 8;
      let lo = 0;
      let hi = keyframes.length - 1;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (keyframes[mid] < clampedViewStart) lo = mid + 1;
        else hi = mid;
      }
      const viewEnd = clampedViewStart + viewDuration;
      ctx.fillStyle = 'rgba(245, 158, 11, 0.78)';
      let lastDrawnPx = -10;
      for (let i = lo; i < keyframes.length; i++) {
        const kf = keyframes[i];
        if (kf > viewEnd) break;
        const px = Math.round(timeToX(kf));
        if (px - lastDrawnPx >= 3) {
          ctx.fillRect(px, kfY, 1.5, kfH);
          lastDrawnPx = px;
        }
      }
    }
  }, [
    trackWidth,
    usableWidth,
    duration,
    keyframes,
    cutMode,
    ranges,
    keptSegments,
    draftIn,
    draftOut,
    clampedViewStart,
    viewDuration,
    timeToX,
    t,
  ]);

  const throttledSeek = useCallback(
    (sec: number, exact: boolean) => {
      const now = performance.now();
      if (!exact && now - lastSeekRef.current < 35) return;
      lastSeekRef.current = now;
      onSeek(sec, exact);
    },
    [onSeek]
  );

  // Pointer handlers for Ruler & Video Track scrubbing + range handle dragging
  const handleRulerOrVideoDown = (
    e: React.PointerEvent<HTMLCanvasElement>,
    allowRangeHandles: boolean
  ) => {
    if (duration <= 0) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left;

    if (allowRangeHandles) {
      for (const r of ranges) {
        if (Math.abs(timeToX(r.start) - x) <= 7) {
          onSkimEnd(false);
          videoDragRef.current = { kind: 'range-start', id: r.id };
          e.currentTarget.setPointerCapture(e.pointerId);
          return;
        }
        if (Math.abs(timeToX(r.end) - x) <= 7) {
          onSkimEnd(false);
          videoDragRef.current = { kind: 'range-end', id: r.id };
          e.currentTarget.setPointerCapture(e.pointerId);
          return;
        }
      }
    }

    videoDragRef.current = { kind: 'playhead' };
    e.currentTarget.setPointerCapture(e.pointerId);
    const sec = xToTime(x);
    if (skimmingEnabled) {
      onSkimCommit(sec);
    } else {
      throttledSeek(sec, true);
    }
  };

  const handleRulerOrVideoMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (duration <= 0) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const sec = xToTime(x);
    setHoverTime(sec);

    const drag = videoDragRef.current;
    if (!drag) {
      if (skimmingEnabled) onSkimMove(sec);
      return;
    }

    if (drag.kind === 'playhead') {
      throttledSeek(sec, false);
    } else {
      const snapped = !smartCut
        ? snapToNearestKeyframe(sec, keyframes, duration, 'nearest')
        : sec;
      const target = ranges.find((r) => r.id === drag.id);
      if (!target) return;
      if (drag.kind === 'range-start' && snapped < target.end - 0.1) {
        onUpdateRange(target.id, snapped, target.end);
        throttledSeek(snapped, false);
      } else if (drag.kind === 'range-end' && snapped > target.start + 0.1) {
        onUpdateRange(target.id, target.start, snapped);
        throttledSeek(snapped, false);
      }
    }
  };

  const handleRulerOrVideoUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = videoDragRef.current;
    if (!drag) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const sec = xToTime(e.clientX - rect.left);
    if (drag.kind === 'playhead') {
      onSeek(sec, true);
    }
    videoDragRef.current = null;
  };

  // Global window pointer listeners for smooth Audio Clip drag / edge-trim
  useEffect(() => {
    const onWinMove = (e: PointerEvent) => {
      const st = audioDragRef.current;
      if (!st || duration <= 0 || usableWidth <= 0) return;
      const dx = e.clientX - st.startClientX;
      if (!st.didMove && Math.abs(dx) < 4 && st.mode === 'move') return;
      if (!st.didMove) {
        st.didMove = true;
        audioJustDraggedRef.current = true;
        // Push 1 undo snapshot when real dragging actually begins
        onUpdateAudioTrackTimeline(st.trackId, {}, false);
      }
      const deltaSec = (dx / usableWidth) * viewDuration;

      // Snap threshold in seconds (~6px)
      const snapSec = (6 / usableWidth) * viewDuration;
      const snapToTargets = (val: number, targets: number[]) => {
        for (const tgt of targets) {
          if (Math.abs(val - tgt) <= snapSec) return tgt;
        }
        return val;
      };

      const snapTargets = [0, currentTime, duration];
      for (const r of ranges) {
        snapTargets.push(r.start, r.end);
      }

      if (st.mode === 'move') {
        const rawOffset = st.origOffset + deltaSec;
        const minOffset = -st.origTrimEnd + 0.2;
        const maxOffset = Math.max(duration - st.origTrimStart - 0.2, 0);
        let nextOffset = Math.min(maxOffset, Math.max(minOffset, rawOffset));
        // Magnetic snap clip start to 0 / playhead / cut edges
        const clipStart = nextOffset + st.origTrimStart;
        const snappedStart = snapToTargets(clipStart, snapTargets);
        if (snappedStart !== clipStart) {
          nextOffset = snappedStart - st.origTrimStart;
        }
        const rounded = Math.round(nextOffset * 100) / 100;
        setActiveAudioDrag({
          trackId: st.trackId,
          label: `${rounded >= 0 ? '+' : ''}${rounded.toFixed(2)}s`,
        });
        onUpdateAudioTrackTimeline(st.trackId, { offset_sec: rounded }, true);
      } else if (st.mode === 'trim-start') {
        const rawTrimStart = st.origTrimStart + deltaSec;
        let nextTrimStart = Math.min(st.origTrimEnd - 0.1, Math.max(0, rawTrimStart));
        const tlPos = st.origOffset + nextTrimStart;
        const snappedPos = snapToTargets(tlPos, snapTargets);
        if (snappedPos !== tlPos) {
          nextTrimStart = Math.min(st.origTrimEnd - 0.1, Math.max(0, snappedPos - st.origOffset));
        }
        const rounded = Math.round(nextTrimStart * 100) / 100;
        setActiveAudioDrag({
          trackId: st.trackId,
          label: `In ${formatTimecode(Math.max(0, st.origOffset + rounded), true)}`,
        });
        onUpdateAudioTrackTimeline(st.trackId, { trim_start: rounded }, true);
      } else if (st.mode === 'trim-end') {
        const rawTrimEnd = st.origTrimEnd + deltaSec;
        let nextTrimEnd = Math.min(st.srcDur, Math.max(st.origTrimStart + 0.1, rawTrimEnd));
        const tlPos = st.origOffset + nextTrimEnd;
        const snappedPos = snapToTargets(tlPos, snapTargets);
        if (snappedPos !== tlPos) {
          nextTrimEnd = Math.min(
            st.srcDur,
            Math.max(st.origTrimStart + 0.1, snappedPos - st.origOffset)
          );
        }
        const rounded = Math.round(nextTrimEnd * 100) / 100;
        const storedEnd = Math.abs(rounded - st.srcDur) < 0.05 ? null : rounded;
        setActiveAudioDrag({
          trackId: st.trackId,
          label: `Out ${formatTimecode(Math.max(0, st.origOffset + rounded), true)}`,
        });
        onUpdateAudioTrackTimeline(st.trackId, { trim_end: storedEnd }, true);
      }
    };

    const onWinUp = () => {
      const st = audioDragRef.current;
      if (!st) return;
      audioDragRef.current = null;
      setActiveAudioDrag(null);
      if (st.didMove) {
        // Commit final state cleanly
        onUpdateAudioTrackTimeline(st.trackId, {}, false);
        window.setTimeout(() => {
          audioJustDraggedRef.current = false;
        }, 0);
      }
    };

    window.addEventListener('pointermove', onWinMove);
    window.addEventListener('pointerup', onWinUp);
    return () => {
      window.removeEventListener('pointermove', onWinMove);
      window.removeEventListener('pointerup', onWinUp);
    };
  }, [duration, usableWidth, viewDuration, currentTime, ranges, onUpdateAudioTrackTimeline]);

  const startAudioDrag = (
    e: React.PointerEvent,
    track: EditableAudioTrack,
    mode: 'move' | 'trim-start' | 'trim-end'
  ) => {
    if (!supportsAudioEdit || duration <= 0 || activeTool === 'razor') return;
    e.stopPropagation();
    onSkimEnd(false);
    const srcDur =
      track.source_duration && track.source_duration > 0.1 ? track.source_duration : duration;
    const origOffset = track.offset_sec || 0;
    const origTrimStart = Math.max(0, track.trim_start || 0);
    const origTrimEnd =
      track.trim_end !== null && track.trim_end !== undefined
        ? Math.min(srcDur, Math.max(origTrimStart + 0.1, track.trim_end))
        : srcDur;

    audioDragRef.current = {
      trackId: track.id,
      mode,
      startClientX: e.clientX,
      origOffset,
      origTrimStart,
      origTrimEnd,
      srcDur,
      didMove: false,
    };
  };

  // Global window pointer listeners for 60fps Video Clip Head/Tail Edge Trimming on V1
  useEffect(() => {
    const MIN_CLIP_DUR = 0.1;

    const onWinMove = (e: PointerEvent) => {
      const st = videoClipTrimRef.current;
      if (!st || duration <= 0 || usableWidth <= 0) return;
      const dx = e.clientX - st.startClientX;
      if (!st.hasRecordedHistory && Math.abs(dx) >= 2) {
        onTrimVideoClip(st.clipId, {}, false);
        st.hasRecordedHistory = true;
      }
      const deltaSec = (dx / usableWidth) * viewDuration;

      if (st.mode === 'trim-start') {
        const maxStart = Math.max(0, st.origSourceEnd - MIN_CLIP_DUR);
        let nextSrcStart = Math.min(maxStart, Math.max(0, st.origSourceStart + deltaSec));
        if (!smartCut && st.clipKeyframes.length > 0) {
          nextSrcStart = Math.min(
            maxStart,
            Math.max(0, snapToNearestKeyframe(nextSrcStart, st.clipKeyframes, st.sourceDuration, 'nearest'))
          );
        }
        const rounded = Math.round(nextSrcStart * 100) / 100;
        const tlEdge = st.tlStart;
        st.lastTlEdge = tlEdge;
        setActiveVideoClipDrag({
          clipId: st.clipId,
          mode: 'trim-start',
          label: `In ${formatTimecode(rounded, true)}`,
          edgeTime: tlEdge,
        });
        onTrimVideoClip(st.clipId, { source_start: rounded }, true);
        throttledSeek(tlEdge, false);
      } else {
        const minEnd = Math.min(st.sourceDuration, st.origSourceStart + MIN_CLIP_DUR);
        let nextSrcEnd = Math.min(st.sourceDuration, Math.max(minEnd, st.origSourceEnd + deltaSec));
        if (!smartCut && st.clipKeyframes.length > 0) {
          nextSrcEnd = Math.min(
            st.sourceDuration,
            Math.max(minEnd, snapToNearestKeyframe(nextSrcEnd, st.clipKeyframes, st.sourceDuration, 'nearest'))
          );
        }
        const rounded = Math.round(nextSrcEnd * 100) / 100;
        const tlEdge = st.tlStart + Math.max(MIN_CLIP_DUR, rounded - st.origSourceStart);
        st.lastTlEdge = tlEdge;
        setActiveVideoClipDrag({
          clipId: st.clipId,
          mode: 'trim-end',
          label: `Out ${formatTimecode(rounded, true)}`,
          edgeTime: tlEdge,
        });
        onTrimVideoClip(st.clipId, { source_end: rounded }, true);
        throttledSeek(Math.max(0, tlEdge - 0.02), false);
      }
    };

    const onWinUp = () => {
      const st = videoClipTrimRef.current;
      if (!st) return;
      videoClipTrimRef.current = null;
      setActiveVideoClipDrag(null);
      if (st.hasRecordedHistory) {
        onSeek(Math.max(0, st.lastTlEdge - (st.mode === 'trim-end' ? 0.02 : 0)), true);
      }
      window.setTimeout(() => {
        videoClipJustDraggedRef.current = false;
      }, 0);
    };

    window.addEventListener('pointermove', onWinMove);
    window.addEventListener('pointerup', onWinUp);
    window.addEventListener('pointercancel', onWinUp);
    return () => {
      window.removeEventListener('pointermove', onWinMove);
      window.removeEventListener('pointerup', onWinUp);
      window.removeEventListener('pointercancel', onWinUp);
    };
  }, [duration, usableWidth, viewDuration, smartCut, onTrimVideoClip, throttledSeek, onSeek]);

  const startVideoClipTrimDrag = (
    e: React.PointerEvent,
    clip: TimelineVideoClip,
    tlStart: number,
    tlEnd: number,
    mode: 'trim-start' | 'trim-end'
  ) => {
    if (duration <= 0 || activeTool === 'razor') return;
    e.stopPropagation();
    e.preventDefault();
    onSkimEnd(false);
    onSelectItem({ kind: 'video', clipId: clip.id });
    videoClipJustDraggedRef.current = true;
    const edgeTime = mode === 'trim-start' ? tlStart : tlEnd;
    videoClipTrimRef.current = {
      clipId: clip.id,
      mode,
      startClientX: e.clientX,
      origSourceStart: clip.source_start,
      origSourceEnd: clip.source_end,
      sourceDuration: clip.source_duration,
      tlStart,
      tlEnd,
      clipKeyframes: clip.keyframes || [],
      hasRecordedHistory: false,
      lastTlEdge: edgeTime,
    };
    setActiveVideoClipDrag({
      clipId: clip.id,
      mode,
      label: `${mode === 'trim-start' ? 'In' : 'Out'} ${formatTimecode(
        mode === 'trim-start' ? clip.source_start : clip.source_end,
        true
      )}`,
      edgeTime,
    });
  };

  // Global window pointer listeners for smooth Mosaic Track left/right edge-trimming (no whole-clip move)
  useEffect(() => {
    const MIN_MOSAIC_DUR = 0.05;

    const onWinMove = (e: PointerEvent) => {
      const st = mosaicDragRef.current;
      if (!st || duration <= 0 || usableWidth <= 0 || !onUpdateMosaicTrackTimeline) return;
      const dx = e.clientX - st.startClientX;
      if (!st.hasRecordedHistory && Math.abs(dx) >= 2) {
        onUpdateMosaicTrackTimeline(st.trackId, {}, false);
        st.hasRecordedHistory = true;
      }

      const deltaSec = (dx / usableWidth) * viewDuration;
      const snapSec = (6 / usableWidth) * viewDuration;
      const snapTargets = [0, st.origPlayhead, duration];
      if (st.origKfStart !== null) snapTargets.push(st.origKfStart);
      if (st.origKfEnd !== null) snapTargets.push(st.origKfEnd);
      for (const r of ranges) {
        snapTargets.push(r.start, r.end);
      }
      const snapToTargets = (val: number) => {
        for (const tgt of snapTargets) {
          if (Math.abs(val - tgt) <= snapSec) return tgt;
        }
        return val;
      };

      if (st.mode === 'trim-start') {
        const maxStart = Math.max(0, st.origEnd - MIN_MOSAIC_DUR);
        const rawStart = Math.min(maxStart, Math.max(0, st.origStart + deltaSec));
        const snapped = Math.min(maxStart, Math.max(0, snapToTargets(rawStart)));
        const rounded = Math.round(snapped * 100) / 100;
        st.lastEdgeTime = rounded;
        setActiveMosaicDrag({
          trackId: st.trackId,
          mode: 'trim-start',
          label: `In ${formatTimecode(rounded, true)}`,
          edgeTime: rounded,
        });
        onUpdateMosaicTrackTimeline(st.trackId, { startTime: rounded }, true);
        throttledSeek(rounded, false);
      } else {
        const minEnd = Math.min(duration, st.origStart + MIN_MOSAIC_DUR);
        const rawEnd = Math.min(duration, Math.max(minEnd, st.origEnd + deltaSec));
        const snapped = Math.min(duration, Math.max(minEnd, snapToTargets(rawEnd)));
        const rounded = Math.round(snapped * 100) / 100;
        st.lastEdgeTime = rounded;
        setActiveMosaicDrag({
          trackId: st.trackId,
          mode: 'trim-end',
          label: `Out ${formatTimecode(rounded, true)}`,
          edgeTime: rounded,
        });
        onUpdateMosaicTrackTimeline(st.trackId, { endTime: rounded }, true);
        throttledSeek(rounded, false);
      }
    };

    const onWinUp = () => {
      const st = mosaicDragRef.current;
      if (!st) return;
      mosaicDragRef.current = null;
      setActiveMosaicDrag(null);
      if (st.hasRecordedHistory) {
        onSeek(st.lastEdgeTime, true);
      }
      window.setTimeout(() => {
        mosaicJustDraggedRef.current = false;
      }, 0);
    };

    window.addEventListener('pointermove', onWinMove);
    window.addEventListener('pointerup', onWinUp);
    window.addEventListener('pointercancel', onWinUp);
    return () => {
      window.removeEventListener('pointermove', onWinMove);
      window.removeEventListener('pointerup', onWinUp);
      window.removeEventListener('pointercancel', onWinUp);
    };
  }, [duration, usableWidth, viewDuration, ranges, onUpdateMosaicTrackTimeline, throttledSeek, onSeek]);

  const startMosaicTrimDrag = (
    e: React.PointerEvent,
    mt: MosaicTrack,
    mode: 'trim-start' | 'trim-end'
  ) => {
    if (duration <= 0 || !onUpdateMosaicTrackTimeline) return;
    e.stopPropagation();
    e.preventDefault();
    onSkimEnd(false);
    onSelectMosaicTrack?.(mt.id, false);
    const kfs = mt.keyframes || [];
    const origKfStart = kfs.length > 0 ? kfs[0].time : null;
    const origKfEnd = kfs.length > 0 ? kfs[kfs.length - 1].time : null;
    const edgeTime = mode === 'trim-start' ? mt.startTime : mt.endTime;

    mosaicJustDraggedRef.current = true;
    mosaicDragRef.current = {
      trackId: mt.id,
      mode,
      startClientX: e.clientX,
      origStart: mt.startTime,
      origEnd: mt.endTime,
      origKfStart,
      origKfEnd,
      origPlayhead: currentTime,
      hasRecordedHistory: false,
      lastEdgeTime: edgeTime,
    };
    setActiveMosaicDrag({
      trackId: mt.id,
      mode,
      label: `${mode === 'trim-start' ? 'In' : 'Out'} ${formatTimecode(edgeTime, true)}`,
      edgeTime,
    });
  };

  const handleWheel = (e: React.WheelEvent<HTMLDivElement>) => {
    if (duration <= 0) return;
    // Allow plain vertical scrolling inside track list if Ctrl/Meta isn't held and tracks overflow
    if (e.ctrlKey || e.metaKey) {
      e.preventDefault();
      const factor = e.deltaY < 0 ? 1.25 : 0.8;
      const nextZoom = Math.min(80, Math.max(1, zoom * factor));
      const anchor = hoverTime ?? currentTime;
      const nextViewDur = duration / nextZoom;
      const anchorRatio = viewDuration > 0 ? (anchor - clampedViewStart) / viewDuration : 0.5;
      const nextStart = Math.min(
        Math.max(0, duration - nextViewDur),
        Math.max(0, anchor - anchorRatio * nextViewDur)
      );
      setZoom(nextZoom);
      setViewStart(nextStart);
    } else if ((Math.abs(e.deltaX) > Math.abs(e.deltaY) || e.shiftKey) && zoom > 1) {
      e.preventDefault();
      const rawDelta = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY;
      const shift = (rawDelta / Math.max(1, trackWidth)) * viewDuration;
      setViewStart((prev) => {
        const cur = Math.min(Math.max(0, prev), maxViewStart);
        return Math.min(maxViewStart, Math.max(0, cur + shift));
      });
    }
  };

  const triggerRazorAtClientX = useCallback(
    (clientX: number, container: HTMLElement) => {
      if (duration <= 0) return;
      const rect = container.getBoundingClientRect();
      const rawSec = xToTime(clientX - rect.left);
      const cutSec = !smartCut
        ? snapToNearestKeyframe(rawSec, keyframes, duration, 'nearest')
        : rawSec;
      onSplitAllTracksAt(cutSec);
    },
    [duration, xToTime, smartCut, keyframes, onSplitAllTracksAt]
  );

  const handleTrackSurfaceHover = (e: React.MouseEvent<HTMLDivElement>) => {
    if (duration <= 0 || audioDragRef.current || mosaicDragRef.current || videoClipTrimRef.current)
      return;
    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const sec = xToTime(x);
    setHoverTime(sec);
    if (skimmingEnabled && !videoDragRef.current) {
      onSkimMove(sec);
    }
  };

  const handleTrackSurfaceBackgroundClick = (e: React.MouseEvent<HTMLDivElement>) => {
    if (
      duration <= 0 ||
      audioDragRef.current ||
      audioJustDraggedRef.current ||
      mosaicDragRef.current ||
      mosaicJustDraggedRef.current ||
      videoClipTrimRef.current ||
      videoClipJustDraggedRef.current
    )
      return;
    if (activeTool === 'razor') {
      triggerRazorAtClientX(e.clientX, e.currentTarget);
      return;
    }
    const rect = e.currentTarget.getBoundingClientRect();
    const sec = xToTime(e.clientX - rect.left);
    onSelectItem(null);
    if (skimmingEnabled) {
      onSkimCommit(sec);
    } else {
      onSeek(sec, true);
    }
  };

  const playheadX = duration > 0 ? timeToX(currentTime) : -10;
  const hoverX = duration > 0 && hoverTime !== null ? timeToX(hoverTime) : -10;
  const hasDraftRange = draftIn !== null && draftOut !== null && draftOut > draftIn + 0.05;

  return (
    <div
      style={{ height: `${height}px` }}
      className="shrink-0 bg-[#0d1017] flex flex-col select-none overflow-hidden"
    >
      {/* Timeline Top Toolbar */}
      <div className="h-[34px] px-3.5 border-b border-white/[0.06] flex items-center justify-between text-[11px] shrink-0">
        <div className="flex items-center gap-2.5 min-w-0">
          {/* NLE Tool Switcher: Select (V) / Razor Blade Split (C) */}
          <div className="flex items-center rounded-md bg-white/[0.04] p-0.5 border border-white/[0.08] shrink-0">
            <button
              type="button"
              onClick={() => onChangeTool('select')}
              title={t('tl.toolSelectTitle')}
              className={`h-5 px-2 rounded flex items-center gap-1 text-[10px] font-medium transition-colors cursor-pointer ${
                activeTool === 'select'
                  ? 'bg-cyan-500/25 text-cyan-100 border border-cyan-400/45'
                  : 'text-zinc-400 hover:text-zinc-200 border border-transparent'
              }`}
            >
              <MousePointer2 className="w-3 h-3" />
              <span>{t('tl.toolSelect')}</span>
              <span className="text-[9px] opacity-60 font-mono">V</span>
            </button>
            <button
              type="button"
              disabled={duration <= 0}
              onClick={() => onChangeTool(activeTool === 'razor' ? 'select' : 'razor')}
              title={t('tl.toolRazorTitle')}
              className={`h-5 px-2 rounded flex items-center gap-1 text-[10px] font-medium transition-colors cursor-pointer disabled:opacity-35 ${
                activeTool === 'razor'
                  ? 'bg-rose-500/30 text-rose-100 border border-rose-400/60 shadow-[0_0_8px_rgba(244,63,94,0.35)]'
                  : 'text-zinc-400 hover:text-zinc-200 border border-transparent'
              }`}
            >
              <Scissors className="w-3 h-3" />
              <span>{t('tl.toolRazor')}</span>
              <span className="text-[9px] opacity-60 font-mono">C</span>
            </button>
          </div>

          {/* Delete Selected Segment Action (visible whenever any V/A/FX segment is selected) */}
          {selectedItem && (
            <button
              type="button"
              onClick={onDeleteSelected}
              title={t('tl.deleteSelectedTitle')}
              className="h-6 px-2 rounded-md bg-rose-500/20 hover:bg-rose-500/35 border border-rose-400/45 text-rose-200 text-[10px] font-medium flex items-center gap-1 transition-colors cursor-pointer shrink-0"
            >
              <Trash2 className="w-3 h-3" />
              <span>{t('tl.deleteSelected')}</span>
            </button>
          )}

          <div className="hidden lg:flex items-center gap-1.5 shrink-0">
            <span className="w-2.5 h-2.5 rounded-sm bg-emerald-400/70 inline-block" />
            <span className="text-zinc-400">{t('tl.keptSegments', { n: keptSegments.length })}</span>
          </div>
          <div className="hidden xl:flex items-center gap-1.5 shrink-0">
            <span className="w-1.5 h-2.5 bg-amber-400 inline-block" />
            <span className="text-zinc-400">{t('tl.keyframes')}</span>
          </div>
          {hoverTime !== null && duration > 0 && (
            <span
              className={`font-mono-num px-1.5 py-0.5 rounded shrink-0 ${
                activeTool === 'razor'
                  ? 'text-rose-200 bg-rose-500/20 border border-rose-400/35'
                  : skimmingEnabled
                  ? 'text-orange-300 bg-orange-500/15'
                  : 'text-cyan-300 bg-cyan-500/10'
              }`}
            >
              {activeTool === 'razor'
                ? t('tl.razorCutAt', { t: formatTimecode(hoverTime, true) })
                : `${skimmingEnabled ? t('tl.skim') : t('tl.cursor')} ${formatTimecode(hoverTime, true)}`}
            </span>
          )}
        </div>

        <div className="flex items-center gap-2 shrink-0">
          <button
            onClick={onToggleSkimming}
            className={`h-6 px-2.5 rounded-md border flex items-center gap-1 text-[10px] font-medium transition-colors cursor-pointer ${
              skimmingEnabled
                ? 'bg-orange-500/15 border-orange-400/50 text-orange-200'
                : 'bg-white/[0.04] hover:bg-white/[0.08] border-white/[0.09] text-zinc-400 hover:text-zinc-200'
            }`}
            title={t('tl.skimmingTitle')}
          >
            <ScanEye className="w-3 h-3" />
            <span>{skimmingEnabled ? t('tl.skimmingOn') : t('tl.skimmingOff')}</span>
          </button>

          <button
            onClick={onToggleSmartCut}
            className={`h-6 px-2.5 rounded-md border flex items-center gap-1 text-[10px] font-medium transition-colors cursor-pointer ${
              smartCut
                ? 'bg-cyan-500/15 border-cyan-400/45 text-cyan-200'
                : 'bg-amber-500/15 border-amber-400/40 text-amber-300'
            }`}
            title={smartCut ? t('tl.smartCutOnTitle') : t('tl.smartCutOffTitle')}
          >
            {smartCut ? <Crosshair className="w-3 h-3" /> : <Magnet className="w-3 h-3" />}
            <span>{smartCut ? t('tl.smartCutOn') : t('tl.smartCutOff')}</span>
          </button>

          <div className="flex items-center gap-1.5">
            <button
              onClick={() => setZoom((z) => Math.max(1, z / 1.5))}
              className="text-zinc-400 hover:text-white cursor-pointer"
              title={t('tl.zoomOut')}
            >
              <ZoomOut className="w-3.5 h-3.5" />
            </button>
            <input
              type="range"
              min={1}
              max={60}
              step={0.5}
              value={zoom}
              onChange={(e) => setZoom(Number(e.target.value))}
              className="w-20 accent-cyan-400 cursor-pointer"
            />
            <button
              onClick={() => setZoom((z) => Math.min(60, z * 1.5))}
              className="text-zinc-400 hover:text-white cursor-pointer"
              title={t('tl.zoomIn')}
            >
              <ZoomIn className="w-3.5 h-3.5" />
            </button>
            <span className="font-mono-num text-[10px] text-zinc-400 w-8 text-right">
              {zoom.toFixed(0)}x
            </span>
            {zoom > 1 && (
              <button
                onClick={() => {
                  setZoom(1);
                  setViewStart(0);
                }}
                className="text-zinc-400 hover:text-cyan-300 cursor-pointer"
                title={t('tl.resetZoom')}
              >
                <Maximize2 className="w-3 h-3" />
              </button>
            )}
          </div>
        </div>
      </div>

      {/* Multi-Track Body (Pinned Time Ruler + Scrollable Video/Audio/Mix Lanes + Full-Height Playhead Overlay) */}
      <div
        className="flex-1 min-h-0 flex flex-col relative overflow-hidden bg-[#0b0e15]"
        onWheel={handleWheel}
        onMouseLeave={() => {
          setHoverTime(null);
          if (
            skimmingEnabled &&
            !videoDragRef.current &&
            !audioDragRef.current &&
            !mosaicDragRef.current
          ) {
            onSkimEnd(true);
          }
        }}
      >
        {/* Pinned Time Ruler Row */}
        <div className="h-[22px] shrink-0 flex border-b border-white/[0.06] bg-[#0f131d]">
          <div
            style={{ width: `${TRACK_HEADER_W}px` }}
            className="shrink-0 px-2.5 border-r border-white/[0.07] flex items-center justify-between text-[10px] text-zinc-500 font-medium"
          >
            <span>{t('tl.tracksColHeader')}</span>
            {duration > 0 && (
              <span className="font-mono-num text-[9px] text-zinc-500">
                1V · {audioTracks.length}A{mixedTracks.length > 0 ? ` · ${mixedTracks.length}M` : ''}
                {mosaicTracks.length > 0 ? ` · ${mosaicTracks.length}FX` : ''}
              </span>
            )}
          </div>
          <div ref={trackAreaRef} className="flex-1 min-w-0 relative overflow-hidden">
            <canvas
              ref={rulerCanvasRef}
              onPointerDown={(e) => handleRulerOrVideoDown(e, false)}
              onPointerMove={handleRulerOrVideoMove}
              onPointerUp={handleRulerOrVideoUp}
              className="block w-full h-full cursor-pointer"
            />
          </div>
        </div>

        {/* Scrollable Tracks Area */}
        <div className="flex-1 min-h-0 overflow-y-auto relative">
          {/* V1 — Video Track (Interactive Multi-Clip Blocks + Edge Trim + 60fps I-frame Keyframe Strip) */}
          <div className="flex h-[56px] border-b border-white/[0.06]">
            <div
              style={{ width: `${TRACK_HEADER_W}px` }}
              className="shrink-0 px-2.5 py-1.5 border-r border-white/[0.07] bg-[#0e121a] flex flex-col justify-between"
            >
              <div className="flex items-center justify-between gap-1 min-w-0">
                <div className="flex items-center gap-1.5 min-w-0">
                  <span className="px-1 py-0.5 rounded bg-emerald-500/20 text-[9px] font-mono-num font-bold text-emerald-300 shrink-0">
                    V1
                  </span>
                  <Film className="w-3 h-3 text-emerald-400 shrink-0" />
                  <span className="text-[11px] font-medium text-zinc-200 truncate">
                    {t('tl.videoTrackLabel')}
                  </span>
                </div>
                {duration > 0 && (
                  <button
                    type="button"
                    onClick={onAddVideoClip}
                    title={t('tl.addVideoClipTitle')}
                    className="h-5 px-1.5 rounded bg-emerald-500/15 hover:bg-emerald-500/30 border border-emerald-400/35 text-[9px] font-medium text-emerald-200 flex items-center gap-0.5 cursor-pointer transition-colors shrink-0"
                  >
                    <Plus className="w-2.5 h-2.5" />
                    <span>{t('tl.addVideoClip')}</span>
                  </button>
                )}
              </div>
              <div className="flex items-center justify-between gap-1 text-[9px] text-zinc-500">
                <span className="truncate">{t('tl.videoTrackSub')}</span>
                {videoClips.length > 1 && (
                  <span className="px-1 rounded bg-white/[0.06] text-emerald-300/90 font-mono-num shrink-0">
                    {t('tl.videoClipCount', { n: videoClips.length })}
                  </span>
                )}
              </div>
            </div>

            <div
              style={activeTool === 'razor' ? RAZOR_CURSOR_STYLE : undefined}
              className="flex-1 min-w-0 relative overflow-hidden"
              onMouseMove={handleTrackSurfaceHover}
              onClick={handleTrackSurfaceBackgroundClick}
            >
              {/* Background 60fps Canvas 2D: Keyframe I-frame ticks + legacy CutRanges */}
              <canvas
                ref={videoCanvasRef}
                onPointerDown={(e) => {
                  if (activeTool === 'razor') return;
                  handleRulerOrVideoDown(e, true);
                }}
                onPointerMove={handleRulerOrVideoMove}
                onPointerUp={handleRulerOrVideoUp}
                style={activeTool === 'razor' ? RAZOR_CURSOR_STYLE : undefined}
                className="block w-full h-full cursor-pointer"
              />

              {/* Foreground Interactive Video Clip Blocks (Edge-Trimmable, Razor-Splittable & Selectable) */}
              {duration > 0 &&
                videoClipLayouts.map((lay) => {
                  const rawX1 = timeToX(lay.tlStart);
                  const rawX2 = timeToX(lay.tlEnd);
                  if (rawX2 < -6 || rawX1 > trackWidth + 6) return null;
                  const vx1 = Math.max(0, rawX1);
                  const vx2 = Math.min(trackWidth, rawX2);
                  const vw = Math.max(4, vx2 - vx1);
                  const isSel =
                    selectedItem?.kind === 'video' && selectedItem.clipId === lay.clip.id;
                  const isDraggingThis = activeVideoClipDrag?.clipId === lay.clip.id;
                  const isDraggingStart =
                    isDraggingThis && activeVideoClipDrag?.mode === 'trim-start';
                  const isDraggingEnd = isDraggingThis && activeVideoClipDrag?.mode === 'trim-end';
                  const isTrimmedHead = lay.clip.source_start > 0.05;
                  const isTrimmedTail = lay.clip.source_end < lay.clip.source_duration - 0.05;
                  const isSecondaryFile =
                    videoClips.length > 0 && lay.clip.file_path !== videoClips[0].file_path;

                  return (
                    <div
                      key={lay.clip.id}
                      style={{
                        left: `${vx1}px`,
                        width: `${vw}px`,
                        ...(activeTool === 'razor' ? RAZOR_CURSOR_STYLE : {}),
                      }}
                      onClick={(e) => {
                        e.stopPropagation();
                        if (videoClipJustDraggedRef.current) return;
                        if (activeTool === 'razor') {
                          const parent = e.currentTarget.parentElement;
                          if (parent) triggerRazorAtClientX(e.clientX, parent);
                          return;
                        }
                        onSelectItem({ kind: 'video', clipId: lay.clip.id });
                        const parent = e.currentTarget.parentElement;
                        if (parent) {
                          const rect = parent.getBoundingClientRect();
                          const sec = xToTime(e.clientX - rect.left);
                          if (skimmingEnabled) onSkimCommit(sec);
                          else onSeek(sec, true);
                        }
                      }}
                      className={`group/vclip absolute top-[4px] h-[38px] rounded-[5px] border select-none transition-colors ${
                        activeTool === 'razor' ? '' : 'cursor-pointer'
                      } ${
                        isSel || isDraggingThis
                          ? 'z-20 border-cyan-300 ring-1 ring-cyan-300/70 bg-emerald-400/20 shadow-[0_0_12px_rgba(34,211,238,0.28)]'
                          : isSecondaryFile
                          ? 'z-10 border-teal-300/60 hover:border-teal-200/90 bg-teal-500/18'
                          : 'z-10 border-emerald-400/55 hover:border-emerald-300/90 bg-emerald-500/10'
                      }`}
                    >
                      {/* Clip Metadata Header (Filename + HDR + Trimmed Duration) */}
                      {vw >= 44 && (
                        <div className="pointer-events-none h-full px-2.5 flex items-center justify-between gap-1.5 text-[10px] overflow-hidden">
                          <div className="flex items-center gap-1 min-w-0">
                            <span className="font-medium text-emerald-50/95 truncate drop-shadow">
                              {lay.clip.file_name}
                            </span>
                            {lay.clip.hdr_format && lay.clip.hdr_format !== 'SDR' && vw >= 110 && (
                              <span className="px-1 rounded bg-amber-400/25 border border-amber-300/45 text-[8px] font-bold text-amber-200 shrink-0">
                                HDR
                              </span>
                            )}
                          </div>
                          {vw >= 96 && (
                            <span className="text-[9px] font-mono-num text-emerald-100/80 shrink-0">
                              {formatTimecode(lay.duration, false)}
                            </span>
                          )}
                        </div>
                      )}

                      {/* Left Edge Head-Trim Handle */}
                      {activeTool === 'select' && rawX1 >= -2 && (
                        <div
                          onPointerDown={(e) =>
                            startVideoClipTrimDrag(e, lay.clip, lay.tlStart, lay.tlEnd, 'trim-start')
                          }
                          onClick={(e) => e.stopPropagation()}
                          title={t('tl.videoTrimStartTitle')}
                          className={`absolute left-0 top-0 bottom-0 w-2.5 rounded-l-[4px] cursor-ew-resize z-20 transition-colors ${
                            isDraggingStart
                              ? 'bg-cyan-300'
                              : isTrimmedHead
                              ? 'bg-cyan-400/65 hover:bg-cyan-300'
                              : 'bg-emerald-300/25 group-hover/vclip:bg-emerald-300/55 hover:!bg-cyan-300'
                          }`}
                        />
                      )}

                      {/* Right Edge Tail-Trim Handle */}
                      {activeTool === 'select' && rawX2 <= trackWidth + 2 && (
                        <div
                          onPointerDown={(e) =>
                            startVideoClipTrimDrag(e, lay.clip, lay.tlStart, lay.tlEnd, 'trim-end')
                          }
                          onClick={(e) => e.stopPropagation()}
                          title={t('tl.videoTrimEndTitle')}
                          className={`absolute right-0 top-0 bottom-0 w-2.5 rounded-r-[4px] cursor-ew-resize z-20 transition-colors ${
                            isDraggingEnd
                              ? 'bg-cyan-300'
                              : isTrimmedTail
                              ? 'bg-cyan-400/65 hover:bg-cyan-300'
                              : 'bg-emerald-300/25 group-hover/vclip:bg-emerald-300/55 hover:!bg-cyan-300'
                          }`}
                        />
                      )}
                    </div>
                  );
                })}

              {/* Floating Live Video Edge-Trim Timecode Pill */}
              {activeVideoClipDrag && (() => {
                const edgeX = timeToX(activeVideoClipDrag.edgeTime);
                const badgeW = 104;
                const clampedLeft = Math.max(
                  4,
                  Math.min(Math.max(4, trackWidth - badgeW - 4), edgeX - badgeW / 2)
                );
                return (
                  <div
                    style={{ left: `${clampedLeft}px` }}
                    className="pointer-events-none absolute top-1 z-30 px-1.5 py-0.5 rounded bg-black/90 border border-cyan-400/70 text-cyan-200 font-mono-num text-[10px] font-semibold shadow-lg whitespace-nowrap"
                  >
                    {activeVideoClipDrag.label}
                  </div>
                );
              })()}
            </div>
          </div>

          {/* A1..An — Audio Track Lanes */}
          {duration > 0 &&
            audioTracks.map((track, idx) => {
              const isExternal = track.source_kind === 'external';
              const isPreviewing =
                track.enabled && !activePreviewMixId && activePreviewAid === track.mpv_aid;
              const isSynced = track.sync_with_video !== false;
              const srcDur =
                track.source_duration && track.source_duration > 0.1
                  ? track.source_duration
                  : duration;
              const offsetSec = track.offset_sec || 0;
              const trimStart = Math.max(0, track.trim_start || 0);
              const trimEnd =
                track.trim_end !== null && track.trim_end !== undefined
                  ? Math.min(srcDur, Math.max(trimStart + 0.1, track.trim_end))
                  : srcDur;
              const clipStart = offsetSec + trimStart;
              const clipEnd = offsetSec + trimEnd;
              const x1 = timeToX(clipStart);
              const x2 = timeToX(clipEnd);
              const wfKey = isExternal
                ? `${track.file_path || ''}#0`
                : `${mediaFilePath}#${track.audio_index}`;
              const waveformPeaks = audioWaveforms[wfKey];

              const cutList = track.cut_ranges || [];
              const hasEdits =
                Math.abs(offsetSec) > 0.005 ||
                trimStart > 0.005 ||
                (track.trim_end !== null &&
                  track.trim_end !== undefined &&
                  track.trim_end < srcDur - 0.05) ||
                !isSynced ||
                cutList.length > 0 ||
                (track.split_points?.length || 0) > 0;
              const dragBadge =
                activeAudioDrag?.trackId === track.id ? activeAudioDrag.label : null;

              return (
                <div
                  key={track.id}
                  className={`flex h-[42px] border-b border-white/[0.05] transition-opacity ${
                    track.enabled ? '' : 'opacity-45'
                  }`}
                >
                  {/* Audio Track Left Header */}
                  <div
                    style={{ width: `${TRACK_HEADER_W}px` }}
                    className={`shrink-0 px-2 py-1 border-r border-white/[0.07] flex flex-col justify-between ${
                      isPreviewing ? 'bg-cyan-500/[0.08]' : 'bg-[#0d1119]'
                    }`}
                  >
                    <div className="flex items-center justify-between gap-1 min-w-0">
                      <div className="flex items-center gap-1 min-w-0">
                        <span
                          className={`px-1 py-0.2 rounded text-[9px] font-mono-num font-bold shrink-0 ${
                            isExternal
                              ? 'bg-emerald-500/20 text-emerald-300'
                              : 'bg-cyan-500/20 text-cyan-300'
                          }`}
                        >
                          A{idx + 1}
                        </span>
                        <span
                          className="text-[10px] font-medium text-zinc-200 truncate"
                          title={track.title || track.codec_name}
                        >
                          {track.title || track.codec_name}
                        </span>
                      </div>

                      <button
                        type="button"
                        disabled={!supportsAudioEdit}
                        onClick={() => onPreviewAudioTrack(track.mpv_aid)}
                        className={`h-4 px-1 rounded flex items-center justify-center shrink-0 transition-colors cursor-pointer disabled:opacity-35 ${
                          isPreviewing
                            ? 'bg-cyan-400 text-slate-950'
                            : 'bg-white/[0.06] hover:bg-white/[0.14] text-zinc-400 hover:text-zinc-100'
                        }`}
                        title={t('audio.auditionTitle')}
                      >
                        <Headphones className="w-2.5 h-2.5" />
                      </button>
                    </div>

                    <div className="flex items-center justify-between gap-1">
                      <button
                        type="button"
                        disabled={!supportsAudioEdit}
                        onClick={() =>
                          onUpdateAudioTrackTimeline(track.id, { sync_with_video: !isSynced })
                        }
                        className={`h-4 px-1.5 rounded text-[9px] font-medium flex items-center gap-0.5 transition-colors cursor-pointer disabled:opacity-35 ${
                          isSynced
                            ? 'bg-cyan-500/15 text-cyan-300 border border-cyan-500/30 hover:bg-cyan-500/25'
                            : 'bg-amber-500/15 text-amber-300 border border-amber-500/35 hover:bg-amber-500/25'
                        }`}
                        title={isSynced ? t('tl.audioSyncTitle') : t('tl.audioIndependentTitle')}
                      >
                        {isSynced ? (
                          <Link2 className="w-2.5 h-2.5" />
                        ) : (
                          <Unlink2 className="w-2.5 h-2.5" />
                        )}
                        <span>{isSynced ? t('tl.audioSyncShort') : t('tl.audioIndependentShort')}</span>
                      </button>

                      <div className="flex items-center gap-0.5">
                        <button
                          type="button"
                          disabled={!supportsAudioEdit || !hasDraftRange}
                          onClick={() => {
                            if (draftIn !== null && draftOut !== null && draftOut > draftIn) {
                              onCutAudioTrackRange(track.id, draftIn, draftOut);
                            }
                          }}
                          className="h-4 px-1 rounded bg-white/[0.05] hover:bg-rose-500/25 text-zinc-400 hover:text-rose-200 disabled:opacity-25 flex items-center gap-0.5 text-[9px] cursor-pointer transition-colors"
                          title={
                            hasDraftRange
                              ? t('tl.audioCutDraftReady')
                              : t('tl.audioCutDraftHint')
                          }
                        >
                          <Scissors className="w-2.5 h-2.5" />
                        </button>

                        {hasEdits && (
                          <button
                            type="button"
                            disabled={!supportsAudioEdit}
                            onClick={() => onResetAudioTrackTimeline(track.id)}
                            className="h-4 px-1 rounded bg-white/[0.05] hover:bg-rose-500/20 text-zinc-400 hover:text-rose-200 flex items-center cursor-pointer transition-colors"
                            title={t('tl.audioResetTitle')}
                          >
                            <RotateCcw className="w-2.5 h-2.5" />
                          </button>
                        )}
                      </div>
                    </div>
                  </div>

                  {/* Audio Track Right Interactive Lane */}
                  <div
                    style={activeTool === 'razor' ? RAZOR_CURSOR_STYLE : undefined}
                    className="flex-1 min-w-0 relative overflow-hidden bg-[#0a0d14]"
                    onMouseMove={handleTrackSurfaceHover}
                    onClick={handleTrackSurfaceBackgroundClick}
                  >
                    {/* Draggable, Trimmable & Razor-Splittable Audio Clip Segments */}
                    {computeAudioSegments(track, duration).map((seg, segIdx) => {
                      const sx1 = timeToX(seg.start);
                      const sx2 = timeToX(seg.end);
                      if (sx2 < -4 || sx1 > trackWidth + 4) return null;
                      const segVisLeft = Math.max(0, sx1);
                      const segVisRight = Math.min(trackWidth, sx2);
                      const segVisW = Math.max(0, segVisRight - segVisLeft);
                      if (segVisW <= 1) return null;
                      const segVisStart =
                        usableWidth > 0
                          ? clampedViewStart + ((segVisLeft - PAD_X) / usableWidth) * viewDuration
                          : seg.start;
                      const segVisEnd =
                        usableWidth > 0
                          ? clampedViewStart + ((segVisRight - PAD_X) / usableWidth) * viewDuration
                          : seg.end;
                      const isSegSelected =
                        selectedItem?.kind === 'audio' &&
                        selectedItem.trackId === track.id &&
                        Math.abs(selectedItem.segStart - seg.start) < 0.05 &&
                        Math.abs(selectedItem.segEnd - seg.end) < 0.05;

                      return (
                        <div
                          key={`${track.id}_seg_${segIdx}_${Math.round(seg.start * 100)}`}
                          style={{
                            left: `${segVisLeft}px`,
                            width: `${segVisW}px`,
                            ...(activeTool === 'razor' ? RAZOR_CURSOR_STYLE : {}),
                          }}
                          onPointerDown={(e) => startAudioDrag(e, track, 'move')}
                          onClick={(e) => {
                            e.stopPropagation();
                            if (audioJustDraggedRef.current) return;
                            if (activeTool === 'razor') {
                              const parent = e.currentTarget.parentElement;
                              if (parent) triggerRazorAtClientX(e.clientX, parent);
                              return;
                            }
                            onSelectItem({
                              kind: 'audio',
                              trackId: track.id,
                              segStart: seg.start,
                              segEnd: seg.end,
                            });
                          }}
                          className={`group absolute top-1 bottom-1 rounded-md border overflow-hidden select-none transition-colors ${
                            activeTool === 'razor'
                              ? ''
                              : supportsAudioEdit
                              ? 'cursor-grab active:cursor-grabbing'
                              : 'cursor-default'
                          } ${
                            isSegSelected
                              ? 'z-20 ring-1 ring-cyan-300/80 border-cyan-200 bg-cyan-500/30 shadow-[0_0_10px_rgba(34,211,238,0.28)]'
                              : isExternal
                              ? 'bg-gradient-to-b from-emerald-500/28 to-teal-600/18 border-emerald-400/55 hover:border-emerald-300/80'
                              : 'bg-gradient-to-b from-sky-500/28 to-cyan-600/18 border-cyan-400/50 hover:border-cyan-300/80'
                          }`}
                        >
                          {/* Real FFmpeg-extracted Audio Waveform Canvas */}
                          <AudioWaveformCanvas
                            peaks={waveformPeaks}
                            widthPx={segVisW}
                            srcDur={srcDur}
                            offsetSec={offsetSec}
                            visTimeStart={segVisStart}
                            visTimeEnd={segVisEnd}
                            color={isExternal ? '#34d399' : '#38bdf8'}
                          />

                          {/* Clip Label + Live Offset/Trim Badge */}
                          {segVisW >= 42 && (
                            <div className="pointer-events-none relative z-10 h-full px-2.5 flex items-center justify-between gap-2 text-[10px]">
                              <span className="font-medium text-white/90 truncate drop-shadow">
                                {track.title || track.codec_name}
                              </span>
                              <div className="flex items-center gap-1 shrink-0 font-mono-num">
                                {dragBadge && seg.isFirst ? (
                                  <span className="px-1.5 py-0.5 rounded bg-black/75 text-cyan-200 font-semibold">
                                    {dragBadge}
                                  </span>
                                ) : (
                                  <>
                                    {seg.isFirst && Math.abs(offsetSec) > 0.005 && (
                                      <span className="px-1 py-0.5 rounded bg-black/55 text-cyan-200 text-[9px]">
                                        {offsetSec > 0 ? '+' : ''}
                                        {offsetSec.toFixed(2)}s
                                      </span>
                                    )}
                                    {segVisW >= 88 && (
                                      <span className="text-[9px] text-zinc-200/80 hidden sm:inline">
                                        {formatTimecode(Math.max(0, seg.end - seg.start), false)}
                                      </span>
                                    )}
                                  </>
                                )}
                              </div>
                            </div>
                          )}

                          {/* Left Edge Trim Handle (on first segment) */}
                          {activeTool === 'select' && supportsAudioEdit && seg.isFirst && x1 >= -2 && (
                            <div
                              onPointerDown={(e) => startAudioDrag(e, track, 'trim-start')}
                              onClick={(e) => e.stopPropagation()}
                              className="absolute left-0 top-0 bottom-0 w-2 cursor-ew-resize bg-cyan-300/35 hover:bg-cyan-300/90 transition-colors z-20"
                              title={t('tl.audioTrimStartTitle')}
                            />
                          )}

                          {/* Right Edge Trim Handle (on last segment) */}
                          {activeTool === 'select' &&
                            supportsAudioEdit &&
                            seg.isLast &&
                            x2 <= trackWidth + 2 && (
                              <div
                                onPointerDown={(e) => startAudioDrag(e, track, 'trim-end')}
                                onClick={(e) => e.stopPropagation()}
                                className="absolute right-0 top-0 bottom-0 w-2 cursor-ew-resize bg-cyan-300/35 hover:bg-cyan-300/90 transition-colors z-20"
                                title={t('tl.audioTrimEndTitle')}
                              />
                            )}
                        </div>
                      );
                    })}

                    {/* Global Synced Cut Overlays (shown when audio track is linked to video cuts) */}
                    {isSynced &&
                      globalRemovedIntervals.map((rem, rIdx) => {
                        const rx1 = Math.max(0, timeToX(rem.start));
                        const rx2 = Math.min(trackWidth, timeToX(rem.end));
                        if (rx2 - rx1 <= 1) return null;
                        return (
                          <div
                            key={`sync-rem-${rIdx}`}
                            style={{ left: `${rx1}px`, width: `${rx2 - rx1}px` }}
                            className="pointer-events-none absolute top-1 bottom-1 bg-rose-500/30 border-x border-rose-400/50 z-10"
                          />
                        );
                      })}

                    {/* Per-Track Independent Cut Overlays (removable with ×) */}
                    {cutList.map((c) => {
                      const cx1 = Math.max(0, timeToX(c.start));
                      const cx2 = Math.min(trackWidth, timeToX(c.end));
                      if (cx2 - cx1 <= 1) return null;
                      return (
                        <div
                          key={c.id}
                          style={{
                            left: `${cx1}px`,
                            width: `${cx2 - cx1}px`,
                            backgroundImage:
                              'repeating-linear-gradient(-45deg, rgba(245,158,11,0.38) 0px, rgba(245,158,11,0.38) 4px, rgba(244,63,94,0.28) 4px, rgba(244,63,94,0.28) 8px)',
                          }}
                          className="group/cut absolute top-1 bottom-1 border border-amber-400/75 rounded-sm z-20 flex items-center justify-center"
                          title={t('tl.audioCutOverlayTitle', {
                            a: formatTimecode(c.start, true),
                            b: formatTimecode(c.end, true),
                          })}
                        >
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              onRemoveAudioTrackCut(track.id, c.id);
                            }}
                            className="opacity-0 group-hover/cut:opacity-100 w-4 h-4 rounded-full bg-black/80 hover:bg-rose-500 text-white flex items-center justify-center cursor-pointer transition-opacity"
                            title={t('tl.audioRemoveCutTitle')}
                          >
                            <X className="w-2.5 h-2.5" />
                          </button>
                        </div>
                      );
                    })}
                  </div>
                </div>
              );
            })}

          {/* M1..Mn — Mixed Audio Track Preview Lanes */}
          {duration > 0 &&
            mixedTracks.map((mix, mIdx) => {
              const isPreviewingMix = mix.enabled && activePreviewMixId === mix.id;
              const x1 = Math.max(0, timeToX(0));
              const x2 = Math.min(trackWidth, timeToX(duration));
              const w = Math.max(0, x2 - x1);
              // Combine source track waveforms into a mixed envelope when available
              const srcTrackIds = mix.source_track_ids?.length
                ? mix.source_track_ids
                : audioTracks
                    .filter(
                      (tr) =>
                        tr.source_kind === 'internal' &&
                        mix.source_audio_indices.includes(tr.audio_index)
                    )
                    .map((tr) => tr.id);
              const srcWaveforms = srcTrackIds
                .map((sid) => audioTracks.find((tr) => tr.id === sid))
                .filter((tr): tr is EditableAudioTrack => Boolean(tr))
                .map((tr) =>
                  audioWaveforms[
                    tr.source_kind === 'external'
                      ? `${tr.file_path || ''}#0`
                      : `${mediaFilePath}#${tr.audio_index}`
                  ]
                )
                .filter((wf): wf is number[] => Boolean(wf && wf.length > 0));
              const combinedPeaks =
                srcWaveforms.length > 0
                  ? srcWaveforms[0].map((_, i) =>
                      Math.min(
                        1,
                        srcWaveforms.reduce((acc, wf) => Math.max(acc, wf[i] || 0), 0)
                      )
                    )
                  : undefined;
              const mixVisStart =
                usableWidth > 0
                  ? clampedViewStart + ((x1 - PAD_X) / usableWidth) * viewDuration
                  : 0;
              const mixVisEnd =
                usableWidth > 0
                  ? clampedViewStart + ((x2 - PAD_X) / usableWidth) * viewDuration
                  : duration;

              return (
                <div
                  key={mix.id}
                  className={`flex h-[32px] border-b border-white/[0.05] transition-opacity ${
                    mix.enabled ? '' : 'opacity-45'
                  }`}
                >
                  <div
                    style={{ width: `${TRACK_HEADER_W}px` }}
                    className={`shrink-0 px-2 border-r border-white/[0.07] flex items-center justify-between gap-1 ${
                      isPreviewingMix ? 'bg-violet-500/[0.14]' : 'bg-[#0e101c]'
                    }`}
                  >
                    <div className="flex items-center gap-1 min-w-0">
                      <span className="px-1 rounded bg-violet-500/25 text-[9px] font-mono-num font-bold text-violet-300 shrink-0">
                        M{mIdx + 1}
                      </span>
                      <Layers className="w-3 h-3 text-violet-400 shrink-0" />
                      <span className="text-[10px] font-medium text-violet-100 truncate">
                        {mix.title}
                      </span>
                    </div>
                    <button
                      type="button"
                      onClick={() => onPreviewMixedTrack(mix)}
                      className={`h-4 px-1 rounded flex items-center justify-center shrink-0 transition-colors cursor-pointer ${
                        isPreviewingMix
                          ? 'bg-violet-400 text-slate-950'
                          : 'bg-white/[0.06] hover:bg-violet-500/30 text-zinc-400 hover:text-violet-100'
                      }`}
                      title={t('audio.previewMixTitle')}
                    >
                      <Headphones className="w-2.5 h-2.5" />
                    </button>
                  </div>

                  <div
                    className="flex-1 min-w-0 relative overflow-hidden bg-[#0a0c16]"
                    onMouseMove={handleTrackSurfaceHover}
                    onClick={handleTrackSurfaceBackgroundClick}
                  >
                    {w > 1 && (
                      <div
                        style={{ left: `${x1}px`, width: `${w}px` }}
                        className={`absolute top-1 bottom-1 rounded-md border overflow-hidden flex items-center px-2.5 text-[10px] ${
                          isPreviewingMix
                            ? 'bg-gradient-to-r from-violet-500/35 to-cyan-500/25 border-violet-400/70 text-violet-100'
                            : 'bg-gradient-to-r from-violet-500/20 to-cyan-500/15 border-violet-400/35 text-violet-200/85'
                        }`}
                      >
                        <AudioWaveformCanvas
                          peaks={combinedPeaks}
                          widthPx={w}
                          srcDur={duration}
                          offsetSec={0}
                          visTimeStart={mixVisStart}
                          visTimeEnd={mixVisEnd}
                          color="#c084fc"
                        />
                        <Volume2 className="relative z-10 w-3 h-3 mr-1.5 text-violet-300 shrink-0" />
                        <span className="relative z-10 truncate drop-shadow">{mix.title}</span>
                      </div>
                    )}
                    {globalRemovedIntervals.map((rem, rIdx) => {
                      const rx1 = Math.max(0, timeToX(rem.start));
                      const rx2 = Math.min(trackWidth, timeToX(rem.end));
                      if (rx2 - rx1 <= 1) return null;
                      return (
                        <div
                          key={`mix-rem-${rIdx}`}
                          style={{ left: `${rx1}px`, width: `${rx2 - rx1}px` }}
                          className="pointer-events-none absolute top-1 bottom-1 bg-rose-500/30 border-x border-rose-400/50 z-10"
                        />
                      );
                    })}
                  </div>
                </div>
              );
            })}

          {/* Dynamic Object Mosaic FX Lane (v2.0 — supports left/right edge trimming, no whole-clip shift) */}
          {duration > 0 && mosaicTracks.length > 0 && (() => {
            const selMosaic =
              mosaicTracks.find((m) => m.id === selectedMosaicId) ??
              (mosaicTracks.length === 1 ? mosaicTracks[0] : null);
            const selKfs = selMosaic?.keyframes || [];
            const selKfStart = selKfs.length > 0 ? selKfs[0].time : null;
            const selKfEnd = selKfs.length > 0 ? selKfs[selKfs.length - 1].time : null;
            const selCanResetTrim = Boolean(
              selMosaic &&
                onUpdateMosaicTrackTimeline &&
                selKfStart !== null &&
                selKfEnd !== null &&
                (Math.abs(selMosaic.startTime - selKfStart) > 0.05 ||
                  Math.abs(selMosaic.endTime - selKfEnd) > 0.05)
            );

            return (
              <div className="flex h-[36px] border-t border-white/[0.06] bg-[#0e0c14]">
                <div
                  style={{ width: `${TRACK_HEADER_W}px` }}
                  className="shrink-0 px-2.5 flex items-center justify-between gap-1.5 border-r border-white/[0.07] bg-[#120f1c]"
                >
                  <div className="flex items-center gap-1.5 min-w-0">
                    <span className="px-1 py-0.5 rounded bg-amber-500/20 text-amber-300 text-[9px] font-bold font-mono shrink-0">
                      FX
                    </span>
                    <ScanSearch className="w-3 h-3 text-amber-400 shrink-0" />
                    <span className="text-[10px] font-medium text-amber-200/90 truncate">
                      {t('mosaic.timelineLane')}
                    </span>
                  </div>
                  <div className="flex items-center gap-1 shrink-0">
                    {selCanResetTrim && selMosaic && selKfStart !== null && selKfEnd !== null && (
                      <button
                        type="button"
                        onClick={() =>
                          onUpdateMosaicTrackTimeline?.(
                            selMosaic.id,
                            {
                              startTime: Math.round(selKfStart * 100) / 100,
                              endTime: Math.round(selKfEnd * 100) / 100,
                            },
                            false
                          )
                        }
                        className="h-4 px-1 rounded bg-white/[0.05] hover:bg-amber-500/25 text-zinc-400 hover:text-amber-200 flex items-center cursor-pointer transition-colors"
                        title={t('tl.mosaicResetTrimTitle')}
                      >
                        <RotateCcw className="w-2.5 h-2.5" />
                      </button>
                    )}
                    <span className="text-[9px] font-mono text-zinc-500 shrink-0">
                      {mosaicTracks.filter((m) => m.enabled).length}
                    </span>
                  </div>
                </div>

                <div
                  style={activeTool === 'razor' ? RAZOR_CURSOR_STYLE : undefined}
                  className="flex-1 min-w-0 relative overflow-hidden bg-[#0c0a12]"
                  onMouseMove={handleTrackSurfaceHover}
                  onClick={handleTrackSurfaceBackgroundClick}
                >
                  {mosaicTracks.map((mt) => {
                    const rawX1 = timeToX(mt.startTime);
                    const rawX2 = timeToX(mt.endTime);
                    if (rawX2 < -6 || rawX1 > trackWidth + 6) return null;
                    const mx1 = Math.max(0, rawX1);
                    const mx2 = Math.min(trackWidth, rawX2);
                    const mw = Math.max(14, mx2 - mx1);
                    const isSel = selectedMosaicId === mt.id;
                    const isDraggingThis = activeMosaicDrag?.trackId === mt.id;
                    const isDraggingStart =
                      isDraggingThis && activeMosaicDrag?.mode === 'trim-start';
                    const isDraggingEnd =
                      isDraggingThis && activeMosaicDrag?.mode === 'trim-end';
                    const isNarrow = mw < 28;

                    return (
                      <div
                        key={mt.id}
                        style={{ left: `${mx1}px`, width: `${mw}px` }}
                        className={`group/mosaic absolute top-1 bottom-1 select-none ${
                          isDraggingThis ? 'z-30' : isSel ? 'z-20' : 'z-10'
                        }`}
                      >
                        {/* Clickable clip body (select + seek to start; intentionally no whole-clip move) */}
                        <div
                          role="button"
                          tabIndex={0}
                          style={activeTool === 'razor' ? RAZOR_CURSOR_STYLE : undefined}
                          onClick={(e) => {
                            e.stopPropagation();
                            if (mosaicJustDraggedRef.current) return;
                            if (activeTool === 'razor') {
                              const lane = e.currentTarget.parentElement?.parentElement;
                              if (lane) triggerRazorAtClientX(e.clientX, lane);
                              return;
                            }
                            onSelectItem({ kind: 'mosaic', trackId: mt.id });
                            onSelectMosaicTrack?.(mt.id, true);
                          }}
                          onKeyDown={(e) => {
                            if (e.key === 'Enter' || e.key === ' ') {
                              e.preventDefault();
                              onSelectItem({ kind: 'mosaic', trackId: mt.id });
                              onSelectMosaicTrack?.(mt.id, true);
                            }
                          }}
                          title={`${mt.name} (${formatTimecode(mt.startTime, false)} → ${formatTimecode(mt.endTime, false)})`}
                          className={`absolute inset-0 rounded-md border px-2 flex items-center justify-between gap-1 text-[10px] font-medium overflow-hidden transition-colors ${
                            activeTool === 'razor' ? '' : 'cursor-pointer'
                          } ${
                            !mt.enabled
                              ? 'bg-zinc-700/30 border-zinc-600/40 text-zinc-500 opacity-50'
                              : isSel ||
                                isDraggingThis ||
                                (selectedItem?.kind === 'mosaic' && selectedItem.trackId === mt.id)
                              ? 'bg-amber-500/35 border-amber-300 ring-1 ring-amber-300/70 text-amber-50 shadow-[0_0_10px_rgba(251,191,36,0.35)]'
                              : 'bg-amber-500/20 hover:bg-amber-500/30 border-amber-400/50 text-amber-200'
                          }`}
                        >
                          <span className="truncate pointer-events-none">{mt.name}</span>
                          {mw >= 92 && (
                            <span className="text-[9px] font-mono-num text-amber-100/75 shrink-0 pointer-events-none">
                              {formatTimecode(Math.max(0, mt.endTime - mt.startTime), false)}
                            </span>
                          )}
                        </div>

                        {/* Left Edge Trim Handle */}
                        {activeTool === 'select' && onUpdateMosaicTrackTimeline && rawX1 >= -2 && (
                          <div
                            onPointerDown={(e) => startMosaicTrimDrag(e, mt, 'trim-start')}
                            onClick={(e) => e.stopPropagation()}
                            title={t('tl.mosaicTrimStartTitle')}
                            className={`absolute top-0 bottom-0 cursor-ew-resize z-20 flex items-stretch justify-start transition-colors ${
                              isNarrow
                                ? '-left-[4px] w-[7px]'
                                : 'left-0 w-2 rounded-l-md'
                            } ${
                              isDraggingStart
                                ? 'bg-amber-200/95'
                                : isNarrow
                                ? 'hover:bg-amber-300/30'
                                : 'bg-amber-300/40 hover:bg-amber-200/90'
                            }`}
                          >
                            {isNarrow && (
                              <span
                                className={`ml-[3px] w-[3px] rounded-l-md transition-colors ${
                                  isDraggingStart
                                    ? 'bg-amber-200'
                                    : 'bg-amber-300/60 group-hover/mosaic:bg-amber-200'
                                }`}
                              />
                            )}
                          </div>
                        )}

                        {/* Right Edge Trim Handle */}
                        {activeTool === 'select' &&
                          onUpdateMosaicTrackTimeline &&
                          rawX2 <= trackWidth + 2 && (
                          <div
                            onPointerDown={(e) => startMosaicTrimDrag(e, mt, 'trim-end')}
                            onClick={(e) => e.stopPropagation()}
                            title={t('tl.mosaicTrimEndTitle')}
                            className={`absolute top-0 bottom-0 cursor-ew-resize z-20 flex items-stretch justify-end transition-colors ${
                              isNarrow
                                ? '-right-[4px] w-[7px]'
                                : 'right-0 w-2 rounded-r-md'
                            } ${
                              isDraggingEnd
                                ? 'bg-amber-200/95'
                                : isNarrow
                                ? 'hover:bg-amber-300/30'
                                : 'bg-amber-300/40 hover:bg-amber-200/90'
                            }`}
                          >
                            {isNarrow && (
                              <span
                                className={`mr-[3px] w-[3px] rounded-r-md transition-colors ${
                                  isDraggingEnd
                                    ? 'bg-amber-200'
                                    : 'bg-amber-300/60 group-hover/mosaic:bg-amber-200'
                                }`}
                              />
                            )}
                          </div>
                        )}
                      </div>
                    );
                  })}

                  {/* Floating Live Trim Timecode Pill (always legible even on narrow clips) */}
                  {activeMosaicDrag && (() => {
                    const edgeX = timeToX(activeMosaicDrag.edgeTime);
                    const badgeW = 104;
                    const preferredX =
                      activeMosaicDrag.mode === 'trim-start'
                        ? edgeX - badgeW - 8 >= 4
                          ? edgeX - badgeW - 8
                          : edgeX + 8
                        : edgeX + 8 + badgeW <= trackWidth - 4
                        ? edgeX + 8
                        : edgeX - badgeW - 8;
                    const clampedLeft = Math.max(
                      4,
                      Math.min(Math.max(4, trackWidth - badgeW - 4), preferredX)
                    );
                    return (
                      <div
                        style={{ left: `${clampedLeft}px` }}
                        className="pointer-events-none absolute top-1/2 -translate-y-1/2 z-30 px-1.5 py-0.5 rounded bg-black/85 border border-amber-400/60 text-amber-200 font-mono-num text-[10px] font-semibold shadow-lg whitespace-nowrap"
                      >
                        {activeMosaicDrag.label}
                      </div>
                    );
                  })()}
                </div>
              </div>
            );
          })()}
        </div>

        {/* Continuous Full-Height Playhead & Hover/Skimmer Overlay spanning Ruler + Video + All Audio/Mix Tracks */}
        {duration > 0 && (
          <div
            style={{ left: `${TRACK_HEADER_W}px` }}
            className="pointer-events-none absolute top-0 bottom-0 right-0 z-30 overflow-hidden"
          >
            {/* Hover / Skimmer / Razor Full-Height Needle */}
            {hoverTime !== null && hoverX >= 0 && hoverX <= trackWidth && (
              activeTool === 'razor' ? (
                <>
                  <div
                    style={{ left: `${hoverX - 1}px` }}
                    className="absolute top-[22px] bottom-0 w-[2px] bg-rose-400 shadow-[0_0_10px_rgba(244,63,94,0.85)]"
                  />
                  <div
                    style={{ left: `${Math.max(2, Math.min(trackWidth - 78, hoverX - 36))}px` }}
                    className="absolute top-[2px] px-1.5 py-0.5 rounded bg-rose-500 text-white font-mono-num text-[9px] font-bold shadow-lg whitespace-nowrap flex items-center gap-0.5"
                  >
                    <Scissors className="w-2.5 h-2.5" />
                    <span>{formatTimecode(hoverTime, true)}</span>
                  </div>
                </>
              ) : skimmingEnabled ? (
                <>
                  <div
                    style={{ left: `${hoverX - 1}px` }}
                    className="absolute top-0 bottom-0 w-[2px] bg-orange-400"
                  />
                  <div
                    style={{ left: `${hoverX - 5}px` }}
                    className="absolute top-0 w-0 h-0 border-l-[5px] border-r-[5px] border-t-[8px] border-l-transparent border-r-transparent border-t-orange-500"
                  />
                </>
              ) : (
                <div
                  style={{ left: `${hoverX}px` }}
                  className="absolute top-[22px] bottom-0 border-l border-dashed border-white/30"
                />
              )
            )}

            {/* Playhead Needle */}
            {playheadX >= -2 && playheadX <= trackWidth + 2 && (
              <>
                <div
                  style={{ left: `${playheadX - 1}px` }}
                  className="absolute top-0 bottom-0 w-[2px] bg-white shadow-[0_0_6px_rgba(34,211,238,0.8)]"
                />
                <div
                  style={{ left: `${playheadX - 6}px` }}
                  className="absolute top-0 w-0 h-0 border-l-[6px] border-r-[6px] border-t-[9px] border-l-transparent border-r-transparent border-t-cyan-400"
                />
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
};
