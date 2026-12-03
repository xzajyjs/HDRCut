import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Check,
  Crosshair,
  Loader2,
  MousePointerClick,
  Play,
  RefreshCw,
  RotateCcw,
  ScanSearch,
  Search,
  SquareDashedMousePointer,
  Trash2,
  X,
} from 'lucide-react';
import type {
  CapturedFrame,
  DetectedObject,
  MosaicShape,
  MosaicStyle,
  NormalizedBox,
  PromptPoint,
  SegmentPreviewResult,
} from '../types/media';
import { useI18n } from '../i18n';

export type MosaicOverlayMode = 'click' | 'text' | 'detect' | 'draw' | 'adjust';

export interface MosaicPreviewStyle {
  style: MosaicStyle;
  shape: MosaicShape;
  intensity: number;
  feather: number;
  padding: number;
  solidColor: string;
}

interface MosaicViewportOverlayProps {
  mode: MosaicOverlayMode;
  frame: CapturedFrame;
  detectedObjects: DetectedObject[];
  isDetecting: boolean;
  isTracking: boolean;
  trackingMessage?: string;
  initialBox: NormalizedBox | null;
  initialTextQuery?: string;
  sam2Ready?: boolean;
  previewStyle: MosaicPreviewStyle;
  onSam2Segment?: (
    points: PromptPoint[],
    boxOpt: NormalizedBox | null
  ) => Promise<SegmentPreviewResult | null>;
  onRunTextSearch?: (query: string) => void;
  onStartTrack: (
    box: NormalizedBox,
    pickedObject: DetectedObject | null,
    promptPoints?: PromptPoint[]
  ) => void;
  onSaveAnchorOnly?: (box: NormalizedBox) => void;
  onRetrackForward?: (box: NormalizedBox) => void;
  onCancelTracking: () => void;
  onClose: () => void;
}

type DragAction =
  | { kind: 'draw'; startX: number; startY: number }
  | { kind: 'move'; startX: number; startY: number; orig: NormalizedBox }
  | { kind: 'resize'; handle: string; startX: number; startY: number; orig: NormalizedBox };

function clampBox(b: NormalizedBox): NormalizedBox {
  const w = Math.max(0.015, Math.min(1, b.w));
  const h = Math.max(0.015, Math.min(1, b.h));
  const x = Math.max(0, Math.min(1 - w, b.x));
  const y = Math.max(0, Math.min(1 - h, b.y));
  return { x, y, w, h };
}

function expandBox(b: NormalizedBox, paddingPct: number): NormalizedBox {
  const scale = Math.max(0.5, Math.min(2.5, 1 + paddingPct / 100));
  const cx = b.x + b.w * 0.5;
  const cy = b.y + b.h * 0.5;
  const nw = Math.max(0.01, Math.min(1, b.w * scale));
  const nh = Math.max(0.01, Math.min(1, b.h * scale));
  return {
    x: Math.max(0, Math.min(1 - nw, cx - nw * 0.5)),
    y: Math.max(0, Math.min(1 - nh, cy - nh * 0.5)),
    w: nw,
    h: nh,
  };
}

/** Decode LSB-first base64 bitpacked mask (`w × h`) into an offscreen HTMLCanvasElement alpha mask. */
function decodeMaskToCanvas(
  bitsB64: string,
  mw: number,
  mh: number,
  tintRgba?: [number, number, number, number]
): HTMLCanvasElement | null {
  try {
    const bin = atob(bitsB64);
    const total = mw * mh;
    if (bin.length < Math.ceil(total / 8)) return null;
    const c = document.createElement('canvas');
    c.width = mw;
    c.height = mh;
    const ctx = c.getContext('2d');
    if (!ctx) return null;
    const imgData = ctx.createImageData(mw, mh);
    const data = imgData.data;
    const [r, g, b, a] = tintRgba ?? [255, 255, 255, 255];
    for (let i = 0; i < total; i++) {
      const byte = bin.charCodeAt(i >> 3);
      if ((byte & (1 << (i & 7))) !== 0) {
        const p = i * 4;
        data[p] = r;
        data[p + 1] = g;
        data[p + 2] = b;
        data[p + 3] = a;
      }
    }
    ctx.putImageData(imgData, 0, 0);
    return c;
  } catch {
    return null;
  }
}

