import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Check,
  Crosshair,
  Loader2,
  Play,
  RefreshCw,
  ScanSearch,
  SquareDashedMousePointer,
  X,
} from 'lucide-react';
import type {
  CapturedFrame,
  DetectedObject,
  MosaicShape,
  MosaicStyle,
  NormalizedBox,
} from '../types/media';
import { useI18n } from '../i18n';

export type MosaicOverlayMode = 'detect' | 'draw' | 'adjust';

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
  previewStyle: MosaicPreviewStyle;
  onStartTrack: (box: NormalizedBox, pickedObject: DetectedObject | null) => void;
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

export const MosaicViewportOverlay: React.FC<MosaicViewportOverlayProps> = ({
  mode,
  frame,
  detectedObjects,
  isDetecting,
  isTracking,
  trackingMessage,
  initialBox,
  previewStyle,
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

  useEffect(() => {
    setBox(initialBox);
    setPickedObj(null);
  }, [initialBox, mode]);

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

  // Render crisp frame + REAL WYSIWYG mosaic preview (pixelate / blur / solid + ellipse / feather) onto Canvas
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

    ctx.save();
    ctx.beginPath();
    if (previewStyle.shape === 'ellipse') {
      ctx.ellipse(bx + bw * 0.5, by + bh * 0.5, bw * 0.5, bh * 0.5, 0, 0, Math.PI * 2);
    } else {
      ctx.rect(bx, by, bw, bh);
    }
    ctx.clip();

    const featherPx = Math.round(
      (previewStyle.feather / 100) * Math.min(bw, bh) * 0.16
    );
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
      // True pixelation via downscale-upscale with imageSmoothingEnabled = false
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
  }, [imgLoaded, videoRect.width, videoRect.height, box, previewStyle]);

  // Convert pointer event into normalized [0..1] coordinates inside the fitted video frame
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

  // Global pointer drag handling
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
    if (isDetecting) return t('mosaic.detecting');
    if (mode === 'detect') {
      return detectedObjects.length > 0
        ? t('mosaic.overlayDetectHint')
        : t('mosaic.overlayDetectEmpty');
    }
    if (mode === 'adjust') return t('mosaic.overlayAdjustHint');
    return t('mosaic.overlayDrawHint');
  }, [isDetecting, mode, detectedObjects.length, t]);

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

  return (
    <div
      className="absolute inset-0 z-30 bg-black flex flex-col select-none"
      onClick={(e) => e.stopPropagation()}
    >
      {/* Top interactive instruction bar */}
      <div className="shrink-0 h-10 px-3.5 bg-zinc-950/90 border-b border-white/[0.08] flex items-center justify-between gap-3">
        <div className="flex items-center gap-2 min-w-0">
          {mode === 'detect' ? (
            <ScanSearch className="w-4 h-4 text-cyan-400 shrink-0" />
          ) : mode === 'adjust' ? (
            <Crosshair className="w-4 h-4 text-amber-400 shrink-0" />
          ) : (
            <SquareDashedMousePointer className="w-4 h-4 text-emerald-400 shrink-0" />
          )}
          <span className="text-[11px] text-zinc-200 truncate">{hintText}</span>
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
        onPointerDown={(e) => {
          if (e.button !== 0 || isTracking) return;
          const { nx, ny } = toNorm(e.clientX, e.clientY);
          setDrag({ kind: 'draw', startX: nx, startY: ny });
        }}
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
          <canvas
            ref={canvasRef}
            className="w-full h-full block pointer-events-none"
          />

          {/* AI Detected Object Candidate Boxes */}
          {mode === 'detect' &&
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
                    if (isTracking) return;
                    setPickedObj(obj);
                    setBox({ x: obj.x, y: obj.y, w: obj.w, h: obj.h });
                  }}
                  onMouseEnter={() => setHoveredObjId(obj.id)}
                  onMouseLeave={() => setHoveredObjId(null)}
                  style={{
                    left: `${obj.x * 100}%`,
                    top: `${obj.y * 100}%`,
                    width: `${obj.w * 100}%`,
                    height: `${obj.h * 100}%`,
                  }}
                  className={`absolute transition-all cursor-pointer ${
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

          {/* Active Editable Selection Box with 8 Resize Handles */}
          {box && (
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

          {/* Detecting Spinner Overlay */}
          {isDetecting && (
            <div className="absolute inset-0 z-40 bg-black/45 backdrop-blur-[1px] flex items-center justify-center">
              <div className="px-4 py-2.5 rounded-xl bg-zinc-950/90 border border-cyan-400/35 flex items-center gap-2.5 shadow-2xl">
                <Loader2 className="w-4 h-4 text-cyan-400 animate-spin" />
                <span className="text-xs font-medium text-cyan-200">{t('mosaic.detecting')}</span>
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
        <div className="text-[11px] text-zinc-400 truncate">
          {pickedObj ? (
            <span className="text-cyan-300 font-medium">
              {locale === 'zh' ? pickedObj.labelZh : pickedObj.label} ·{' '}
              {Math.round(pickedObj.confidence * 100)}%
            </span>
          ) : box ? (
            <span className="text-emerald-300 font-mono">
              {Math.round(box.w * frame.width)}×{Math.round(box.h * frame.height)} px
            </span>
          ) : (
            <span>{t('mosaic.overlayDrawHint')}</span>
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
              disabled={!box || isDetecting || isTracking}
              onClick={() => box && onStartTrack(box, pickedObj)}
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
