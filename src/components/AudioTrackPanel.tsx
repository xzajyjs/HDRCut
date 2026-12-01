import React, { useState } from 'react';
import {
  Headphones,
  Plus,
  Trash2,
  Star,
  ArrowUp,
  ArrowDown,
  Layers,
  Volume2,
  Check,
  X,
  Download,
  FolderDown,
  FilePlus2,
  ChevronDown,
  Pencil,
  RotateCcw,
} from 'lucide-react';
import type { EditableAudioTrack, MixedAudioTrackConfig } from '../types/media';
import { formatBitrate } from '../utils/timecode';
import { useI18n } from '../i18n';

interface AudioTrackPanelProps {
  hasMedia: boolean;
  tracks: EditableAudioTrack[];
  mixedTracks: MixedAudioTrackConfig[];
  activePreviewAid: number;
  activePreviewMixId: string | null;
  isBusy: boolean;
  onPreviewTrack: (mpvAid: number) => void;
  onPreviewMixedTrack: (mix: MixedAudioTrackConfig) => void;
  onLivePreviewMixDraft?: (mix: MixedAudioTrackConfig) => void;
  onUpdateTrack: (id: string, patch: Partial<EditableAudioTrack>) => void;
  onResetTrackTimeline: (id: string) => void;
  onToggleAllTracks: (enabled: boolean) => void;
  onMoveTrack: (index: number, direction: -1 | 1) => void;
  onDeleteTrack: (id: string) => void;
  onDeleteCheckedTracks: () => void;
  onSetDefaultTrack: (kind: 'original' | 'mixed', id: string) => void;
  onImportAudioTrack: () => void;
  onExportSingleAudio: (track: EditableAudioTrack) => void;
  onExportBatchAudio: () => void;
  onAddMixedTrack: (mix: MixedAudioTrackConfig) => void;
  onUpdateMixedTrack: (id: string, patch: Partial<MixedAudioTrackConfig>) => void;
  onDeleteMixedTrack: (id: string) => void;
}

/** Resolves a MixedAudioTrackConfig's source track IDs (supporting both new unified IDs & legacy internal indices). */
export function resolveMixSourceIds(
  mix: MixedAudioTrackConfig,
  tracks: EditableAudioTrack[]
): string[] {
  if (mix.source_track_ids && mix.source_track_ids.length > 0) {
    const validIds = new Set(tracks.map((tr) => tr.id));
    return mix.source_track_ids.filter((id) => validIds.has(id));
  }
  const byIdx = new Map(
    tracks
      .filter((tr) => tr.source_kind === 'internal')
      .map((tr) => [tr.audio_index, tr.id])
  );
  return mix.source_audio_indices
    .map((idx) => byIdx.get(idx))
    .filter((id): id is string => Boolean(id));
}

export function resolveMixGainDb(
  mix: MixedAudioTrackConfig,
  track: EditableAudioTrack
): number {
  if (mix.gains_by_id && mix.gains_by_id[track.id] !== undefined) {
    return mix.gains_by_id[track.id];
  }
  if (track.source_kind === 'internal' && mix.gains_db[track.audio_index] !== undefined) {
    return mix.gains_db[track.audio_index];
  }
  return 0;
}

