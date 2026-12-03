import React, { useState } from 'react';
import {
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Cpu,
  Download,
  FolderInput,
  Gauge,
  HardDrive,
  Loader2,
  MousePointerClick,
  Search,
  Sparkles,
  Trash2,
  X,
} from 'lucide-react';
import type {
  AiModelId,
  AiModelProgressEvent,
  AiModelStatus,
} from '../types/media';
import { formatBytes } from '../utils/timecode';
import { useI18n, type TranslationKey } from '../i18n';

interface AiModelManagerModalProps {
  open: boolean;
  modelStatus: AiModelStatus | null;
  activeModelId: AiModelId;
  downloadingModelId: string | null;
  modelProgress: AiModelProgressEvent | null;
  onSelectModel: (id: AiModelId) => void;
  onDownloadModel: (id: string) => void;
  onCancelDownload: () => void;
  onDeleteModel: (id: string) => void;
  onImportLocalModel: (kind: string) => void;
  onClose: () => void;
}

const RatingDots: React.FC<{ value: number; colorClass: string }> = ({ value, colorClass }) => (
  <div className="flex items-center gap-0.5">
    {[1, 2, 3, 4, 5].map((i) => (
      <span
        key={i}
        className={`w-2.5 h-1.5 rounded-sm ${i <= value ? colorClass : 'bg-white/[0.08]'}`}
      />
    ))}
  </div>
);

