import React, { useState } from 'react';
import {
  ChevronDown,
  Cpu,
  Crosshair,
  Download,
  Eye,
  EyeOff,
  Loader2,
  MousePointerClick,
  Pencil,
  ScanSearch,
  Search,
  Settings2,
  ShieldAlert,
  SquareDashedMousePointer,
  Trash2,
  X,
} from 'lucide-react';
import type {
  AiModelId,
  AiModelProgressEvent,
  AiModelStatus,
  MosaicShape,
  MosaicStyle,
  MosaicTrack,
  TrackProgressEvent,
} from '../types/media';
import { formatTimecode } from '../utils/timecode';
import { useI18n, type TranslationKey } from '../i18n';

interface MosaicPanelProps {
  hasMedia: boolean;
  tracks: MosaicTrack[];
  selectedTrackId: string | null;
  modelStatus: AiModelStatus | null;
  activeModelId: AiModelId;
  downloadingModelId: string | null;
  modelProgress: AiModelProgressEvent | null;
  isTracking: boolean;
  trackProgress: TrackProgressEvent | null;
  trackDirection: 'bidirectional' | 'forward';
  stopOnSceneCut: boolean;
  onChangeDirection: (dir: 'bidirectional' | 'forward') => void;
  onToggleSceneCut: (val: boolean) => void;
  onSelectModel: (id: AiModelId) => void;
  onOpenModelManager: () => void;
  onQuickDownloadRecommended: () => void;
  onDownloadBundle: (bundleId: 'sam21_tiny' | 'text_search') => void;
  onCancelDownloadModels: () => void;
  onStartSam2Click: () => void;
  onStartTextSearch: (query: string) => void;
  onStartAiDetect: () => void;
  onStartManualDraw: () => void;
  onCancelTracking: () => void;
  onSelectTrack: (id: string | null) => void;
  onUpdateTrack: (id: string, patch: Partial<MosaicTrack>) => void;
  onDeleteTrack: (id: string) => void;
  onJumpToTime: (time: number) => void;
  onAdjustCurrentFrame: (trackId: string) => void;
}

const SOLID_SWATCHES = ['#000000', '#18181b', '#ffffff', '#ef4444', '#0ea5e9', '#10b981'];