export const AudioTrackPanel: React.FC<AudioTrackPanelProps> = ({
  hasMedia,
  tracks,
  mixedTracks,
  activePreviewAid,
  activePreviewMixId,
  isBusy,
  onPreviewTrack,
  onPreviewMixedTrack,
  onLivePreviewMixDraft,
  onUpdateTrack,
  onResetTrackTimeline,
  onToggleAllTracks,
  onMoveTrack,
  onDeleteTrack,
  onDeleteCheckedTracks,
  onSetDefaultTrack,
  onImportAudioTrack,
  onExportSingleAudio,
  onExportBatchAudio,
  onAddMixedTrack,
  onUpdateMixedTrack,
  onDeleteMixedTrack,
}) => {
  const { t } = useI18n();
  const [mixEditorOpen, setMixEditorOpen] = useState(false);
  const [editingMixId, setEditingMixId] = useState<string | null>(null);
  const [selectedSourceIds, setSelectedSourceIds] = useState<string[]>([]);
  const [gainsById, setGainsById] = useState<Record<string, number>>({});
  const [mixTitle, setMixTitle] = useState('');
  const [mixCodec, setMixCodec] = useState<'flac' | 'pcm_s24le' | 'aac'>('flac');
  const [mixNormalize, setMixNormalize] = useState(false);

  const internalTracks = tracks.filter((tr) => tr.source_kind === 'internal');
  const enabledInternalCount = internalTracks.filter((tr) => tr.enabled).length;

  const buildMixPayload = (
    id: string,
    srcIds: string[],
    gainsMap: Record<string, number>,
    title: string,
    codec: 'flac' | 'pcm_s24le' | 'aac',
    normalize: boolean,
    enabled: boolean,
    isDefault: boolean
  ): MixedAudioTrackConfig => {
    const srcTracks = srcIds
      .map((sid) => tracks.find((tr) => tr.id === sid))
      .filter((tr): tr is EditableAudioTrack => Boolean(tr));
    const legacyIndices = srcTracks
      .filter((tr) => tr.source_kind === 'internal')
      .map((tr) => tr.audio_index);
    const legacyGains: Record<number, number> = {};
    for (const tr of srcTracks) {
      if (tr.source_kind === 'internal') {
        legacyGains[tr.audio_index] = gainsMap[tr.id] ?? 0;
      }
    }
    return {
      id,
      source_audio_indices: legacyIndices,
      gains_db: legacyGains,
      source_track_ids: [...srcIds],
      gains_by_id: { ...gainsMap },
      title: title.trim() || t('audio.defaultMixName'),
      codec,
      normalize,
      enabled,
      is_default: isDefault,
    };
  };

  const openNewMixBuilder = () => {
    const defaults = tracks.slice(0, 2).map((tr) => tr.id);
    setEditingMixId(null);
    setSelectedSourceIds(defaults);
    const initialGains: Record<string, number> = {};
    defaults.forEach((id) => {
      initialGains[id] = 0;
    });
    setGainsById(initialGains);
    setMixTitle(
      defaults.length >= 2
        ? `${tracks[0]?.title || `${t('audio.defaultTrackPrefix')}1`}+${tracks[1]?.title || `${t('audio.defaultTrackPrefix')}2`}`
        : t('audio.defaultMixName')
    );
    setMixCodec('flac');
    setMixNormalize(false);
    setMixEditorOpen(true);
  };

  const openEditMixBuilder = (mix: MixedAudioTrackConfig) => {
    const resolvedIds = resolveMixSourceIds(mix, tracks);
    const initialGains: Record<string, number> = {};
    for (const id of resolvedIds) {
      const tr = tracks.find((item) => item.id === id);
      if (tr) {
        initialGains[id] = resolveMixGainDb(mix, tr);
      }
    }
    setEditingMixId(mix.id);
    setSelectedSourceIds(resolvedIds);
    setGainsById(initialGains);
    setMixTitle(mix.title);
    setMixCodec(mix.codec);
    setMixNormalize(mix.normalize);
    setMixEditorOpen(true);
  };

  const emitLiveDraftIfAuditioning = (
    nextSrcIds: string[],
    nextGains: Record<string, number>,
    nextNorm: boolean
  ) => {
    if (!onLivePreviewMixDraft || nextSrcIds.length < 2) return;
    if (editingMixId && activePreviewMixId === editingMixId) {
      const existing = mixedTracks.find((m) => m.id === editingMixId);
      const draft = buildMixPayload(
        editingMixId,
        nextSrcIds,
        nextGains,
        mixTitle,
        mixCodec,
        nextNorm,
        existing?.enabled ?? true,
        existing?.is_default ?? false
      );
      onLivePreviewMixDraft(draft);
    }
  };

  const toggleSourceInMix = (trackId: string) => {
    setSelectedSourceIds((prev) => {
      const next = prev.includes(trackId)
        ? prev.filter((x) => x !== trackId)
        : [...prev, trackId];
      emitLiveDraftIfAuditioning(next, gainsById, mixNormalize);
      return next;
    });
  };

  const handleGainSliderChange = (trackId: string, nextVal: number) => {
    setGainsById((prev) => {
      const next = { ...prev, [trackId]: nextVal };
      emitLiveDraftIfAuditioning(selectedSourceIds, next, mixNormalize);
      return next;
    });
  };

  const handleNormalizeToggle = (nextNorm: boolean) => {
    setMixNormalize(nextNorm);
    emitLiveDraftIfAuditioning(selectedSourceIds, gainsById, nextNorm);
  };

  const handlePreviewDraftMix = () => {
    if (selectedSourceIds.length < 2) return;
    const draft = buildMixPayload(
      editingMixId || '__draft_mix__',
      selectedSourceIds,
      gainsById,
      mixTitle,
      mixCodec,
      mixNormalize,
      true,
      false
    );
    if (onLivePreviewMixDraft) {
      onLivePreviewMixDraft(draft);
    } else {
      onPreviewMixedTrack(draft);
    }
  };

  const handleSaveMix = () => {
    if (selectedSourceIds.length < 2) return;
    if (editingMixId) {
      const existing = mixedTracks.find((m) => m.id === editingMixId);
      const updated = buildMixPayload(
        editingMixId,
        selectedSourceIds,
        gainsById,
        mixTitle,
        mixCodec,
        mixNormalize,
        existing?.enabled ?? true,
        existing?.is_default ?? false
      );
      onUpdateMixedTrack(editingMixId, updated);
      if (activePreviewMixId === editingMixId) {
        onPreviewMixedTrack(updated);
      }
    } else {
      const created = buildMixPayload(
        `mix_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
        selectedSourceIds,
        gainsById,
        mixTitle,
        mixCodec,
        mixNormalize,
        true,
        false
      );
      onAddMixedTrack(created);
    }
    setMixEditorOpen(false);
    setEditingMixId(null);
  };

  const enabledOriginalCount = tracks.filter((tr) => tr.enabled).length;
  const enabledMixedCount = mixedTracks.filter((m) => m.enabled).length;
  const allTracksChecked = tracks.length > 0 && enabledOriginalCount === tracks.length;

  return (
    <div className="flex flex-col h-full overflow-hidden">
      {/* Header actions */}
      <div className="p-3 border-b border-white/[0.06] space-y-2 shrink-0">
        <div className="flex items-center justify-between gap-2">
          <label
            className="flex items-center gap-2 cursor-pointer"
            title={t('audio.toggleAllTitle')}
          >
            {tracks.length > 0 && (
              <input
                type="checkbox"
                checked={allTracksChecked}
                onChange={(e) => onToggleAllTracks(e.target.checked)}
                className="w-3.5 h-3.5 accent-emerald-400 rounded cursor-pointer"
              />
            )}
            <span className="text-xs font-semibold text-zinc-100">
              {t('audio.header', { orig: enabledOriginalCount, mix: enabledMixedCount })}
            </span>
          </label>
          {tracks.length >= 2 && (
            <button
              onClick={openNewMixBuilder}
              className="h-6 px-2 rounded-md bg-cyan-500/15 hover:bg-cyan-500/25 border border-cyan-400/35 text-[10px] font-medium text-cyan-300 flex items-center gap-1 transition-colors cursor-pointer shrink-0"
            >
              <Plus className="w-3 h-3" />
              <span>{t('audio.mixBtn')}</span>
            </button>
          )}
        </div>

        <div className="flex items-center gap-1.5">
          <button
            disabled={!hasMedia || isBusy}
            onClick={onImportAudioTrack}
            className="flex-1 h-7 px-2 rounded-lg bg-cyan-500/15 hover:bg-cyan-500/25 border border-cyan-400/35 disabled:opacity-40 text-[11px] font-medium text-cyan-200 flex items-center justify-center gap-1 transition-colors cursor-pointer"
            title={t('audio.importTitle')}
          >
            <FilePlus2 className="w-3.5 h-3.5 shrink-0" />
            <span className="truncate">{t('audio.importBtn')}</span>
          </button>

          <button
            disabled={!hasMedia || enabledInternalCount === 0 || isBusy}
            onClick={onExportBatchAudio}
            className="flex-1 h-7 px-2 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] border border-white/[0.08] disabled:opacity-35 text-[11px] font-medium text-zinc-200 flex items-center justify-center gap-1 transition-colors cursor-pointer"
            title={t('audio.batchExportTitle')}
          >
            <FolderDown className="w-3.5 h-3.5 text-emerald-400 shrink-0" />
            <span className="truncate">{t('audio.batchExportBtn', { n: enabledInternalCount })}</span>
          </button>

          <button
            disabled={!hasMedia || enabledOriginalCount === 0 || isBusy}
            onClick={onDeleteCheckedTracks}
            className="h-7 px-2 rounded-lg bg-rose-500/10 hover:bg-rose-500/25 border border-rose-500/25 hover:border-rose-500/45 disabled:opacity-35 text-[11px] font-medium text-rose-300 flex items-center justify-center gap-1 transition-colors cursor-pointer shrink-0"
            title={t('audio.batchDeleteTitle')}
          >
            <Trash2 className="w-3.5 h-3.5 shrink-0" />
            <span>{t('audio.batchDeleteBtn', { n: enabledOriginalCount })}</span>
          </button>
        </div>
      </div>

      {/* Scrollable track list + mix builder */}
      <div className="flex-1 overflow-y-auto p-3 space-y-2.5">
        {tracks.length === 0 ? (
          <div className="py-10 text-center space-y-2">
            <Volume2 className="w-7 h-7 text-zinc-700 mx-auto" />
            <div className="text-xs text-zinc-400">
              {hasMedia ? t('audio.emptyHasMedia') : t('audio.emptyNoMedia')}
            </div>
          </div>
        ) : (
          <>
            {/* Original & Imported Audio Tracks */}
            <div className="space-y-2">
              {tracks.map((track, idx) => {
                const isPreviewing =
                  track.enabled && !activePreviewMixId && activePreviewAid === track.mpv_aid;
                const isExternal = track.source_kind === 'external';
                const offsetSec = track.offset_sec || 0;
                const trimStart = track.trim_start || 0;
                const hasTrimEnd =
                  track.trim_end !== null &&
                  track.trim_end !== undefined &&
                  (track.source_duration ? track.trim_end < track.source_duration - 0.05 : true);
                const isUnlinked = track.sync_with_video === false;
                const cutCount = track.cut_ranges?.length || 0;
                const hasTimelineEdits =
                  Math.abs(offsetSec) > 0.005 ||
                  trimStart > 0.005 ||
                  hasTrimEnd ||
                  isUnlinked ||
                  cutCount > 0;

                return (
                  <div
                    key={track.id}
                    className={`p-2.5 rounded-xl border transition-colors ${
                      track.enabled
                        ? isExternal
                          ? 'bg-emerald-500/[0.07] border-emerald-500/30'
                          : 'bg-white/[0.04] border-white/[0.1]'
                        : 'bg-black/25 border-white/[0.04] opacity-55'
                    }`}
                  >
                    <div className="flex items-center justify-between gap-1.5 mb-2">
                      <label className="flex items-center gap-1.5 cursor-pointer min-w-0">
                        <input
                          type="checkbox"
                          checked={track.enabled}
                          onChange={(e) => onUpdateTrack(track.id, { enabled: e.target.checked })}
                          className="w-3.5 h-3.5 accent-emerald-400 rounded cursor-pointer"
                        />
                        <span className="text-[11px] font-mono-num font-semibold text-cyan-300 shrink-0">
                          #{idx + 1}
                        </span>
                        <span className="px-1.5 py-0.5 rounded bg-white/[0.07] text-[10px] font-mono-num uppercase text-zinc-200 shrink-0">
                          {track.codec_name}
                        </span>
                        {isExternal && (
                          <span className="px-1 py-0.5 rounded bg-emerald-500/20 text-[9px] font-medium text-emerald-200 shrink-0">
                            {t('audio.externalBadge')}
                          </span>
                        )}
                        <span className="text-[10px] text-zinc-400 truncate">
                          {track.channel_layout} · {(track.sample_rate / 1000).toFixed(1)}kHz
                          {track.bit_rate ? ` · ${formatBitrate(track.bit_rate)}` : ''}
                        </span>
                      </label>

                      <div className="flex items-center gap-0.5 shrink-0">
                        <button
                          onClick={() => onPreviewTrack(track.mpv_aid)}
                          className={`h-6 px-2 rounded-md text-[10px] font-medium flex items-center gap-1 transition-colors cursor-pointer ${
                            isPreviewing
                              ? 'bg-cyan-500 text-slate-950 font-semibold'
                              : 'bg-white/[0.06] hover:bg-white/[0.12] text-zinc-300'
                          }`}
                          title={t('audio.auditionTitle')}
                        >
                          <Headphones className="w-3 h-3" />
                          <span>{isPreviewing ? t('audio.auditioning') : t('audio.audition')}</span>
                        </button>

                        {!isExternal && (
                          <button
                            disabled={isBusy}
                            onClick={() => onExportSingleAudio(track)}
                            className="p-1 rounded hover:bg-emerald-500/20 text-zinc-400 hover:text-emerald-300 disabled:opacity-35 cursor-pointer"
                            title={t('audio.exportSingleTitle')}
                          >
                            <Download className="w-3.5 h-3.5" />
                          </button>
                        )}

                        <button
                          onClick={() => onSetDefaultTrack('original', track.id)}
                          className={`p-1 rounded hover:bg-white/[0.08] cursor-pointer ${
                            track.is_default ? 'text-amber-400' : 'text-zinc-600 hover:text-zinc-300'
                          }`}
                          title={t('audio.setDefaultTitle')}
                        >
                          <Star className={`w-3.5 h-3.5 ${track.is_default ? 'fill-amber-400' : ''}`} />
                        </button>

                        <button
                          disabled={isBusy}
                          onClick={() => onDeleteTrack(track.id)}
                          className="p-1 rounded hover:bg-rose-500/20 text-zinc-500 hover:text-rose-400 disabled:opacity-35 cursor-pointer"
                          title={t('audio.deleteTrackTitle')}
                        >
                          <Trash2 className="w-3.5 h-3.5" />
                        </button>

                        {!isExternal && (
                          <>
                            <button
                              disabled={idx === 0}
                              onClick={() => onMoveTrack(idx, -1)}
                              className="p-1 rounded hover:bg-white/[0.08] text-zinc-500 hover:text-zinc-200 disabled:opacity-25 cursor-pointer"
                              title={t('audio.moveUpTitle')}
                            >
                              <ArrowUp className="w-3 h-3" />
                            </button>
                            <button
                              disabled={idx === tracks.length - 1}
                              onClick={() => onMoveTrack(idx, 1)}
                              className="p-1 rounded hover:bg-white/[0.08] text-zinc-500 hover:text-zinc-200 disabled:opacity-25 cursor-pointer"
                              title={t('audio.moveDownTitle')}
                            >
                              <ArrowDown className="w-3 h-3" />
                            </button>
                          </>
                        )}
                      </div>
                    </div>

                    {/* Editable Track Name + Language */}
                    <div className="flex items-center gap-1.5">
                      <input
                        type="text"
                        value={track.title}
                        onChange={(e) => onUpdateTrack(track.id, { title: e.target.value })}
                        placeholder={t('audio.namePlaceholder')}
                        className="flex-1 h-7 px-2 rounded-md bg-black/45 border border-white/[0.08] focus:border-cyan-400/60 text-[11px] text-zinc-100 placeholder:text-zinc-600 outline-none"
                      />
                      <input
                        type="text"
                        value={track.language}
                        onChange={(e) => onUpdateTrack(track.id, { language: e.target.value })}
                        placeholder={t('audio.langPlaceholder')}
                        title={t('audio.langTitle')}
                        className="w-12 h-7 px-1.5 rounded-md bg-black/45 border border-white/[0.08] focus:border-cyan-400/60 text-[10px] font-mono-num text-center text-zinc-300 placeholder:text-zinc-600 outline-none"
                      />
                    </div>

                    {/* Per-Track Volume / Gain Control (-24dB ~ +12dB) */}
                    {(() => {
                      const trackGain = track.gain_db ?? 0;
                      const pct = Math.max(0, Math.min(100, ((trackGain + 24) / 36) * 100));
                      return (
                        <div className="mt-2 flex items-center gap-2">
                          <div
                            className="flex items-center gap-1 text-[10px] text-zinc-400 shrink-0"
                            title={t('audio.trackGainTitle')}
                          >
                            <Volume2 className="w-3 h-3 text-cyan-400/80" />
                            <span>{t('audio.trackGainLabel')}</span>
                          </div>
                          <div className="relative flex-1 flex items-center h-4">
                            <div className="w-full h-1.5 rounded-full bg-white/[0.12] overflow-hidden pointer-events-none">
                              <div
                                className="h-full bg-gradient-to-r from-sky-500 to-cyan-400"
                                style={{ width: `${pct}%` }}
                              />
                            </div>
                            <input
                              type="range"
                              min={-24}
                              max={12}
                              step={0.5}
                              value={trackGain}
                              onChange={(e) =>
                                onUpdateTrack(track.id, { gain_db: Number(e.target.value) })
                              }
                              className="absolute inset-0 w-full h-full opacity-0 cursor-pointer"
                              title={t('audio.trackGainTitle')}
                            />
                            <div
                              className="pointer-events-none absolute top-1/2 -translate-y-1/2 -translate-x-1/2 w-2.5 h-2.5 rounded-full bg-white shadow ring-1 ring-cyan-400/60"
                              style={{ left: `${pct}%` }}
                            />
                          </div>
                          <span
                            className={`text-[10px] font-mono-num w-11 text-right shrink-0 ${
                              Math.abs(trackGain) > 0.05 ? 'text-cyan-300 font-semibold' : 'text-zinc-400'
                            }`}
                          >
                            {trackGain > 0 ? `+${trackGain.toFixed(1)}` : trackGain.toFixed(1)}dB
                          </span>
                          <button
                            type="button"
                            disabled={Math.abs(trackGain) < 0.05}
                            onClick={() => onUpdateTrack(track.id, { gain_db: 0 })}
                            className="p-0.5 rounded hover:bg-white/[0.1] text-zinc-500 hover:text-zinc-200 disabled:opacity-20 cursor-pointer shrink-0"
                            title={t('audio.trackGainResetTitle')}
                          >
                            <RotateCcw className="w-2.5 h-2.5" />
                          </button>
                        </div>
                      );
                    })()}

                    {/* Timeline Edit Summary Chips (offset / trim / independent cuts) */}
                    {hasTimelineEdits && (
                      <div className="mt-2 pt-1.5 border-t border-white/[0.06] flex items-center justify-between gap-1.5 flex-wrap">
                        <div className="flex items-center gap-1 flex-wrap text-[10px]">
                          {Math.abs(offsetSec) > 0.005 && (
                            <span className="px-1.5 py-0.5 rounded bg-cyan-500/15 border border-cyan-400/30 text-cyan-200 font-mono-num">
                              {t('tl.audioOffsetTag', {
                                v: `${offsetSec > 0 ? '+' : ''}${offsetSec.toFixed(2)}s`,
                              })}
                            </span>
                          )}
                          {(trimStart > 0.005 || hasTrimEnd) && (
                            <span className="px-1.5 py-0.5 rounded bg-amber-500/15 border border-amber-400/30 text-amber-200">
                              {t('tl.audioTrimmedTag')}
                            </span>
                          )}
                          {cutCount > 0 && (
                            <span className="px-1.5 py-0.5 rounded bg-rose-500/15 border border-rose-400/30 text-rose-200">
                              {t('tl.audioCutsTag', { n: cutCount })}
                            </span>
                          )}
                          {isUnlinked && (
                            <span className="px-1.5 py-0.5 rounded bg-violet-500/15 border border-violet-400/30 text-violet-200">
                              {t('tl.audioUnlinkedShort')}
                            </span>
                          )}
                        </div>
                        <button
                          type="button"
                          onClick={() => onResetTrackTimeline(track.id)}
                          className="h-5 px-1.5 rounded bg-white/[0.06] hover:bg-rose-500/20 text-[10px] text-zinc-400 hover:text-rose-200 flex items-center gap-1 cursor-pointer"
                          title={t('tl.audioResetTitle')}
                        >
                          <RotateCcw className="w-2.5 h-2.5" />
                          <span>{t('tl.audioResetShort')}</span>
                        </button>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>

            {/* Inline Mixed Track Builder / Editor (supports Internal + External Tracks + Live Audition) */}
            {mixEditorOpen && (
              <div className="p-3 rounded-xl bg-[#131926] border border-cyan-500/40 space-y-2.5">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-semibold text-cyan-300 flex items-center gap-1.5">
                    <Layers className="w-3.5 h-3.5" />
                    {editingMixId ? t('audio.editMixTitle') : t('audio.newMixTitle')}
                  </span>
                  <button
                    onClick={() => {
                      setMixEditorOpen(false);
                      setEditingMixId(null);
                    }}
                    className="text-zinc-500 hover:text-zinc-200 cursor-pointer"
                  >
                    <X className="w-3.5 h-3.5" />
                  </button>
                </div>

                <div className="space-y-1.5">
                  <div className="text-[10px] text-zinc-400">{t('audio.selectSourcesHint')}</div>
                  {tracks.map((tr, trIdx) => {
                    const checked = selectedSourceIds.includes(tr.id);
                    const gain = gainsById[tr.id] ?? 0;
                    const isExt = tr.source_kind === 'external';
                    return (
                      <div
                        key={tr.id}
                        className={`px-2 py-1.5 rounded-lg border flex items-center justify-between gap-2 ${
                          checked
                            ? 'bg-cyan-500/10 border-cyan-500/35'
                            : 'bg-black/30 border-white/[0.06]'
                        }`}
                      >
                        <label className="flex items-center gap-1.5 text-[11px] text-zinc-200 cursor-pointer min-w-0">
                          <input
                            type="checkbox"
                            checked={checked}
                            onChange={() => toggleSourceInMix(tr.id)}
                            className="accent-cyan-400 shrink-0"
                          />
                          <span className="truncate">
                            #{trIdx + 1} {tr.title || tr.codec_name}
                          </span>
                          {isExt && (
                            <span className="px-1 py-0.5 rounded bg-emerald-500/20 text-[9px] text-emerald-200 shrink-0">
                              {t('audio.externalBadge')}
                            </span>
                          )}
                        </label>

                        {checked && (
                          <div className="flex items-center gap-1.5 shrink-0">
                            <input
                              type="range"
                              min={-12}
                              max={12}
                              step={1}
                              value={gain}
                              onChange={(e) => handleGainSliderChange(tr.id, Number(e.target.value))}
                              className="w-16 accent-cyan-400 cursor-pointer"
                            />
                            <span className="text-[10px] font-mono-num text-cyan-300 w-10 text-right">
                              {gain > 0 ? `+${gain}` : gain}dB
                            </span>
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>

                <div className="space-y-1.5">
                  <input
                    type="text"
                    value={mixTitle}
                    onChange={(e) => setMixTitle(e.target.value)}
                    placeholder={t('audio.mixNamePlaceholder')}
                    className="w-full h-7 px-2 rounded-md bg-black/50 border border-white/[0.1] focus:border-cyan-400/60 text-[11px] text-zinc-100 outline-none"
                  />
                  <div className="flex items-center justify-between gap-2">
                    <div className="relative flex items-center h-7 rounded-md bg-white/[0.05] hover:bg-white/[0.1] border border-white/[0.08] transition-colors">
                      <select
                        value={mixCodec}
                        onChange={(e) => setMixCodec(e.target.value as 'flac' | 'pcm_s24le' | 'aac')}
                        className="appearance-none bg-transparent h-full pl-2.5 pr-6 text-[11px] font-medium text-zinc-200 outline-none cursor-pointer"
                      >
                        <option value="flac" className="bg-[#111520] text-zinc-100">
                          {t('audio.codecFlac')}
                        </option>
                        <option value="pcm_s24le" className="bg-[#111520] text-zinc-100">
                          {t('audio.codecPcm')}
                        </option>
                        <option value="aac" className="bg-[#111520] text-zinc-100">
                          {t('audio.codecAac')}
                        </option>
                      </select>
                      <ChevronDown className="w-3 h-3 text-zinc-400 pointer-events-none absolute right-1.5" />
                    </div>

                    <label className="flex items-center gap-1 text-[10px] text-zinc-400 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={mixNormalize}
                        onChange={(e) => handleNormalizeToggle(e.target.checked)}
                        className="accent-cyan-400"
                      />
                      <span>{t('audio.normalize')}</span>
                    </label>
                  </div>
                </div>

                <div className="flex items-center justify-between gap-1.5 pt-1">
                  <button
                    type="button"
                    disabled={selectedSourceIds.length < 2}
                    onClick={handlePreviewDraftMix}
                    className="h-7 px-2.5 rounded-lg bg-violet-500/20 hover:bg-violet-500/30 border border-violet-400/40 disabled:opacity-35 text-[11px] font-medium text-violet-200 flex items-center gap-1 cursor-pointer"
                    title={t('audio.previewMixTitle')}
                  >
                    <Headphones className="w-3 h-3" />
                    <span>{t('audio.previewMixBtn')}</span>
                  </button>

                  <div className="flex items-center gap-1.5">
                    <button
                      onClick={() => {
                        setMixEditorOpen(false);
                        setEditingMixId(null);
                      }}
                      className="h-7 px-2.5 rounded-lg bg-white/[0.06] text-[11px] text-zinc-300 cursor-pointer"
                    >
                      {t('audio.cancel')}
                    </button>
                    <button
                      disabled={selectedSourceIds.length < 2}
                      onClick={handleSaveMix}
                      className="h-7 px-3 rounded-lg bg-cyan-500 hover:bg-cyan-400 disabled:opacity-35 text-slate-950 text-[11px] font-semibold flex items-center gap-1 cursor-pointer"
                    >
                      <Check className="w-3.5 h-3.5" />
                      <span>{editingMixId ? t('audio.saveMixBtn') : t('audio.addMixBtn')}</span>
                    </button>
                  </div>
                </div>
              </div>
            )}

            {/* Existing Mixed Tracks — with Live Audition & Full Editing */}
            {mixedTracks.length > 0 && (
              <div className="pt-1 space-y-2">
                <div className="text-[10px] font-semibold uppercase tracking-wider text-cyan-400/90 flex items-center gap-1">
                  <Layers className="w-3 h-3" />
                  <span>{t('audio.pendingMixHeader', { n: mixedTracks.length })}</span>
                </div>

                {mixedTracks.map((mix) => {
                  const isPreviewingMix = mix.enabled && activePreviewMixId === mix.id;
                  const resolvedIds = resolveMixSourceIds(mix, tracks);
                  const sourceSummary = resolvedIds
                    .map((id) => {
                      const trIdx = tracks.findIndex((item) => item.id === id);
                      const tr = trIdx >= 0 ? tracks[trIdx] : null;
                      if (!tr) return null;
                      const g = resolveMixGainDb(mix, tr);
                      const gTxt = g !== 0 ? `(${g > 0 ? `+${g}` : g}dB)` : '';
                      return `#${trIdx + 1}${gTxt}`;
                    })
                    .filter(Boolean)
                    .join(' + ');

                  return (
                    <div
                      key={mix.id}
                      className={`p-2.5 rounded-xl border space-y-2 transition-colors ${
                        isPreviewingMix
                          ? 'bg-violet-500/[0.14] border-violet-400/55 shadow-md shadow-violet-500/10'
                          : mix.enabled
                          ? 'bg-cyan-500/[0.08] border-cyan-500/30'
                          : 'bg-black/25 border-white/[0.04] opacity-55'
                      }`}
                    >
                      <div className="flex items-center justify-between gap-1.5">
                        <label className="flex items-center gap-1.5 cursor-pointer min-w-0">
                          <input
                            type="checkbox"
                            checked={mix.enabled}
                            onChange={(e) =>
                              onUpdateMixedTrack(mix.id, { enabled: e.target.checked })
                            }
                            className="accent-cyan-400 shrink-0"
                          />
                          <span className="text-[11px] font-semibold text-cyan-200 truncate">
                            {t('audio.mixLabel', {
                              tracks:
                                sourceSummary ||
                                mix.source_audio_indices.map((i) => `#${i + 1}`).join(' + '),
                            })}
                          </span>
                          <span className="px-1.5 py-0.5 rounded bg-cyan-500/20 text-[9px] font-mono-num uppercase text-cyan-200 shrink-0">
                            {mix.codec === 'flac'
                              ? t('audio.flacBadge')
                              : mix.codec === 'pcm_s24le'
                              ? 'PCM/ALAC'
                              : 'AAC 320k'}
                          </span>
                        </label>

                        <div className="flex items-center gap-0.5 shrink-0">
                          <button
                            type="button"
                            disabled={resolvedIds.length < 2}
                            onClick={() => onPreviewMixedTrack(mix)}
                            className={`h-6 px-2 rounded-md text-[10px] font-medium flex items-center gap-1 transition-colors cursor-pointer disabled:opacity-35 ${
                              isPreviewingMix
                                ? 'bg-violet-400 text-slate-950 font-semibold'
                                : 'bg-white/[0.07] hover:bg-violet-500/25 text-zinc-200 hover:text-violet-100'
                            }`}
                            title={t('audio.previewMixTitle')}
                          >
                            <Headphones className="w-3 h-3" />
                            <span>
                              {isPreviewingMix ? t('audio.auditioning') : t('audio.audition')}
                            </span>
                          </button>

                          <button
                            type="button"
                            onClick={() => openEditMixBuilder(mix)}
                            className={`p-1 rounded hover:bg-cyan-500/20 transition-colors cursor-pointer ${
                              editingMixId === mix.id && mixEditorOpen
                                ? 'text-cyan-300 bg-cyan-500/15'
                                : 'text-zinc-400 hover:text-cyan-200'
                            }`}
                            title={t('audio.editMixBtnTitle')}
                          >
                            <Pencil className="w-3.5 h-3.5" />
                          </button>

                          <button
                            onClick={() => onSetDefaultTrack('mixed', mix.id)}
                            className={`p-1 rounded hover:bg-white/[0.08] cursor-pointer ${
                              mix.is_default ? 'text-amber-400' : 'text-zinc-600 hover:text-zinc-300'
                            }`}
                            title={t('audio.setDefaultTitle')}
                          >
                            <Star className={`w-3.5 h-3.5 ${mix.is_default ? 'fill-amber-400' : ''}`} />
                          </button>
                          <button
                            onClick={() => onDeleteMixedTrack(mix.id)}
                            className="p-1 rounded hover:bg-rose-500/20 text-zinc-500 hover:text-rose-400 cursor-pointer"
                            title={t('audio.removeMixTitle')}
                          >
                            <Trash2 className="w-3.5 h-3.5" />
                          </button>
                        </div>
                      </div>

                      <input
                        type="text"
                        value={mix.title}
                        onChange={(e) => onUpdateMixedTrack(mix.id, { title: e.target.value })}
                        placeholder={t('audio.mixTitleInputPlaceholder')}
                        className="w-full h-7 px-2 rounded-md bg-black/45 border border-white/[0.08] focus:border-cyan-400/60 text-[11px] text-zinc-100 outline-none"
                      />
                    </div>
                  );
                })}
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
};