export const AiModelManagerModal: React.FC<AiModelManagerModalProps> = ({
  open,
  modelStatus,
  activeModelId,
  downloadingModelId,
  modelProgress,
  onSelectModel,
  onDownloadModel,
  onCancelDownload,
  onDeleteModel,
  onImportLocalModel,
  onClose,
}) => {
  const { t } = useI18n();
  const [showLegacy, setShowLegacy] = useState(false);
  if (!open) return null;

  const models = modelStatus?.models ?? [];
  const legacyInstalledBytes =
    models.filter((m) => m.installed).reduce((sum, m) => sum + m.sizeBytes, 0) +
    (modelStatus?.trackerReady ? modelStatus.trackerSizeBytes : 0);
  const isBusyDownloading = Boolean(downloadingModelId);

  return (
    <div
      className="fixed inset-0 z-50 bg-black/75 backdrop-blur-sm flex items-center justify-center p-4"
      onClick={() => {
        if (!isBusyDownloading) onClose();
      }}
    >
      <div
        className="w-full max-w-2xl rounded-2xl bg-[#111520] border border-white/[0.12] shadow-2xl shadow-black/80 overflow-hidden flex flex-col max-h-[86vh]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="px-5 py-4 border-b border-white/[0.08] flex items-start justify-between gap-3">
          <div className="flex items-start gap-3">
            <div className="w-9 h-9 rounded-xl bg-gradient-to-br from-cyan-500/20 to-amber-500/20 border border-cyan-400/30 flex items-center justify-center shrink-0 mt-0.5">
              <Cpu className="w-5 h-5 text-cyan-300" />
            </div>
            <div>
              <h3 className="text-sm font-semibold text-white">{t('mosaic.modelManagerTitle')}</h3>
              <p className="text-[11px] text-zinc-400 mt-0.5 leading-relaxed">
                {t('mosaic.modelManagerDesc')}
              </p>
            </div>
          </div>
          <button
            type="button"
            disabled={isBusyDownloading}
            onClick={onClose}
            className="w-7 h-7 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] text-zinc-400 hover:text-white flex items-center justify-center cursor-pointer disabled:opacity-40"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* v2.1 Core Engines (SAM 2.1 Tiny + Text Semantic Search) + 5-Tier YOLO11 List */}
        <div className="flex-1 overflow-y-auto p-4 space-y-2.5">
          <div className="text-[10px] font-semibold uppercase tracking-wider text-cyan-300/90 px-0.5">
            {t('mosaic.sam2SectionTitle')}
          </div>

          {/* 1. SAM 2.1 Tiny Video Memory Tracker Card */}
          {(() => {
            const installed = Boolean(modelStatus?.sam2Ready);
            const isDl = downloadingModelId === 'sam21_tiny';
            const sizeBytes = installed
              ? modelStatus?.sam2SizeBytes ?? 83_180_000
              : modelStatus?.sam2ApproxBytes ?? 83_180_000;
            return (
              <div
                className={`p-3.5 rounded-xl border transition-colors ${
                  installed
                    ? 'bg-emerald-500/[0.08] border-emerald-400/45'
                    : 'bg-cyan-500/[0.06] border-cyan-400/35'
                }`}
              >
                <div className="flex items-start justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center flex-wrap gap-2">
                      <MousePointerClick className="w-3.5 h-3.5 text-emerald-300 shrink-0" />
                      <span className="text-xs font-semibold text-white">
                        {t('mosaic.sam2Title')}
                      </span>
                      <span className="px-1.5 py-0.5 rounded bg-white/[0.07] text-[10px] font-mono text-zinc-200">
                        {formatBytes(sizeBytes)}
                      </span>
                      {installed && (
                        <span className="px-1.5 py-0.5 rounded bg-emerald-500/25 border border-emerald-400/40 text-emerald-200 text-[10px] font-semibold flex items-center gap-1">
                          <Check className="w-3 h-3" />
                          <span>{t('mosaic.inUse')}</span>
                        </span>
                      )}
                    </div>
                    <p className="text-[11px] text-zinc-300/85 mt-1 leading-relaxed">
                      {t('mosaic.sam2Desc')}
                    </p>
                  </div>
                  <div className="flex items-center gap-1.5 shrink-0">
                    {isDl ? (
                      <button
                        type="button"
                        onClick={onCancelDownload}
                        className="h-7 px-2.5 rounded-lg bg-rose-500/20 hover:bg-rose-500/35 border border-rose-400/40 text-rose-200 text-[11px] font-medium flex items-center gap-1 cursor-pointer"
                      >
                        <X className="w-3.5 h-3.5" />
                        <span>{t('mosaic.cancelDownload')}</span>
                      </button>
                    ) : installed ? (
                      <button
                        type="button"
                        disabled={isBusyDownloading}
                        onClick={() => onDeleteModel('sam21_tiny')}
                        className="h-7 px-2 rounded-lg bg-white/[0.05] hover:bg-rose-500/20 border border-white/[0.09] hover:border-rose-400/40 text-zinc-400 hover:text-rose-200 text-[11px] flex items-center gap-1 cursor-pointer disabled:opacity-40"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                        <span>{t('mosaic.delete')}</span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        disabled={isBusyDownloading}
                        onClick={() => onDownloadModel('sam21_tiny')}
                        className="h-7 px-3 rounded-lg bg-emerald-400 hover:bg-emerald-300 text-slate-950 text-[11px] font-semibold flex items-center gap-1 cursor-pointer disabled:opacity-40"
                      >
                        <Download className="w-3.5 h-3.5" />
                        <span>{t('mosaic.download')}</span>
                      </button>
                    )}
                  </div>
                </div>
                {isDl && (
                  <div className="mt-2.5 pt-2.5 border-t border-white/[0.07] space-y-1.5">
                    <div className="flex items-center justify-between text-[10px] text-cyan-200">
                      <span className="flex items-center gap-1.5 truncate">
                        <Loader2 className="w-3 h-3 animate-spin shrink-0" />
                        <span className="truncate">
                          {modelProgress?.message || t('mosaic.downloading')}
                        </span>
                      </span>
                      <span className="font-mono shrink-0 ml-2">
                        {Math.round(modelProgress?.percent ?? 0)}%
                      </span>
                    </div>
                    <div className="h-1.5 rounded-full bg-white/[0.08] overflow-hidden">
                      <div
                        className="h-full bg-gradient-to-r from-emerald-400 to-cyan-400 transition-all duration-200"
                        style={{
                          width: `${Math.min(100, Math.max(2, modelProgress?.percent ?? 4))}%`,
                        }}
                      />
                    </div>
                  </div>
                )}
              </div>
            );
          })()}

          {/* 2. Anchor-Frame Text Semantic Search Card (CLIP + YOLO-World v2) */}
          {(() => {
            const installed = Boolean(modelStatus?.textSearchReady);
            const isDl = downloadingModelId === 'text_search';
            const sizeBytes = installed
              ? modelStatus?.textSearchSizeBytes ?? 179_800_000
              : modelStatus?.textSearchApproxBytes ?? 179_800_000;
            return (
              <div
                className={`p-3.5 rounded-xl border transition-colors ${
                  installed
                    ? 'bg-sky-500/[0.08] border-sky-400/45'
                    : 'bg-white/[0.025] border-white/[0.09]'
                }`}
              >
                <div className="flex items-start justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center flex-wrap gap-2">
                      <Search className="w-3.5 h-3.5 text-sky-300 shrink-0" />
                      <span className="text-xs font-semibold text-white">
                        {t('mosaic.textSearchModelTitle')}
                      </span>
                      <span className="px-1.5 py-0.5 rounded bg-white/[0.07] text-[10px] font-mono text-zinc-200">
                        {formatBytes(sizeBytes)}
                      </span>
                      {installed && (
                        <span className="px-1.5 py-0.5 rounded bg-sky-500/25 border border-sky-400/40 text-sky-200 text-[10px] font-semibold flex items-center gap-1">
                          <Check className="w-3 h-3" />
                          <span>{t('mosaic.inUse')}</span>
                        </span>
                      )}
                    </div>
                    <p className="text-[11px] text-zinc-400 mt-1 leading-relaxed">
                      {t('mosaic.textSearchModelDesc')}
                    </p>
                  </div>
                  <div className="flex items-center gap-1.5 shrink-0">
                    {isDl ? (
                      <button
                        type="button"
                        onClick={onCancelDownload}
                        className="h-7 px-2.5 rounded-lg bg-rose-500/20 hover:bg-rose-500/35 border border-rose-400/40 text-rose-200 text-[11px] font-medium flex items-center gap-1 cursor-pointer"
                      >
                        <X className="w-3.5 h-3.5" />
                        <span>{t('mosaic.cancelDownload')}</span>
                      </button>
                    ) : installed ? (
                      <button
                        type="button"
                        disabled={isBusyDownloading}
                        onClick={() => onDeleteModel('text_search')}
                        className="h-7 px-2 rounded-lg bg-white/[0.05] hover:bg-rose-500/20 border border-white/[0.09] hover:border-rose-400/40 text-zinc-400 hover:text-rose-200 text-[11px] flex items-center gap-1 cursor-pointer disabled:opacity-40"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                        <span>{t('mosaic.delete')}</span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        disabled={isBusyDownloading}
                        onClick={() => onDownloadModel('text_search')}
                        className="h-7 px-3 rounded-lg bg-sky-400 hover:bg-sky-300 text-slate-950 text-[11px] font-semibold flex items-center gap-1 cursor-pointer disabled:opacity-40"
                      >
                        <Download className="w-3.5 h-3.5" />
                        <span>{t('mosaic.download')}</span>
                      </button>
                    )}
                  </div>
                </div>
                {isDl && (
                  <div className="mt-2.5 pt-2.5 border-t border-white/[0.07] space-y-1.5">
                    <div className="flex items-center justify-between text-[10px] text-sky-200">
                      <span className="flex items-center gap-1.5 truncate">
                        <Loader2 className="w-3 h-3 animate-spin shrink-0" />
                        <span className="truncate">
                          {modelProgress?.message || t('mosaic.downloading')}
                        </span>
                      </span>
                      <span className="font-mono shrink-0 ml-2">
                        {Math.round(modelProgress?.percent ?? 0)}%
                      </span>
                    </div>
                    <div className="h-1.5 rounded-full bg-white/[0.08] overflow-hidden">
                      <div
                        className="h-full bg-gradient-to-r from-sky-400 to-cyan-400 transition-all duration-200"
                        style={{
                          width: `${Math.min(100, Math.max(2, modelProgress?.percent ?? 4))}%`,
                        }}
                      />
                    </div>
                  </div>
                )}
              </div>
            );
          })()}

          {modelProgress?.status === 'error' && (
            <div className="p-2.5 rounded-xl bg-rose-500/12 border border-rose-500/35 text-[11px] text-rose-200 leading-relaxed">
              {modelProgress.message}
            </div>
          )}

          {/* Collapsible Legacy Models Section (v2.0 YOLO11 / VitTrack — hidden by default for minimalist UX) */}
          <div className="pt-2">
            <button
              type="button"
              onClick={() => setShowLegacy((v) => !v)}
              className="w-full py-2 px-2.5 rounded-lg bg-white/[0.025] hover:bg-white/[0.05] border border-white/[0.06] flex items-center justify-between text-[11px] text-zinc-400 hover:text-zinc-200 transition-colors cursor-pointer"
            >
              <span className="flex items-center gap-1.5">
                {showLegacy ? (
                  <ChevronDown className="w-3.5 h-3.5 shrink-0" />
                ) : (
                  <ChevronRight className="w-3.5 h-3.5 shrink-0" />
                )}
                <span>{t('mosaic.legacyModelsToggle')}</span>
              </span>
              {legacyInstalledBytes > 0 && (
                <span className="text-[10px] font-mono text-zinc-500">
                  {formatBytes(legacyInstalledBytes)}
                </span>
              )}
            </button>
          </div>

          {showLegacy && (
            <div className="space-y-2.5 pt-1">
              {models.map((item) => {
            const isActive = item.installed && activeModelId === item.id;
            const isThisDownloading = downloadingModelId === item.id;
            const nameKey = `mosaic.modelTier.${item.id}.name` as TranslationKey;
            const descKey = `mosaic.modelTier.${item.id}.desc` as TranslationKey;
            const displayBytes = item.installed ? item.sizeBytes : item.approxBytes;

            return (
              <div
                key={item.id}
                className={`p-3.5 rounded-xl border transition-all ${
                  isActive
                    ? 'bg-cyan-500/[0.10] border-cyan-400/55 shadow-lg shadow-cyan-500/10'
                    : item.installed
                    ? 'bg-white/[0.03] border-white/[0.10] hover:border-white/[0.18]'
                    : 'bg-white/[0.02] border-white/[0.06]'
                }`}
              >
                <div className="flex items-start justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center flex-wrap gap-2">
                      <span className="text-xs font-semibold text-white">{t(nameKey)}</span>
                      <span className="px-1.5 py-0.5 rounded bg-white/[0.06] text-[10px] font-mono text-zinc-300">
                        {formatBytes(displayBytes)}
                      </span>
                      {item.id === 'yolo11s' && (
                        <span className="px-1.5 py-0.5 rounded bg-emerald-500/20 text-emerald-300 text-[10px] font-medium">
                          {t('exp.mkvBadge')}
                        </span>
                      )}
                      {isActive && (
                        <span className="px-1.5 py-0.5 rounded bg-cyan-500/25 border border-cyan-400/40 text-cyan-200 text-[10px] font-semibold flex items-center gap-1">
                          <Check className="w-3 h-3" />
                          <span>{t('mosaic.inUse')}</span>
                        </span>
                      )}
                    </div>
                    <p className="text-[11px] text-zinc-400 mt-1 leading-relaxed">{t(descKey)}</p>

                    {/* Speed vs Accuracy Meter */}
                    <div className="flex items-center gap-5 mt-2">
                      <div className="flex items-center gap-1.5 text-[10px] text-zinc-400">
                        <Gauge className="w-3 h-3 text-emerald-400" />
                        <span>{t('mosaic.speed')}</span>
                        <RatingDots value={item.speedRating} colorClass="bg-emerald-400" />
                      </div>
                      <div className="flex items-center gap-1.5 text-[10px] text-zinc-400">
                        <Sparkles className="w-3 h-3 text-amber-400" />
                        <span>{t('mosaic.accuracy')}</span>
                        <RatingDots value={item.accuracyRating} colorClass="bg-amber-400" />
                      </div>
                    </div>
                  </div>

                  {/* Per-Row Actions: Switch / Download / Import / Delete */}
                  <div className="flex items-center gap-1.5 shrink-0">
                    {isThisDownloading ? (
                      <button
                        type="button"
                        onClick={onCancelDownload}
                        className="h-7 px-2.5 rounded-lg bg-rose-500/20 hover:bg-rose-500/35 border border-rose-400/40 text-rose-200 text-[11px] font-medium flex items-center gap-1 cursor-pointer"
                      >
                        <X className="w-3.5 h-3.5" />
                        <span>{t('mosaic.cancelDownload')}</span>
                      </button>
                    ) : item.installed ? (
                      <>
                        {!isActive && (
                          <button
                            type="button"
                            disabled={isBusyDownloading}
                            onClick={() => onSelectModel(item.id)}
                            className="h-7 px-3 rounded-lg bg-cyan-500 hover:bg-cyan-400 text-slate-950 text-[11px] font-semibold cursor-pointer disabled:opacity-40"
                          >
                            {t('mosaic.useModel')}
                          </button>
                        )}
                        <button
                          type="button"
                          disabled={isBusyDownloading}
                          onClick={() => onDeleteModel(item.id)}
                          title={t('mosaic.delete')}
                          className="h-7 px-2 rounded-lg bg-white/[0.05] hover:bg-rose-500/20 border border-white/[0.09] hover:border-rose-400/40 text-zinc-400 hover:text-rose-200 text-[11px] flex items-center gap-1 cursor-pointer disabled:opacity-40"
                        >
                          <Trash2 className="w-3.5 h-3.5" />
                          <span>{t('mosaic.delete')}</span>
                        </button>
                      </>
                    ) : (
                      <>
                        <button
                          type="button"
                          disabled={isBusyDownloading}
                          onClick={() => onDownloadModel(item.id)}
                          className="h-7 px-3 rounded-lg bg-amber-400 hover:bg-amber-300 text-slate-950 text-[11px] font-semibold flex items-center gap-1 cursor-pointer disabled:opacity-40"
                        >
                          <Download className="w-3.5 h-3.5" />
                          <span>{t('mosaic.download')}</span>
                        </button>
                        <button
                          type="button"
                          disabled={isBusyDownloading}
                          onClick={() => onImportLocalModel(item.id)}
                          title={t('mosaic.importLocal')}
                          className="h-7 px-2 rounded-lg bg-white/[0.05] hover:bg-white/[0.12] border border-white/[0.09] text-zinc-300 text-[11px] flex items-center gap-1 cursor-pointer disabled:opacity-40"
                        >
                          <FolderInput className="w-3.5 h-3.5" />
                          <span>{t('mosaic.import')}</span>
                        </button>
                      </>
                    )}
                  </div>
                </div>

                {/* Inline Progress Bar when this model is downloading */}
                {isThisDownloading && (
                  <div className="mt-2.5 pt-2.5 border-t border-white/[0.07] space-y-1.5">
                    <div className="flex items-center justify-between text-[10px] text-cyan-200">
                      <span className="flex items-center gap-1.5 truncate">
                        <Loader2 className="w-3 h-3 animate-spin shrink-0" />
                        <span className="truncate">
                          {modelProgress?.message || t('mosaic.downloading')}
                        </span>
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
                  </div>
                )}
              </div>
            );
          })}

              {/* Shared VitTrack Motion Core Row */}
              <div className="p-3 rounded-xl bg-black/30 border border-white/[0.06] flex items-center justify-between gap-2">
                <div className="flex items-center gap-2 min-w-0 text-[11px]">
                  <CheckCircle2
                    className={`w-4 h-4 shrink-0 ${
                      modelStatus?.trackerReady ? 'text-emerald-400' : 'text-zinc-500'
                    }`}
                  />
                  <span className={modelStatus?.trackerReady ? 'text-zinc-200' : 'text-zinc-400'}>
                    {modelStatus?.trackerReady
                      ? t('mosaic.trackerCoreReady')
                      : t('mosaic.trackerCoreMissing')}
                  </span>
                </div>
                <div className="flex items-center gap-1.5 shrink-0">
                  <button
                    type="button"
                    disabled={isBusyDownloading}
                    onClick={() => onImportLocalModel('tracker')}
                    className="h-6 px-2 rounded bg-white/[0.06] hover:bg-white/[0.12] text-[10px] text-zinc-300 flex items-center gap-1 cursor-pointer disabled:opacity-40"
                  >
                    <FolderInput className="w-3 h-3" />
                    <span>{t('mosaic.import')}</span>
                  </button>
                  {modelStatus?.trackerReady && (
                    <button
                      type="button"
                      disabled={isBusyDownloading}
                      onClick={() => onDeleteModel('tracker')}
                      className="h-6 px-2 rounded bg-white/[0.05] hover:bg-rose-500/20 text-[10px] text-zinc-400 hover:text-rose-200 flex items-center gap-1 cursor-pointer disabled:opacity-40"
                    >
                      <Trash2 className="w-3 h-3" />
                    </button>
                  )}
                </div>
              </div>
            </div>
          )}
        </div>

        {/* Footer */}
        <div className="px-5 py-3 border-t border-white/[0.08] bg-black/25 flex items-center justify-between gap-3">
          <div className="flex items-center gap-2 text-[11px] text-zinc-400">
            <HardDrive className="w-3.5 h-3.5 text-zinc-500" />
            <span>
              {t('mosaic.cachedTotal', {
                size: formatBytes(modelStatus?.totalSizeBytes ?? 0),
              })}
            </span>
          </div>
          <button
            type="button"
            disabled={isBusyDownloading}
            onClick={onClose}
            className="h-8 px-4 rounded-lg bg-white/[0.1] hover:bg-white/[0.16] text-white text-xs font-medium cursor-pointer disabled:opacity-40"
          >
            {t('mosaic.close')}
          </button>
        </div>
      </div>
    </div>
  );
};