export const MosaicViewportOverlay: React.FC<MosaicViewportOverlayProps> = ({
  mode,
  frame,
  detectedObjects,
  isDetecting,
  isTracking,
  trackingMessage,
  initialBox,
  initialTextQuery = '',
  sam2Ready = false,
  previewStyle,
  onSam2Segment,
  onRunTextSearch,
  onStartTrack,
  onSaveAnchorOnly,
  onRetrackForward,
  onCancelTracking,
  onClose,
}) => {
  const { t, locale } = useI18n();
  const stageRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const imgRef = useRef<HTMLImageElement | null>(null);

  const [imgLoaded, setImgLoaded] = useState(false);
  const [box, setBox] = useState<NormalizedBox | null>(initialBox);
  const [pickedObj, setPickedObj] = useState<DetectedObject | null>(null);
  const [hoveredObjId, setHoveredObjId] = useState<number | null>(null);
  const [drag, setDrag] = useState<DragAction | null>(null);
  const [stageSize, setStageSize] = useState({ w: 800, h: 450 });

  // SAM 2.1 Click-to-Segment interactive state
  const [promptPoints, setPromptPoints] = useState<PromptPoint[]>([]);
  const [segPreview, setSegPreview] = useState<SegmentPreviewResult | null>(null);
  const [isSegmenting, setIsSegmenting] = useState(false);
  const [localTextQuery, setLocalTextQuery] = useState(initialTextQuery);

  useEffect(() => {
    setBox(initialBox);
    setPickedObj(null);
    setPromptPoints([]);
    setSegPreview(null);
  }, [initialBox, mode]);

  useEffect(() => {
    setLocalTextQuery(initialTextQuery);
  }, [initialTextQuery]);

  // Load captured frame image into memory
  useEffect(() => {
    setImgLoaded(false);
    const img = new Image();
    img.onload = () => {
      imgRef.current = img;
      setImgLoaded(true);
    };
    img.src = frame.imageDataUrl;
  }, [frame.imageDataUrl]);

  // Measure container to compute exact aspect-fitted video rect
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const update = () => {
      const r = el.getBoundingClientRect();
      setStageSize({ w: Math.max(1, r.width), h: Math.max(1, r.height) });
    };
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const videoRect = useMemo(() => {
    const fw = Math.max(1, frame.width);
    const fh = Math.max(1, frame.height);
    const scale = Math.min(stageSize.w / fw, stageSize.h / fh);
    const dw = fw * scale;
    const dh = fh * scale;
    return {
      left: (stageSize.w - dw) * 0.5,
      top: (stageSize.h - dh) * 0.5,
      width: dw,
      height: dh,
    };
  }, [frame.width, frame.height, stageSize.w, stageSize.h]);

  const maskCanvas = useMemo(() => {
    if (!segPreview?.maskBits) return null;
    return decodeMaskToCanvas(segPreview.maskBits, segPreview.maskW, segPreview.maskH);
  }, [segPreview]);

  const maskTintCanvas = useMemo(() => {
    if (!segPreview?.maskBits) return null;
    return decodeMaskToCanvas(
      segPreview.maskBits,
      segPreview.maskW,
      segPreview.maskH,
      [34, 211, 238, 105]
    );
  }, [segPreview]);

  // Render crisp frame + REAL WYSIWYG mosaic preview (including pixel-accurate SAM 2.1 silhouette!)
  useEffect(() => {
    const canvas = canvasRef.current;
    const img = imgRef.current;
    if (!canvas || !img || !imgLoaded) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const cw = Math.max(1, Math.round(videoRect.width * dpr));
    const ch = Math.max(1, Math.round(videoRect.height * dpr));
    if (canvas.width !== cw || canvas.height !== ch) {
      canvas.width = cw;
      canvas.height = ch;
    }

    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    ctx.clearRect(0, 0, cw, ch);
    ctx.imageSmoothingEnabled = true;
    ctx.drawImage(img, 0, 0, cw, ch);

    if (!box) return;

    const padded = expandBox(box, previewStyle.padding);
    const bx = padded.x * cw;
    const by = padded.y * ch;
    const bw = Math.max(4, padded.w * cw);
    const bh = Math.max(4, padded.h * ch);

    // If SAM 2.1 pixel silhouette is available, composite the censored region clipped strictly to the silhouette!
    if (maskCanvas) {
      const fx = document.createElement('canvas');
      fx.width = cw;
      fx.height = ch;
      const fctx = fx.getContext('2d');
      if (fctx) {
        if (previewStyle.style === 'solid') {
          fctx.fillStyle = previewStyle.solidColor || '#000000';
          fctx.fillRect(bx, by, bw, bh);
        } else if (previewStyle.style === 'blur') {
          const blurPx = Math.max(
            6,
            Math.round(Math.min(cw, ch) * (0.012 + (previewStyle.intensity / 100) * 0.048))
          );
          fctx.filter = `blur(${blurPx}px)`;
          fctx.drawImage(img, 0, 0, cw, ch);
          fctx.filter = 'none';
        } else {
          const block = Math.max(
            4,
            Math.round(Math.min(cw, ch) * (0.008 + (previewStyle.intensity / 100) * 0.044))
          );
          const sw = Math.max(2, Math.round(bw / block));
          const sh = Math.max(2, Math.round(bh / block));
          const off = document.createElement('canvas');
          off.width = sw;
          off.height = sh;
          const octx = off.getContext('2d');
          if (octx) {
            octx.imageSmoothingEnabled = true;
            octx.drawImage(
              img,
              padded.x * img.naturalWidth,
              padded.y * img.naturalHeight,
              padded.w * img.naturalWidth,
              padded.h * img.naturalHeight,
              0,
              0,
              sw,
              sh
            );
            fctx.imageSmoothingEnabled = false;
            fctx.drawImage(off, 0, 0, sw, sh, bx, by, bw, bh);
            fctx.imageSmoothingEnabled = true;
          }
        }
        // Clip effect canvas by the SAM 2.1 silhouette mask
        fctx.globalCompositeOperation = 'destination-in';
        fctx.imageSmoothingEnabled = true;
        fctx.drawImage(maskCanvas, bx, by, bw, bh);
        ctx.drawImage(fx, 0, 0);

        // Draw subtle cyan silhouette tint overlay so user clearly sees exact SAM 2.1 contour
        if (maskTintCanvas) {
          ctx.save();
          ctx.imageSmoothingEnabled = true;
          ctx.drawImage(maskTintCanvas, bx, by, bw, bh);
          ctx.restore();
        }
      }
      return;
    }

    ctx.save();
    ctx.beginPath();
    if (previewStyle.shape === 'ellipse') {
      ctx.ellipse(bx + bw * 0.5, by + bh * 0.5, bw * 0.5, bh * 0.5, 0, 0, Math.PI * 2);
    } else {
      ctx.rect(bx, by, bw, bh);
    }
    ctx.clip();

    const featherPx = Math.round((previewStyle.feather / 100) * Math.min(bw, bh) * 0.16);
    if (featherPx > 0) {
      ctx.filter = `blur(${Math.min(18, featherPx)}px)`;
    }

    if (previewStyle.style === 'solid') {
      ctx.fillStyle = previewStyle.solidColor || '#000000';
      ctx.fillRect(bx - 10, by - 10, bw + 20, bh + 20);
    } else if (previewStyle.style === 'blur') {
      const blurPx = Math.max(
        6,
        Math.round(Math.min(cw, ch) * (0.012 + (previewStyle.intensity / 100) * 0.048))
      );
      ctx.filter = `blur(${blurPx}px)`;
      ctx.drawImage(img, 0, 0, cw, ch);
    } else {
      const block = Math.max(
        4,
        Math.round(Math.min(cw, ch) * (0.008 + (previewStyle.intensity / 100) * 0.044))
      );
      const sw = Math.max(2, Math.round(bw / block));
      const sh = Math.max(2, Math.round(bh / block));
      const off = document.createElement('canvas');
      off.width = sw;
      off.height = sh;
      const octx = off.getContext('2d');
      if (octx) {
        octx.imageSmoothingEnabled = true;
        octx.drawImage(
          img,
          padded.x * img.naturalWidth,
          padded.y * img.naturalHeight,
          padded.w * img.naturalWidth,
          padded.h * img.naturalHeight,
          0,
          0,
          sw,
          sh
        );
        ctx.imageSmoothingEnabled = false;
        ctx.drawImage(off, 0, 0, sw, sh, bx, by, bw, bh);
      }
    }
    ctx.restore();
  }, [imgLoaded, videoRect.width, videoRect.height, box, previewStyle, maskCanvas, maskTintCanvas]);

  const toNorm = useCallback(
    (clientX: number, clientY: number): { nx: number; ny: number } => {
      const el = stageRef.current;
      if (!el) return { nx: 0, ny: 0 };
      const r = el.getBoundingClientRect();
      const lx = clientX - r.left - videoRect.left;
      const ly = clientY - r.top - videoRect.top;
      return {
        nx: Math.max(0, Math.min(1, lx / Math.max(1, videoRect.width))),
        ny: Math.max(0, Math.min(1, ly / Math.max(1, videoRect.height))),
      };
    },
    [videoRect]
  );

  // Trigger SAM 2.1 segmentation on point click or box pick
  const triggerSam2Segment = useCallback(
    async (pts: PromptPoint[], boxOpt: NormalizedBox | null) => {
      if (!onSam2Segment) return;
      setIsSegmenting(true);
      try {
        const res = await onSam2Segment(pts, boxOpt);
        if (res) {
          setSegPreview(res);
          setBox(res.box);
        }
      } finally {
        setIsSegmenting(false);
      }
    },
    [onSam2Segment]
  );

  // Global pointer drag handling (for draw/detect/text/adjust box edits)
  useEffect(() => {
    if (!drag) return;
    const onMove = (e: PointerEvent) => {
      const { nx, ny } = toNorm(e.clientX, e.clientY);
      if (drag.kind === 'draw') {
        const x = Math.min(drag.startX, nx);
        const y = Math.min(drag.startY, ny);
        const w = Math.abs(nx - drag.startX);
        const h = Math.abs(ny - drag.startY);
        if (w > 0.008 && h > 0.008) {
          setBox(clampBox({ x, y, w, h }));
          setPickedObj(null);
          setSegPreview(null);
        }
      } else if (drag.kind === 'move') {
        const dx = nx - drag.startX;
        const dy = ny - drag.startY;
        setBox(
          clampBox({
            x: drag.orig.x + dx,
            y: drag.orig.y + dy,
            w: drag.orig.w,
            h: drag.orig.h,
          })
        );
        setSegPreview(null);
      } else if (drag.kind === 'resize') {
        const dx = nx - drag.startX;
        const dy = ny - drag.startY;
        let x1 = drag.orig.x;
        let y1 = drag.orig.y;
        let x2 = drag.orig.x + drag.orig.w;
        let y2 = drag.orig.y + drag.orig.h;
        if (drag.handle.includes('w')) x1 = Math.min(x2 - 0.02, Math.max(0, x1 + dx));
        if (drag.handle.includes('e')) x2 = Math.max(x1 + 0.02, Math.min(1, x2 + dx));
        if (drag.handle.includes('n')) y1 = Math.min(y2 - 0.02, Math.max(0, y1 + dy));
        if (drag.handle.includes('s')) y2 = Math.max(y1 + 0.02, Math.min(1, y2 + dy));
        setBox(clampBox({ x: x1, y: y1, w: x2 - x1, h: y2 - y1 }));
        setSegPreview(null);
      }
    };
    const onUp = () => setDrag(null);
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    return () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    };
  }, [drag, toNorm]);

  const hintText = useMemo(() => {
    if (isSegmenting) return t('mosaic.segmenting');
    if (isDetecting) return mode === 'text' ? t('mosaic.searchingText') : t('mosaic.detecting');
    if (mode === 'click') return t('mosaic.clickOverlayHint');
    if (mode === 'text') {
      return detectedObjects.length > 0 ? t('mosaic.textOverlayHint') : t('mosaic.textOverlayEmpty');
    }
    if (mode === 'detect') {
      return detectedObjects.length > 0
        ? t('mosaic.overlayDetectHint')
        : t('mosaic.overlayDetectEmpty');
    }
    if (mode === 'adjust') return t('mosaic.overlayAdjustHint');
    return t('mosaic.overlayDrawHint');
  }, [isSegmenting, isDetecting, mode, detectedObjects.length, t]);

  const handles = ['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w'] as const;
  const handlePosStyle = (h: (typeof handles)[number]): React.CSSProperties => {
    const top = h.includes('n') ? -5 : h.includes('s') ? 'calc(100% - 5px)' : 'calc(50% - 5px)';
    const left = h.includes('w') ? -5 : h.includes('e') ? 'calc(100% - 5px)' : 'calc(50% - 5px)';
    const cursorMap: Record<string, string> = {
      nw: 'nwse-resize',
      se: 'nwse-resize',
      ne: 'nesw-resize',
      sw: 'nesw-resize',
      n: 'ns-resize',
      s: 'ns-resize',
      e: 'ew-resize',
      w: 'ew-resize',
    };
    return { top, left, cursor: cursorMap[h] };
  };

  const handleStagePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (isTracking || isSegmenting) return;
    if (mode === 'click') {
      if (e.button !== 0 && e.button !== 2) return;
      e.preventDefault();
      const { nx, ny } = toNorm(e.clientX, e.clientY);
      const label = e.button === 2 ? 0 : 1;
      const nextPts = [...promptPoints, { x: nx, y: ny, label }];
      setPromptPoints(nextPts);
      setPickedObj(null);
      void triggerSam2Segment(nextPts, null);
      return;
    }
    if (e.button !== 0) return;
    const { nx, ny } = toNorm(e.clientX, e.clientY);
    setDrag({ kind: 'draw', startX: nx, startY: ny });
  };

  return (
    <div
      className="absolute inset-0 z-30 bg-black flex flex-col select-none"
      onClick={(e) => e.stopPropagation()}
      onContextMenu={(e) => {
        if (mode === 'click') e.preventDefault();
      }}
    >
      {/* Top interactive instruction & inline text search bar */}
      <div className="shrink-0 h-11 px-3.5 bg-zinc-950/90 border-b border-white/[0.08] flex items-center justify-between gap-3">
        <div className="flex items-center gap-2 min-w-0 flex-1">
          {mode === 'click' ? (
            <MousePointerClick className="w-4 h-4 text-cyan-400 shrink-0" />
          ) : mode === 'text' ? (
            <Search className="w-4 h-4 text-sky-400 shrink-0" />
          ) : mode === 'detect' ? (
            <ScanSearch className="w-4 h-4 text-cyan-400 shrink-0" />
          ) : mode === 'adjust' ? (
            <Crosshair className="w-4 h-4 text-amber-400 shrink-0" />
          ) : (
            <SquareDashedMousePointer className="w-4 h-4 text-emerald-400 shrink-0" />
          )}

          {mode === 'text' && onRunTextSearch ? (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                if (!isDetecting && !isTracking && localTextQuery.trim()) {
                  setBox(null);
                  setPickedObj(null);
                  setSegPreview(null);
                  onRunTextSearch(localTextQuery.trim());
                }
              }}
              className="flex items-center gap-1.5 flex-1 max-w-md"
            >
              <input
                type="text"
                autoFocus
                value={localTextQuery}
                disabled={isDetecting || isTracking}
                onChange={(e) => setLocalTextQuery(e.target.value)}
                onKeyDown={(e) => e.stopPropagation()}
                placeholder={t('mosaic.textSearchPlaceholder')}
                className="flex-1 min-w-0 h-7 px-2.5 rounded-lg bg-white/[0.07] border border-sky-400/40 focus:border-sky-300 text-xs text-white placeholder:text-zinc-500 outline-none"
              />
              <button
                type="submit"
                disabled={isDetecting || isTracking || !localTextQuery.trim()}
                className="h-7 px-3 rounded-lg bg-sky-500 hover:bg-sky-400 text-slate-950 text-[11px] font-semibold cursor-pointer disabled:opacity-40 shrink-0"
              >
                {t('mosaic.textSearchBtn')}
              </button>
            </form>
          ) : (
            <span className="text-[11px] text-zinc-200 truncate">{hintText}</span>
          )}
        </div>
        <button
          type="button"
          onClick={onClose}
          disabled={isTracking}
          className="h-7 px-2.5 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] text-zinc-300 text-[11px] font-medium flex items-center gap-1 shrink-0 transition-colors cursor-pointer disabled:opacity-40"
        >
          <X className="w-3.5 h-3.5" />
          <span>{t('mosaic.exitOverlay')}</span>
        </button>
      </div>

      {/* Interactive Video Frame Stage */}
      <div
        ref={stageRef}
        className="relative flex-1 overflow-hidden bg-black cursor-crosshair"
        onPointerDown={handleStagePointerDown}
      >
        <div
          style={{
            position: 'absolute',
            left: videoRect.left,
            top: videoRect.top,
            width: videoRect.width,
            height: videoRect.height,
          }}
        >
          <canvas ref={canvasRef} className="w-full h-full block pointer-events-none" />

          {/* AI / Text-Search Detected Candidate Boxes */}
          {(mode === 'detect' || mode === 'text') &&
            !isDetecting &&
            detectedObjects.map((obj) => {
              const isPicked = pickedObj?.id === obj.id;
              const isHover = hoveredObjId === obj.id;
              const label = locale === 'zh' ? obj.labelZh : obj.label;
              return (
                <div
                  key={obj.id}
                  onPointerDown={(e) => {
                    e.stopPropagation();
                    if (isTracking || isSegmenting) return;
                    const nextBox = { x: obj.x, y: obj.y, w: obj.w, h: obj.h };
                    setPickedObj(obj);
                    setBox(nextBox);
                    setPromptPoints([]);
                    if (sam2Ready && onSam2Segment) {
                      void triggerSam2Segment([], nextBox);
                    }
                  }}
                  onMouseEnter={() => setHoveredObjId(obj.id)}
                  onMouseLeave={() => setHoveredObjId(null)}
                  style={{
                    left: `${obj.x * 100}%`,
                    top: `${obj.y * 100}%`,
                    width: `${obj.w * 100}%`,
                    height: `${obj.h * 100}%`,
                  }}
                  className={`absolute transition-colors cursor-pointer ${
                    isPicked
                      ? 'border-2 border-cyan-400 bg-cyan-400/10 shadow-[0_0_20px_rgba(34,211,238,0.45)] z-20'
                      : isHover
                      ? 'border-2 border-amber-300 bg-amber-400/15 z-20'
                      : 'border border-cyan-300/75 bg-cyan-400/[0.06] hover:border-amber-300 z-10'
                  }`}
                >
                  <div
                    className={`absolute -top-5 left-0 px-1.5 py-0.5 rounded text-[10px] font-semibold whitespace-nowrap flex items-center gap-1 shadow ${
                      isPicked
                        ? 'bg-cyan-400 text-slate-950'
                        : isHover
                        ? 'bg-amber-400 text-slate-950'
                        : 'bg-zinc-950/85 text-cyan-200 border border-cyan-400/40'
                    }`}
                  >
                    <span>{label}</span>
                    <span className="opacity-75">{Math.round(obj.confidence * 100)}%</span>
                  </div>
                </div>
              );
            })}

          {/* SAM 2.1 Positive (+) / Negative (-) Click Markers */}
          {mode === 'click' &&
            promptPoints.map((pt, idx) => (
              <div
                key={`pt-${idx}`}
                style={{
                  left: `${pt.x * 100}%`,
                  top: `${pt.y * 100}%`,
                }}
                className={`pointer-events-none absolute -translate-x-1/2 -translate-y-1/2 w-5 h-5 rounded-full border-2 border-white shadow-lg flex items-center justify-center text-[11px] font-bold z-40 ${
                  pt.label > 0
                    ? 'bg-emerald-500 text-white'
                    : 'bg-rose-500 text-white'
                }`}
              >
                {pt.label > 0 ? '+' : '−'}
              </div>
            ))}

          {/* Active Editable Selection Box (hidden during pure click mode so silhouette stays clean) */}
          {box && mode !== 'click' && (
            <div
              onPointerDown={(e) => {
                e.stopPropagation();
                if (e.button !== 0 || isTracking) return;
                const { nx, ny } = toNorm(e.clientX, e.clientY);
                setDrag({ kind: 'move', startX: nx, startY: ny, orig: box });
              }}
              style={{
                left: `${box.x * 100}%`,
                top: `${box.y * 100}%`,
                width: `${box.w * 100}%`,
                height: `${box.h * 100}%`,
              }}
              className="absolute z-30 border-2 border-cyan-400 shadow-[0_0_0_1px_rgba(0,0,0,0.8),0_0_22px_rgba(34,211,238,0.5)] cursor-move"
            >
              {handles.map((h) => (
                <div
                  key={h}
                  onPointerDown={(e) => {
                    e.stopPropagation();
                    if (e.button !== 0 || isTracking) return;
                    const { nx, ny } = toNorm(e.clientX, e.clientY);
                    setDrag({ kind: 'resize', handle: h, startX: nx, startY: ny, orig: box });
                  }}
                  style={handlePosStyle(h)}
                  className="absolute w-2.5 h-2.5 rounded-sm bg-white border border-cyan-500 shadow"
                />
              ))}
            </div>
          )}

          {/* Detecting / Segmenting Spinner Overlay */}
          {(isDetecting || isSegmenting) && (
            <div className="absolute inset-0 z-40 bg-black/35 backdrop-blur-[1px] flex items-center justify-center pointer-events-none">
              <div className="px-4 py-2.5 rounded-xl bg-zinc-950/90 border border-cyan-400/35 flex items-center gap-2.5 shadow-2xl">
                <Loader2 className="w-4 h-4 text-cyan-400 animate-spin" />
                <span className="text-xs font-medium text-cyan-200">
                  {isSegmenting
                    ? t('mosaic.segmenting')
                    : mode === 'text'
                    ? t('mosaic.searchingText')
                    : t('mosaic.detecting')}
                </span>
              </div>
            </div>
          )}

          {/* Live Tracking Spinner Overlay */}
          {isTracking && (
            <div className="absolute inset-0 z-40 bg-black/55 backdrop-blur-[1px] flex items-center justify-center">
              <div className="px-5 py-3.5 rounded-2xl bg-zinc-950/95 border border-cyan-400/40 flex flex-col items-center gap-2.5 shadow-2xl max-w-sm">
                <div className="flex items-center gap-2.5">
                  <Loader2 className="w-4 h-4 text-cyan-400 animate-spin" />
                  <span className="text-xs font-semibold text-white">
                    {trackingMessage || t('mosaic.tracking')}
                  </span>
                </div>
                <button
                  type="button"
                  onClick={onCancelTracking}
                  className="h-7 px-3 rounded-lg bg-rose-500/20 hover:bg-rose-500/35 border border-rose-500/40 text-rose-200 text-[11px] font-medium cursor-pointer"
                >
                  {t('mosaic.cancelTrack')}
                </button>
              </div>
            </div>
          )}
        </div>
      </div>

      {/* Bottom Action Confirmation Bar */}
      <div className="shrink-0 h-12 px-4 bg-zinc-950/95 border-t border-white/[0.08] flex items-center justify-between gap-3">
        <div className="flex items-center gap-2 text-[11px] text-zinc-400 truncate">
          {mode === 'click' && promptPoints.length > 0 && (
            <div className="flex items-center gap-1.5 shrink-0">
              <button
                type="button"
                disabled={isSegmenting || isTracking}
                onClick={() => {
                  const nextPts = promptPoints.slice(0, -1);
                  setPromptPoints(nextPts);
                  if (nextPts.length === 0) {
                    setSegPreview(null);
                    setBox(null);
                  } else {
                    void triggerSam2Segment(nextPts, null);
                  }
                }}
                className="h-7 px-2 rounded-md bg-white/[0.06] hover:bg-white/[0.12] text-zinc-200 text-[10px] flex items-center gap-1 cursor-pointer disabled:opacity-40"
              >
                <RotateCcw className="w-3 h-3" />
                <span>{t('mosaic.clickUndoPoint')}</span>
              </button>
              <button
                type="button"
                disabled={isSegmenting || isTracking}
                onClick={() => {
                  setPromptPoints([]);
                  setSegPreview(null);
                  setBox(null);
                }}
                className="h-7 px-2 rounded-md bg-white/[0.06] hover:bg-rose-500/20 text-zinc-300 hover:text-rose-200 text-[10px] flex items-center gap-1 cursor-pointer disabled:opacity-40"
              >
                <Trash2 className="w-3 h-3" />
                <span>{t('mosaic.clickClearPoints')}</span>
              </button>
            </div>
          )}
          {pickedObj ? (
            <span className="text-cyan-300 font-medium truncate">
              {locale === 'zh' ? pickedObj.labelZh : pickedObj.label} ·{' '}
              {Math.round(pickedObj.confidence * 100)}%
              {segPreview ? ` · SAM 2.1 IoU ${Math.round(segPreview.iou * 100)}%` : ''}
            </span>
          ) : segPreview && box ? (
            <span className="text-cyan-300 font-mono truncate">
              SAM 2.1 · IoU {Math.round(segPreview.iou * 100)}% ·{' '}
              {Math.round(box.w * frame.width)}×{Math.round(box.h * frame.height)} px
            </span>
          ) : box ? (
            <span className="text-emerald-300 font-mono">
              {Math.round(box.w * frame.width)}×{Math.round(box.h * frame.height)} px
            </span>
          ) : (
            <span className="truncate">{hintText}</span>
          )}
        </div>

        <div className="flex items-center gap-2 shrink-0">
          {mode === 'adjust' ? (
            <>
              <button
                type="button"
                disabled={!box || isTracking}
                onClick={() => box && onSaveAnchorOnly?.(box)}
                className="h-8 px-3.5 rounded-lg bg-white/[0.08] hover:bg-white/[0.14] border border-white/[0.12] text-zinc-100 text-xs font-medium flex items-center gap-1.5 cursor-pointer disabled:opacity-40"
              >
                <Check className="w-3.5 h-3.5 text-emerald-400" />
                <span>{t('mosaic.saveAnchorOnly')}</span>
              </button>
              <button
                type="button"
                disabled={!box || isTracking}
                onClick={() => box && onRetrackForward?.(box)}
                className="h-8 px-3.5 rounded-lg bg-cyan-500 hover:bg-cyan-400 text-slate-950 text-xs font-semibold flex items-center gap-1.5 cursor-pointer disabled:opacity-40"
              >
                <RefreshCw className="w-3.5 h-3.5" />
                <span>{t('mosaic.retrackForward')}</span>
              </button>
            </>
          ) : (
            <button
              type="button"
              disabled={!box || isDetecting || isSegmenting || isTracking}
              onClick={() =>
                box &&
                onStartTrack(
                  box,
                  pickedObj,
                  mode === 'click' && promptPoints.length > 0 ? promptPoints : undefined
                )
              }
              className="h-8 px-4 rounded-lg bg-gradient-to-r from-cyan-500 to-sky-500 hover:from-cyan-400 hover:to-sky-400 text-slate-950 text-xs font-semibold flex items-center gap-1.5 shadow-lg shadow-cyan-500/20 cursor-pointer disabled:opacity-40"
            >
              <Play className="w-3.5 h-3.5 fill-current" />
              <span>{t('mosaic.startTrack')}</span>
            </button>
          )}
        </div>
      </div>
    </div>
  );
};