export const MosaicPanel: React.FC<MosaicPanelProps> = ({
  hasMedia,
  tracks,
  selectedTrackId,
  modelStatus,
  activeModelId,
  downloadingModelId,
  modelProgress,
  isTracking,
  trackProgress,
  trackDirection,
  stopOnSceneCut,
  onChangeDirection,
  onToggleSceneCut,
  onSelectModel,
  onOpenModelManager,
  onQuickDownloadRecommended,
  onDownloadBundle,
  onCancelDownloadModels,
  onStartSam2Click,
  onStartTextSearch,
  onStartAiDetect,
  onStartManualDraw,
  onCancelTracking,
  onSelectTrack,
  onUpdateTrack,
  onDeleteTrack,
  onJumpToTime,
  onAdjustCurrentFrame,
}) => {
  const { t } = useI18n();
  const [editingCardId, setEditingCardId] = useState<string | null>(null);
  const [textQuery, setTextQuery] = useState('');

  const installedModels = (modelStatus?.models ?? []).filter((m) => m.installed);
  const sam2Ready = Boolean(modelStatus?.sam2Ready);
  const textSearchReady = Boolean(modelStatus?.textSearchReady);
  const modelsReady = Boolean(sam2Ready || (modelStatus?.trackerReady && installedModels.length > 0));
  const isDownloadingModels = Boolean(downloadingModelId);
  const selectedTrack = tracks.find((tr) => tr.id === selectedTrackId) ?? tracks[0] ?? null;
  const selectedHasMask = Boolean(selectedTrack?.keyframes.some((k) => Boolean(k.maskBits)));

  return (
    <div className="flex flex-col h-full overflow-hidden">
      {/* Top Actions & Model Tier Switcher */}
      <div className="p-3 border-b border-white/[0.06] space-y-2.5 shrink-0">
        {/* Compact Active Model Bar (always visible so users can switch/manage/delete models anytime!) */}
        <div className="p-2 rounded-xl bg-white/[0.03] border border-white/[0.08] space-y-2">
          <div className="flex items-center justify-between gap-1.5">
            <div className="flex items-center gap-1 min-w-0 flex-wrap">
              <Cpu className="w-3.5 h-3.5 text-cyan-400 shrink-0" />
              {sam2Ready ? (
                <span className="px-1.5 py-0.5 rounded bg-cyan-500/15 border border-cyan-400/35 text-[9px] font-mono font-semibold text-cyan-200 shrink-0">
                  SAM 2.1
                </span>
              ) : (
                <button
                  type="button"
                  disabled={isDownloadingModels}
                  onClick={() => onDownloadBundle('sam21_tiny')}
                  className="px-1.5 py-0.5 rounded bg-amber-500/20 hover:bg-amber-500/30 border border-amber-400/40 text-[9px] font-medium text-amber-200 cursor-pointer transition-colors shrink-0 disabled:opacity-40"
                >
                  {t('mosaic.downloadSam2')}
                </button>
              )}
              {modelStatus?.aiBackend && modelStatus.aiBackend.includes('Metal') && (
                <span
                  title="Apple Silicon Metal GPU + VideoToolbox"
                  className="px-1.5 py-0.5 rounded bg-emerald-500/15 border border-emerald-400/30 text-[9px] font-mono font-semibold text-emerald-300 shrink-0"
                >
                  Metal GPU
                </span>
              )}
            </div>
            <button
              type="button"
              onClick={onOpenModelManager}
              className="h-6 px-2 rounded-md bg-white/[0.07] hover:bg-cyan-500/20 border border-white/[0.09] hover:border-cyan-400/40 text-[10px] font-medium text-cyan-200 flex items-center gap-1 cursor-pointer transition-colors shrink-0"
            >
              <Settings2 className="w-3 h-3" />
              <span>{t('mosaic.manageModels')}</span>
            </button>
          </div>

          {installedModels.length > 0 ? (
            <div className="relative flex items-center bg-white/[0.05] hover:bg-white/[0.1] border border-white/[0.08] rounded-md h-7 w-full transition-colors">
              <Cpu className="w-3 h-3 text-cyan-400 shrink-0 ml-2 pointer-events-none" />
              <select
                value={
                  installedModels.some((m) => m.id === activeModelId)
                    ? activeModelId
                    : installedModels[0].id
                }
                onChange={(e) => onSelectModel(e.target.value as AiModelId)}
                disabled={isTracking || isDownloadingModels}
                className="appearance-none bg-transparent w-full h-full pl-1.5 pr-6 text-[11px] font-medium text-zinc-200 outline-none truncate cursor-pointer disabled:opacity-35"
              >
                {installedModels.map((m) => (
                  <option key={m.id} value={m.id} className="bg-[#111520] text-zinc-100">
                    {t(`mosaic.modelTier.${m.id}.name` as TranslationKey)}
                  </option>
                ))}
              </select>
              <ChevronDown className="w-3 h-3 text-zinc-400 pointer-events-none absolute right-2" />
            </div>
          ) : (
            <div className="space-y-2">
              <div className="flex items-start gap-1.5 text-[10px] text-amber-200/90 leading-relaxed">
                <ShieldAlert className="w-3.5 h-3.5 text-amber-400 shrink-0 mt-0.5" />
                <span>{t('mosaic.modelNotReady')}</span>
              </div>
              {isDownloadingModels ? (
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between text-[10px] text-cyan-200">
                    <span className="truncate">
                      {modelProgress?.message || t('mosaic.downloading')}
                    </span>
                    <span className="font-mono shrink-0 ml-2">
                      {Math.round(modelProgress?.percent ?? 0)}%
                    </span>
                  </div>
                  <div className="h-1.5 rounded-full bg-white/[0.08] overflow-hidden">
                    <div
                      className="h-full bg-gradient-to-r from-cyan-400 to-sky-400 transition-all duration-200"
                      style={{
                        width: `${Math.min(100, Math.max(2, modelProgress?.percent ?? 4))}%`,
                      }}
                    />
                  </div>
                  <button
                    type="button"
                    onClick={onCancelDownloadModels}
                    className="w-full h-6 rounded-md bg-white/[0.06] hover:bg-rose-500/20 text-[10px] text-zinc-300 hover:text-rose-200 cursor-pointer"
                  >
                    {t('mosaic.cancelDownload')}
                  </button>
                </div>
              ) : (
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    onClick={onQuickDownloadRecommended}
                    className="flex-1 h-7 px-2 rounded-lg bg-amber-400 hover:bg-amber-300 text-slate-950 text-[11px] font-semibold flex items-center justify-center gap-1 cursor-pointer"
                  >
                    <Download className="w-3.5 h-3.5" />
                    <span>{t('mosaic.downloadModels')}</span>
                  </button>
                  <button
                    type="button"
                    onClick={onOpenModelManager}
                    className="h-7 px-2.5 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] border border-white/[0.1] text-zinc-200 text-[10px] cursor-pointer"
                  >
                    5 档可选
                  </button>
                </div>
              )}
            </div>
          )}

          {isDownloadingModels && installedModels.length > 0 && (
            <div className="space-y-1 pt-1 border-t border-white/[0.06]">
              <div className="flex items-center justify-between text-[10px] text-cyan-200">
                <span className="truncate">{modelProgress?.message || t('mosaic.downloading')}</span>
                <span className="font-mono shrink-0 ml-1">
                  {Math.round(modelProgress?.percent ?? 0)}%
                </span>
              </div>
              <div className="h-1 rounded-full bg-white/[0.08] overflow-hidden">
                <div
                  className="h-full bg-cyan-400 transition-all duration-200"
                  style={{ width: `${Math.min(100, Math.max(2, modelProgress?.percent ?? 4))}%` }}
                />
              </div>
            </div>
          )}

          {modelProgress?.status === 'error' && (
            <p className="text-[10px] text-rose-300 leading-snug">{modelProgress.message}</p>
          )}
        </div>

        {/* Primary v2.1 Hero Action: Click-to-Track Any Object (SAM 2.1 Tiny) */}
        <button
          type="button"
          disabled={!hasMedia || isTracking || isDownloadingModels}
          onClick={onStartSam2Click}
          className="w-full h-9 px-3 rounded-xl bg-cyan-500/15 hover:bg-cyan-500/25 border border-cyan-400/45 hover:border-cyan-300/75 text-cyan-100 text-xs font-semibold flex items-center justify-center gap-1.5 transition-colors cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed"
        >
          <MousePointerClick className="w-4 h-4 text-cyan-300 shrink-0" />
          <span className="truncate">{t('mosaic.clickTrack')}</span>
        </button>

        {/* Anchor-Frame Text Semantic Search Bar (CLIP + YOLO-World v2) */}
        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (!hasMedia || isTracking || isDownloadingModels) return;
            onStartTextSearch(textQuery.trim());
          }}
          className="flex items-center gap-1.5"
        >
          <div className="flex-1 min-w-0 h-8 px-2 rounded-lg bg-zinc-950/75 border border-white/[0.1] hover:border-sky-400/40 focus-within:border-sky-400/75 flex items-center gap-1.5 transition-colors">
            <Search className="w-3.5 h-3.5 text-sky-400 shrink-0 pointer-events-none" />
            <input
              type="text"
              value={textQuery}
              disabled={!hasMedia || isTracking || isDownloadingModels}
              onChange={(e) => setTextQuery(e.target.value)}
              onKeyDown={(e) => e.stopPropagation()}
              placeholder={t('mosaic.textSearchPlaceholder')}
              className="flex-1 min-w-0 bg-transparent text-[11px] text-zinc-100 placeholder:text-zinc-500 focus:outline-none disabled:opacity-40"
            />
          </div>
          <button
            type="submit"
            disabled={!hasMedia || isTracking || isDownloadingModels}
            title={textSearchReady ? t('mosaic.textSearchLabel') : t('mosaic.downloadTextSearch')}
            className="h-8 px-2.5 rounded-lg bg-white/[0.06] hover:bg-sky-500/20 border border-white/[0.1] hover:border-sky-400/50 text-sky-200 text-[11px] font-medium shrink-0 transition-colors cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed"
          >
            {t('mosaic.textSearchBtn')}
          </button>
        </form>

        {/* Secondary Action Buttons: AI Detect & Manual Box (identical non-scaling border-highlight hover) */}
        <div className="grid grid-cols-2 gap-2">
          <button
            type="button"
            disabled={!hasMedia || isTracking || isDownloadingModels}
            onClick={onStartAiDetect}
            className="h-8 px-2.5 rounded-xl bg-white/[0.05] hover:bg-white/[0.11] border border-white/[0.1] hover:border-cyan-400/55 text-zinc-100 text-[11px] font-semibold flex items-center justify-center gap-1.5 transition-colors cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed"
          >
            <ScanSearch className="w-3.5 h-3.5 text-cyan-400 shrink-0" />
            <span className="truncate">{t('mosaic.aiDetect')}</span>
          </button>
          <button
            type="button"
            disabled={!hasMedia || isTracking || isDownloadingModels}
            onClick={onStartManualDraw}
            className="h-8 px-2.5 rounded-xl bg-white/[0.05] hover:bg-white/[0.11] border border-white/[0.1] hover:border-emerald-400/55 text-zinc-100 text-[11px] font-semibold flex items-center justify-center gap-1.5 transition-colors cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed"
          >
            <SquareDashedMousePointer className="w-3.5 h-3.5 text-emerald-400 shrink-0" />
            <span className="truncate">{t('mosaic.manualBox')}</span>
          </button>
        </div>

        {/* Tracking Direction & Scene Cut Options */}
        <div className="flex items-center justify-between gap-2 pt-0.5">
          <div className="flex rounded-lg bg-white/[0.04] p-0.5 border border-white/[0.06] flex-1">
            <button
              type="button"
              onClick={() => onChangeDirection('bidirectional')}
              title={t('mosaic.dirBidirectionalHint')}
              className={`flex-1 h-6 rounded-md text-[10px] font-medium transition-colors cursor-pointer ${
                trackDirection === 'bidirectional'
                  ? 'bg-cyan-500/25 text-cyan-200 border border-cyan-400/35'
                  : 'text-zinc-400 hover:text-zinc-200'
              }`}
            >
              {t('mosaic.dirBidirectional')}
            </button>
            <button
              type="button"
              onClick={() => onChangeDirection('forward')}
              title={t('mosaic.dirForwardHint')}
              className={`flex-1 h-6 rounded-md text-[10px] font-medium transition-colors cursor-pointer ${
                trackDirection === 'forward'
                  ? 'bg-cyan-500/25 text-cyan-200 border border-cyan-400/35'
                  : 'text-zinc-400 hover:text-zinc-200'
              }`}
            >
              {t('mosaic.dirForward')}
            </button>
          </div>
          <label className="flex items-center gap-1.5 text-[10px] text-zinc-300 cursor-pointer shrink-0 select-none">
            <input
              type="checkbox"
              checked={stopOnSceneCut}
              onChange={(e) => onToggleSceneCut(e.target.checked)}
              className="rounded accent-cyan-400"
            />
            <span>{t('mosaic.sceneCutStop')}</span>
          </label>
        </div>

        {/* Active Tracking Progress Banner */}
        {isTracking && (
          <div className="p-2 rounded-lg bg-cyan-500/10 border border-cyan-400/30 flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 min-w-0">
              <Loader2 className="w-3.5 h-3.5 text-cyan-400 animate-spin shrink-0" />
              <span className="text-[11px] text-cyan-100 truncate">
                {trackProgress?.message || t('mosaic.tracking')}
              </span>
            </div>
            <button
              type="button"
              onClick={onCancelTracking}
              className="h-6 px-2 rounded bg-rose-500/20 hover:bg-rose-500/35 text-rose-200 text-[10px] shrink-0 cursor-pointer flex items-center gap-0.5"
            >
              <X className="w-3 h-3" />
              <span>{t('mosaic.cancelTrack')}</span>
            </button>
          </div>
        )}
      </div>

      {/* Scrollable Body: Track List + Selected Track Style Editor */}
      <div className="flex-1 overflow-y-auto p-3 space-y-3">
        {tracks.length === 0 ? (
          <div className="py-10 px-3 text-center space-y-2">
            <div className="w-10 h-10 mx-auto rounded-xl bg-white/[0.04] border border-white/[0.07] flex items-center justify-center">
              <ScanSearch className="w-5 h-5 text-zinc-500" />
            </div>
            <div className="text-xs font-medium text-zinc-300">{t('mosaic.emptyTitle')}</div>
            <p className="text-[11px] text-zinc-500 leading-relaxed">{t('mosaic.emptyHint')}</p>
            {!modelsReady && (
              <button
                type="button"
                onClick={onOpenModelManager}
                className="mt-2 h-7 px-3 rounded-lg bg-white/[0.07] hover:bg-white/[0.13] border border-white/[0.1] text-[11px] text-cyan-300 cursor-pointer"
              >
                {t('mosaic.manageModels')}
              </button>
            )}
          </div>
        ) : (
          <>
            {/* Track Cards */}
            <div className="space-y-1.5">
              {tracks.map((tr) => {
                const isSel = selectedTrack?.id === tr.id;
                return (
                  <div
                    key={tr.id}
                    onClick={() => onSelectTrack(tr.id)}
                    className={`p-2 rounded-xl border transition-all cursor-pointer ${
                      isSel
                        ? 'bg-cyan-500/12 border-cyan-400/45 shadow-sm'
                        : 'bg-white/[0.025] border-white/[0.06] hover:bg-white/[0.05]'
                    } ${!tr.enabled ? 'opacity-55' : ''}`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex items-center gap-1.5 min-w-0 flex-1">
                        <span className="w-2 h-2 rounded-full bg-amber-400 shrink-0" />
                        {editingCardId === tr.id ? (
                          <input
                            type="text"
                            autoFocus
                            value={tr.name}
                            placeholder={t('mosaic.renamePlaceholder')}
                            onClick={(e) => e.stopPropagation()}
                            onChange={(e) => onUpdateTrack(tr.id, { name: e.target.value })}
                            onBlur={() => setEditingCardId(null)}
                            onKeyDown={(e) => {
                              e.stopPropagation();
                              if (e.key === 'Enter' || e.key === 'Escape') {
                                setEditingCardId(null);
                              }
                            }}
                            className="flex-1 min-w-0 h-6 px-1.5 rounded bg-zinc-950/90 border border-cyan-400/60 text-xs text-zinc-100 outline-none"
                          />
                        ) : (
                          <>
                            <span
                              onDoubleClick={(e) => {
                                e.stopPropagation();
                                setEditingCardId(tr.id);
                              }}
                              title={t('mosaic.renameTitle')}
                              className="text-xs font-medium text-zinc-100 truncate"
                            >
                              {tr.name}
                            </span>
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                onSelectTrack(tr.id);
                                setEditingCardId(tr.id);
                              }}
                              title={t('mosaic.renameTitle')}
                              className="w-5 h-5 rounded flex items-center justify-center text-zinc-500 hover:text-cyan-300 hover:bg-white/[0.08] shrink-0 cursor-pointer transition-colors"
                            >
                              <Pencil className="w-2.5 h-2.5" />
                            </button>
                          </>
                        )}
                      </div>
                      <div className="flex items-center gap-1 shrink-0">
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            onJumpToTime(tr.startTime);
                          }}
                          title={t('mosaic.jumpToStart')}
                          className="h-6 px-1.5 rounded bg-white/[0.05] hover:bg-white/[0.12] text-[10px] font-mono text-cyan-300 cursor-pointer"
                        >
                          {formatTimecode(tr.startTime, false)}→{formatTimecode(tr.endTime, false)}
                        </button>
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            onUpdateTrack(tr.id, { enabled: !tr.enabled });
                          }}
                          className="w-6 h-6 rounded flex items-center justify-center text-zinc-400 hover:text-white hover:bg-white/[0.08] cursor-pointer"
                        >
                          {tr.enabled ? <Eye className="w-3.5 h-3.5" /> : <EyeOff className="w-3.5 h-3.5" />}
                        </button>
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            onDeleteTrack(tr.id);
                          }}
                          className="w-6 h-6 rounded flex items-center justify-center text-zinc-400 hover:text-rose-400 hover:bg-rose-500/10 cursor-pointer"
                        >
                          <Trash2 className="w-3.5 h-3.5" />
                        </button>
                      </div>
                    </div>
                    <div className="mt-1 flex items-center justify-between text-[10px] text-zinc-500">
                      <span>
                        {tr.style === 'pixelate'
                          ? t('mosaic.stylePixelate')
                          : tr.style === 'blur'
                          ? t('mosaic.styleBlur')
                          : t('mosaic.styleSolid')}{' '}
                        ·{' '}
                        {tr.shape === 'contour'
                          ? t('mosaic.shapeContour')
                          : tr.shape === 'ellipse'
                          ? t('mosaic.shapeEllipse')
                          : t('mosaic.shapeRect')}
                      </span>
                      <span>{t('mosaic.keyframesCount', { n: tr.keyframes.length })}</span>
                    </div>
                  </div>
                );
              })}
            </div>

            {/* Selected Track Style & Fine-Tuning Inspector */}
            {selectedTrack && (
              <div className="p-3 rounded-xl bg-white/[0.03] border border-white/[0.07] space-y-3">
                <div className="flex items-center gap-2">
                  <div className="flex-1 min-w-0 h-7 px-2 rounded-lg bg-zinc-950/80 border border-white/[0.12] hover:border-cyan-400/45 focus-within:border-cyan-400/75 flex items-center gap-1.5 transition-colors">
                    <Pencil className="w-3 h-3 text-zinc-400 shrink-0 pointer-events-none" />
                    <input
                      type="text"
                      value={selectedTrack.name}
                      placeholder={t('mosaic.renamePlaceholder')}
                      title={t('mosaic.renameTitle')}
                      onChange={(e) => onUpdateTrack(selectedTrack.id, { name: e.target.value })}
                      onKeyDown={(e) => e.stopPropagation()}
                      className="flex-1 min-w-0 bg-transparent text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none"
                    />
                  </div>
                  <button
                    type="button"
                    disabled={isTracking}
                    onClick={() => onAdjustCurrentFrame(selectedTrack.id)}
                    className="h-7 px-2.5 rounded-lg bg-amber-500/15 hover:bg-amber-500/25 border border-amber-400/35 text-amber-200 text-[11px] font-medium flex items-center gap-1 shrink-0 cursor-pointer disabled:opacity-40"
                  >
                    <Crosshair className="w-3.5 h-3.5" />
                    <span>{t('mosaic.adjustFrame')}</span>
                  </button>
                </div>

                {/* Style Picker */}
                <div className="space-y-1">
                  <div className="text-[10px] font-medium text-zinc-400">{t('mosaic.styleLabel')}</div>
                  <div className="grid grid-cols-3 gap-1">
                    {(
                      [
                        ['pixelate', t('mosaic.stylePixelate')],
                        ['blur', t('mosaic.styleBlur')],
                        ['solid', t('mosaic.styleSolid')],
                      ] as [MosaicStyle, string][]
                    ).map(([st, lbl]) => (
                      <button
                        key={st}
                        type="button"
                        onClick={() => onUpdateTrack(selectedTrack.id, { style: st })}
                        className={`h-7 rounded-lg text-[11px] font-medium border transition-colors cursor-pointer ${
                          selectedTrack.style === st
                            ? 'bg-cyan-500/20 border-cyan-400/50 text-cyan-200'
                            : 'bg-white/[0.03] border-white/[0.07] text-zinc-400 hover:text-zinc-200'
                        }`}
                      >
                        {lbl}
                      </button>
                    ))}
                  </div>
                </div>

                {/* Shape Picker (Contour / Rect / Ellipse) */}
                <div className="space-y-1">
                  <div className="text-[10px] font-medium text-zinc-400">{t('mosaic.shapeLabel')}</div>
                  <div className="grid grid-cols-3 gap-1">
                    {(
                      [
                        ['contour', t('mosaic.shapeContour')],
                        ['rect', t('mosaic.shapeRect')],
                        ['ellipse', t('mosaic.shapeEllipse')],
                      ] as [MosaicShape, string][]
                    ).map(([sh, lbl]) => {
                      const disabledContour = sh === 'contour' && !selectedHasMask;
                      return (
                        <button
                          key={sh}
                          type="button"
                          disabled={disabledContour}
                          title={disabledContour ? t('mosaic.contourNoMaskHint') : undefined}
                          onClick={() => onUpdateTrack(selectedTrack.id, { shape: sh })}
                          className={`h-7 rounded-lg text-[11px] font-medium border transition-colors cursor-pointer disabled:opacity-35 disabled:cursor-not-allowed ${
                            selectedTrack.shape === sh
                              ? 'bg-cyan-500/20 border-cyan-400/50 text-cyan-200'
                              : 'bg-white/[0.03] border-white/[0.07] text-zinc-400 hover:text-zinc-200'
                          }`}
                        >
                          {lbl}
                        </button>
                      );
                    })}
                  </div>
                </div>

                {/* Solid Color Swatches */}
                {selectedTrack.style === 'solid' && (
                  <div className="space-y-1">
                    <div className="text-[10px] font-medium text-zinc-400">
                      {t('mosaic.solidColor')}
                    </div>
                    <div className="flex items-center gap-1.5">
                      {SOLID_SWATCHES.map((col) => (
                        <button
                          key={col}
                          type="button"
                          onClick={() => onUpdateTrack(selectedTrack.id, { solidColor: col })}
                          style={{ backgroundColor: col }}
                          className={`w-6 h-6 rounded-md border-2 cursor-pointer ${
                            selectedTrack.solidColor.toLowerCase() === col
                              ? 'border-cyan-400 scale-110'
                              : 'border-white/20'
                          }`}
                        />
                      ))}
                      <input
                        type="color"
                        value={selectedTrack.solidColor}
                        onChange={(e) =>
                          onUpdateTrack(selectedTrack.id, { solidColor: e.target.value })
                        }
                        className="w-7 h-6 rounded bg-transparent border-0 cursor-pointer ml-auto"
                      />
                    </div>
                  </div>
                )}

                {/* Intensity Slider (for pixelate / blur) */}
                {selectedTrack.style !== 'solid' && (
                  <div className="space-y-1">
                    <div className="flex items-center justify-between text-[10px] text-zinc-400">
                      <span>{t('mosaic.intensity')}</span>
                      <span className="font-mono text-zinc-200">
                        {Math.round(selectedTrack.intensity)}%
                      </span>
                    </div>
                    <input
                      type="range"
                      min={5}
                      max={100}
                      value={selectedTrack.intensity}
                      onChange={(e) =>
                        onUpdateTrack(selectedTrack.id, { intensity: Number(e.target.value) })
                      }
                      className="w-full accent-cyan-400 cursor-pointer"
                    />
                  </div>
                )}

                {/* Feather Slider */}
                <div className="space-y-1">
                  <div className="flex items-center justify-between text-[10px] text-zinc-400">
                    <span>{t('mosaic.feather')}</span>
                    <span className="font-mono text-zinc-200">
                      {Math.round(selectedTrack.feather)}%
                    </span>
                  </div>
                  <input
                    type="range"
                    min={0}
                    max={100}
                    value={selectedTrack.feather}
                    onChange={(e) =>
                      onUpdateTrack(selectedTrack.id, { feather: Number(e.target.value) })
                    }
                    className="w-full accent-cyan-400 cursor-pointer"
                  />
                </div>

                {/* Padding Expansion Slider */}
                <div className="space-y-1">
                  <div className="flex items-center justify-between text-[10px] text-zinc-400">
                    <span>{t('mosaic.padding')}</span>
                    <span className="font-mono text-zinc-200">
                      {selectedTrack.padding >= 0
                        ? `+${Math.round(selectedTrack.padding)}%`
                        : `${Math.round(selectedTrack.padding)}%`}
                    </span>
                  </div>
                  <input
                    type="range"
                    min={-20}
                    max={50}
                    value={selectedTrack.padding}
                    onChange={(e) =>
                      onUpdateTrack(selectedTrack.id, { padding: Number(e.target.value) })
                    }
                    className="w-full accent-cyan-400 cursor-pointer"
                  />
                </div>
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
};
