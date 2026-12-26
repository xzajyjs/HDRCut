import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { open, save } from '@tauri-apps/plugin-dialog';
import { Scissors, Volume2, Subtitles, ScanSearch } from 'lucide-react';

import type {
  AdvancedExportConfig,
  AiModelId,
  AiModelProgressEvent,
  AiModelStatus,
  CapturedFrame,
  CutRange,
  DetectedObject,
  EditableAudioTrack,
  EditableSubtitleTrack,
  ExportProgressEvent,
  ExternalAudioInfo,
  ExternalSubtitleInfo,
  HDRCutProjectFile,
  MediaInfo,
  MissingMediaItem,
  MixedAudioTrackConfig,
  MosaicTrack,
  NormalizedBox,
  PlayerStateEvent,
  PromptPoint,
  SegmentPreviewResult,
  TabSession,
  TimelineSelection,
  TimelineTool,
  TimelineVideoClip,
  ToolStatus,
  TrackProgressEvent,
  TrackResult,
  UpdateCheckResult,
  UpdateProgressEvent,
} from './types/media';
import { snapToNearestKeyframe, stepKeyframe } from './utils/segments';
import {
  buildUnifiedKeyframes,
  computeClipLayouts,
  computeTimelineExportPlan,
  createVideoClipFromMedia,
  deleteAudioSegment,
  deleteVideoClipRipple,
  splitAllTracksAt,
  timelineToSource,
} from './utils/timelineClips';

interface PlayTimelineSegment {
  file_path: string;
  source_start: number;
  source_end: number;
  source_duration: number;
  has_audio: boolean;
}

interface ProxyClipMapping {
  tl_start: number;
  tl_end: number;
  pad_x: number;
  pad_y: number;
  inner_w: number;
  inner_h: number;
  is_proxied: boolean;
}

interface PreviewProxyPlan {
  tab_id: string;
  timeline_sig: string;
  quality: string;
  stage: 'full' | 'bridge' | 'building';
  ready_now: boolean;
  uri: string | null;
  clip_mappings: ProxyClipMapping[];
}

interface PreviewProxyProgressEvent {
  tab_id: string;
  timeline_sig: string;
  quality: string;
  stage: 'bridge' | 'full';
  percent: number;
  message: string;
}

interface PreviewProxyReadyEvent {
  tab_id: string;
  timeline_sig: string;
  quality: string;
  stage: 'bridge' | 'full';
  uri: string;
  clip_mappings: ProxyClipMapping[];
}

interface ActiveProxyState {
  timelineSig: string;
  quality: string;
  stage: 'idle' | 'building' | 'bridge' | 'full';
  percent: number;
  uri: string | null;
  clipMappings: ProxyClipMapping[];
}

function mapMosaicTracksForProxy(
  tracks: MosaicTrack[],
  mappings: ProxyClipMapping[]
): MosaicTrack[] {
  if (tracks.length === 0 || mappings.length === 0) return tracks;
  const findMapping = (t: number): ProxyClipMapping | null => {
    for (let i = 0; i < mappings.length; i++) {
      const m = mappings[i];
      if (t <= m.tl_end + 0.02 || i === mappings.length - 1) {
        return m;
      }
    }
    return mappings[mappings.length - 1] ?? null;
  };
  return tracks.map((tr) => ({
    ...tr,
    keyframes: tr.keyframes.map((kf) => {
      const m = findMapping(kf.time);
      if (
        !m ||
        !m.is_proxied ||
        (Math.abs(m.pad_x) < 1e-4 &&
          Math.abs(m.pad_y) < 1e-4 &&
          Math.abs(m.inner_w - 1) < 1e-4 &&
          Math.abs(m.inner_h - 1) < 1e-4)
      ) {
        return kf;
      }
      return {
        ...kf,
        x: m.pad_x + kf.x * m.inner_w,
        y: m.pad_y + kf.y * m.inner_h,
        w: kf.w * m.inner_w,
        h: kf.h * m.inner_h,
      };
    }),
  }));
}

function buildMergedPlaySegments(
  clips: TimelineVideoClip[] | undefined,
  fallbackMedia: MediaInfo | null
): PlayTimelineSegment[] {
  const src =
    clips && clips.length > 0
      ? clips
      : fallbackMedia
      ? [createVideoClipFromMedia(fallbackMedia, 'primary')]
      : [];
  const merged: PlayTimelineSegment[] = [];
  for (const c of src) {
    if (c.source_end <= c.source_start + 0.02) continue;
    const prev = merged[merged.length - 1];
    if (
      prev &&
      prev.file_path === c.file_path &&
      Math.abs(c.source_start - prev.source_end) < 0.05
    ) {
      prev.source_end = Math.max(prev.source_end, c.source_end);
    } else {
      merged.push({
        file_path: c.file_path,
        source_start: Math.max(0, c.source_start),
        source_end: c.source_end,
        source_duration: c.source_duration,
        has_audio: c.has_audio !== false,
      });
    }
  }
  return merged;
}

function computePlaySegmentsSig(tabId: string, segs: PlayTimelineSegment[]): string {
  return `${tabId}|${segs
    .map(
      (s) =>
        `${s.file_path}:${Math.round(s.source_start * 100)}-${Math.round(s.source_end * 100)}`
    )
    .join(';')}`;
}
import { SUPPORTED_VIDEO_EXTENSIONS, getMediaFormatCapabilities } from './utils/formatCapabilities';
import {
  applyRelinkDecisions,
  collectProjectMediaRefs,
  computeTabEditSignature,
  isTabDirty,
  parseProjectFile,
  serializeProject,
} from './utils/project';
import { TabBar } from './components/TabBar';
import { TopBar } from './components/TopBar';
import { VideoViewport } from './components/VideoViewport';
import { PlaybackControls, type PreviewQualityMode } from './components/PlaybackControls';
import { Timeline } from './components/Timeline';
import { CutListPanel } from './components/CutListPanel';
import {
  AudioTrackPanel,
  resolveMixGainDb,
  resolveMixSourceIds,
} from './components/AudioTrackPanel';
import { SubtitlePanel } from './components/SubtitlePanel';
import { ExportProgressBar } from './components/ExportProgressBar';
import { MediaDetailsModal } from './components/MediaDetailsModal';
import { LanguageModal } from './components/LanguageModal';
import { UpdateModal } from './components/UpdateModal';
import { MissingMediaModal } from './components/MissingMediaModal';
import { ExportModal } from './components/ExportModal';
import { UnsavedChangesModal } from './components/UnsavedChangesModal';
import { MosaicPanel } from './components/MosaicPanel';
import { AiModelManagerModal } from './components/AiModelManagerModal';
import {
  MosaicViewportOverlay,
  type MosaicOverlayMode,
} from './components/MosaicViewportOverlay';
import { useI18n } from './i18n';

const INITIAL_PLAYER_STATE: PlayerStateEvent = {
  time_pos: 0,
  duration: 0,
  paused: true,
  volume: 100,
  speed: 1,
  aid: 1,
  sid: 1,
  eof_reached: false,
  hdr_passthrough: true,
};

function createEmptyTab(defaultOutputDir = ''): TabSession {
  return {
    id: `tab_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
    media: null,
    isAnalyzing: false,
    playerError: null,
    playerState: { ...INITIAL_PLAYER_STATE },
    activePanelTab: 'cut',
    cutMode: 'remove',
    ranges: [],
    draftIn: null,
    draftOut: null,
    smartCut: true,
    audioTracks: [],
    mixedTracks: [],
    subtitleTracks: [],
    mosaicTracks: [],
    videoClips: [],
    activePreviewMixId: null,
    outputDir: defaultOutputDir,
    exportFormat: 'mkv',
  };
}

function getDirName(filePath: string): string {
  const idx = Math.max(filePath.lastIndexOf('/'), filePath.lastIndexOf('\\'));
  return idx > 0 ? filePath.slice(0, idx) : '';
}

function getBaseNameWithoutExt(fileName: string): string {
  const dot = fileName.lastIndexOf('.');
  return dot > 0 ? fileName.slice(0, dot) : fileName;
}

function joinPath(dir: string, fileName: string): string {
  const sep = dir.includes('\\') ? '\\' : '/';
  const cleanDir = dir.replace(/[\\/]+$/, '');
  return `${cleanDir}${sep}${fileName}`;
}

function sanitizeFilePart(s: string): string {
  return s.replace(/[\\/:*?"<>|]/g, '_').trim();
}

function buildExportSubtitleFileName(
  videoBaseName: string,
  trackOrderZeroBased: number,
  title: string,
  language: string,
  ext: string
): string {
  const num = String(trackOrderZeroBased + 1).padStart(2, '0');
  const safeTitle = sanitizeFilePart(title || `sub${trackOrderZeroBased + 1}`);
  const safeLang = sanitizeFilePart(language || '').toLowerCase();
  const langSuffix = safeLang ? ` [${safeLang}]` : '';
  return `${videoBaseName} - ${num}_${safeTitle}${langSuffix}.${ext}`;
}

function audioExtForCodec(codec: string): string {
  const c = codec.toLowerCase();
  if (c === 'aac') return 'm4a';
  if (c === 'flac') return 'flac';
  if (c === 'ac3') return 'ac3';
  if (c === 'eac3') return 'eac3';
  if (c.startsWith('dts')) return 'dts';
  if (c === 'truehd') return 'thd';
  if (c === 'opus') return 'opus';
  if (c === 'mp3') return 'mp3';
  if (c === 'vorbis') return 'ogg';
  if (c.startsWith('pcm_')) return 'wav';
  if (c === 'alac') return 'm4a';
  return 'mka';
}

function subtitleExtForCodec(codec: string): string {
  const c = codec.toLowerCase();
  if (c === 'ass' || c === 'ssa') return 'ass';
  if (c === 'webvtt') return 'vtt';
  if (c === 'hdmv_pgs_subtitle') return 'sup';
  return 'srt';
}

const APP_VERSION = '2.5.7';
const AUTO_UPDATE_STORAGE_KEY = 'hdrcut.autoUpdate';
const LAYOUT_STORAGE_KEY = 'hdrcut.layoutPrefs.v1';
const DEFAULT_INSPECTOR_WIDTH = 385;
const DEFAULT_TIMELINE_HEIGHT = 216;
const MAX_HISTORY_STEPS = 80;

interface LayoutPrefs {
  inspectorWidth: number;
  timelineHeight: number;
}

function clampInspectorWidth(w: number, winW = typeof window !== 'undefined' ? window.innerWidth : 1380): number {
  const maxAllowed = Math.max(300, Math.min(640, winW - 420));
  return Math.round(Math.min(maxAllowed, Math.max(280, w)));
}

function clampTimelineHeight(h: number, winH = typeof window !== 'undefined' ? window.innerHeight : 880): number {
  const maxAllowed = Math.max(180, Math.min(500, Math.floor(winH * 0.56)));
  return Math.round(Math.min(maxAllowed, Math.max(132, h)));
}

function loadLayoutPrefs(): LayoutPrefs {
  try {
    const raw = window.localStorage.getItem(LAYOUT_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<LayoutPrefs>;
      return {
        inspectorWidth: clampInspectorWidth(
          typeof parsed.inspectorWidth === 'number' ? parsed.inspectorWidth : DEFAULT_INSPECTOR_WIDTH
        ),
        timelineHeight: clampTimelineHeight(
          typeof parsed.timelineHeight === 'number' ? parsed.timelineHeight : DEFAULT_TIMELINE_HEIGHT
        ),
      };
    }
  } catch {
    // ignore storage errors
  }
  return {
    inspectorWidth: clampInspectorWidth(DEFAULT_INSPECTOR_WIDTH),
    timelineHeight: clampTimelineHeight(DEFAULT_TIMELINE_HEIGHT),
  };
}

function saveLayoutPrefs(prefs: LayoutPrefs): void {
  try {
    window.localStorage.setItem(LAYOUT_STORAGE_KEY, JSON.stringify(prefs));
  } catch {
    // ignore storage errors
  }
}

interface WorkspaceSnapshot {
  tabs: TabSession[];
  activeTabId: string;
}

function cloneTabsForHistory(list: TabSession[]): TabSession[] {
  return list.map((tab) => ({
    ...tab,
    // MediaInfo is immutable after analysis and holds large keyframe arrays
    media: tab.media,
    isAnalyzing: false,
    playerState: { ...tab.playerState },
    ranges: tab.ranges.map((r) => ({ ...r })),
    audioTracks: tab.audioTracks.map((a) => ({
      ...a,
      cut_ranges: a.cut_ranges ? a.cut_ranges.map((r) => ({ ...r })) : undefined,
      split_points: a.split_points ? [...a.split_points] : undefined,
    })),
    mixedTracks: tab.mixedTracks.map((m) => ({
      ...m,
      source_audio_indices: [...m.source_audio_indices],
      gains_db: { ...m.gains_db },
      source_track_ids: m.source_track_ids ? [...m.source_track_ids] : undefined,
      gains_by_id: m.gains_by_id ? { ...m.gains_by_id } : undefined,
    })),
    subtitleTracks: tab.subtitleTracks.map((s) => ({ ...s })),
    mosaicTracks: (tab.mosaicTracks || []).map((mo) => ({
      ...mo,
      keyframes: mo.keyframes.map((k) => ({ ...k })),
    })),
    videoClips: (tab.videoClips || []).map((vc) => ({ ...vc })),
  }));
}

function needsFullPlayerResync(
  a: TabSession | undefined,
  b: TabSession | undefined
): boolean {
  if (!a || !b) return true;
  if (a.id !== b.id) return true;
  if ((a.media?.file_path ?? null) !== (b.media?.file_path ?? null)) return true;
  const extA1 = a.audioTracks
    .filter((x) => x.source_kind === 'external')
    .map((x) => x.file_path || '');
  const extA2 = b.audioTracks
    .filter((x) => x.source_kind === 'external')
    .map((x) => x.file_path || '');
  if (extA1.length !== extA2.length || extA1.some((p, i) => p !== extA2[i])) return true;
  const extS1 = a.subtitleTracks
    .filter((x) => x.source_kind === 'external')
    .map((x) => x.file_path || '');
  const extS2 = b.subtitleTracks
    .filter((x) => x.source_kind === 'external')
    .map((x) => x.file_path || '');
  if (extS1.length !== extS2.length || extS1.some((p, i) => p !== extS2[i])) return true;
  return false;
}

function loadAutoUpdatePref(): boolean {
  try {
    return window.localStorage.getItem(AUTO_UPDATE_STORAGE_KEY) !== 'false';
  } catch {
    return true;
  }
}

export function App() {
  const { t, locale, needsLanguageSetup } = useI18n();
  const [toolStatus, setToolStatus] = useState<ToolStatus | null>(null);
  const [isNativeReady, setIsNativeReady] = useState(false);
  const [showDetails, setShowDetails] = useState(false);
  const [showUpdateModal, setShowUpdateModal] = useState(false);
  const [showExportModal, setShowExportModal] = useState(false);

  // Dynamic Object Mosaic (HDRCut 2.0) state
  const [aiModelStatus, setAiModelStatus] = useState<AiModelStatus | null>(null);
  const [activeAiModelId, setActiveAiModelId] = useState<AiModelId>(() => {
    try {
      const saved = window.localStorage.getItem('hdrcut.activeAiModelId');
      if (
        saved === 'yolo11n' ||
        saved === 'yolo11s' ||
        saved === 'yolo11m' ||
        saved === 'yolo11l' ||
        saved === 'yolo11x'
      ) {
        return saved;
      }
    } catch {
      // ignore storage errors
    }
    return 'yolo11s';
  });
  const [aiModelProgress, setAiModelProgress] = useState<AiModelProgressEvent | null>(null);
  const [downloadingModelId, setDownloadingModelId] = useState<string | null>(null);
  const [showModelManager, setShowModelManager] = useState(false);
  const [isTrackingMosaic, setIsTrackingMosaic] = useState(false);
  const [trackProgress, setTrackProgress] = useState<TrackProgressEvent | null>(null);
  const [trackDirection, setTrackDirection] = useState<'bidirectional' | 'forward'>('bidirectional');
  const [stopOnSceneCut, setStopOnSceneCut] = useState(true);
  const [selectedMosaicId, setSelectedMosaicId] = useState<string | null>(null);
  const [mosaicOverlay, setMosaicOverlay] = useState<{
    mode: MosaicOverlayMode;
    frame: CapturedFrame;
    anchorTime: number;
    detectedObjects: DetectedObject[];
    isDetecting: boolean;
    initialBox: NormalizedBox | null;
    initialTextQuery?: string;
    adjustTrackId?: string;
  } | null>(null);
  const [pendingCloseAction, setPendingCloseAction] = useState<{
    kind: 'video' | 'tab' | 'window';
    tabId?: string;
    names: string[];
  } | null>(null);
  const bypassClosePromptRef = useRef(false);
  const [isDraggingFile, setIsDraggingFile] = useState(false);
  const [skimmingEnabled, setSkimmingEnabled] = useState(false);

  // HDRCut 2.5 NLE Timeline Tool (Select [V] vs Razor Blade Split [C]) & Native libmpv EDL Sync
  const [timelineTool, setTimelineTool] = useState<TimelineTool>('select');
  const [selectedTimelineItem, setSelectedTimelineItem] = useState<TimelineSelection>(null);
  const loadedTimelineSigRef = useRef<string>('');

  // Cached real audio waveforms keyed by `${filePath}#${audioIndex}`
  const [audioWaveforms, setAudioWaveforms] = useState<Record<string, number[]>>({});
  const waveformInFlightRef = useRef<Set<string>>(new Set());

  // Resizable workspace panel dimensions (persisted automatically in localStorage)
  const [layoutPrefs, setLayoutPrefs] = useState<LayoutPrefs>(loadLayoutPrefs);
  const [activeSplitter, setActiveSplitter] = useState<'inspector' | 'timeline' | null>(null);
  const layoutPrefsRef = useRef(layoutPrefs);
  layoutPrefsRef.current = layoutPrefs;

  useEffect(() => {
    const onResize = () => {
      setLayoutPrefs((prev) => ({
        inspectorWidth: clampInspectorWidth(prev.inspectorWidth),
        timelineHeight: clampTimelineHeight(prev.timelineHeight),
      }));
    };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  const startResizeInspector = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    const startX = e.clientX;
    const startWidth = layoutPrefsRef.current.inspectorWidth;
    setActiveSplitter('inspector');

    const onMove = (ev: PointerEvent) => {
      const nextWidth = clampInspectorWidth(startWidth + (startX - ev.clientX));
      setLayoutPrefs((prev) => ({ ...prev, inspectorWidth: nextWidth }));
    };
    const onUp = () => {
      setActiveSplitter(null);
      saveLayoutPrefs(layoutPrefsRef.current);
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  }, []);

  const startResizeTimeline = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    const startY = e.clientY;
    const startHeight = layoutPrefsRef.current.timelineHeight;
    setActiveSplitter('timeline');

    const onMove = (ev: PointerEvent) => {
      const nextHeight = clampTimelineHeight(startHeight + (startY - ev.clientY));
      setLayoutPrefs((prev) => ({ ...prev, timelineHeight: nextHeight }));
    };
    const onUp = () => {
      setActiveSplitter(null);
      saveLayoutPrefs(layoutPrefsRef.current);
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  }, []);

  const resetInspectorWidth = useCallback(() => {
    const next = {
      ...layoutPrefsRef.current,
      inspectorWidth: clampInspectorWidth(DEFAULT_INSPECTOR_WIDTH),
    };
    setLayoutPrefs(next);
    saveLayoutPrefs(next);
  }, []);

  const resetTimelineHeight = useCallback(() => {
    const next = {
      ...layoutPrefsRef.current,
      timelineHeight: clampTimelineHeight(DEFAULT_TIMELINE_HEIGHT),
    };
    setLayoutPrefs(next);
    saveLayoutPrefs(next);
  }, []);

  // Auto-update state (background check on startup + manual check + full self-update)
  const [autoUpdateEnabled, setAutoUpdateEnabled] = useState<boolean>(loadAutoUpdatePref);
  const [isCheckingUpdate, setIsCheckingUpdate] = useState(false);
  const [updateCheckResult, setUpdateCheckResult] = useState<UpdateCheckResult | null>(null);
  const [updateCheckError, setUpdateCheckError] = useState<string | null>(null);
  const [updateProgress, setUpdateProgress] = useState<UpdateProgressEvent | null>(null);
  const autoUpdateTriggeredRef = useRef(false);

  // Multi-tab state (each tab holds completely independent video & edit configurations)
  const [tabs, setTabs] = useState<TabSession[]>(() => [createEmptyTab()]);
  const [activeTabId, setActiveTabId] = useState<string>(() => '');

  // Ensure activeTabId always points to a valid tab
  const effectiveActiveTabId = useMemo(() => {
    if (activeTabId && tabs.some((t) => t.id === activeTabId)) return activeTabId;
    return tabs[0]?.id || '';
  }, [activeTabId, tabs]);

  const activeTab = useMemo(
    () => tabs.find((t) => t.id === effectiveActiveTabId) || tabs[0],
    [tabs, effectiveActiveTabId]
  );

  // Refs for fresh state inside native Tauri event callbacks
  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;
  const activeTabIdRef = useRef(effectiveActiveTabId);
  activeTabIdRef.current = effectiveActiveTabId;
  const [viewportSyncRev, setViewportSyncRev] = useState(0);
  const [previewQuality, setPreviewQuality] = useState<PreviewQualityMode>(() => {
    try {
      const saved = window.localStorage.getItem('hdrcut.previewQuality');
      if (saved === 'auto' || saved === '720p' || saved === '540p' || saved === 'original') {
        return saved;
      }
    } catch {
      // ignore
    }
    return 'auto';
  });
  const [activeProxy, setActiveProxy] = useState<ActiveProxyState>({
    timelineSig: '',
    quality: '720p',
    stage: 'idle',
    percent: 0,
    uri: null,
    clipMappings: [],
  });
  const activeProxyRef = useRef(activeProxy);
  activeProxyRef.current = activeProxy;
  const loadedProxyUriRef = useRef<string>('');
  const pendingFullProxyRef = useRef<PreviewProxyReadyEvent | null>(null);
  const switchGuardUntilRef = useRef(0);

  // Global Undo / Redo history stacks (covers all tabs, cuts, audio, subtitles, project loads)
  const historyRef = useRef<{
    past: WorkspaceSnapshot[];
    future: WorkspaceSnapshot[];
    lastKey: string;
    lastAt: number;
  }>({
    past: [],
    future: [],
    lastKey: '',
    lastAt: 0,
  });
  const [historyCounts, setHistoryCounts] = useState({ past: 0, future: 0 });
  const lastUndoRedoAtRef = useRef(0);

  const recordHistory = useCallback((coalesceKey?: string) => {
    const now = performance.now();
    const h = historyRef.current;
    if (
      coalesceKey &&
      h.lastKey === coalesceKey &&
      now - h.lastAt < 650 &&
      h.past.length > 0
    ) {
      h.lastAt = now;
      if (h.future.length > 0) {
        h.future = [];
        setHistoryCounts({ past: h.past.length, future: 0 });
      }
      return;
    }

    const snap: WorkspaceSnapshot = {
      tabs: cloneTabsForHistory(tabsRef.current),
      activeTabId: activeTabIdRef.current,
    };
    h.past.push(snap);
    if (h.past.length > MAX_HISTORY_STEPS) {
      h.past.shift();
    }
    h.future = [];
    h.lastKey = coalesceKey || '';
    h.lastAt = now;
    setHistoryCounts({ past: h.past.length, future: 0 });
  }, []);

  // Project (.hdrcut) state & missing media relink modal state
  const [currentProjectPath, setCurrentProjectPath] = useState<string | null>(null);
  const currentProjectPathRef = useRef(currentProjectPath);
  currentProjectPathRef.current = currentProjectPath;
  const [pendingProject, setPendingProject] = useState<HDRCutProjectFile | null>(null);
  const [pendingProjectPath, setPendingProjectPath] = useState<string | null>(null);
  const [missingMediaItems, setMissingMediaItems] = useState<MissingMediaItem[]>([]);
  const [isLoadingProject, setIsLoadingProject] = useState(false);
  const isLoadingProjectRef = useRef(isLoadingProject);
  isLoadingProjectRef.current = isLoadingProject;

  const currentProjectName = useMemo(() => {
    if (!currentProjectPath) return null;
    const idx = Math.max(currentProjectPath.lastIndexOf('/'), currentProjectPath.lastIndexOf('\\'));
    const base = idx >= 0 ? currentProjectPath.slice(idx + 1) : currentProjectPath;
    return base.replace(/\.hdrcut$/i, '') || base;
  }, [currentProjectPath]);

  // Final Cut Pro–style timeline skimming state (keeps cyan playhead anchored while previewing hover frame)
  const skimRef = useRef<{
    active: boolean;
    anchorTime: number;
    currentSkimTime: number;
    wasPlaying: boolean;
    lastSeekAt: number;
    exactTimer: number | null;
  }>({
    active: false,
    anchorTime: 0,
    currentSkimTime: 0,
    wasPlaying: false,
    lastSeekAt: 0,
    exactTimer: null,
  });

  const clearSkimTimer = useCallback(() => {
    if (skimRef.current.exactTimer !== null) {
      window.clearTimeout(skimRef.current.exactTimer);
      skimRef.current.exactTimer = null;
    }
  }, []);

  const handleSkimEnd = useCallback(
    (restoreFrame = true) => {
      clearSkimTimer();
      if (!skimRef.current.active) return;
      const { anchorTime, wasPlaying } = skimRef.current;
      skimRef.current.active = false;
      if (restoreFrame) {
        switchGuardUntilRef.current = performance.now() + 200;
        invoke('player_seek', { seconds: anchorTime, exact: true }).catch(() => {});
        if (wasPlaying) {
          invoke('player_set_pause', { paused: false }).catch(() => {});
        }
      }
    },
    [clearSkimTimer]
  );

  const handleToggleSkimming = useCallback(() => {
    setSkimmingEnabled((prev) => {
      if (prev) handleSkimEnd(true);
      return !prev;
    });
  }, [handleSkimEnd]);

  // Global export / extraction progress bar
  const [exportProgress, setExportProgress] = useState<ExportProgressEvent | null>(null);
  const [isExtracting, setIsExtracting] = useState(false);

  const isExporting = exportProgress?.status === 'running' || isExtracting;
  const isExportingRef = useRef(isExporting);
  isExportingRef.current = isExporting;

  // Auto-Update Actions
  const handleToggleAutoUpdate = useCallback((enabled: boolean) => {
    setAutoUpdateEnabled(enabled);
    try {
      window.localStorage.setItem(AUTO_UPDATE_STORAGE_KEY, enabled ? 'true' : 'false');
    } catch {
      // ignore storage errors
    }
  }, []);

  const handleInstallUpdate = useCallback(async (resOverride?: UpdateCheckResult) => {
    const target = resOverride ?? updateCheckResult;
    if (!target || !target.has_update || !target.asset_url || !target.asset_name) return;
    if (isExportingRef.current) return;

    setUpdateProgress({
      stage: 'downloading',
      percent: 0,
      downloaded_bytes: 0,
      total_bytes: target.asset_size,
      message: '0%',
    });

    try {
      await invoke('install_app_update', {
        assetUrl: target.asset_url,
        assetName: target.asset_name,
        assetSize: target.asset_size,
      });
    } catch (err) {
      const msg = String(err);
      if (msg === 'CANCELLED') {
        setUpdateProgress(null);
      } else {
        setUpdateProgress({
          stage: 'error',
          percent: 0,
          downloaded_bytes: 0,
          total_bytes: target.asset_size,
          message: msg,
        });
      }
    }
  }, [updateCheckResult]);

  const handleCancelUpdate = useCallback(() => {
    invoke('cancel_app_update').catch(() => {});
  }, []);

  const handleCheckUpdate = useCallback(
    async (isBackgroundAuto = false) => {
      setIsCheckingUpdate(true);
      if (!isBackgroundAuto) {
        setUpdateCheckError(null);
      }
      try {
        const res = await invoke<UpdateCheckResult>('check_app_update');
        setUpdateCheckResult(res);
        setUpdateCheckError(null);

        // Fully automatic download & install when launched with auto-update enabled
        if (
          isBackgroundAuto &&
          res.has_update &&
          res.can_self_update &&
          res.asset_url &&
          res.asset_name &&
          !isExportingRef.current &&
          !autoUpdateTriggeredRef.current
        ) {
          autoUpdateTriggeredRef.current = true;
          void handleInstallUpdate(res);
        }
      } catch (err) {
        if (!isBackgroundAuto) {
          setUpdateCheckError(String(err));
        }
      } finally {
        setIsCheckingUpdate(false);
      }
    },
    [handleInstallUpdate]
  );

  const handleCheckUpdateRef = useRef(handleCheckUpdate);
  handleCheckUpdateRef.current = handleCheckUpdate;

  // Startup background auto-check (when auto-update setting is enabled)
  useEffect(() => {
    if (!autoUpdateEnabled) return;
    const timer = window.setTimeout(() => {
      void handleCheckUpdateRef.current(true);
    }, 2200);
    return () => window.clearTimeout(timer);
    // Run once on startup based on initial preference
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Helper to update a specific tab (defaults to active tab)
  const updateTab = useCallback((tabId: string, updater: (prev: TabSession) => TabSession) => {
    setTabs((prev) => prev.map((t) => (t.id === tabId ? updater(t) : t)));
  }, []);

  const updateActiveTab = useCallback(
    (updater: (prev: TabSession) => TabSession) => {
      const id = activeTabIdRef.current;
      if (!id) return;
      setTabs((prev) => prev.map((t) => (t.id === id ? updater(t) : t)));
    },
    []
  );

  // Sync the single shared native libmpv engine to a given TabSession
  const syncPlayerToTab = useCallback(async (tab: TabSession) => {
    switchGuardUntilRef.current = performance.now() + 450;

    if (!tab.media) {
      loadedTimelineSigRef.current = '';
      loadedProxyUriRef.current = '';
      pendingFullProxyRef.current = null;
      await invoke('preview_cancel_proxy').catch(() => {});
      await invoke('player_stop').catch(() => {});
      return;
    }

    try {
      loadedProxyUriRef.current = '';
      pendingFullProxyRef.current = null;
      await invoke<string>('player_init');
      setIsNativeReady(true);
      const segs = buildMergedPlaySegments(tab.videoClips, tab.media);
      const sig = computePlaySegmentsSig(tab.id, segs);
      loadedTimelineSigRef.current = sig;
      await invoke('player_load_timeline', {
        segments: segs,
        hdrFormat: tab.media.video?.hdr_format ?? null,
        startTime: tab.playerState.time_pos > 0.05 ? tab.playerState.time_pos : null,
        startPaused: true,
      });
      setViewportSyncRev((n) => n + 1);

      // Re-attach external audio & subtitle files and capture exact libmpv-assigned IDs
      const newAidMap = new Map<string, number>();
      for (const extA of tab.audioTracks) {
        if (extA.source_kind === 'external' && extA.file_path) {
          const assignedAid = await invoke<number>('player_add_audio_file', {
            filePath: extA.file_path,
          }).catch(() => extA.mpv_aid);
          newAidMap.set(extA.id, assignedAid);
        }
      }
      const newSidMap = new Map<string, number>();
      for (const extS of tab.subtitleTracks) {
        if (extS.source_kind === 'external' && extS.file_path) {
          const assignedSid = await invoke<number>('player_add_subtitle_file', {
            filePath: extS.file_path,
          }).catch(() => extS.mpv_sid);
          newSidMap.set(extS.id, assignedSid);
        }
      }

      const activeAudioTrack = tab.audioTracks.find((a) => a.mpv_aid === tab.playerState.aid);
      const restoredAid =
        (activeAudioTrack && newAidMap.get(activeAudioTrack.id)) ?? tab.playerState.aid;

      const activeSubTrack = tab.subtitleTracks.find((s) => s.mpv_sid === tab.playerState.sid);
      const restoredSid =
        (activeSubTrack && newSidMap.get(activeSubTrack.id)) ?? tab.playerState.sid;

      if (newAidMap.size > 0 || newSidMap.size > 0) {
        updateTab(tab.id, (prev) => ({
          ...prev,
          audioTracks: prev.audioTracks.map((a) =>
            newAidMap.has(a.id) ? { ...a, mpv_aid: newAidMap.get(a.id)! } : a
          ),
          subtitleTracks: prev.subtitleTracks.map((s) =>
            newSidMap.has(s.id) ? { ...s, mpv_sid: newSidMap.get(s.id)! } : s
          ),
          playerState: { ...prev.playerState, aid: restoredAid, sid: restoredSid },
        }));
      }

      // Restore tab's playback settings (audio track or active live mix, per-track gain/offset/trim, subtitle track, speed, volume, HDR)
      const hydratedAudio = tab.audioTracks.map((a) =>
        newAidMap.has(a.id) ? { ...a, mpv_aid: newAidMap.get(a.id)! } : a
      );
      const activeMix = tab.activePreviewMixId
        ? tab.mixedTracks.find((m) => m.id === tab.activePreviewMixId)
        : null;
      if (activeMix && activeMix.enabled) {
        const srcIds = resolveMixSourceIds(activeMix, hydratedAudio);
        const mixSources = srcIds
          .map((id) => hydratedAudio.find((tr) => tr.id === id))
          .filter((tr): tr is EditableAudioTrack => Boolean(tr && tr.mpv_aid > 0))
          .map((tr) => ({
            file_path: tr.source_kind === 'external' ? tr.file_path || '' : tab.media!.file_path,
            mpv_aid: tr.mpv_aid,
            is_external: tr.source_kind === 'external',
            gain_db: (tr.gain_db || 0) + resolveMixGainDb(activeMix, tr),
            offset_sec: tr.offset_sec || 0,
            trim_start: tr.trim_start || 0,
            trim_end: tr.trim_end ?? null,
            source_duration: tr.source_duration || tab.media!.duration || 0,
            cut_ranges: (tr.cut_ranges || []).map((c) => ({ start: c.start, end: c.end })),
          }));
        if (mixSources.length >= 2) {
          await invoke('player_set_audio_playback_spec', {
            spec: {
              mode: 'mix',
              enabled: true,
              mix_sources: mixSources,
              mix_normalize: activeMix.normalize,
            },
          }).catch(() => {});
        } else {
          await invoke('player_set_audio_playback_spec', {
            spec: { mode: 'none', enabled: false },
          }).catch(() => {});
        }
      } else {
        const restoredAudio = hydratedAudio.find((a) => a.mpv_aid === restoredAid);
        if (restoredAudio && restoredAudio.enabled) {
          await invoke('player_set_audio_playback_spec', {
            spec: {
              mode: 'single',
              file_path:
                restoredAudio.source_kind === 'external'
                  ? restoredAudio.file_path || ''
                  : tab.media.file_path,
              mpv_aid: restoredAudio.mpv_aid,
              is_external: restoredAudio.source_kind === 'external',
              enabled: true,
              gain_db: restoredAudio.gain_db || 0,
              offset_sec: restoredAudio.offset_sec || 0,
              trim_start: restoredAudio.trim_start || 0,
              trim_end: restoredAudio.trim_end ?? null,
              source_duration: restoredAudio.source_duration || tab.media.duration || 0,
              cut_ranges: (restoredAudio.cut_ranges || []).map((c) => ({
                start: c.start,
                end: c.end,
              })),
              mix_sources: [],
              mix_normalize: false,
            },
          }).catch(() => {});
        } else {
          await invoke('player_set_audio_playback_spec', {
            spec: { mode: 'none', enabled: false },
          }).catch(() => {});
        }
      }
      await invoke('player_set_subtitle_track', { sid: restoredSid }).catch(() => {});
      await invoke('player_set_sub_delay', { seconds: activeSubTrack?.delay_sec ?? 0 }).catch(
        () => {}
      );
      await invoke('player_set_speed', { speed: tab.playerState.speed }).catch(() => {});
      await invoke('player_set_volume', { volume: tab.playerState.volume }).catch(() => {});
      await invoke('player_set_hdr', { enabled: tab.playerState.hdr_passthrough }).catch(() => {});
    } catch (err) {
      updateTab(tab.id, (prev) => ({
        ...prev,
        playerError: t('msg.switchLoadFail', { err: String(err) }),
      }));
    }
  }, [t, updateTab]);

  // Global Undo / Redo execution
  const applyHistoryStep = useCallback(
    async (direction: 'undo' | 'redo') => {
      if (isExportingRef.current || isLoadingProjectRef.current) return;
      const h = historyRef.current;
      const sourceStack = direction === 'undo' ? h.past : h.future;
      const targetStack = direction === 'undo' ? h.future : h.past;
      if (sourceStack.length === 0) return;

      handleSkimEnd(false);

      const currentSnap: WorkspaceSnapshot = {
        tabs: cloneTabsForHistory(tabsRef.current),
        activeTabId: activeTabIdRef.current,
      };
      const targetSnap = sourceStack.pop()!;
      targetStack.push(currentSnap);
      if (targetStack.length > MAX_HISTORY_STEPS) {
        targetStack.shift();
      }
      h.lastKey = '';
      h.lastAt = 0;
      setHistoryCounts({ past: h.past.length, future: h.future.length });

      const prevActive = tabsRef.current.find((tb) => tb.id === activeTabIdRef.current);
      const rawNextActive =
        targetSnap.tabs.find((tb) => tb.id === targetSnap.activeTabId) || targetSnap.tabs[0];

      const sameVideoInSameTab = Boolean(
        prevActive &&
          rawNextActive &&
          prevActive.id === rawNextActive.id &&
          (prevActive.media?.file_path ?? null) === (rawNextActive.media?.file_path ?? null)
      );

      // Keep live playhead when undoing/redoing edits on the same video
      const restoredTabs = sameVideoInSameTab
        ? targetSnap.tabs.map((tb) =>
            tb.id === rawNextActive!.id
              ? {
                  ...tb,
                  playerState: {
                    ...tb.playerState,
                    time_pos: prevActive!.playerState.time_pos,
                    paused: prevActive!.playerState.paused,
                  },
                }
              : tb
          )
        : targetSnap.tabs;

      const nextActive =
        restoredTabs.find((tb) => tb.id === targetSnap.activeTabId) || restoredTabs[0];

      setShowDetails(false);
      setTabs(restoredTabs);
      setActiveTabId(nextActive.id);
      activeTabIdRef.current = nextActive.id;

      if (needsFullPlayerResync(prevActive, nextActive)) {
        await syncPlayerToTab(nextActive);
      } else if (nextActive?.media) {
        if (prevActive && nextActive.playerState.sid !== prevActive.playerState.sid) {
          invoke('player_set_subtitle_track', { sid: nextActive.playerState.sid }).catch(() => {});
        }
        const nextSub = nextActive.subtitleTracks.find(
          (s) => s.mpv_sid === nextActive.playerState.sid
        );
        const prevSub = prevActive?.subtitleTracks.find(
          (s) => s.mpv_sid === prevActive.playerState.sid
        );
        if (
          (nextSub?.delay_sec ?? 0) !== (prevSub?.delay_sec ?? 0) ||
          nextActive.playerState.sid !== prevActive?.playerState.sid
        ) {
          invoke('player_set_sub_delay', { seconds: nextSub?.delay_sec ?? 0 }).catch(() => {});
        }
      }
    },
    [handleSkimEnd, syncPlayerToTab]
  );

  const handleUndo = useCallback(() => {
    void applyHistoryStep('undo');
  }, [applyHistoryStep]);

  const handleRedo = useCallback(() => {
    void applyHistoryStep('redo');
  }, [applyHistoryStep]);

  // Project (.hdrcut) Save / Export / Import / Relink Missing Media
  const handleSaveProject = useCallback(
    async (forceSaveAs = false): Promise<boolean> => {
      if (isExportingRef.current || isLoadingProjectRef.current) return false;

      let targetPath = !forceSaveAs ? currentProjectPathRef.current : null;
      if (!targetPath) {
        const curTab =
          tabsRef.current.find((tb) => tb.id === activeTabIdRef.current) || tabsRef.current[0];
        const fallbackDir =
          curTab?.outputDir || (curTab?.media ? getDirName(curTab.media.file_path) : '');
        const suggestedBase = curTab?.media
          ? getBaseNameWithoutExt(curTab.media.file_name)
          : 'HDRCut-Project';
        const defaultPath =
          currentProjectPathRef.current ||
          (fallbackDir ? joinPath(fallbackDir, `${suggestedBase}.hdrcut`) : `${suggestedBase}.hdrcut`);

        const chosen = await save({
          title: t('proj.saveDialogTitle'),
          defaultPath,
          filters: [{ name: t('proj.fileFilterName'), extensions: ['hdrcut'] }],
        });
        if (!chosen) return false;
        targetPath = /\.hdrcut$/i.test(chosen) ? chosen : `${chosen}.hdrcut`;
      }

      const idx = Math.max(targetPath.lastIndexOf('/'), targetPath.lastIndexOf('\\'));
      const fileName = idx >= 0 ? targetPath.slice(idx + 1) : targetPath;
      const projName = fileName.replace(/\.hdrcut$/i, '') || 'HDRCut Project';

      try {
        const payload = serializeProject(
          tabsRef.current,
          activeTabIdRef.current,
          projName,
          APP_VERSION
        );
        await invoke('save_project', {
          filePath: targetPath,
          content: JSON.stringify(payload, null, 2),
        });
        setCurrentProjectPath(targetPath);
        // Mark all currently saved tabs as clean so closing them won't prompt unnecessarily
        setTabs((prev) =>
          prev.map((tb) =>
            tb.media ? { ...tb, savedSignature: computeTabEditSignature(tb) } : tb
          )
        );
        setExportProgress({
          status: 'done',
          percent: 100,
          out_time_sec: 0,
          expected_duration_sec: 0,
          speed: '',
          written_bytes: 0,
          message: t('proj.savedToast', { name: fileName }),
          output_path: targetPath,
        });
        return true;
      } catch (err) {
        setExportProgress({
          status: 'error',
          percent: 0,
          out_time_sec: 0,
          expected_duration_sec: 0,
          speed: '',
          written_bytes: 0,
          message: t('proj.saveFail', { err: String(err) }),
          output_path: targetPath,
        });
        return false;
      }
    },
    [t]
  );

  const hydrateAndLoadProject = useCallback(
    async (project: HDRCutProjectFile, projectFilePath: string) => {
      setIsLoadingProject(true);
      setShowDetails(false);
      handleSkimEnd(false);

      setExportProgress({
        status: 'running',
        percent: 20,
        out_time_sec: 0,
        expected_duration_sec: 0,
        speed: '',
        written_bytes: 0,
        message: t('proj.loadingMsg'),
        output_path: projectFilePath,
      });

      try {
        const savedTabs = project.tabs.length > 0 ? project.tabs : [];
        const hydratedTabs: TabSession[] = [];

        for (let tabIdx = 0; tabIdx < savedTabs.length; tabIdx++) {
          const st = savedTabs[tabIdx];
          const baseTab = createEmptyTab(st.output_dir || '');
          baseTab.exportFormat = st.export_format === 'mp4' ? 'mp4' : 'mkv';
          baseTab.cutMode = st.cut_mode === 'keep' ? 'keep' : 'remove';
          baseTab.smartCut = st.smart_cut !== false;
          baseTab.activePanelTab =
            st.active_panel_tab === 'audio' || st.active_panel_tab === 'subtitle'
              ? st.active_panel_tab
              : 'cut';

          if (!st.video_path) {
            hydratedTabs.push(baseTab);
            continue;
          }

          try {
            const info = await invoke<MediaInfo>('analyze_media', { filePath: st.video_path });

            // Rebuild audio tracks (internal + external in saved order)
            const internalAudioMap = new Map(
              info.audio_tracks.map((tr) => [tr.audio_index, tr])
            );
            const rebuiltAudio: EditableAudioTrack[] = [];
            let nextTempAid = info.audio_tracks.length + 1;

            if (st.audio_tracks && st.audio_tracks.length > 0) {
              for (let ai = 0; ai < st.audio_tracks.length; ai++) {
                const sa = st.audio_tracks[ai];
                if (sa.source_kind === 'internal') {
                  const raw = internalAudioMap.get(sa.audio_index);
                  if (!raw) continue;
                  rebuiltAudio.push({
                    id: `int_a_${raw.audio_index}`,
                    source_kind: 'internal',
                    audio_index: raw.audio_index,
                    mpv_aid: raw.mpv_aid,
                    codec_name: raw.codec_name,
                    channel_layout: raw.channel_layout,
                    sample_rate: raw.sample_rate,
                    bit_rate: raw.bit_rate,
                    language: sa.language ?? raw.language ?? '',
                    title: sa.title || raw.title || `音轨 ${ai + 1}`,
                    original_title: raw.title || '',
                    enabled: sa.enabled,
                    is_default: sa.is_default,
                    gain_db: typeof sa.gain_db === 'number' ? sa.gain_db : 0,
                    source_duration: info.duration,
                    offset_sec: typeof sa.offset_sec === 'number' ? sa.offset_sec : 0,
                    trim_start: typeof sa.trim_start === 'number' ? sa.trim_start : 0,
                    trim_end: typeof sa.trim_end === 'number' ? sa.trim_end : null,
                    sync_with_video: sa.sync_with_video !== false,
                    cut_ranges: Array.isArray(sa.cut_ranges) ? sa.cut_ranges : [],
                    split_points: Array.isArray(sa.split_points) ? [...sa.split_points] : undefined,
                  });
                } else if (sa.source_kind === 'external' && sa.file_path) {
                  try {
                    const extInfo = await invoke<ExternalAudioInfo>('probe_external_audio_file', {
                      filePath: sa.file_path,
                    });
                    rebuiltAudio.push({
                      id: sa.id || `ext_a_${Date.now()}_${tabIdx}_${ai}`,
                      source_kind: 'external',
                      audio_index: -1,
                      file_path: extInfo.file_path,
                      mpv_aid: nextTempAid++,
                      codec_name: extInfo.codec_name,
                      channel_layout: extInfo.channel_layout,
                      sample_rate: extInfo.sample_rate,
                      bit_rate: extInfo.bit_rate,
                      language: sa.language ?? extInfo.language ?? '',
                      title: sa.title || extInfo.title || getBaseNameWithoutExt(extInfo.file_name),
                      original_title: extInfo.title || extInfo.file_name,
                      enabled: sa.enabled,
                      is_default: sa.is_default,
                      gain_db: typeof sa.gain_db === 'number' ? sa.gain_db : 0,
                      source_duration: extInfo.duration || info.duration,
                      offset_sec: typeof sa.offset_sec === 'number' ? sa.offset_sec : 0,
                      trim_start: typeof sa.trim_start === 'number' ? sa.trim_start : 0,
                      trim_end: typeof sa.trim_end === 'number' ? sa.trim_end : null,
                      sync_with_video: sa.sync_with_video !== false,
                      cut_ranges: Array.isArray(sa.cut_ranges) ? sa.cut_ranges : [],
                      split_points: Array.isArray(sa.split_points)
                        ? [...sa.split_points]
                        : undefined,
                    });
                  } catch {
                    // Skip unreadable external audio file
                  }
                }
              }
            } else {
              info.audio_tracks.forEach((tr, i) => {
                rebuiltAudio.push({
                  id: `int_a_${tr.audio_index}`,
                  source_kind: 'internal',
                  audio_index: tr.audio_index,
                  mpv_aid: tr.mpv_aid,
                  codec_name: tr.codec_name,
                  channel_layout: tr.channel_layout,
                  sample_rate: tr.sample_rate,
                  bit_rate: tr.bit_rate,
                  language: tr.language || '',
                  title: tr.title || `音轨 ${i + 1}`,
                  original_title: tr.title || '',
                  enabled: true,
                  is_default: tr.is_default || i === 0,
                  gain_db: 0,
                  source_duration: info.duration,
                  offset_sec: 0,
                  trim_start: 0,
                  trim_end: null,
                  sync_with_video: true,
                  cut_ranges: [],
                });
              });
            }

            // Rebuild subtitle tracks (internal + external in saved order)
            const internalSubMap = new Map(
              info.subtitle_tracks.map((s) => [s.subtitle_index, s])
            );
            const rebuiltSubs: EditableSubtitleTrack[] = [];
            let nextTempSid = info.subtitle_tracks.length + 1;

            if (st.subtitle_tracks && st.subtitle_tracks.length > 0) {
              for (let si = 0; si < st.subtitle_tracks.length; si++) {
                const ss = st.subtitle_tracks[si];
                if (ss.source_kind === 'internal' && ss.subtitle_index !== undefined) {
                  const raw = internalSubMap.get(ss.subtitle_index);
                  if (!raw) continue;
                  rebuiltSubs.push({
                    id: `int_s_${raw.subtitle_index}`,
                    source_kind: 'internal',
                    subtitle_index: raw.subtitle_index,
                    mpv_sid: raw.mpv_sid,
                    codec_name: raw.codec_name,
                    codec_long_name: raw.codec_long_name,
                    language: ss.language ?? raw.language ?? '',
                    title: ss.title || raw.title || `字幕 ${si + 1}`,
                    enabled: ss.enabled,
                    is_default: ss.is_default,
                    delay_sec: typeof ss.delay_sec === 'number' ? ss.delay_sec : 0,
                  });
                } else if (ss.source_kind === 'external' && ss.file_path) {
                  try {
                    const extInfo = await invoke<ExternalSubtitleInfo>(
                      'probe_external_subtitle_file',
                      { filePath: ss.file_path }
                    );
                    rebuiltSubs.push({
                      id: `ext_s_${Date.now()}_${tabIdx}_${si}`,
                      source_kind: 'external',
                      file_path: extInfo.file_path,
                      mpv_sid: nextTempSid++,
                      codec_name: extInfo.codec_name,
                      codec_long_name: extInfo.codec_name.toUpperCase(),
                      language: ss.language ?? extInfo.language ?? '',
                      title: ss.title || extInfo.title,
                      enabled: ss.enabled,
                      is_default: ss.is_default,
                      delay_sec: typeof ss.delay_sec === 'number' ? ss.delay_sec : 0,
                    });
                  } catch {
                    // Skip unreadable external subtitle file
                  }
                }
              }
            } else {
              info.subtitle_tracks.forEach((s, i) => {
                rebuiltSubs.push({
                  id: `int_s_${s.subtitle_index}`,
                  source_kind: 'internal',
                  subtitle_index: s.subtitle_index,
                  mpv_sid: s.mpv_sid,
                  codec_name: s.codec_name,
                  codec_long_name: s.codec_long_name,
                  language: s.language || '',
                  title: s.title || `字幕 ${i + 1}`,
                  enabled: true,
                  is_default: s.is_default,
                  delay_sec: 0,
                });
              });
            }

            const validAid = rebuiltAudio.some((a) => a.mpv_aid === st.active_audio_aid)
              ? st.active_audio_aid
              : rebuiltAudio[0]?.mpv_aid ?? 1;
            const validSid =
              st.active_subtitle_sid === 0
                ? 0
                : rebuiltSubs.some((s) => s.mpv_sid === st.active_subtitle_sid)
                ? st.active_subtitle_sid
                : 0;

            const clampedTime = Math.max(
              0,
              Math.min(info.duration || 0, st.playback_time || 0)
            );

            const builtHydratedTab: TabSession = {
              ...baseTab,
              media: info,
              isAnalyzing: false,
              playerError: null,
              playerState: {
                ...INITIAL_PLAYER_STATE,
                time_pos: clampedTime,
                duration: info.duration,
                paused: true,
                volume: typeof st.volume === 'number' ? st.volume : 100,
                speed: typeof st.speed === 'number' ? st.speed : 1,
                hdr_passthrough: st.hdr_passthrough !== false,
                aid: validAid,
                sid: validSid,
              },
              ranges: Array.isArray(st.ranges)
                ? st.ranges.map((r, ri) => ({
                    id: r.id || `cut_${Date.now()}_${tabIdx}_${ri}`,
                    start: r.start,
                    end: r.end,
                  }))
                : [],
              draftIn: typeof st.draft_in === 'number' ? st.draft_in : null,
              draftOut: typeof st.draft_out === 'number' ? st.draft_out : null,
              audioTracks: rebuiltAudio,
              mixedTracks: Array.isArray(st.mixed_tracks)
                ? st.mixed_tracks.map((m) => ({
                    ...m,
                    source_audio_indices: [...m.source_audio_indices],
                    gains_db: { ...m.gains_db },
                  }))
                : [],
              subtitleTracks: rebuiltSubs,
              mosaicTracks: Array.isArray(st.mosaic_tracks)
                ? st.mosaic_tracks.map((mo) => ({
                    ...mo,
                    keyframes: Array.isArray(mo.keyframes)
                      ? mo.keyframes.map((k) => ({ ...k }))
                      : [],
                  }))
                : [],
              videoClips:
                Array.isArray(st.video_clips) && st.video_clips.length > 0
                  ? st.video_clips.map((vc) => ({
                      ...vc,
                      keyframes:
                        vc.file_path === info.file_path ? info.keyframes || [] : vc.keyframes || [],
                    }))
                  : [createVideoClipFromMedia(info)],
              outputDir: st.output_dir || getDirName(info.file_path),
            };
            builtHydratedTab.savedSignature = computeTabEditSignature(builtHydratedTab);
            hydratedTabs.push(builtHydratedTab);
          } catch (err) {
            hydratedTabs.push({
              ...baseTab,
              playerError: t('msg.analyzeFail', { err: String(err) }),
            });
          }
        }

        const finalTabs = hydratedTabs.length > 0 ? hydratedTabs : [createEmptyTab()];
        const targetIdx = Math.max(
          0,
          Math.min(project.active_tab_index || 0, finalTabs.length - 1)
        );
        const nextActive = finalTabs[targetIdx];

        // Allow undoing back to prior workspace if user opened a project by mistake
        recordHistory();

        setTabs(finalTabs);
        setActiveTabId(nextActive.id);
        activeTabIdRef.current = nextActive.id;
        setCurrentProjectPath(projectFilePath);

        await syncPlayerToTab(nextActive);

        setExportProgress({
          status: 'done',
          percent: 100,
          out_time_sec: 0,
          expected_duration_sec: 0,
          speed: '',
          written_bytes: 0,
          message: t('proj.loadedToast', { name: project.name, n: finalTabs.length }),
          output_path: projectFilePath,
        });
      } catch (err) {
        setExportProgress({
          status: 'error',
          percent: 0,
          out_time_sec: 0,
          expected_duration_sec: 0,
          speed: '',
          written_bytes: 0,
          message: t('proj.loadFail', { err: String(err) }),
          output_path: projectFilePath,
        });
      } finally {
        setIsLoadingProject(false);
      }
    },
    [handleSkimEnd, recordHistory, syncPlayerToTab, t]
  );

  const handleOpenProjectPath = useCallback(
    async (filePath: string) => {
      if (isExportingRef.current || isLoadingProjectRef.current) return;

      try {
        const raw = await invoke<string>('load_project', { filePath });
        const project = parseProjectFile(raw);
        const refs = collectProjectMediaRefs(project);
        const existsList =
          refs.length > 0
            ? await invoke<boolean[]>('check_files_exist', {
                paths: refs.map((r) => r.originalPath),
              })
            : [];

        const missing: MissingMediaItem[] = [];
        refs.forEach((ref, i) => {
          if (!existsList[i]) {
            missing.push({
              key: ref.key,
              tabIndex: ref.tabIndex,
              tabLabel: ref.tabLabel,
              kind: ref.kind,
              trackIndex: ref.trackIndex,
              originalPath: ref.originalPath,
              fileName: ref.fileName,
              relinkedPath: null,
              skipped: false,
            });
          }
        });

        if (missing.length > 0) {
          setShowDetails(false);
          setPendingProject(project);
          setPendingProjectPath(filePath);
          setMissingMediaItems(missing);
        } else {
          await hydrateAndLoadProject(project, filePath);
        }
      } catch (err) {
        setExportProgress({
          status: 'error',
          percent: 0,
          out_time_sec: 0,
          expected_duration_sec: 0,
          speed: '',
          written_bytes: 0,
          message: t('proj.loadFail', { err: String(err) }),
          output_path: filePath,
        });
      }
    },
    [hydrateAndLoadProject, t]
  );

  const handleOpenProject = useCallback(async () => {
    if (isExportingRef.current || isLoadingProjectRef.current) return;
    const selected = await open({
      multiple: false,
      title: t('proj.openDialogTitle'),
      filters: [{ name: t('proj.fileFilterName'), extensions: ['hdrcut'] }],
    });
    if (typeof selected === 'string') {
      await handleOpenProjectPath(selected);
    }
  }, [handleOpenProjectPath, t]);

  const handleLocateMissingMedia = useCallback(
    async (key: string) => {
      const target = missingMediaItems.find((m) => m.key === key);
      if (!target) return;

      const filters =
        target.kind === 'video'
          ? [
              {
                name: t('dlg.videoFiles'),
                extensions: [...SUPPORTED_VIDEO_EXTENSIONS],
              },
            ]
          : target.kind === 'audio'
          ? [
              {
                name: t('dlg.audioFiles'),
                extensions: [
                  'flac',
                  'wav',
                  'aac',
                  'm4a',
                  'mp3',
                  'opus',
                  'ogg',
                  'ac3',
                  'eac3',
                  'dts',
                  'mka',
                ],
              },
            ]
          : [
              {
                name: t('dlg.subtitleFiles'),
                extensions: ['srt', 'ass', 'ssa', 'vtt', 'sup', 'sub'],
              },
            ];

      const kindText =
        target.kind === 'video'
          ? t('relink.kindVideo')
          : target.kind === 'audio'
          ? t('relink.kindAudio')
          : t('relink.kindSubtitle');

      const chosen = await open({
        multiple: false,
        title: t('relink.pickTitle', { kind: kindText, name: target.fileName }),
        filters,
      });
      if (typeof chosen !== 'string') return;

      // Smart same-folder auto-relink for all other still-missing items
      const chosenDir = getDirName(chosen);
      const autoFound = new Map<string, string>();
      if (chosenDir) {
        for (const item of missingMediaItems) {
          if (item.key === key || item.relinkedPath) continue;
          try {
            const match = await invoke<string | null>('find_file_in_dir', {
              dirPath: chosenDir,
              fileName: item.fileName,
            });
            if (match) autoFound.set(item.key, match);
          } catch {
            // ignore folder search errors
          }
        }
      }

      setMissingMediaItems((prev) =>
        prev.map((item) => {
          if (item.key === key) {
            return { ...item, relinkedPath: chosen, skipped: false };
          }
          const matched = autoFound.get(item.key);
          if (matched) {
            return { ...item, relinkedPath: matched, skipped: false };
          }
          return item;
        })
      );
    },
    [missingMediaItems, t]
  );

  const handleToggleSkipMissingMedia = useCallback((key: string) => {
    setMissingMediaItems((prev) =>
      prev.map((item) => (item.key === key ? { ...item, skipped: !item.skipped } : item))
    );
  }, []);

  const handleCancelMissingMedia = useCallback(() => {
    setPendingProject(null);
    setPendingProjectPath(null);
    setMissingMediaItems([]);
  }, []);

  const handleConfirmMissingMedia = useCallback(async () => {
    if (!pendingProject || !pendingProjectPath) return;
    const resolved = applyRelinkDecisions(pendingProject, missingMediaItems);
    const projPath = pendingProjectPath;
    setPendingProject(null);
    setPendingProjectPath(null);
    setMissingMediaItems([]);
    await hydrateAndLoadProject(resolved, projPath);
  }, [pendingProject, pendingProjectPath, missingMediaItems, hydrateAndLoadProject]);

  // Tab Actions: Select, Step, New, Close
  const handleSelectTab = useCallback(
    async (targetId: string) => {
      if (isExportingRef.current) return;
      if (targetId === activeTabIdRef.current) return;
      const target = tabsRef.current.find((t) => t.id === targetId);
      if (!target) return;
      handleSkimEnd(false);

      // Pause outgoing tab cleanly
      updateActiveTab((prev) => ({
        ...prev,
        playerState: { ...prev.playerState, paused: true },
      }));
      setShowDetails(false);
      setActiveTabId(targetId);
      activeTabIdRef.current = targetId;

      await syncPlayerToTab(target);
    },
    [handleSkimEnd, updateActiveTab, syncPlayerToTab]
  );

  const handleSelectTabByIndex = useCallback(
    (index: number) => {
      if (isExportingRef.current) return;
      const list = tabsRef.current;
      if (list.length === 0) return;
      if (index >= 0 && index < list.length) {
        void handleSelectTab(list[index].id);
      } else if (index === 8) {
        // Standard Cmd+9 behavior: jump to the last tab
        void handleSelectTab(list[list.length - 1].id);
      }
    },
    [handleSelectTab]
  );

  const handleStepTab = useCallback(
    (delta: number) => {
      if (isExportingRef.current) return;
      const list = tabsRef.current;
      if (list.length <= 1) return;
      const curIdx = list.findIndex((t) => t.id === activeTabIdRef.current);
      const baseIdx = curIdx >= 0 ? curIdx : 0;
      const nextIdx = (baseIdx + delta + list.length) % list.length;
      void handleSelectTab(list[nextIdx].id);
    },
    [handleSelectTab]
  );

  const handleNewTab = useCallback(async () => {
    if (isExportingRef.current || isLoadingProjectRef.current) return;
    handleSkimEnd(false);
    recordHistory();
    const currentDir = tabsRef.current.find((t) => t.id === activeTabIdRef.current)?.outputDir || '';
    const fresh = createEmptyTab(currentDir);
    updateActiveTab((prev) => ({
      ...prev,
      playerState: { ...prev.playerState, paused: true },
    }));
    setShowDetails(false);
    setTabs((prev) => [...prev, fresh]);
    setActiveTabId(fresh.id);
    activeTabIdRef.current = fresh.id;
    loadedTimelineSigRef.current = '';
    switchGuardUntilRef.current = performance.now() + 350;
    await invoke('player_stop').catch(() => {});
  }, [handleSkimEnd, recordHistory, updateActiveTab]);

  const performCloseTab = useCallback(
    async (targetId: string) => {
      if (isExportingRef.current || isLoadingProjectRef.current) return;
      handleSkimEnd(false);
      const list = tabsRef.current;
      const idx = list.findIndex((t) => t.id === targetId);
      if (idx === -1) return;
      if (list.length === 1 && !list[0].media && list[0].ranges.length === 0) return;

      recordHistory();

      if (list.length === 1) {
        // Closing the last tab resets it to a clean empty tab (keeps app open)
        const dir = list[0].outputDir;
        const fresh = createEmptyTab(dir);
        setShowDetails(false);
        setTabs([fresh]);
        setActiveTabId(fresh.id);
        activeTabIdRef.current = fresh.id;
        loadedTimelineSigRef.current = '';
        switchGuardUntilRef.current = performance.now() + 350;
        await invoke('player_stop').catch(() => {});
        return;
      }

      const nextList = list.filter((t) => t.id !== targetId);
      const wasActive = targetId === activeTabIdRef.current;
      setTabs(nextList);

      if (wasActive) {
        const nextActive = nextList[Math.min(idx, nextList.length - 1)];
        setShowDetails(false);
        setActiveTabId(nextActive.id);
        activeTabIdRef.current = nextActive.id;
        await syncPlayerToTab(nextActive);
      }
    },
    [handleSkimEnd, recordHistory, syncPlayerToTab]
  );

  const handleCloseTab = useCallback(
    async (targetId: string) => {
      if (isExportingRef.current || isLoadingProjectRef.current) return;
      const target = tabsRef.current.find((t) => t.id === targetId);
      if (!target) return;
      if (isTabDirty(target)) {
        handleSkimEnd(false);
        invoke('player_set_pause', { paused: true }).catch(() => {});
        setPendingCloseAction({
          kind: 'tab',
          tabId: targetId,
          names: [target.media?.file_name || 'Video'],
        });
        return;
      }
      await performCloseTab(targetId);
    },
    [handleSkimEnd, performCloseTab]
  );

  // Load video into the currently active tab
  const handleLoadVideoPath = useCallback(
    async (filePath: string) => {
      const targetTabId = activeTabIdRef.current;
      if (!targetTabId) return;
      handleSkimEnd(false);

      updateTab(targetTabId, (prev) => ({
        ...prev,
        isAnalyzing: true,
        playerError: null,
      }));
      setExportProgress(null);
      setShowDetails(false);

      try {
        const info = await invoke<MediaInfo>('analyze_media', { filePath });

        const editableAudio: EditableAudioTrack[] = info.audio_tracks.map((t, i) => ({
          id: `int_a_${t.audio_index}`,
          source_kind: 'internal',
          audio_index: t.audio_index,
          mpv_aid: t.mpv_aid,
          codec_name: t.codec_name,
          channel_layout: t.channel_layout,
          sample_rate: t.sample_rate,
          bit_rate: t.bit_rate,
          language: t.language || '',
          title: t.title || `音轨 ${i + 1}`,
          original_title: t.title || '',
          enabled: true,
          is_default: t.is_default || i === 0,
          gain_db: 0,
          source_duration: info.duration,
          offset_sec: 0,
          trim_start: 0,
          trim_end: null,
          sync_with_video: true,
          cut_ranges: [],
        }));

        const editableSubs: EditableSubtitleTrack[] = info.subtitle_tracks.map((s, i) => ({
          id: `int_s_${s.subtitle_index}`,
          source_kind: 'internal',
          subtitle_index: s.subtitle_index,
          mpv_sid: s.mpv_sid,
          codec_name: s.codec_name,
          codec_long_name: s.codec_long_name,
          language: s.language || '',
          title: s.title || `字幕 ${i + 1}`,
          enabled: true,
          is_default: s.is_default,
          delay_sec: 0,
        }));

        const caps = getMediaFormatCapabilities(info);
        // Select the file's real default audio & subtitle tracks (falling back to track #1),
        // then explicitly sync libmpv after load so UI dropdown and rendered subtitle ALWAYS match 100%!
        const defaultAudio =
          editableAudio.length > 0
            ? editableAudio.find((a) => a.is_default) ?? editableAudio[0]
            : null;
        const initialAid = defaultAudio ? defaultAudio.mpv_aid : 0;
        const defaultSub =
          caps.supportsSubtitleEdit && editableSubs.length > 0
            ? editableSubs.find((s) => s.is_default) ?? editableSubs[0]
            : null;
        const initialSid = defaultSub ? defaultSub.mpv_sid : 0;

        recordHistory();

        updateTab(targetTabId, (prev) => {
          const nextTab: TabSession = {
            ...prev,
            media: info,
            isAnalyzing: false,
            playerError: null,
            activePanelTab:
              (prev.activePanelTab === 'audio' && !caps.supportsAudioEdit) ||
              (prev.activePanelTab === 'subtitle' && !caps.supportsSubtitleEdit)
                ? 'cut'
                : prev.activePanelTab,
            playerState: {
              ...INITIAL_PLAYER_STATE,
              duration: info.duration,
              paused: true,
              aid: initialAid,
              sid: initialSid,
            },
            ranges: [],
            draftIn: null,
            draftOut: null,
            audioTracks: editableAudio,
            mixedTracks: [],
            subtitleTracks: editableSubs,
            mosaicTracks: [],
            videoClips: [createVideoClipFromMedia(info)],
            activePreviewMixId: null,
            outputDir: prev.outputDir || getDirName(info.file_path),
          };
          nextTab.savedSignature = computeTabEditSignature(nextTab);
          return nextTab;
        });

        // Only drive the player if this tab is still the active tab
        if (activeTabIdRef.current === targetTabId) {
          try {
            switchGuardUntilRef.current = performance.now() + 250;
            await invoke<string>('player_init');
            setIsNativeReady(true);
            const initSegs = buildMergedPlaySegments([createVideoClipFromMedia(info)], info);
            loadedTimelineSigRef.current = computePlaySegmentsSig(targetTabId, initSegs);
            loadedProxyUriRef.current = '';
            pendingFullProxyRef.current = null;
            await invoke('preview_cancel_proxy').catch(() => {});
            await invoke('player_load', {
              filePath: info.file_path,
              hdrFormat: info.video?.hdr_format ?? null,
              startTime: null,
              startPaused: true,
            });
            setViewportSyncRev((n) => n + 1);
            setSelectedTimelineItem(null);
            setTimelineTool('select');
            await invoke('player_set_subtitle_track', { sid: initialSid }).catch(() => {});
          } catch (err) {
            loadedTimelineSigRef.current = '';
            updateTab(targetTabId, (prev) => ({
              ...prev,
              playerError: t('msg.playerInitFail', { err: String(err) }),
            }));
          }
        }
      } catch (err) {
        updateTab(targetTabId, (prev) => ({
          ...prev,
          isAnalyzing: false,
          playerError: t('msg.analyzeFail', { err: String(err) }),
        }));
      }
    },
    [handleSkimEnd, recordHistory, t, updateTab]
  );

  const performCloseVideoInTab = useCallback(async () => {
    const cur = tabsRef.current.find((tb) => tb.id === activeTabIdRef.current);
    if (!cur?.media) return;
    handleSkimEnd(false);
    recordHistory();
    loadedTimelineSigRef.current = '';
    loadedProxyUriRef.current = '';
    pendingFullProxyRef.current = null;
    await invoke('preview_cancel_proxy').catch(() => {});
    try {
      await invoke('player_stop');
    } catch {
      // ignore
    }
    setShowDetails(false);
    updateActiveTab((prev) => ({
      ...createEmptyTab(prev.outputDir),
      id: prev.id,
      exportFormat: prev.exportFormat,
    }));
  }, [handleSkimEnd, recordHistory, updateActiveTab]);

  const handleCloseVideoInTab = useCallback(async () => {
    const cur = tabsRef.current.find((tb) => tb.id === activeTabIdRef.current);
    if (!cur?.media) return;
    if (isTabDirty(cur)) {
      handleSkimEnd(false);
      invoke('player_set_pause', { paused: true }).catch(() => {});
      setPendingCloseAction({
        kind: 'video',
        tabId: cur.id,
        names: [cur.media.file_name],
      });
      return;
    }
    await performCloseVideoInTab();
  }, [handleSkimEnd, performCloseVideoInTab]);

  const executePendingClose = useCallback(
    async (action: { kind: 'video' | 'tab' | 'window'; tabId?: string; names: string[] }) => {
      setPendingCloseAction(null);
      if (action.kind === 'video') {
        await performCloseVideoInTab();
      } else if (action.kind === 'tab' && action.tabId) {
        await performCloseTab(action.tabId);
      } else if (action.kind === 'window') {
        bypassClosePromptRef.current = true;
        await getCurrentWindow().destroy().catch(() => {});
      }
    },
    [performCloseTab, performCloseVideoInTab]
  );

  const handleConfirmSaveAndClose = useCallback(async () => {
    const action = pendingCloseAction;
    if (!action) return;
    const saved = await handleSaveProject(false);
    if (!saved) return;
    await executePendingClose(action);
  }, [pendingCloseAction, handleSaveProject, executePendingClose]);

  const handleConfirmDiscardAndClose = useCallback(async () => {
    const action = pendingCloseAction;
    if (!action) return;
    await executePendingClose(action);
  }, [pendingCloseAction, executePendingClose]);

  const handleImportVideo = useCallback(async () => {
    const selected = await open({
      multiple: false,
      title: t('dlg.selectVideo'),
      filters: [
        {
          name: t('dlg.videoFiles'),
          extensions: [...SUPPORTED_VIDEO_EXTENSIONS],
        },
      ],
    });
    if (typeof selected === 'string') {
      await handleLoadVideoPath(selected);
    }
  }, [handleLoadVideoPath, t]);

  // Subscribe to native Tauri events (mpv-state, export-progress, menu shortcuts, file drop)
  const handleCloseTabRef = useRef(handleCloseTab);
  handleCloseTabRef.current = handleCloseTab;
  const handleNewTabRef = useRef(handleNewTab);
  handleNewTabRef.current = handleNewTab;
  const handleSelectTabByIndexRef = useRef(handleSelectTabByIndex);
  handleSelectTabByIndexRef.current = handleSelectTabByIndex;
  const handleStepTabRef = useRef(handleStepTab);
  handleStepTabRef.current = handleStepTab;
  const handleImportVideoRef = useRef(handleImportVideo);
  handleImportVideoRef.current = handleImportVideo;
  const handleLoadVideoPathRef = useRef(handleLoadVideoPath);
  handleLoadVideoPathRef.current = handleLoadVideoPath;
  const handleUndoRef = useRef(handleUndo);
  handleUndoRef.current = handleUndo;
  const handleRedoRef = useRef(handleRedo);
  handleRedoRef.current = handleRedo;
  const handleSaveProjectRef = useRef(handleSaveProject);
  handleSaveProjectRef.current = handleSaveProject;
  const handleOpenProjectRef = useRef(handleOpenProject);
  handleOpenProjectRef.current = handleOpenProject;
  const handleOpenProjectPathRef = useRef(handleOpenProjectPath);
  handleOpenProjectPathRef.current = handleOpenProjectPath;

  useEffect(() => {
    invoke<ToolStatus>('get_tool_status')
      .then(setToolStatus)
      .catch(() => {});
    invoke<AiModelStatus>('ai_models_status')
      .then(setAiModelStatus)
      .catch(() => {});

    let unlistenState: (() => void) | undefined;
    let unlistenExport: (() => void) | undefined;
    let unlistenDrop: (() => void) | undefined;
    let unlistenCloseTab: (() => void) | undefined;
    let unlistenNewTab: (() => void) | undefined;
    let unlistenOpenVideo: (() => void) | undefined;
    let unlistenSelectTab: (() => void) | undefined;
    let unlistenStepTab: (() => void) | undefined;
    let unlistenUpdateProgress: (() => void) | undefined;
    let unlistenUndo: (() => void) | undefined;
    let unlistenRedo: (() => void) | undefined;
    let unlistenSaveProject: (() => void) | undefined;
    let unlistenSaveProjectAs: (() => void) | undefined;
    let unlistenOpenProject: (() => void) | undefined;
    let unlistenWindowClose: (() => void) | undefined;
    let unlistenAiModelProgress: (() => void) | undefined;
    let unlistenAiTrackProgress: (() => void) | undefined;

    listen<AiModelProgressEvent>('ai-model-progress', (ev) => {
      setAiModelProgress(ev.payload);
      if (
        ev.payload.status === 'done' ||
        ev.payload.status === 'error' ||
        ev.payload.status === 'cancelled'
      ) {
        setDownloadingModelId(null);
        invoke<AiModelStatus>('ai_models_status')
          .then(setAiModelStatus)
          .catch(() => {});
      }
    }).then((fn) => {
      unlistenAiModelProgress = fn;
    });

    listen<TrackProgressEvent>('ai-track-progress', (ev) => {
      setTrackProgress(ev.payload);
      if (
        ev.payload.status === 'done' ||
        ev.payload.status === 'cancelled' ||
        ev.payload.status === 'error'
      ) {
        setIsTrackingMosaic(false);
      }
    }).then((fn) => {
      unlistenAiTrackProgress = fn;
    });

    getCurrentWindow()
      .onCloseRequested((event) => {
        if (bypassClosePromptRef.current) return;
        const dirtyTabs = tabsRef.current.filter(isTabDirty);
        if (dirtyTabs.length > 0) {
          event.preventDefault();
          invoke('player_set_pause', { paused: true }).catch(() => {});
          setPendingCloseAction({
            kind: 'window',
            names: dirtyTabs.map((tb) => tb.media?.file_name || 'Video'),
          });
        }
      })
      .then((fn) => {
        unlistenWindowClose = fn;
      })
      .catch(() => {});

    listen<PlayerStateEvent>('mpv-state', (ev) => {
      if (performance.now() < switchGuardUntilRef.current) return;
      if (skimRef.current.active) return;
      const curId = activeTabIdRef.current;
      if (!curId) return;
      // Preserve React's authoritative aid/sid so 33ms time-pos ticks never clobber live track switches!
      // With native libmpv EDL, ev.payload.time_pos & duration already represent unified gapless timeline time.
      setTabs((prev) =>
        prev.map((t) =>
          t.id === curId && t.media
            ? {
                ...t,
                playerState: {
                  ...ev.payload,
                  aid: t.playerState.aid,
                  sid: t.playerState.sid,
                },
              }
            : t
        )
      );
    }).then((fn) => {
      unlistenState = fn;
    });

    listen<ExportProgressEvent>('export-progress', (ev) => {
      setExportProgress(ev.payload);
    }).then((fn) => {
      unlistenExport = fn;
    });

    listen('shortcut-close-tab', () => {
      handleCloseTabRef.current(activeTabIdRef.current);
    }).then((fn) => {
      unlistenCloseTab = fn;
    });

    listen('shortcut-new-tab', () => {
      handleNewTabRef.current();
    }).then((fn) => {
      unlistenNewTab = fn;
    });

    listen('shortcut-open-video', () => {
      handleImportVideoRef.current();
    }).then((fn) => {
      unlistenOpenVideo = fn;
    });

    listen<number>('shortcut-select-tab', (ev) => {
      handleSelectTabByIndexRef.current(ev.payload);
    }).then((fn) => {
      unlistenSelectTab = fn;
    });

    listen<number>('shortcut-step-tab', (ev) => {
      handleStepTabRef.current(ev.payload);
    }).then((fn) => {
      unlistenStepTab = fn;
    });

    listen('shortcut-undo', () => {
      const activeEl = document.activeElement as HTMLElement | null;
      if (activeEl?.tagName === 'TEXTAREA') {
        document.execCommand('undo');
        return;
      }
      const now = performance.now();
      if (now - lastUndoRedoAtRef.current < 40) return;
      lastUndoRedoAtRef.current = now;
      handleUndoRef.current();
    }).then((fn) => {
      unlistenUndo = fn;
    });

    listen('shortcut-redo', () => {
      const activeEl = document.activeElement as HTMLElement | null;
      if (activeEl?.tagName === 'TEXTAREA') {
        document.execCommand('redo');
        return;
      }
      const now = performance.now();
      if (now - lastUndoRedoAtRef.current < 40) return;
      lastUndoRedoAtRef.current = now;
      handleRedoRef.current();
    }).then((fn) => {
      unlistenRedo = fn;
    });

    listen('shortcut-save-project', () => {
      handleSaveProjectRef.current(false);
    }).then((fn) => {
      unlistenSaveProject = fn;
    });

    listen('shortcut-save-project-as', () => {
      handleSaveProjectRef.current(true);
    }).then((fn) => {
      unlistenSaveProjectAs = fn;
    });

    listen('shortcut-open-project', () => {
      handleOpenProjectRef.current();
    }).then((fn) => {
      unlistenOpenProject = fn;
    });

    listen<UpdateProgressEvent>('update-progress', (ev) => {
      if (ev.payload.stage === 'cancelled') {
        setUpdateProgress(null);
      } else {
        setUpdateProgress(ev.payload);
      }
    }).then((fn) => {
      unlistenUpdateProgress = fn;
    });

    getCurrentWebview()
      .onDragDropEvent((event) => {
        if (event.payload.type === 'enter' || event.payload.type === 'over') {
          setIsDraggingFile(true);
        } else if (event.payload.type === 'leave') {
          setIsDraggingFile(false);
        } else if (event.payload.type === 'drop') {
          setIsDraggingFile(false);
          if (event.payload.paths.length > 0) {
            const dropped = event.payload.paths[0];
            if (/\.hdrcut$/i.test(dropped)) {
              handleOpenProjectPathRef.current(dropped);
            } else {
              handleLoadVideoPathRef.current(dropped);
            }
          }
        }
      })
      .then((fn) => {
        unlistenDrop = fn;
      })
      .catch(() => {});

    return () => {
      unlistenState?.();
      unlistenExport?.();
      unlistenDrop?.();
      unlistenCloseTab?.();
      unlistenNewTab?.();
      unlistenOpenVideo?.();
      unlistenSelectTab?.();
      unlistenStepTab?.();
      unlistenUpdateProgress?.();
      unlistenUndo?.();
      unlistenRedo?.();
      unlistenSaveProject?.();
      unlistenSaveProjectAs?.();
      unlistenOpenProject?.();
      unlistenWindowClose?.();
      unlistenAiModelProgress?.();
      unlistenAiTrackProgress?.();
    };
  }, []);

  // Derived active tab variables
  const media = activeTab.media;
  const playerState = activeTab.playerState;
  const videoClips = useMemo(() => {
    if (activeTab.videoClips && activeTab.videoClips.length > 0) return activeTab.videoClips;
    return media ? [createVideoClipFromMedia(media, `vclip_primary_${activeTab.id}`)] : [];
  }, [activeTab.videoClips, activeTab.id, media]);
  const { totalDuration: clipsTotalDuration } = useMemo(
    () => computeClipLayouts(videoClips),
    [videoClips]
  );
  const duration =
    videoClips.length > 0 ? clipsTotalDuration : media?.duration || playerState.duration || 0;
  const keyframes = useMemo(() => {
    if (videoClips.length > 0) return buildUnifiedKeyframes(videoClips);
    return media?.keyframes || [];
  }, [videoClips, media?.keyframes]);
  const snapKeyframes = !activeTab.smartCut;

  const timelineExportPlan = useMemo(
    () =>
      computeTimelineExportPlan(
        videoClips,
        media?.file_path || '',
        media?.duration || 0,
        media?.keyframes || [],
        activeTab.ranges,
        activeTab.cutMode,
        snapKeyframes
      ),
    [
      videoClips,
      media?.file_path,
      media?.duration,
      media?.keyframes,
      activeTab.ranges,
      activeTab.cutMode,
      snapKeyframes,
    ]
  );
  const keptSegments = timelineExportPlan.keptSegments;
  const isFullFile = timelineExportPlan.isFullFile;

  // Close any active frame selection overlay and reset NLE selection when switching tabs or videos
  useEffect(() => {
    setMosaicOverlay(null);
    setSelectedMosaicId(null);
    setSelectedTimelineItem(null);
  }, [activeTab.id, media?.file_path]);

  // Declarative native libmpv EDL & Smart Unified Preview Proxy sync:
  // - Single untouched clips play native HDR directly (0ms overhead).
  // - Multi-clip timelines, deleted cuts, or active AI mosaics automatically engage Apple Silicon
  //   VideoToolbox Unified Proxy (instant Splice-Bridge in ~2-4s + full cached timeline in background)
  //   so every splice junction plays with literal 0.0ms stutter! Final export always uses 100% original files.
  const mergedPlaySegments = useMemo(
    () => buildMergedPlaySegments(activeTab.videoClips, media),
    [activeTab.videoClips, media]
  );
  const playbackTimelineSig = useMemo(
    () => (media ? computePlaySegmentsSig(activeTab.id, mergedPlaySegments) : ''),
    [activeTab.id, media, mergedPlaySegments]
  );
  const hasEnabledMosaics = useMemo(
    () => (activeTab.mosaicTracks || []).some((m) => m.enabled && m.keyframes.length > 0),
    [activeTab.mosaicTracks]
  );
  const shouldUseSmoothProxy = useMemo(() => {
    if (!media || mergedPlaySegments.length === 0) return false;
    if (previewQuality === 'original') return false;
    if (previewQuality === '720p' || previewQuality === '540p') return true;
    // 'auto': engage automatically on multi-clip timelines, trimmed/deleted multi-segments, or active AI mosaics
    return mergedPlaySegments.length > 1 || activeTab.videoClips.length > 1 || hasEnabledMosaics;
  }, [media, mergedPlaySegments.length, previewQuality, activeTab.videoClips.length, hasEnabledMosaics]);
  const effectiveProxyQuality: '720p' | '540p' = previewQuality === '540p' ? '540p' : '720p';

  const handleCyclePreviewQuality = useCallback(() => {
    setPreviewQuality((prev) => {
      const order: PreviewQualityMode[] = ['auto', '720p', '540p', 'original'];
      const next = order[(order.indexOf(prev) + 1) % order.length];
      try {
        window.localStorage.setItem('hdrcut.previewQuality', next);
      } catch {
        // ignore
      }
      return next;
    });
  }, []);

  const applyProxyUriToPlayer = useCallback(
    async (
      tabId: string,
      timelineSig: string,
      quality: string,
      stage: 'bridge' | 'full',
      uri: string,
      clipMappings: ProxyClipMapping[]
    ) => {
      const curTab = tabsRef.current.find((tb) => tb.id === activeTabIdRef.current);
      if (!curTab || curTab.id !== tabId || !curTab.media) return;
      if (loadedProxyUriRef.current === uri) {
        setActiveProxy({
          timelineSig,
          quality,
          stage,
          percent: stage === 'full' ? 100 : activeProxyRef.current.percent,
          uri,
          clipMappings,
        });
        return;
      }

      const curT = curTab.playerState.time_pos || 0;
      const startPaused = curTab.playerState.paused !== false;
      loadedProxyUriRef.current = uri;
      loadedTimelineSigRef.current = timelineSig;
      setActiveProxy({
        timelineSig,
        quality,
        stage,
        percent: stage === 'full' ? 100 : Math.max(10, activeProxyRef.current.percent),
        uri,
        clipMappings,
      });

      switchGuardUntilRef.current = performance.now() + 380;
      try {
        await invoke('player_load', {
          filePath: uri,
          hdrFormat: stage === 'full' ? null : curTab.media.video?.hdr_format ?? null,
          startTime: curT > 0.05 ? curT : null,
          startPaused,
        });
        setViewportSyncRev((n) => n + 1);
        if (curTab.playerState.sid > 0) {
          invoke('player_set_subtitle_track', { sid: curTab.playerState.sid }).catch(() => {});
        }
      } catch {
        loadedProxyUriRef.current = '';
      }
    },
    []
  );

  // Listen to background Smart Proxy progress & ready events
  useEffect(() => {
    let disposed = false;
    let unProg: (() => void) | null = null;
    let unReady: (() => void) | null = null;

    listen<PreviewProxyProgressEvent>('preview-proxy-progress', (ev) => {
      if (disposed) return;
      const p = ev.payload;
      if (p.tab_id !== activeTabIdRef.current) return;
      setActiveProxy((prev) => {
        if (prev.timelineSig && prev.timelineSig !== p.timeline_sig) return prev;
        return {
          ...prev,
          timelineSig: p.timeline_sig,
          quality: p.quality,
          stage: prev.stage === 'bridge' && p.stage === 'full' ? 'bridge' : 'building',
          percent: p.percent,
        };
      });
    })
      .then((fn) => {
        if (disposed) fn();
        else unProg = fn;
      })
      .catch(() => {});

    listen<PreviewProxyReadyEvent>('preview-proxy-ready', (ev) => {
      if (disposed) return;
      const p = ev.payload;
      if (p.tab_id !== activeTabIdRef.current) return;
      const curTab = tabsRef.current.find((tb) => tb.id === activeTabIdRef.current);
      if (!curTab || !curTab.media) return;
      const curSegs = buildMergedPlaySegments(curTab.videoClips, curTab.media);
      const curSig = computePlaySegmentsSig(curTab.id, curSegs);
      if (p.timeline_sig !== curSig) return;

      // If user is actively playing on an already-seamless Splice-Bridge when Phase 2 full proxy completes,
      // defer the swap until next pause so we NEVER interrupt mid-playback!
      if (
        p.stage === 'full' &&
        activeProxyRef.current.stage === 'bridge' &&
        curTab.playerState.paused === false
      ) {
        pendingFullProxyRef.current = p;
        setActiveProxy((prev) => ({ ...prev, percent: 100 }));
        return;
      }

      pendingFullProxyRef.current = null;
      void applyProxyUriToPlayer(
        p.tab_id,
        p.timeline_sig,
        p.quality,
        p.stage,
        p.uri,
        p.clip_mappings
      );
    })
      .then((fn) => {
        if (disposed) fn();
        else unReady = fn;
      })
      .catch(() => {});

    return () => {
      disposed = true;
      if (unProg) unProg();
      if (unReady) unReady();
    };
  }, [applyProxyUriToPlayer]);

  // Apply deferred full unified proxy seamlessly once user pauses
  useEffect(() => {
    const pending = pendingFullProxyRef.current;
    if (!pending || !playerState.paused) return;
    if (pending.tab_id !== activeTab.id || pending.timeline_sig !== playbackTimelineSig) {
      pendingFullProxyRef.current = null;
      return;
    }
    pendingFullProxyRef.current = null;
    void applyProxyUriToPlayer(
      pending.tab_id,
      pending.timeline_sig,
      pending.quality,
      pending.stage,
      pending.uri,
      pending.clip_mappings
    );
  }, [playerState.paused, activeTab.id, playbackTimelineSig, applyProxyUriToPlayer]);

  // Native EDL / Smart Proxy timeline sync
  useEffect(() => {
    if (!isNativeReady || !media || mergedPlaySegments.length === 0 || !playbackTimelineSig) return;

    const timer = window.setTimeout(() => {
      const curTab = tabsRef.current.find((tb) => tb.id === activeTabIdRef.current);
      if (!curTab || curTab.id !== activeTab.id || !curTab.media) return;

      const totalDur = mergedPlaySegments.reduce(
        (acc, s) => acc + Math.max(0, s.source_end - s.source_start),
        0
      );
      const targetTime = Math.max(
        0,
        Math.min(Math.max(0, totalDur - 0.02), curTab.playerState.time_pos || 0)
      );
      const startPaused = curTab.playerState.paused !== false;

      // Mode A: Original HDR / single untouched clip -> bypass proxy cleanly
      if (!shouldUseSmoothProxy) {
        const wasOnProxy = Boolean(loadedProxyUriRef.current);
        if (wasOnProxy) {
          invoke('preview_cancel_proxy').catch(() => {});
          loadedProxyUriRef.current = '';
          pendingFullProxyRef.current = null;
          setActiveProxy({
            timelineSig: '',
            quality: effectiveProxyQuality,
            stage: 'idle',
            percent: 0,
            uri: null,
            clipMappings: [],
          });
        }
        if (!wasOnProxy && playbackTimelineSig === loadedTimelineSigRef.current) return;
        loadedTimelineSigRef.current = playbackTimelineSig;
        switchGuardUntilRef.current = performance.now() + 360;
        invoke('player_load_timeline', {
          segments: mergedPlaySegments,
          hdrFormat: curTab.media.video?.hdr_format ?? null,
          startTime: targetTime > 0.05 ? targetTime : null,
          startPaused,
        })
          .then(() => {
            setViewportSyncRev((n) => n + 1);
            if (curTab.playerState.sid > 0) {
              invoke('player_set_subtitle_track', { sid: curTab.playerState.sid }).catch(() => {});
            }
          })
          .catch((err) => {
            loadedTimelineSigRef.current = '';
            updateTab(curTab.id, (prev) => ({
              ...prev,
              playerError: t('msg.playerInitFail', { err: String(err) }),
            }));
          });
        return;
      }

      // Mode B: Smart Unified Proxy (0.0ms splice stutter!)
      const alreadyMatchingProxy =
        activeProxyRef.current.timelineSig === playbackTimelineSig &&
        activeProxyRef.current.quality === effectiveProxyQuality &&
        (activeProxyRef.current.stage === 'full' ||
          activeProxyRef.current.stage === 'bridge' ||
          activeProxyRef.current.stage === 'building');
      if (alreadyMatchingProxy) return;

      // Immediately load native EDL if timeline changed so user has 0ms preview while proxy builds (~2-4s)
      if (playbackTimelineSig !== loadedTimelineSigRef.current) {
        loadedTimelineSigRef.current = playbackTimelineSig;
        loadedProxyUriRef.current = '';
        switchGuardUntilRef.current = performance.now() + 360;
        invoke('player_load_timeline', {
          segments: mergedPlaySegments,
          hdrFormat: curTab.media.video?.hdr_format ?? null,
          startTime: targetTime > 0.05 ? targetTime : null,
          startPaused,
        })
          .then(() => {
            setViewportSyncRev((n) => n + 1);
            if (curTab.playerState.sid > 0) {
              invoke('player_set_subtitle_track', { sid: curTab.playerState.sid }).catch(() => {});
            }
          })
          .catch(() => {});
      }

      pendingFullProxyRef.current = null;
      setActiveProxy({
        timelineSig: playbackTimelineSig,
        quality: effectiveProxyQuality,
        stage: 'building',
        percent: 0,
        uri: null,
        clipMappings: [],
      });

      invoke<PreviewProxyPlan>('preview_prepare_timeline', {
        request: {
          tab_id: curTab.id,
          timeline_sig: playbackTimelineSig,
          segments: mergedPlaySegments,
          quality: effectiveProxyQuality,
        },
      })
        .then((plan) => {
          if (plan.tab_id !== activeTabIdRef.current) return;
          if (plan.ready_now && plan.uri) {
            void applyProxyUriToPlayer(
              plan.tab_id,
              plan.timeline_sig,
              plan.quality,
              plan.stage === 'bridge' ? 'bridge' : 'full',
              plan.uri,
              plan.clip_mappings
            );
          }
        })
        .catch(() => {
          setActiveProxy((prev) =>
            prev.timelineSig === playbackTimelineSig ? { ...prev, stage: 'idle' } : prev
          );
        });
    }, 150);

    return () => window.clearTimeout(timer);
  }, [
    isNativeReady,
    media,
    activeTab.id,
    mergedPlaySegments,
    playbackTimelineSig,
    shouldUseSmoothProxy,
    effectiveProxyQuality,
    applyProxyUriToPlayer,
    t,
    updateTab,
  ]);

  // Sync active tab's dynamic mosaic tracks to native libmpv GPU OSD preview
  // (automatically maps normalized coordinates into the unified 16:9 proxy canvas when proxy is active!)
  useEffect(() => {
    if (!isNativeReady) return;
    if (!media) {
      invoke('player_set_mosaic_tracks', { tracks: [], selectedId: null }).catch(() => {});
      return;
    }
    const rawTracks = activeTab.mosaicTracks || [];
    const useProxyMap =
      activeProxy.timelineSig === playbackTimelineSig &&
      (activeProxy.stage === 'full' || activeProxy.stage === 'bridge') &&
      activeProxy.clipMappings.length > 0;
    const tracks = useProxyMap
      ? mapMosaicTracksForProxy(rawTracks, activeProxy.clipMappings)
      : rawTracks;
    invoke('player_set_mosaic_tracks', {
      tracks,
      selectedId: selectedMosaicId,
    }).catch(() => {});
  }, [
    isNativeReady,
    media?.file_path,
    activeTab.id,
    activeTab.mosaicTracks,
    selectedMosaicId,
    playbackTimelineSig,
    activeProxy.timelineSig,
    activeProxy.stage,
    activeProxy.clipMappings,
  ]);

  const handleSelectAiModel = useCallback((id: AiModelId) => {
    setActiveAiModelId(id);
    try {
      window.localStorage.setItem('hdrcut.activeAiModelId', id);
    } catch {
      // ignore
    }
  }, []);

  // Keep activeAiModelId synced with an actually installed tier whenever modelStatus changes
  useEffect(() => {
    if (!aiModelStatus) return;
    const installed = aiModelStatus.models.filter((m) => m.installed);
    if (installed.length > 0 && !installed.some((m) => m.id === activeAiModelId)) {
      handleSelectAiModel(installed[0].id);
    }
  }, [aiModelStatus, activeAiModelId, handleSelectAiModel]);

  const handleDownloadAiModel = useCallback(
    async (modelId: string) => {
      setDownloadingModelId(modelId);
      setAiModelProgress(null);
      try {
        const status = await invoke<AiModelStatus>('ai_download_models', { modelId });
        setAiModelStatus(status);
        // Auto-switch when downloading a YOLO11 tier
        if (
          (modelId === 'yolo11n' ||
            modelId === 'yolo11s' ||
            modelId === 'yolo11m' ||
            modelId === 'yolo11l' ||
            modelId === 'yolo11x') &&
          status.models.some((m) => m.id === modelId && m.installed)
        ) {
          handleSelectAiModel(modelId);
        }
      } catch (err) {
        setAiModelProgress({
          status: 'error',
          model: modelId,
          percent: 0,
          downloadedBytes: 0,
          totalBytes: 0,
          message: String(err),
        });
      } finally {
        setDownloadingModelId(null);
      }
    },
    [handleSelectAiModel]
  );

  const handleDeleteAiModel = useCallback(async (modelId: string) => {
    try {
      const status = await invoke<AiModelStatus>('ai_delete_model', { modelId });
      setAiModelStatus(status);
      setAiModelProgress(null);
    } catch (err) {
      setAiModelProgress({
        status: 'error',
        model: modelId,
        percent: 0,
        downloadedBytes: 0,
        totalBytes: 0,
        message: String(err),
      });
    }
  }, []);

  const handleCancelDownloadAiModels = useCallback(() => {
    invoke('ai_cancel_model_download').catch(() => {});
  }, []);

  const handleImportLocalModel = useCallback(
    async (kind: string) => {
      const selected = await open({
        multiple: false,
        title: kind === 'tracker' ? t('mosaic.importTracker') : t('mosaic.importDetector'),
        filters: [{ name: 'ONNX Model', extensions: ['onnx'] }],
      });
      if (typeof selected !== 'string') return;
      try {
        const status = await invoke<AiModelStatus>('ai_import_local_model', {
          modelKind: kind,
          sourcePath: selected,
        });
        setAiModelStatus(status);
        setAiModelProgress(null);
        if (
          kind === 'yolo11n' ||
          kind === 'yolo11s' ||
          kind === 'yolo11m' ||
          kind === 'yolo11l' ||
          kind === 'yolo11x'
        ) {
          handleSelectAiModel(kind);
        }
      } catch (err) {
        setAiModelProgress({
          status: 'error',
          model: kind,
          percent: 0,
          downloadedBytes: 0,
          totalBytes: 0,
          message: String(err),
        });
      }
    },
    [t, handleSelectAiModel]
  );

  const ensureModelsForAction = useCallback(
    async (needDetector: boolean): Promise<AiModelStatus | null> => {
      const st = await invoke<AiModelStatus>('ai_models_status').catch(() => aiModelStatus);
      if (st) setAiModelStatus(st);
      const hasTracker = Boolean(st?.sam2Ready || st?.trackerReady);
      const ready = Boolean(hasTracker && (!needDetector || st?.detectorReady));
      if (ready && st) return st;
      // Open the Model Manager so the user can download SAM 2.1 Tiny or YOLO11 models
      setShowModelManager(true);
      return null;
    },
    [aiModelStatus]
  );

  const resolveAiTargetAtTimeline = useCallback(
    (tlSec: number) => {
      const mapping = timelineToSource(tlSec, videoClips);
      if (mapping) {
        const safeSrcTime = Math.max(
          mapping.clip.source_start,
          Math.min(
            Math.max(mapping.clip.source_start, mapping.clip.source_end - 0.04),
            mapping.sourceTime
          )
        );
        return {
          inputPath: mapping.clip.file_path,
          sourceTime: safeSrcTime,
          sourceStart: mapping.clip.source_start,
          sourceEnd: mapping.clip.source_end,
          tlStart: mapping.tlStart,
          tlEnd: mapping.tlEnd,
          tlShift: mapping.tlStart - mapping.clip.source_start,
          videoW: mapping.clip.width || media?.video?.width || 1920,
          videoH: mapping.clip.height || media?.video?.height || 1080,
        };
      }
      const fallbackDur = media?.duration || duration;
      return {
        inputPath: media?.file_path || '',
        sourceTime: Math.max(0, Math.min(Math.max(0, fallbackDur - 0.04), tlSec)),
        sourceStart: 0,
        sourceEnd: fallbackDur,
        tlStart: 0,
        tlEnd: duration,
        tlShift: 0,
        videoW: media?.video?.width || 1920,
        videoH: media?.video?.height || 1080,
      };
    },
    [videoClips, media, duration]
  );

  const handleStartSam2Click = useCallback(async () => {
    if (!media || !media.video) return;
    handleSkimEnd(false);
    await invoke('player_set_pause', { paused: true }).catch(() => {});
    const st = await invoke<AiModelStatus>('ai_models_status').catch(() => aiModelStatus);
    if (st) setAiModelStatus(st);
    if (!st?.sam2Ready) {
      setShowModelManager(true);
      return;
    }

    const anchorTime = playerState.time_pos || 0;
    const target = resolveAiTargetAtTimeline(anchorTime);
    try {
      const frame = await invoke<CapturedFrame>('ai_capture_frame', {
        inputPath: target.inputPath,
        timeSec: target.sourceTime,
        fallbackW: target.videoW,
        fallbackH: target.videoH,
      });
      setMosaicOverlay({
        mode: 'click',
        frame,
        anchorTime,
        detectedObjects: [],
        isDetecting: false,
        initialBox: null,
      });
    } catch (err) {
      setAiModelProgress({
        status: 'error',
        model: 'sam21_tiny',
        percent: 0,
        downloadedBytes: 0,
        totalBytes: 0,
        message: String(err),
      });
    }
  }, [media, playerState.time_pos, handleSkimEnd, aiModelStatus, resolveAiTargetAtTimeline]);

  const handleSam2SegmentOnOverlay = useCallback(
    async (
      points: PromptPoint[],
      boxOpt: NormalizedBox | null
    ): Promise<SegmentPreviewResult | null> => {
      if (!media || !mosaicOverlay) return null;
      const target = resolveAiTargetAtTimeline(mosaicOverlay.anchorTime);
      try {
        return await invoke<SegmentPreviewResult>('ai_sam2_segment_frame', {
          inputPath: target.inputPath,
          timeSec: target.sourceTime,
          points,
          boxOpt,
        });
      } catch (err) {
        setAiModelProgress({
          status: 'error',
          model: 'sam21_tiny',
          percent: 0,
          downloadedBytes: 0,
          totalBytes: 0,
          message: String(err),
        });
        return null;
      }
    },
    [media, mosaicOverlay, resolveAiTargetAtTimeline]
  );

  const handleRunTextSearchInOverlay = useCallback(
    async (query: string) => {
      if (!media || !media.video || !mosaicOverlay || !query.trim()) return;
      const target = resolveAiTargetAtTimeline(mosaicOverlay.anchorTime);
      setMosaicOverlay((prev) =>
        prev ? { ...prev, isDetecting: true, detectedObjects: [], initialTextQuery: query } : null
      );
      try {
        const objs = await invoke<DetectedObject[]>('ai_text_search_objects', {
          inputPath: target.inputPath,
          timeSec: target.sourceTime,
          videoW: target.videoW,
          videoH: target.videoH,
          queryText: query,
          confThreshold: 0.16,
        });
        setMosaicOverlay((prev) =>
          prev ? { ...prev, detectedObjects: objs, isDetecting: false } : null
        );
      } catch (err) {
        setMosaicOverlay((prev) => (prev ? { ...prev, isDetecting: false } : null));
        setAiModelProgress({
          status: 'error',
          model: 'text_search',
          percent: 0,
          downloadedBytes: 0,
          totalBytes: 0,
          message: String(err),
        });
      }
    },
    [media, mosaicOverlay, resolveAiTargetAtTimeline]
  );

  const handleStartTextSearch = useCallback(
    async (query: string) => {
      if (!media || !media.video) return;
      handleSkimEnd(false);
      await invoke('player_set_pause', { paused: true }).catch(() => {});
      const st = await invoke<AiModelStatus>('ai_models_status').catch(() => aiModelStatus);
      if (st) setAiModelStatus(st);
      if (!st?.textSearchReady) {
        setShowModelManager(true);
        return;
      }

      const anchorTime = playerState.time_pos || 0;
      const target = resolveAiTargetAtTimeline(anchorTime);
      try {
        const frame = await invoke<CapturedFrame>('ai_capture_frame', {
          inputPath: target.inputPath,
          timeSec: target.sourceTime,
          fallbackW: target.videoW,
          fallbackH: target.videoH,
        });
        const cleanQuery = query.trim();
        setMosaicOverlay({
          mode: 'text',
          frame,
          anchorTime,
          detectedObjects: [],
          isDetecting: Boolean(cleanQuery),
          initialBox: null,
          initialTextQuery: cleanQuery,
        });
        if (cleanQuery) {
          const objs = await invoke<DetectedObject[]>('ai_text_search_objects', {
            inputPath: target.inputPath,
            timeSec: target.sourceTime,
            videoW: target.videoW,
            videoH: target.videoH,
            queryText: cleanQuery,
            confThreshold: 0.16,
          });
          setMosaicOverlay((prev) =>
            prev ? { ...prev, detectedObjects: objs, isDetecting: false } : null
          );
        }
      } catch (err) {
        setMosaicOverlay(null);
        setAiModelProgress({
          status: 'error',
          model: 'text_search',
          percent: 0,
          downloadedBytes: 0,
          totalBytes: 0,
          message: String(err),
        });
      }
    },
    [media, playerState.time_pos, handleSkimEnd, aiModelStatus, resolveAiTargetAtTimeline]
  );

  const handleStartMosaicTrack = useCallback(
    async (box: NormalizedBox, pickedObj: DetectedObject | null, promptPoints?: PromptPoint[]) => {
      if (!media || !media.video || !mosaicOverlay) return;
      const st = await ensureModelsForAction(false);
      if (!st) return;

      const useSam2 = Boolean(st.sam2Ready);
      const target = resolveAiTargetAtTimeline(mosaicOverlay.anchorTime);
      setIsTrackingMosaic(true);
      setTrackProgress(null);
      try {
        const res = await invoke<TrackResult>('ai_track_object', {
          request: {
            inputPath: target.inputPath,
            anchorTime: target.sourceTime,
            initialBox: box,
            direction: trackDirection,
            modelId: activeAiModelId,
            targetClassId: pickedObj && pickedObj.classId < 1000 ? pickedObj.classId : null,
            sampleFps: useSam2 ? 10 : 15,
            maxDurationSec: 120,
            stopOnSceneCut,
            scoreThreshold: 0.28,
            totalDuration: target.sourceEnd,
            promptPoints: promptPoints && promptPoints.length > 0 ? promptPoints : null,
            useSam2,
          },
          videoW: target.videoW,
          videoH: target.videoH,
        });

        // Map source-clip timestamps back into unified timeline coordinates & clamp to clip span
        const mappedKfs = res.keyframes
          .filter((k) => k.time >= target.sourceStart - 0.05 && k.time <= target.sourceEnd + 0.05)
          .map((k) => ({
            ...k,
            time: Math.max(
              target.tlStart,
              Math.min(target.tlEnd, Math.round((k.time + target.tlShift) * 1000) / 1000)
            ),
          }));
        const finalKfs =
          mappedKfs.length > 0
            ? mappedKfs
            : res.keyframes.map((k) => ({
                ...k,
                time: Math.max(
                  target.tlStart,
                  Math.min(target.tlEnd, Math.round((k.time + target.tlShift) * 1000) / 1000)
                ),
              }));
        const mappedStart = Math.max(
          target.tlStart,
          Math.min(target.tlEnd, Math.round((res.startTime + target.tlShift) * 1000) / 1000)
        );
        const mappedEnd = Math.max(
          mappedStart + 0.05,
          Math.min(target.tlEnd, Math.round((res.endTime + target.tlShift) * 1000) / 1000)
        );

        const existingCount = (activeTab.mosaicTracks || []).length + 1;
        const baseLabel = pickedObj
          ? `${locale === 'zh' ? pickedObj.labelZh : pickedObj.label} #${existingCount}`
          : t('mosaic.customRegion', { n: existingCount });
        const hasMask = finalKfs.some((k) => Boolean(k.maskBits));

        const newTrack: MosaicTrack = {
          id: `mosaic_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
          name: baseLabel,
          classLabel: pickedObj?.label ?? 'custom',
          enabled: true,
          style: 'pixelate',
          shape: hasMask ? 'contour' : 'rect',
          intensity: 45,
          feather: 15,
          padding: hasMask ? 0 : 8,
          solidColor: '#000000',
          startTime: mappedStart,
          endTime: mappedEnd,
          keyframes: finalKfs,
        };

        recordHistory();
        updateActiveTab((prev) => ({
          ...prev,
          activePanelTab: 'mosaic',
          mosaicTracks: [...(prev.mosaicTracks || []), newTrack],
        }));
        setSelectedMosaicId(newTrack.id);
        setMosaicOverlay(null);
      } catch (err) {
        if (!String(err).includes('已取消')) {
          setTrackProgress({
            status: 'error',
            phase: 'forward',
            currentTime: mosaicOverlay.anchorTime,
            framesProcessed: 0,
            confidence: 0,
            message: String(err),
          });
        }
      } finally {
        setIsTrackingMosaic(false);
      }
    },
    [
      media,
      mosaicOverlay,
      ensureModelsForAction,
      resolveAiTargetAtTimeline,
      trackDirection,
      stopOnSceneCut,
      activeTab.mosaicTracks,
      locale,
      t,
      recordHistory,
      updateActiveTab,
      activeAiModelId,
    ]
  );

  const handleAdjustCurrentFrame = useCallback(
    async (trackId: string) => {
      if (!media || !media.video) return;
      const track = (activeTab.mosaicTracks || []).find((m) => m.id === trackId);
      if (!track || track.keyframes.length === 0) return;
      handleSkimEnd(false);
      await invoke('player_set_pause', { paused: true }).catch(() => {});

      const curT = playerState.time_pos || 0;
      const kfs = track.keyframes;
      let sample: NormalizedBox;
      if (curT <= kfs[0].time) {
        sample = { x: kfs[0].x, y: kfs[0].y, w: kfs[0].w, h: kfs[0].h };
      } else if (curT >= kfs[kfs.length - 1].time) {
        const last = kfs[kfs.length - 1];
        sample = { x: last.x, y: last.y, w: last.w, h: last.h };
      } else {
        const idx = kfs.findIndex((k) => k.time >= curT);
        const a = kfs[Math.max(0, idx - 1)];
        const b = kfs[Math.max(0, idx)];
        const frac = (curT - a.time) / Math.max(1e-6, b.time - a.time);
        sample = {
          x: a.x + (b.x - a.x) * frac,
          y: a.y + (b.y - a.y) * frac,
          w: a.w + (b.w - a.w) * frac,
          h: a.h + (b.h - a.h) * frac,
        };
      }

      const target = resolveAiTargetAtTimeline(curT);
      try {
        const frame = await invoke<CapturedFrame>('ai_capture_frame', {
          inputPath: target.inputPath,
          timeSec: target.sourceTime,
          fallbackW: target.videoW,
          fallbackH: target.videoH,
        });
        setSelectedMosaicId(trackId);
        setMosaicOverlay({
          mode: 'adjust',
          frame,
          anchorTime: curT,
          detectedObjects: [],
          isDetecting: false,
          initialBox: sample,
          adjustTrackId: trackId,
        });
      } catch {
        // ignore capture error
      }
    },
    [media, activeTab.mosaicTracks, playerState.time_pos, handleSkimEnd, resolveAiTargetAtTimeline]
  );

  const handleSaveMosaicAnchorOnly = useCallback(
    (box: NormalizedBox) => {
      if (!mosaicOverlay?.adjustTrackId) return;
      const tid = mosaicOverlay.adjustTrackId;
      const anchorT = mosaicOverlay.anchorTime;
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        mosaicTracks: (prev.mosaicTracks || []).map((m) => {
          if (m.id !== tid) return m;
          const filtered = m.keyframes.filter((k) => Math.abs(k.time - anchorT) > 0.03);
          const nextKfs = [
            ...filtered,
            {
              time: anchorT,
              x: box.x,
              y: box.y,
              w: box.w,
              h: box.h,
              confidence: 1,
              isManual: true,
            },
          ].sort((a, b) => a.time - b.time);
          return {
            ...m,
            startTime: Math.min(m.startTime, anchorT),
            endTime: Math.max(m.endTime, anchorT + 0.06),
            keyframes: nextKfs,
          };
        }),
      }));
      setMosaicOverlay(null);
    },
    [mosaicOverlay, recordHistory, updateActiveTab]
  );

  const handleRetrackMosaicForward = useCallback(
    async (box: NormalizedBox) => {
      if (!media || !media.video || !mosaicOverlay?.adjustTrackId) return;
      const st = await ensureModelsForAction(false);
      if (!st) return;

      const useSam2 = Boolean(st.sam2Ready);
      const tid = mosaicOverlay.adjustTrackId;
      const anchorT = mosaicOverlay.anchorTime;
      const target = resolveAiTargetAtTimeline(anchorT);
      setIsTrackingMosaic(true);
      setTrackProgress(null);
      try {
        const res = await invoke<TrackResult>('ai_track_object', {
          request: {
            inputPath: target.inputPath,
            anchorTime: target.sourceTime,
            initialBox: box,
            direction: 'forward',
            modelId: activeAiModelId,
            targetClassId: null,
            sampleFps: useSam2 ? 10 : 15,
            maxDurationSec: 120,
            stopOnSceneCut,
            scoreThreshold: 0.28,
            totalDuration: target.sourceEnd,
            promptPoints: null,
            useSam2,
          },
          videoW: target.videoW,
          videoH: target.videoH,
        });

        const mappedKfs = res.keyframes
          .filter((k) => k.time >= target.sourceStart - 0.05 && k.time <= target.sourceEnd + 0.05)
          .map((k) => ({
            ...k,
            time: Math.max(
              target.tlStart,
              Math.min(target.tlEnd, Math.round((k.time + target.tlShift) * 1000) / 1000)
            ),
          }));
        const mappedStart = Math.max(
          target.tlStart,
          Math.min(target.tlEnd, Math.round((res.startTime + target.tlShift) * 1000) / 1000)
        );
        const mappedEnd = Math.max(
          mappedStart + 0.05,
          Math.min(target.tlEnd, Math.round((res.endTime + target.tlShift) * 1000) / 1000)
        );

        recordHistory();
        updateActiveTab((prev) => ({
          ...prev,
          mosaicTracks: (prev.mosaicTracks || []).map((m) => {
            if (m.id !== tid) return m;
            const before = m.keyframes.filter((k) => k.time < anchorT - 0.02);
            const merged = [...before, ...mappedKfs].sort((a, b) => a.time - b.time);
            return {
              ...m,
              startTime: merged.length > 0 ? Math.min(m.startTime, merged[0].time) : mappedStart,
              endTime: mappedEnd,
              keyframes: merged,
            };
          }),
        }));
        setMosaicOverlay(null);
      } catch {
        // cancelled or failed
      } finally {
        setIsTrackingMosaic(false);
      }
    },
    [
      media,
      mosaicOverlay,
      ensureModelsForAction,
      resolveAiTargetAtTimeline,
      activeAiModelId,
      stopOnSceneCut,
      recordHistory,
      updateActiveTab,
    ]
  );

  const handleUpdateMosaicTrack = useCallback(
    (id: string, patch: Partial<MosaicTrack>) => {
      recordHistory(`mosaic-edit-${id}`);
      updateActiveTab((prev) => ({
        ...prev,
        mosaicTracks: (prev.mosaicTracks || []).map((m) => (m.id === id ? { ...m, ...patch } : m)),
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleUpdateMosaicTrackTimeline = useCallback(
    (
      id: string,
      patch: Partial<Pick<MosaicTrack, 'startTime' | 'endTime'>>,
      isLiveDrag = false
    ) => {
      const hasKeys = Object.keys(patch).length > 0;
      if (!isLiveDrag && hasKeys) {
        recordHistory(`mosaic-tl-${id}`);
      } else if (!isLiveDrag && !hasKeys) {
        // Pointer-down snapshot taken once before live trim drag begins
        recordHistory();
        return;
      }

      updateActiveTab((prev) => ({
        ...prev,
        mosaicTracks: (prev.mosaicTracks || []).map((m) => (m.id === id ? { ...m, ...patch } : m)),
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleDeleteMosaicTrack = useCallback(
    (id: string) => {
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        mosaicTracks: (prev.mosaicTracks || []).filter((m) => m.id !== id),
      }));
      setSelectedMosaicId((prev) => (prev === id ? null : prev));
    },
    [recordHistory, updateActiveTab]
  );

  const handleCancelMosaicTracking = useCallback(() => {
    invoke('ai_cancel_tracking').catch(() => {});
  }, []);

  const handlePickOutputDir = useCallback(async () => {
    const selected = await open({
      directory: true,
      multiple: false,
      title: t('dlg.selectOutputDir'),
      defaultPath: activeTab.outputDir || undefined,
    });
    if (typeof selected === 'string') {
      recordHistory();
      updateActiveTab((prev) => ({ ...prev, outputDir: selected }));
    }
  }, [activeTab.outputDir, recordHistory, t, updateActiveTab]);

  // Playback Controls
  const handleTogglePause = useCallback(() => {
    if (!media) return;
    if (skimRef.current.active) {
      // Skimming mode: commit playhead to current mouse hover position and toggle Play/Pause right there!
      clearSkimTimer();
      const targetTime = skimRef.current.currentSkimTime;
      const wasPlaying = skimRef.current.wasPlaying;
      skimRef.current.active = false;
      const nextPaused = wasPlaying;
      updateActiveTab((prev) => ({
        ...prev,
        playerState: { ...prev.playerState, time_pos: targetTime, paused: nextPaused },
      }));
      invoke('player_seek', { seconds: targetTime, exact: true })
        .then(() => invoke('player_set_pause', { paused: nextPaused }))
        .catch(() => {});
      return;
    }
    invoke('player_toggle_pause').catch(() => {});
  }, [media, clearSkimTimer, updateActiveTab]);

  const handleSeek = useCallback(
    (seconds: number, exact: boolean) => {
      if (!media) return;
      const clamped = Math.max(0, Math.min(duration || seconds, seconds));
      updateActiveTab((prev) => ({
        ...prev,
        playerState: { ...prev.playerState, time_pos: clamped },
      }));
      invoke('player_seek', { seconds: clamped, exact }).catch(() => {});
    },
    [media, duration, updateActiveTab]
  );

  const handleSkimMove = useCallback(
    (seconds: number) => {
      if (!skimmingEnabled || !media || showDetails || isExportingRef.current) return;
      const clamped = Math.max(0, Math.min(duration || seconds, seconds));
      if (!skimRef.current.active) {
        const curTab = tabsRef.current.find((t) => t.id === activeTabIdRef.current);
        skimRef.current.active = true;
        skimRef.current.anchorTime = curTab?.playerState.time_pos ?? 0;
        skimRef.current.wasPlaying = curTab ? !curTab.playerState.paused : false;
        if (skimRef.current.wasPlaying) {
          invoke('player_set_pause', { paused: true }).catch(() => {});
        }
      }
      skimRef.current.currentSkimTime = clamped;

      const now = performance.now();
      if (now - skimRef.current.lastSeekAt >= 40) {
        skimRef.current.lastSeekAt = now;
        invoke('player_seek', { seconds: clamped, exact: false }).catch(() => {});
      }

      // Refine to exact frame shortly after cursor slows or stops
      clearSkimTimer();
      skimRef.current.exactTimer = window.setTimeout(() => {
        skimRef.current.exactTimer = null;
        if (skimRef.current.active) {
          invoke('player_seek', {
            seconds: skimRef.current.currentSkimTime,
            exact: true,
          }).catch(() => {});
        }
      }, 95);
    },
    [skimmingEnabled, media, showDetails, duration, clearSkimTimer]
  );

  const handleSkimCommit = useCallback(
    (seconds: number) => {
      clearSkimTimer();
      const wasPlaying = skimRef.current.active && skimRef.current.wasPlaying;
      skimRef.current.active = false;
      const clamped = Math.max(0, Math.min(duration || seconds, seconds));
      updateActiveTab((prev) => ({
        ...prev,
        playerState: {
          ...prev.playerState,
          time_pos: clamped,
          paused: wasPlaying ? true : prev.playerState.paused,
        },
      }));
      invoke('player_seek', { seconds: clamped, exact: true }).catch(() => {});
    },
    [clearSkimTimer, duration, updateActiveTab]
  );

  // HDRCut 2.5 NLE Operations: Add Video Clip, Trim Clip Edge, Razor Split All Tracks, Delete Selected Segment
  const handleAddVideoClip = useCallback(async () => {
    if (!media) return;
    handleSkimEnd(false);
    const chosen = await open({
      multiple: true,
      title: t('tl.addVideoClipTitle'),
      filters: [{ name: 'Video', extensions: [...SUPPORTED_VIDEO_EXTENSIONS] }],
    });
    if (!chosen) return;
    const paths = Array.isArray(chosen) ? chosen : [chosen];
    if (paths.length === 0) return;

    const addedClips: TimelineVideoClip[] = [];
    for (const fp of paths) {
      try {
        const info = await invoke<MediaInfo>('analyze_media', { filePath: fp });
        addedClips.push(createVideoClipFromMedia(info));
      } catch {
        // Skip unreadable video
      }
    }
    if (addedClips.length === 0) return;

    recordHistory();
    updateActiveTab((prev) => {
      const existing =
        prev.videoClips && prev.videoClips.length > 0
          ? prev.videoClips
          : prev.media
          ? [createVideoClipFromMedia(prev.media)]
          : [];
      return {
        ...prev,
        videoClips: [...existing, ...addedClips],
      };
    });
  }, [media, handleSkimEnd, t, recordHistory, updateActiveTab]);

  const handleTrimVideoClip = useCallback(
    (
      clipId: string,
      patch: { source_start?: number; source_end?: number },
      isLiveDrag = false
    ) => {
      if (!isLiveDrag && Object.keys(patch).length === 0) {
        recordHistory(`vclip-trim-${clipId}`);
        return;
      }
      if (!isLiveDrag) {
        recordHistory();
      }
      updateActiveTab((prev) => {
        const list =
          prev.videoClips && prev.videoClips.length > 0
            ? prev.videoClips
            : prev.media
            ? [createVideoClipFromMedia(prev.media, `vclip_primary_${prev.id}`)]
            : [];
        return {
          ...prev,
          videoClips: list.map((c) => {
            if (c.id !== clipId) return c;
            const nextStart =
              patch.source_start !== undefined
                ? Math.max(0, Math.min(c.source_end - 0.1, patch.source_start))
                : c.source_start;
            const nextEnd =
              patch.source_end !== undefined
                ? Math.min(c.source_duration, Math.max(nextStart + 0.1, patch.source_end))
                : c.source_end;
            return { ...c, source_start: nextStart, source_end: nextEnd };
          }),
        };
      });
    },
    [recordHistory, updateActiveTab]
  );

  const handleSplitAllTracksAt = useCallback(
    (tlTime: number) => {
      const curTab = tabsRef.current.find((tb) => tb.id === activeTabIdRef.current);
      if (!curTab?.media) return;
      const curClips =
        curTab.videoClips && curTab.videoClips.length > 0
          ? curTab.videoClips
          : [createVideoClipFromMedia(curTab.media, `vclip_primary_${curTab.id}`)];
      const res = splitAllTracksAt(tlTime, curClips, curTab.audioTracks, curTab.mosaicTracks || []);
      if (!res.changed) return;

      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        videoClips: res.videoClips,
        audioTracks: res.audioTracks,
        mosaicTracks: res.mosaicTracks,
      }));
      setSelectedTimelineItem(null);
    },
    [recordHistory, updateActiveTab]
  );

  const handleDeleteSelectedTimelineItem = useCallback(() => {
    if (!selectedTimelineItem) return;
    const curTab = tabsRef.current.find((tb) => tb.id === activeTabIdRef.current);
    if (!curTab?.media) return;

    if (selectedTimelineItem.kind === 'video') {
      const curClips =
        curTab.videoClips && curTab.videoClips.length > 0
          ? curTab.videoClips
          : [createVideoClipFromMedia(curTab.media, `vclip_primary_${curTab.id}`)];
      const res = deleteVideoClipRipple(
        selectedTimelineItem.clipId,
        curClips,
        curTab.audioTracks,
        curTab.mosaicTracks || []
      );
      if (!res.deleted) return;
      recordHistory();
      const { totalDuration: nextDur } = computeClipLayouts(res.videoClips);
      const nextTime = Math.max(0, Math.min(nextDur, res.removedStart));
      updateActiveTab((prev) => ({
        ...prev,
        videoClips: res.videoClips,
        audioTracks: res.audioTracks,
        mosaicTracks: res.mosaicTracks,
        playerState: {
          ...prev.playerState,
          time_pos: nextTime,
          duration: nextDur,
        },
      }));
      setSelectedTimelineItem(null);
      return;
    }

    if (selectedTimelineItem.kind === 'audio') {
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        audioTracks: prev.audioTracks.map((tr) =>
          tr.id === selectedTimelineItem.trackId
            ? deleteAudioSegment(tr, selectedTimelineItem.segStart, selectedTimelineItem.segEnd)
            : tr
        ),
      }));
      setSelectedTimelineItem(null);
      return;
    }

    if (selectedTimelineItem.kind === 'mosaic') {
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        mosaicTracks: (prev.mosaicTracks || []).filter(
          (m) => m.id !== selectedTimelineItem.trackId
        ),
      }));
      if (selectedMosaicId === selectedTimelineItem.trackId) {
        setSelectedMosaicId(null);
      }
      setSelectedTimelineItem(null);
    }
  }, [selectedTimelineItem, selectedMosaicId, recordHistory, updateActiveTab]);

  const handleSeekRelative = useCallback(
    (delta: number) => {
      if (!media) return;
      invoke('player_seek_relative', { delta }).catch(() => {});
    },
    [media]
  );

  const handleStepFrame = useCallback(
    (forward: boolean) => {
      if (!media) return;
      invoke('player_frame_step', { forward }).catch(() => {});
    },
    [media]
  );

  const handleStepKeyframe = useCallback(
    async (direction: 'prev' | 'next') => {
      if (!media) return;
      let kfs = keyframes;
      if (kfs.length === 0) {
        try {
          kfs = await invoke<number[]>('get_keyframes_near', {
            filePath: media.file_path,
            targetTime: playerState.time_pos,
            windowSec: 20,
          });
        } catch {
          kfs = [];
        }
      }
      const nextTime = stepKeyframe(playerState.time_pos, kfs, direction, duration);
      handleSeek(nextTime, true);
    },
    [media, keyframes, playerState.time_pos, duration, handleSeek]
  );

  const handleSetVolume = useCallback(
    (volume: number) => {
      updateActiveTab((prev) => ({
        ...prev,
        playerState: { ...prev.playerState, volume },
      }));
      invoke('player_set_volume', { volume }).catch(() => {});
    },
    [updateActiveTab]
  );

  const handleSetSpeed = useCallback(
    (speed: number) => {
      updateActiveTab((prev) => ({
        ...prev,
        playerState: { ...prev.playerState, speed },
      }));
      invoke('player_set_speed', { speed }).catch(() => {});
    },
    [updateActiveTab]
  );

  const handleToggleHdr = useCallback(() => {
    const next = !playerState.hdr_passthrough;
    updateActiveTab((prev) => ({
      ...prev,
      playerState: { ...prev.playerState, hdr_passthrough: next },
    }));
    invoke('player_set_hdr', { enabled: next }).catch(() => {});
  }, [playerState.hdr_passthrough, updateActiveTab]);

  // Background real audio waveform extraction for every internal & external audio track in active tab
  useEffect(() => {
    if (!media) return;
    for (const tr of activeTab.audioTracks) {
      const srcPath = tr.source_kind === 'external' ? tr.file_path : media.file_path;
      const aIdx = tr.source_kind === 'external' ? 0 : tr.audio_index;
      if (!srcPath || aIdx < 0) continue;
      const key = `${srcPath}#${aIdx}`;
      if (audioWaveforms[key] || waveformInFlightRef.current.has(key)) continue;
      waveformInFlightRef.current.add(key);
      invoke<number[]>('extract_audio_waveform', {
        filePath: srcPath,
        audioIndex: aIdx,
        numBins: 900,
      })
        .then((peaks) => {
          setAudioWaveforms((prev) => (prev[key] ? prev : { ...prev, [key]: peaks }));
        })
        .catch(() => {
          // ignore extraction failures
        })
        .finally(() => {
          waveformInFlightRef.current.delete(key);
        });
    }
  }, [media, activeTab.audioTracks, audioWaveforms]);

  // Declarative real-time sync of active audio playback spec (handles uncheck mute, per-track gain, offset via AuxAudioCore, trim/cut silence gate & multi-aux live mix!)
  const activeAudioSpecJson = useMemo(() => {
    if (!media) return null;
    if (activeTab.activePreviewMixId) {
      const mix = activeTab.mixedTracks.find((m) => m.id === activeTab.activePreviewMixId);
      if (mix && mix.enabled) {
        const srcIds = resolveMixSourceIds(mix, activeTab.audioTracks);
        const mixSources = srcIds
          .map((id) => activeTab.audioTracks.find((tr) => tr.id === id))
          .filter((tr): tr is EditableAudioTrack => Boolean(tr && tr.mpv_aid > 0))
          .map((tr) => ({
            file_path: tr.source_kind === 'external' ? tr.file_path || '' : media.file_path,
            mpv_aid: tr.mpv_aid,
            is_external: tr.source_kind === 'external',
            gain_db: (tr.gain_db || 0) + resolveMixGainDb(mix, tr),
            offset_sec: tr.offset_sec || 0,
            trim_start: tr.trim_start || 0,
            trim_end: tr.trim_end ?? null,
            source_duration: tr.source_duration || media.duration || 0,
            cut_ranges: (tr.cut_ranges || []).map((c) => ({ start: c.start, end: c.end })),
          }));
        if (mixSources.length >= 2) {
          return JSON.stringify({
            mode: 'mix',
            enabled: true,
            mix_sources: mixSources,
            mix_normalize: mix.normalize,
          });
        }
      }
      return JSON.stringify({ mode: 'none', enabled: false });
    }

    const activeTrack = activeTab.audioTracks.find((tr) => tr.mpv_aid === playerState.aid);
    if (!activeTrack || !activeTrack.enabled) {
      return JSON.stringify({ mode: 'none', enabled: false });
    }

    return JSON.stringify({
      mode: 'single',
      file_path:
        activeTrack.source_kind === 'external' ? activeTrack.file_path || '' : media.file_path,
      mpv_aid: activeTrack.mpv_aid,
      is_external: activeTrack.source_kind === 'external',
      enabled: true,
      gain_db: activeTrack.gain_db || 0,
      offset_sec: activeTrack.offset_sec || 0,
      trim_start: activeTrack.trim_start || 0,
      trim_end: activeTrack.trim_end ?? null,
      source_duration:
        activeTrack.source_kind === 'internal'
          ? Math.max(activeTrack.source_duration || 0, duration)
          : activeTrack.source_duration || media.duration || 0,
      cut_ranges: (activeTrack.cut_ranges || []).map((c) => ({ start: c.start, end: c.end })),
      mix_sources: [],
      mix_normalize: false,
    });
  }, [
    media,
    duration,
    activeTab.activePreviewMixId,
    activeTab.mixedTracks,
    activeTab.audioTracks,
    playerState.aid,
  ]);

  useEffect(() => {
    if (!media || !isNativeReady || !activeAudioSpecJson) return;
    const timer = window.setTimeout(() => {
      try {
        const spec = JSON.parse(activeAudioSpecJson);
        invoke('player_set_audio_playback_spec', { spec }).catch(() => {});
      } catch {
        // ignore
      }
    }, 20);
    return () => window.clearTimeout(timer);
  }, [media, isNativeReady, activeAudioSpecJson]);

  const applyMixToPlayer = useCallback(
    (mix: MixedAudioTrackConfig, trackList: EditableAudioTrack[]) => {
      if (!media) return;
      const srcIds = resolveMixSourceIds(mix, trackList);
      const sources = srcIds
        .map((id) => trackList.find((tr) => tr.id === id))
        .filter((tr): tr is EditableAudioTrack => Boolean(tr && tr.mpv_aid > 0))
        .map((tr) => ({
          file_path: tr.source_kind === 'external' ? tr.file_path || '' : media.file_path,
          mpv_aid: tr.mpv_aid,
          is_external: tr.source_kind === 'external',
          gain_db: (tr.gain_db || 0) + resolveMixGainDb(mix, tr),
          offset_sec: tr.offset_sec || 0,
          trim_start: tr.trim_start || 0,
          trim_end: tr.trim_end ?? null,
          source_duration: tr.source_duration || media.duration || 0,
          cut_ranges: (tr.cut_ranges || []).map((c) => ({ start: c.start, end: c.end })),
        }));
      if (sources.length >= 2) {
        invoke('player_set_audio_playback_spec', {
          spec: {
            mode: 'mix',
            enabled: true,
            mix_sources: sources,
            mix_normalize: mix.normalize,
          },
        }).catch(() => {});
      }
    },
    [media]
  );

  const handleSelectPreviewAudio = useCallback(
    (aid: number) => {
      updateActiveTab((prev) => ({
        ...prev,
        activePreviewMixId: null,
        audioTracks: prev.audioTracks.map((tr) =>
          tr.mpv_aid === aid && !tr.enabled ? { ...tr, enabled: true } : tr
        ),
        playerState: { ...prev.playerState, aid },
      }));
    },
    [updateActiveTab]
  );

  const handlePreviewMixedTrack = useCallback(
    (mix: MixedAudioTrackConfig) => {
      updateActiveTab((prev) => ({
        ...prev,
        activePreviewMixId: mix.id,
        mixedTracks: prev.mixedTracks.map((m) =>
          m.id === mix.id && !m.enabled ? { ...m, enabled: true } : m
        ),
      }));
    },
    [updateActiveTab]
  );

  const handleLivePreviewMixDraft = useCallback(
    (draftMix: MixedAudioTrackConfig) => {
      if (draftMix.id && draftMix.id !== '__draft_mix__') {
        updateActiveTab((prev) => ({
          ...prev,
          activePreviewMixId: draftMix.id,
        }));
      }
      applyMixToPlayer(draftMix, activeTab.audioTracks);
    },
    [activeTab.audioTracks, applyMixToPlayer, updateActiveTab]
  );

  const handleSelectPreviewSubtitle = useCallback(
    (sid: number) => {
      updateActiveTab((prev) => ({
        ...prev,
        playerState: { ...prev.playerState, sid },
      }));
      invoke('player_set_subtitle_track', { sid }).catch(() => {});
      const targetSub = activeTab.subtitleTracks.find((s) => s.mpv_sid === sid);
      invoke('player_set_sub_delay', { seconds: targetSub?.delay_sec ?? 0 }).catch(() => {});
    },
    [activeTab.subtitleTracks, updateActiveTab]
  );

  // Cut Range Operations
  const handleAddRange = useCallback(
    (start: number, end: number) => {
      if (end <= start + 0.05) return;
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        ranges: [
          ...prev.ranges,
          { id: `cut_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`, start, end },
        ],
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleAddBatchRanges = useCallback(
    (items: Array<{ start: number; end: number }>, replace: boolean) => {
      if (items.length === 0 && !replace) return;
      recordHistory();
      const nextItems: CutRange[] = items.map((r, i) => ({
        id: `batch_${Date.now()}_${i}`,
        start: r.start,
        end: r.end,
      }));
      updateActiveTab((prev) => ({
        ...prev,
        ranges: replace ? nextItems : [...prev.ranges, ...nextItems],
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleUpdateRange = useCallback(
    (id: string, start: number, end: number) => {
      recordHistory(`range-edit-${id}`);
      updateActiveTab((prev) => ({
        ...prev,
        ranges: prev.ranges.map((r) => (r.id === id ? { ...r, start, end } : r)),
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleDeleteRange = useCallback(
    (id: string) => {
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        ranges: prev.ranges.filter((r) => r.id !== id),
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleMarkIn = useCallback(() => {
    if (!media) return;
    const baseTime = skimRef.current.active
      ? skimRef.current.currentSkimTime
      : playerState.time_pos;
    const t = snapKeyframes ? snapToNearestKeyframe(baseTime, keyframes, duration) : baseTime;
    recordHistory();
    updateActiveTab((prev) => ({
      ...prev,
      draftIn: t,
      draftOut: prev.draftOut !== null && prev.draftOut <= t ? null : prev.draftOut,
    }));
  }, [media, snapKeyframes, playerState.time_pos, keyframes, duration, recordHistory, updateActiveTab]);

  const handleMarkOut = useCallback(() => {
    if (!media) return;
    const baseTime = skimRef.current.active
      ? skimRef.current.currentSkimTime
      : playerState.time_pos;
    const t = snapKeyframes ? snapToNearestKeyframe(baseTime, keyframes, duration) : baseTime;
    recordHistory();
    if (activeTab.draftIn !== null && t > activeTab.draftIn + 0.05) {
      const start = activeTab.draftIn;
      updateActiveTab((prev) => ({
        ...prev,
        ranges: [
          ...prev.ranges,
          { id: `cut_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`, start, end: t },
        ],
        draftIn: null,
        draftOut: null,
      }));
    } else {
      updateActiveTab((prev) => ({ ...prev, draftOut: t }));
    }
  }, [
    media,
    snapKeyframes,
    playerState.time_pos,
    keyframes,
    duration,
    activeTab.draftIn,
    recordHistory,
    updateActiveTab,
  ]);

  const handleCommitDraftRange = useCallback(() => {
    if (
      activeTab.draftIn !== null &&
      activeTab.draftOut !== null &&
      activeTab.draftOut > activeTab.draftIn + 0.05
    ) {
      const start = activeTab.draftIn;
      const end = activeTab.draftOut;
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        ranges: [
          ...prev.ranges,
          { id: `cut_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`, start, end },
        ],
        draftIn: null,
        draftOut: null,
      }));
    }
  }, [activeTab.draftIn, activeTab.draftOut, recordHistory, updateActiveTab]);

  // Audio Track Operations
  const handleUpdateAudioTrack = useCallback(
    (id: string, patch: Partial<EditableAudioTrack>) => {
      recordHistory(patch.enabled !== undefined ? undefined : `audio-edit-${id}`);
      updateActiveTab((prev) => {
        const nextTracks = prev.audioTracks.map((t) => (t.id === id ? { ...t, ...patch } : t));
        let nextAid = prev.playerState.aid;
        let nextMixId = prev.activePreviewMixId;

        if (patch.enabled === false) {
          const toggled = nextTracks.find((t) => t.id === id);
          if (!nextMixId && toggled && toggled.mpv_aid === prev.playerState.aid) {
            const fallback = nextTracks.find((t) => t.enabled);
            nextAid = fallback ? fallback.mpv_aid : 0;
          }
        } else if (patch.enabled === true) {
          const toggled = nextTracks.find((t) => t.id === id);
          if (!nextMixId && toggled && (prev.playerState.aid <= 0 || !prev.audioTracks.some((t) => t.enabled))) {
            nextAid = toggled.mpv_aid;
            nextMixId = null;
          }
        }

        return {
          ...prev,
          activePreviewMixId: nextMixId,
          audioTracks: nextTracks,
          playerState: { ...prev.playerState, aid: nextAid },
        };
      });
    },
    [recordHistory, updateActiveTab]
  );

  const handleUpdateAudioTrackTimeline = useCallback(
    (id: string, patch: Partial<EditableAudioTrack>, isLiveDrag = false) => {
      const hasKeys = Object.keys(patch).length > 0;
      if (!isLiveDrag && hasKeys) {
        recordHistory(`audio-tl-${id}`);
      } else if (!isLiveDrag && !hasKeys) {
        // Pointer-down snapshot before drag starts
        recordHistory();
        return;
      }

      updateActiveTab((prev) => ({
        ...prev,
        audioTracks: prev.audioTracks.map((tr) => (tr.id === id ? { ...tr, ...patch } : tr)),
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleResetAudioTrackTimeline = useCallback(
    (id: string) => {
      recordHistory();
      const resetPatch: Partial<EditableAudioTrack> = {
        offset_sec: 0,
        trim_start: 0,
        trim_end: null,
        sync_with_video: true,
        cut_ranges: [],
        split_points: [],
      };
      updateActiveTab((prev) => ({
        ...prev,
        audioTracks: prev.audioTracks.map((tr) =>
          tr.id === id ? { ...tr, ...resetPatch } : tr
        ),
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleCutAudioTrackRange = useCallback(
    (id: string, start: number, end: number) => {
      if (end <= start + 0.05) return;
      recordHistory();
      const newCut: CutRange = {
        id: `acut_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
        start,
        end,
      };
      updateActiveTab((prev) => ({
        ...prev,
        draftIn: null,
        draftOut: null,
        audioTracks: prev.audioTracks.map((tr) =>
          tr.id === id ? { ...tr, cut_ranges: [...(tr.cut_ranges || []), newCut] } : tr
        ),
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleRemoveAudioTrackCut = useCallback(
    (id: string, cutId: string) => {
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        audioTracks: prev.audioTracks.map((tr) =>
          tr.id === id
            ? { ...tr, cut_ranges: (tr.cut_ranges || []).filter((c) => c.id !== cutId) }
            : tr
        ),
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleMoveAudioTrack = useCallback(
    (index: number, direction: -1 | 1) => {
      const target = index + direction;
      if (target < 0 || target >= activeTab.audioTracks.length) return;
      recordHistory();
      updateActiveTab((prev) => {
        if (target < 0 || target >= prev.audioTracks.length) return prev;
        const copy = [...prev.audioTracks];
        const [item] = copy.splice(index, 1);
        copy.splice(target, 0, item);
        return { ...prev, audioTracks: copy };
      });
    },
    [activeTab.audioTracks.length, recordHistory, updateActiveTab]
  );

  const handleToggleAllAudioTracks = useCallback(
    (enabled: boolean) => {
      if (activeTab.audioTracks.length === 0) return;
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        activePreviewMixId: enabled ? prev.activePreviewMixId : null,
        audioTracks: prev.audioTracks.map((tr) => ({ ...tr, enabled })),
        playerState: {
          ...prev.playerState,
          aid: enabled
            ? prev.playerState.aid > 0
              ? prev.playerState.aid
              : prev.audioTracks[0]?.mpv_aid ?? 1
            : 0,
        },
      }));
    },
    [activeTab.audioTracks.length, recordHistory, updateActiveTab]
  );

  const handleDeleteAudioTrack = useCallback(
    (id: string) => {
      const target = activeTab.audioTracks.find((tr) => tr.id === id);
      if (!target) return;
      recordHistory();
      const remaining = activeTab.audioTracks.filter((tr) => tr.id !== id);
      const removedInternalIdx =
        target.source_kind === 'internal' ? target.audio_index : null;
      const mixUsesRemoved = (m: MixedAudioTrackConfig) => {
        if (m.source_track_ids && m.source_track_ids.includes(id)) return true;
        if (removedInternalIdx !== null && m.source_audio_indices.includes(removedInternalIdx)) {
          return true;
        }
        return false;
      };
      const activeMixRemoved = Boolean(
        activeTab.activePreviewMixId &&
          activeTab.mixedTracks.some(
            (m) => m.id === activeTab.activePreviewMixId && mixUsesRemoved(m)
          )
      );
      updateActiveTab((prev) => ({
        ...prev,
        activePreviewMixId: activeMixRemoved ? null : prev.activePreviewMixId,
        audioTracks: prev.audioTracks.filter((tr) => tr.id !== id),
        mixedTracks: prev.mixedTracks.filter((m) => !mixUsesRemoved(m)),
      }));
      if (target.source_kind === 'external' && target.mpv_aid > 0) {
        invoke('player_remove_audio_track', { aid: target.mpv_aid }).catch(() => {});
      }
      if ((target.mpv_aid === playerState.aid || activeMixRemoved) && remaining.length > 0) {
        handleSelectPreviewAudio(remaining[0].mpv_aid);
      }
    },
    [
      activeTab.audioTracks,
      activeTab.activePreviewMixId,
      activeTab.mixedTracks,
      playerState.aid,
      recordHistory,
      updateActiveTab,
      handleSelectPreviewAudio,
    ]
  );

  const handleDeleteCheckedAudioTracks = useCallback(() => {
    const toRemove = activeTab.audioTracks.filter((tr) => tr.enabled);
    if (toRemove.length === 0) return;
    recordHistory();
    const removedIds = new Set(toRemove.map((tr) => tr.id));
    const removedInternalIndices = new Set(
      toRemove.filter((tr) => tr.source_kind === 'internal').map((tr) => tr.audio_index)
    );
    const remaining = activeTab.audioTracks.filter((tr) => !removedIds.has(tr.id));
    const mixUsesRemoved = (m: MixedAudioTrackConfig) => {
      if (m.source_track_ids && m.source_track_ids.some((sid) => removedIds.has(sid))) return true;
      if (m.source_audio_indices.some((idx) => removedInternalIndices.has(idx))) return true;
      return false;
    };
    const activeMixRemoved = Boolean(
      activeTab.activePreviewMixId &&
        activeTab.mixedTracks.some(
          (m) => m.id === activeTab.activePreviewMixId && mixUsesRemoved(m)
        )
    );
    updateActiveTab((prev) => ({
      ...prev,
      activePreviewMixId: activeMixRemoved ? null : prev.activePreviewMixId,
      audioTracks: prev.audioTracks.filter((tr) => !removedIds.has(tr.id)),
      mixedTracks: prev.mixedTracks.filter((m) => !mixUsesRemoved(m)),
    }));
    for (const tr of toRemove) {
      if (tr.source_kind === 'external' && tr.mpv_aid > 0) {
        invoke('player_remove_audio_track', { aid: tr.mpv_aid }).catch(() => {});
      }
    }
    if ((toRemove.some((tr) => tr.mpv_aid === playerState.aid) || activeMixRemoved) && remaining.length > 0) {
      handleSelectPreviewAudio(remaining[0].mpv_aid);
    }
  }, [
    activeTab.audioTracks,
    activeTab.activePreviewMixId,
    activeTab.mixedTracks,
    playerState.aid,
    recordHistory,
    updateActiveTab,
    handleSelectPreviewAudio,
  ]);

  const handleSetDefaultAudioTrack = useCallback(
    (kind: 'original' | 'mixed', id: string) => {
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        audioTracks: prev.audioTracks.map((t) => ({
          ...t,
          is_default: kind === 'original' && t.id === id,
        })),
        mixedTracks: prev.mixedTracks.map((m) => ({
          ...m,
          is_default: kind === 'mixed' && m.id === id,
        })),
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleImportAudioTrack = useCallback(async () => {
    if (!media) return;
    const selected = await open({
      multiple: false,
      title: t('dlg.importAudio'),
      filters: [
        {
          name: t('dlg.audioFiles'),
          extensions: ['flac', 'wav', 'aac', 'm4a', 'mp3', 'opus', 'ogg', 'ac3', 'eac3', 'dts', 'mka'],
        },
      ],
    });
    if (typeof selected !== 'string') return;

    try {
      const info = await invoke<ExternalAudioInfo>('probe_external_audio_file', {
        filePath: selected,
      });
      const assignedAid = await invoke<number>('player_add_audio_file', {
        filePath: info.file_path,
      });
      const newTrack: EditableAudioTrack = {
        id: `ext_a_${Date.now()}`,
        source_kind: 'external',
        audio_index: -1,
        file_path: info.file_path,
        mpv_aid: assignedAid,
        codec_name: info.codec_name,
        channel_layout: info.channel_layout,
        sample_rate: info.sample_rate,
        bit_rate: info.bit_rate,
        language: info.language || '',
        title: info.title || getBaseNameWithoutExt(info.file_name),
        original_title: info.title || info.file_name,
        enabled: true,
        is_default: false,
        gain_db: 0,
        source_duration: info.duration || duration,
        offset_sec: 0,
        trim_start: 0,
        trim_end: null,
        sync_with_video: true,
        cut_ranges: [],
        split_points: [],
      };
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        activePreviewMixId: null,
        audioTracks: [...prev.audioTracks, newTrack],
        playerState: { ...prev.playerState, aid: assignedAid },
      }));
    } catch (err) {
      setExportProgress({
        status: 'error',
        percent: 0,
        out_time_sec: 0,
        expected_duration_sec: 0,
        speed: '',
        written_bytes: 0,
        message: t('msg.importAudioFail', { err: String(err) }),
        output_path: '',
      });
    }
  }, [media, activeTab.audioTracks, recordHistory, t, updateActiveTab]);

  const handleExportSingleAudio = useCallback(
    async (track: EditableAudioTrack) => {
      if (!media || track.source_kind !== 'internal') return;
      const ext = audioExtForCodec(track.codec_name);
      const base = getBaseNameWithoutExt(media.file_name);
      const label = sanitizeFilePart(track.title || `track${track.audio_index + 1}`);
      const defaultName = `${base}_${label}.${ext}`;
      const baseDir = activeTab.outputDir || getDirName(media.file_path);
      const chosen = await save({
        title: t('dlg.exportSingleAudio'),
        defaultPath: baseDir ? joinPath(baseDir, defaultName) : defaultName,
        filters: [{ name: `${track.codec_name.toUpperCase()}`, extensions: [ext] }],
      });
      if (!chosen) return;

      setIsExtracting(true);
      setExportProgress({
        status: 'running',
        percent: 35,
        out_time_sec: 0,
        expected_duration_sec: duration,
        speed: t('msg.extracting'),
        written_bytes: 0,
        message: t('msg.exportingAudio', { title: track.title }),
        output_path: chosen,
      });
      try {
        await invoke<string[]>('export_audio_tracks', {
          inputPath: media.file_path,
          items: [
            {
              audio_index: track.audio_index,
              output_path: chosen,
              codec_name: track.codec_name,
            },
          ],
        });
        setExportProgress({
          status: 'done',
          percent: 100,
          out_time_sec: duration,
          expected_duration_sec: duration,
          speed: '',
          written_bytes: 0,
          message: t('msg.exportedAudio', { title: track.title }),
          output_path: chosen,
        });
      } catch (err) {
        setExportProgress({
          status: 'error',
          percent: 0,
          out_time_sec: 0,
          expected_duration_sec: duration,
          speed: '',
          written_bytes: 0,
          message: String(err),
          output_path: chosen,
        });
      } finally {
        setIsExtracting(false);
      }
    },
    [media, activeTab.outputDir, duration, t]
  );

  const handleExportBatchAudio = useCallback(async () => {
    if (!media) return;
    const targets = activeTab.audioTracks.filter(
      (tr) => tr.enabled && tr.source_kind === 'internal'
    );
    if (targets.length === 0) return;

    const dir = await open({
      directory: true,
      multiple: false,
      title: t('dlg.exportBatchAudio', { n: targets.length }),
      defaultPath: activeTab.outputDir || getDirName(media.file_path) || undefined,
    });
    if (typeof dir !== 'string') return;

    const base = getBaseNameWithoutExt(media.file_name);
    const items = targets.map((tr) => {
      const ext = audioExtForCodec(tr.codec_name);
      const label = sanitizeFilePart(tr.title || `track${tr.audio_index + 1}`);
      return {
        audio_index: tr.audio_index,
        output_path: joinPath(dir, `${base}_audio${tr.audio_index + 1}_${label}.${ext}`),
        codec_name: tr.codec_name,
      };
    });

    setIsExtracting(true);
    setExportProgress({
      status: 'running',
      percent: 30,
      out_time_sec: 0,
      expected_duration_sec: duration,
      speed: t('msg.batchCount', { n: items.length }),
      written_bytes: 0,
      message: t('msg.exportingBatchAudio', { n: items.length }),
      output_path: items[0].output_path,
    });

    try {
      const outs = await invoke<string[]>('export_audio_tracks', {
        inputPath: media.file_path,
        items,
      });
      setExportProgress({
        status: 'done',
        percent: 100,
        out_time_sec: duration,
        expected_duration_sec: duration,
        speed: '',
        written_bytes: 0,
        message: t('msg.exportedBatchAudio', { n: outs.length }),
        output_path: outs[0] || dir,
      });
    } catch (err) {
      setExportProgress({
        status: 'error',
        percent: 0,
        out_time_sec: 0,
        expected_duration_sec: duration,
        speed: '',
        written_bytes: 0,
        message: String(err),
        output_path: dir,
      });
    } finally {
      setIsExtracting(false);
    }
  }, [media, activeTab.audioTracks, activeTab.outputDir, duration, t]);

  // Subtitle Operations (Preview, Delay Offset, Import, Single/Batch Export)
  const handleUpdateSubtitle = useCallback(
    (id: string, patch: Partial<EditableSubtitleTrack>) => {
      recordHistory(patch.enabled !== undefined ? undefined : `sub-edit-${id}`);
      updateActiveTab((prev) => ({
        ...prev,
        subtitleTracks: prev.subtitleTracks.map((s) => (s.id === id ? { ...s, ...patch } : s)),
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleSetSubtitleDelay = useCallback(
    (id: string, delaySec: number) => {
      const clamped = Math.max(-3600, Math.min(3600, delaySec));
      const targetSub = activeTab.subtitleTracks.find((s) => s.id === id);
      recordHistory(`sub-delay-${id}`);
      updateActiveTab((prev) => ({
        ...prev,
        subtitleTracks: prev.subtitleTracks.map((s) =>
          s.id === id ? { ...s, delay_sec: clamped } : s
        ),
      }));
      // Apply immediately to live libmpv preview if this subtitle is currently shown!
      if (targetSub && targetSub.mpv_sid === playerState.sid) {
        invoke('player_set_sub_delay', { seconds: clamped }).catch(() => {});
      }
    },
    [activeTab.subtitleTracks, playerState.sid, recordHistory, updateActiveTab]
  );

  const handleBatchShiftSubtitles = useCallback(
    (deltaSec: number) => {
      const checked = activeTab.subtitleTracks.filter((s) => s.enabled);
      if (checked.length === 0) return;
      recordHistory('sub-batch-delay');
      let updatedActiveDelay: number | null = null;
      updateActiveTab((prev) => ({
        ...prev,
        subtitleTracks: prev.subtitleTracks.map((s) => {
          if (!s.enabled) return s;
          const next = Math.max(
            -3600,
            Math.min(3600, Math.round(((s.delay_sec || 0) + deltaSec) * 100) / 100)
          );
          if (s.mpv_sid === prev.playerState.sid) {
            updatedActiveDelay = next;
          }
          return { ...s, delay_sec: next };
        }),
      }));
      const previewed = checked.find((s) => s.mpv_sid === playerState.sid);
      if (previewed) {
        const nextVal =
          updatedActiveDelay ??
          Math.max(
            -3600,
            Math.min(3600, Math.round(((previewed.delay_sec || 0) + deltaSec) * 100) / 100)
          );
        invoke('player_set_sub_delay', { seconds: nextVal }).catch(() => {});
      }
    },
    [activeTab.subtitleTracks, playerState.sid, recordHistory, updateActiveTab]
  );

  const handleBatchSetSubtitlesDelay = useCallback(
    (delaySec: number) => {
      const checked = activeTab.subtitleTracks.filter((s) => s.enabled);
      if (checked.length === 0) return;
      const clamped = Math.max(-3600, Math.min(3600, Math.round(delaySec * 100) / 100));
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        subtitleTracks: prev.subtitleTracks.map((s) =>
          s.enabled ? { ...s, delay_sec: clamped } : s
        ),
      }));
      if (checked.some((s) => s.mpv_sid === playerState.sid)) {
        invoke('player_set_sub_delay', { seconds: clamped }).catch(() => {});
      }
    },
    [activeTab.subtitleTracks, playerState.sid, recordHistory, updateActiveTab]
  );

  const handleSetDefaultSubtitle = useCallback(
    (id: string) => {
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        subtitleTracks: prev.subtitleTracks.map((s) => ({ ...s, is_default: s.id === id })),
      }));
    },
    [recordHistory, updateActiveTab]
  );

  const handleToggleAllSubtitles = useCallback(
    (enabled: boolean) => {
      if (activeTab.subtitleTracks.length === 0) return;
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        subtitleTracks: prev.subtitleTracks.map((s) => ({ ...s, enabled })),
      }));
    },
    [activeTab.subtitleTracks.length, recordHistory, updateActiveTab]
  );

  const handleDeleteSubtitle = useCallback(
    (id: string) => {
      const target = activeTab.subtitleTracks.find((s) => s.id === id);
      if (!target) return;
      recordHistory();
      updateActiveTab((prev) => ({
        ...prev,
        subtitleTracks: prev.subtitleTracks.filter((s) => s.id !== id),
      }));
      if (target.source_kind === 'external' && target.mpv_sid > 0) {
        invoke('player_remove_subtitle_track', { sid: target.mpv_sid }).catch(() => {});
      }
      if (target.mpv_sid === playerState.sid) {
        handleSelectPreviewSubtitle(0);
      }
    },
    [activeTab.subtitleTracks, playerState.sid, recordHistory, updateActiveTab, handleSelectPreviewSubtitle]
  );

  const handleDeleteCheckedSubtitles = useCallback(() => {
    const toRemove = activeTab.subtitleTracks.filter((s) => s.enabled);
    if (toRemove.length === 0) return;
    recordHistory();
    const removedIds = new Set(toRemove.map((s) => s.id));
    updateActiveTab((prev) => ({
      ...prev,
      subtitleTracks: prev.subtitleTracks.filter((s) => !removedIds.has(s.id)),
    }));
    for (const s of toRemove) {
      if (s.source_kind === 'external' && s.mpv_sid > 0) {
        invoke('player_remove_subtitle_track', { sid: s.mpv_sid }).catch(() => {});
      }
    }
    if (toRemove.some((s) => s.mpv_sid === playerState.sid)) {
      handleSelectPreviewSubtitle(0);
    }
  }, [activeTab.subtitleTracks, playerState.sid, recordHistory, updateActiveTab, handleSelectPreviewSubtitle]);

  const handleImportSubtitle = useCallback(async () => {
    if (!media) return;
    const selected = await open({
      multiple: true,
      title: t('dlg.importSubtitle'),
      filters: [
        {
          name: t('dlg.subtitleFiles'),
          extensions: ['srt', 'ass', 'ssa', 'vtt', 'sup', 'sub'],
        },
      ],
    });
    const paths = (
      Array.isArray(selected) ? selected : typeof selected === 'string' ? [selected] : []
    ).sort((a, b) => a.localeCompare(b, undefined, { numeric: true, sensitivity: 'base' }));
    if (paths.length === 0) return;

    const added: EditableSubtitleTrack[] = [];

    for (let i = 0; i < paths.length; i++) {
      const p = paths[i];
      try {
        const info = await invoke<ExternalSubtitleInfo>('probe_external_subtitle_file', {
          filePath: p,
        });
        const assignedSid = await invoke<number>('player_add_subtitle_file', {
          filePath: info.file_path,
        });
        added.push({
          id: `ext_s_${Date.now()}_${i}_${assignedSid}`,
          source_kind: 'external',
          file_path: info.file_path,
          mpv_sid: assignedSid,
          codec_name: info.codec_name,
          codec_long_name: info.codec_name.toUpperCase(),
          language: info.language || '',
          title: info.title,
          enabled: true,
          is_default: false,
          delay_sec: 0,
        });
      } catch (err) {
        setExportProgress({
          status: 'error',
          percent: 0,
          out_time_sec: 0,
          expected_duration_sec: 0,
          speed: '',
          written_bytes: 0,
          message: t('msg.importSubFail', { err: String(err) }),
          output_path: '',
        });
      }
    }

    if (added.length > 0) {
      recordHistory();
      const lastSid = added[added.length - 1].mpv_sid;
      updateActiveTab((prev) => ({
        ...prev,
        subtitleTracks: [...prev.subtitleTracks, ...added],
        playerState: { ...prev.playerState, sid: lastSid },
      }));
      invoke('player_set_sub_delay', { seconds: 0 }).catch(() => {});
    }
  }, [media, activeTab.subtitleTracks, recordHistory, t, updateActiveTab]);

  const handleExportSingleSubtitle = useCallback(
    async (sub: EditableSubtitleTrack) => {
      if (!media || sub.source_kind !== 'internal' || sub.subtitle_index === undefined) return;
      const ext = subtitleExtForCodec(sub.codec_name);
      const base = getBaseNameWithoutExt(media.file_name);
      const defaultName = buildExportSubtitleFileName(
        base,
        sub.subtitle_index,
        sub.title,
        sub.language,
        ext
      );
      const baseDir = activeTab.outputDir || getDirName(media.file_path);

      const chosen = await save({
        title: t('dlg.exportSingleSubtitle'),
        defaultPath: baseDir ? joinPath(baseDir, defaultName) : defaultName,
        filters: [{ name: `${ext.toUpperCase()}`, extensions: [ext] }],
      });
      if (!chosen) return;

      setIsExtracting(true);
      setExportProgress({
        status: 'running',
        percent: 40,
        out_time_sec: 0,
        expected_duration_sec: duration,
        speed: t('msg.extracting'),
        written_bytes: 0,
        message: t('msg.exportingSub', { title: sub.title }),
        output_path: chosen,
      });

      try {
        await invoke<string[]>('export_subtitle_tracks', {
          inputPath: media.file_path,
          items: [
            {
              subtitle_index: sub.subtitle_index,
              output_path: chosen,
              codec_name: sub.codec_name,
            },
          ],
        });
        setExportProgress({
          status: 'done',
          percent: 100,
          out_time_sec: duration,
          expected_duration_sec: duration,
          speed: '',
          written_bytes: 0,
          message: t('msg.exportedSub', { title: sub.title }),
          output_path: chosen,
        });
      } catch (err) {
        setExportProgress({
          status: 'error',
          percent: 0,
          out_time_sec: 0,
          expected_duration_sec: duration,
          speed: '',
          written_bytes: 0,
          message: String(err),
          output_path: chosen,
        });
      } finally {
        setIsExtracting(false);
      }
    },
    [media, activeTab.outputDir, duration, t]
  );

  const handleExportBatchSubtitles = useCallback(async () => {
    if (!media) return;
    const targets = activeTab.subtitleTracks.filter(
      (s) => s.enabled && s.source_kind === 'internal' && s.subtitle_index !== undefined
    );
    if (targets.length === 0) return;

    const dir = await open({
      directory: true,
      multiple: false,
      title: t('dlg.exportBatchSubtitles', { n: targets.length }),
      defaultPath: activeTab.outputDir || getDirName(media.file_path) || undefined,
    });
    if (typeof dir !== 'string') return;

    const base = getBaseNameWithoutExt(media.file_name);
    const items = targets.map((s) => {
      const idx = s.subtitle_index!;
      const ext = subtitleExtForCodec(s.codec_name);
      const fileName = buildExportSubtitleFileName(base, idx, s.title, s.language, ext);
      return {
        subtitle_index: idx,
        output_path: joinPath(dir, fileName),
        codec_name: s.codec_name,
      };
    });

    setIsExtracting(true);
    setExportProgress({
      status: 'running',
      percent: 35,
      out_time_sec: 0,
      expected_duration_sec: duration,
      speed: t('msg.batchCount', { n: items.length }),
      written_bytes: 0,
      message: t('msg.exportingBatchSub', { n: items.length }),
      output_path: items[0].output_path,
    });

    try {
      const outs = await invoke<string[]>('export_subtitle_tracks', {
        inputPath: media.file_path,
        items,
      });
      setExportProgress({
        status: 'done',
        percent: 100,
        out_time_sec: duration,
        expected_duration_sec: duration,
        speed: '',
        written_bytes: 0,
        message: t('msg.exportedBatchSub', { n: outs.length }),
        output_path: outs[0] || dir,
      });
    } catch (err) {
      setExportProgress({
        status: 'error',
        percent: 0,
        out_time_sec: 0,
        expected_duration_sec: duration,
        speed: '',
        written_bytes: 0,
        message: String(err),
        output_path: dir,
      });
    } finally {
      setIsExtracting(false);
    }
  }, [media, activeTab.subtitleTracks, activeTab.outputDir, duration, t]);

  // Global Keyboard Shortcuts (including fallback Ctrl/Cmd+Z, Y, S, O, W, T, 1..9 & Ctrl+Tab)
  const spaceHeldRef = useRef(false);

  useEffect(() => {
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.code === 'Space') {
        spaceHeldRef.current = false;
      }
    };
    const onWindowBlur = () => {
      spaceHeldRef.current = false;
    };

    const onKeyDown = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      const keyLower = e.key.toLowerCase();

      // Global Undo / Redo (Cmd+Z / Cmd+Shift+Z / Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y)
      if ((e.metaKey || e.ctrlKey) && !e.altKey && keyLower === 'z') {
        if (tag === 'TEXTAREA') return;
        e.preventDefault();
        const now = performance.now();
        if (now - lastUndoRedoAtRef.current < 40) return;
        lastUndoRedoAtRef.current = now;
        if (e.shiftKey) {
          handleRedo();
        } else {
          handleUndo();
        }
        return;
      }
      if (e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey && keyLower === 'y') {
        if (tag === 'TEXTAREA') return;
        e.preventDefault();
        const now = performance.now();
        if (now - lastUndoRedoAtRef.current < 40) return;
        lastUndoRedoAtRef.current = now;
        handleRedo();
        return;
      }

      // Project shortcuts (Cmd/Ctrl+S, Cmd/Ctrl+Shift+S, Cmd/Ctrl+Shift+O)
      if ((e.metaKey || e.ctrlKey) && !e.altKey && keyLower === 's') {
        e.preventDefault();
        void handleSaveProject(e.shiftKey);
        return;
      }
      if ((e.metaKey || e.ctrlKey) && !e.altKey && e.shiftKey && keyLower === 'o') {
        e.preventDefault();
        void handleOpenProject();
        return;
      }

      if ((e.metaKey || e.ctrlKey) && !e.altKey && keyLower === 'w') {
        e.preventDefault();
        handleCloseTab(activeTabIdRef.current);
        return;
      }
      if ((e.metaKey || e.ctrlKey) && !e.altKey && keyLower === 't') {
        e.preventDefault();
        handleNewTab();
        return;
      }
      if (
        (e.metaKey || e.ctrlKey) &&
        !e.altKey &&
        !e.shiftKey &&
        e.key >= '1' &&
        e.key <= '9'
      ) {
        e.preventDefault();
        handleSelectTabByIndex(Number(e.key) - 1);
        return;
      }
      if (e.ctrlKey && !e.metaKey && !e.altKey && e.key === 'Tab') {
        e.preventDefault();
        handleStepTab(e.shiftKey ? -1 : 1);
        return;
      }

      if (e.key === 'Escape' && pendingCloseAction) {
        setPendingCloseAction(null);
        return;
      }
      if (e.key === 'Escape' && showModelManager) {
        if (!downloadingModelId) setShowModelManager(false);
        return;
      }
      if (e.key === 'Escape' && mosaicOverlay) {
        if (!isTrackingMosaic) {
          setMosaicOverlay(null);
        }
        return;
      }
      if (e.key === 'Escape' && showExportModal) {
        setShowExportModal(false);
        return;
      }

      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;

      if (e.key === 'Escape' && pendingProject) {
        handleCancelMissingMedia();
        return;
      }
      if (e.key === 'Escape' && showDetails) {
        setShowDetails(false);
        return;
      }
      if (e.key === 'Escape' && showUpdateModal) {
        if (updateProgress?.stage !== 'installing' && updateProgress?.stage !== 'restarting') {
          setShowUpdateModal(false);
        }
        return;
      }

      if ((e.metaKey || e.ctrlKey) && !e.shiftKey && keyLower === 'o') {
        e.preventDefault();
        handleImportVideo();
        return;
      }

      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && keyLower === 'e') {
        if (
          media &&
          keptSegments.length > 0 &&
          !isExportingRef.current &&
          !isLoadingProjectRef.current &&
          !showDetails &&
          !showUpdateModal &&
          !pendingProject
        ) {
          e.preventDefault();
          setShowExportModal(true);
        }
        return;
      }

      if (
        !media ||
        showDetails ||
        showUpdateModal ||
        pendingProject ||
        showExportModal ||
        pendingCloseAction ||
        mosaicOverlay ||
        showModelManager
      )
        return;

      if (e.code === 'Space') {
        e.preventDefault();
        if (!e.repeat && !spaceHeldRef.current) {
          spaceHeldRef.current = true;
          handleTogglePause();
        }
      } else if (e.key === 'ArrowLeft' && e.shiftKey) {
        e.preventDefault();
        handleStepKeyframe('prev');
      } else if (e.key === 'ArrowRight' && e.shiftKey) {
        e.preventDefault();
        handleStepKeyframe('next');
      } else if (e.key === 'ArrowLeft') {
        e.preventDefault();
        handleSeekRelative(-5);
      } else if (e.key === 'ArrowRight') {
        e.preventDefault();
        handleSeekRelative(5);
      } else if (e.key === ',') {
        e.preventDefault();
        handleStepFrame(false);
      } else if (e.key === '.') {
        e.preventDefault();
        handleStepFrame(true);
      } else if (keyLower === 'i') {
        e.preventDefault();
        if (!e.repeat) handleMarkIn();
      } else if (keyLower === 'o') {
        e.preventDefault();
        if (!e.repeat) handleMarkOut();
      } else if (keyLower === 's' && !e.metaKey && !e.ctrlKey && !e.altKey) {
        e.preventDefault();
        if (!e.repeat) handleToggleSkimming();
      } else if (keyLower === 'v' && !e.metaKey && !e.ctrlKey && !e.altKey) {
        e.preventDefault();
        setTimelineTool('select');
      } else if (keyLower === 'c' && !e.metaKey && !e.ctrlKey && !e.altKey) {
        e.preventDefault();
        if (!e.repeat) setTimelineTool((prev) => (prev === 'razor' ? 'select' : 'razor'));
      } else if (e.key === 'Escape') {
        if (timelineTool === 'razor') {
          setTimelineTool('select');
        } else if (selectedTimelineItem) {
          setSelectedTimelineItem(null);
        }
      } else if ((e.key === 'Delete' || e.key === 'Backspace') && selectedTimelineItem) {
        e.preventDefault();
        if (!e.repeat) handleDeleteSelectedTimelineItem();
      }
    };

    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    window.addEventListener('blur', onWindowBlur);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('keyup', onKeyUp);
      window.removeEventListener('blur', onWindowBlur);
    };
  }, [
    media,
    keptSegments.length,
    showDetails,
    showUpdateModal,
    showExportModal,
    pendingProject,
    pendingCloseAction,
    updateProgress?.stage,
    handleUndo,
    handleRedo,
    handleSaveProject,
    handleOpenProject,
    handleCancelMissingMedia,
    handleCloseTab,
    handleNewTab,
    handleSelectTabByIndex,
    handleStepTab,
    handleImportVideo,
    handleTogglePause,
    handleStepKeyframe,
    handleSeekRelative,
    handleStepFrame,
    handleMarkIn,
    handleMarkOut,
    handleToggleSkimming,
    timelineTool,
    selectedTimelineItem,
    handleDeleteSelectedTimelineItem,
  ]);

  // Export Lossless MKV / MP4 for active tab (direct from unified ExportModal — no redundant OS save dialog)
  const handleStartExport = useCallback(
    async (chosenPath: string, chosenFormat: 'mkv' | 'mp4') => {
      if (!media || keptSegments.length === 0 || !chosenPath) return;
      if (chosenPath.toLowerCase() === media.file_path.toLowerCase()) return;

      setShowExportModal(false);
      handleSkimEnd(false);

      invoke('player_set_pause', { paused: true }).catch(() => {});

      let finalFormat: 'mkv' | 'mp4' = chosenFormat;
      let outputPath = chosenPath;
      if (/\.mp4$/i.test(chosenPath)) {
        finalFormat = 'mp4';
      } else if (/\.mkv$/i.test(chosenPath)) {
        finalFormat = 'mkv';
      } else {
        outputPath = `${chosenPath}.${chosenFormat}`;
      }

      const chosenDir = getDirName(outputPath);
      updateActiveTab((prev) => ({
        ...prev,
        outputDir: chosenDir || prev.outputDir,
        exportFormat: finalFormat,
      }));

      let finalSegments = keptSegments;
      if (snapKeyframes && keyframes.length === 0 && !isFullFile) {
        try {
          const snapped = [];
          for (const seg of keptSegments) {
            let s = seg.start;
            let e = seg.end;
            if (s > 0.05) {
              const nearS = await invoke<number[]>('get_keyframes_near', {
                filePath: media.file_path,
                targetTime: s,
                windowSec: 15,
              });
              if (nearS.length > 0) s = snapToNearestKeyframe(s, nearS, duration);
            }
            if (e < duration - 0.05) {
              const nearE = await invoke<number[]>('get_keyframes_near', {
                filePath: media.file_path,
                targetTime: e,
                windowSec: 15,
              });
              if (nearE.length > 0) e = snapToNearestKeyframe(e, nearE, duration);
            }
            if (e > s + 0.05) snapped.push({ start: s, end: e });
          }
          if (snapped.length > 0) finalSegments = snapped;
        } catch {
          // Proceed with requested segments
        }
      }

      const caps = getMediaFormatCapabilities(media);
      const enabledSubtitles = caps.supportsSubtitleEdit
        ? activeTab.subtitleTracks.filter((s) => s.enabled)
        : [];

      const request = {
        input_path: media.file_path,
        output_path: outputPath,
        output_format: finalFormat,
        total_source_duration: timelineExportPlan.isMultiSource
          ? timelineExportPlan.expectedDuration
          : media.duration || duration,
        is_full_file: isFullFile,
        kept_segments: finalSegments,
        video_clips: timelineExportPlan.exportVideoClips,
        keep_audio_tracks: activeTab.audioTracks
          .filter((t) => (caps.supportsAudioEdit ? t.enabled : true) && t.source_kind === 'internal')
          .map((t) => ({
            audio_index: t.audio_index,
            title: t.title.trim() || `音轨 ${t.audio_index + 1}`,
            language: t.language.trim() || null,
            is_default: t.is_default,
            gain_db: caps.supportsAudioEdit ? t.gain_db || 0 : 0,
            offset_sec: caps.supportsAudioEdit ? t.offset_sec || 0 : 0,
            trim_start: caps.supportsAudioEdit ? t.trim_start || 0 : 0,
            trim_end: caps.supportsAudioEdit ? t.trim_end ?? null : null,
            sync_with_video: caps.supportsAudioEdit ? t.sync_with_video !== false : true,
            cut_ranges: caps.supportsAudioEdit
              ? (t.cut_ranges || []).map((c) => ({ start: c.start, end: c.end }))
              : [],
          })),
        external_audio_tracks: caps.supportsAudioEdit
          ? activeTab.audioTracks
              .filter((t) => t.enabled && t.source_kind === 'external' && t.file_path)
              .map((t) => ({
                file_path: t.file_path!,
                title: t.title.trim() || '外部音轨',
                language: t.language.trim() || null,
                is_default: t.is_default,
                gain_db: t.gain_db || 0,
                offset_sec: t.offset_sec || 0,
                trim_start: t.trim_start || 0,
                trim_end: t.trim_end ?? null,
                sync_with_video: t.sync_with_video !== false,
                cut_ranges: (t.cut_ranges || []).map((c) => ({ start: c.start, end: c.end })),
              }))
          : [],
        mixed_audio_tracks: caps.supportsAudioEdit
          ? activeTab.mixedTracks
              .filter((m) => m.enabled && resolveMixSourceIds(m, activeTab.audioTracks).length >= 2)
              .map((m) => {
                const srcIds = resolveMixSourceIds(m, activeTab.audioTracks);
                const sources = srcIds
                  .map((sid) => activeTab.audioTracks.find((tr) => tr.id === sid))
                  .filter((tr): tr is EditableAudioTrack => Boolean(tr))
                  .map((tr) => ({
                    source_kind: tr.source_kind,
                    audio_index: tr.source_kind === 'internal' ? tr.audio_index : null,
                    file_path: tr.source_kind === 'external' ? tr.file_path ?? null : null,
                    gain_db: (tr.gain_db || 0) + resolveMixGainDb(m, tr),
                    offset_sec: tr.offset_sec || 0,
                    trim_start: tr.trim_start || 0,
                    trim_end: tr.trim_end ?? null,
                    sync_with_video: tr.sync_with_video !== false,
                    cut_ranges: (tr.cut_ranges || []).map((c) => ({ start: c.start, end: c.end })),
                  }));
                return {
                  source_audio_indices: m.source_audio_indices,
                  gains_db: m.source_audio_indices.map((idx) => m.gains_db[idx] ?? 0),
                  sources,
                  title: m.title.trim() || '混合音轨',
                  codec: m.codec,
                  normalize: m.normalize,
                  is_default: m.is_default,
                };
              })
          : [],
        keep_subtitles: enabledSubtitles.length > 0,
        subtitle_codecs: media.subtitle_tracks.map((s) => s.codec_name),
        subtitle_tracks: enabledSubtitles.map((s) => ({
          source_kind: s.source_kind,
          subtitle_index: s.source_kind === 'internal' ? s.subtitle_index ?? null : null,
          file_path: s.source_kind === 'external' ? s.file_path ?? null : null,
          codec_name: s.codec_name,
          title: s.title.trim(),
          language: s.language.trim() || null,
          is_default: s.is_default,
          delay_sec: s.delay_sec || 0,
        })),
        smart_cut: activeTab.smartCut,
        keyframes: timelineExportPlan.isMultiSource ? [] : media.keyframes || keyframes,
        mosaic_tracks: activeTab.mosaicTracks || [],
        video_meta: media.video
          ? {
              codec_name: media.video.codec_name,
              fps: media.video.fps,
              width: media.video.width,
              height: media.video.height,
              pix_fmt: media.video.pix_fmt,
              color_space: media.video.color_space,
              color_transfer: media.video.color_transfer,
              color_primaries: media.video.color_primaries,
              color_range: media.video.color_range,
              time_base_den: media.video.time_base_den,
              master_display: media.video.master_display,
              max_cll: media.video.max_cll,
              format_name: media.format_name,
            }
          : null,
      };

      try {
        await invoke<string>('start_export', { request });
      } catch (err) {
        setExportProgress({
          status: 'error',
          percent: 0,
          out_time_sec: 0,
          expected_duration_sec: duration,
          speed: '',
          written_bytes: 0,
          message: String(err),
          output_path: outputPath,
        });
      }
    },
    [
      media,
      activeTab,
      keptSegments,
      isFullFile,
      timelineExportPlan,
      snapKeyframes,
      keyframes,
      duration,
      handleSkimEnd,
      updateActiveTab,
    ]
  );

  // Advanced Transcoding Export (custom container, codec, resolution, FPS, bitrate/target-size, HDR->SDR)
  const handleStartAdvancedExport = useCallback(
    async (chosenPath: string, advConfig: AdvancedExportConfig) => {
      if (!media || keptSegments.length === 0 || !chosenPath) return;
      if (chosenPath.toLowerCase() === media.file_path.toLowerCase()) return;

      setShowExportModal(false);
      handleSkimEnd(false);

      invoke('player_set_pause', { paused: true }).catch(() => {});

      const ext = advConfig.container;
      const extRegex = new RegExp(`\\.${ext}$`, 'i');
      const outputPath = extRegex.test(chosenPath) ? chosenPath : `${chosenPath}.${ext}`;
      const chosenDir = getDirName(outputPath);
      if (chosenDir && chosenDir !== activeTab.outputDir) {
        updateActiveTab((prev) => ({ ...prev, outputDir: chosenDir }));
      }

      const caps = getMediaFormatCapabilities(media);
      const enabledSubtitles = caps.supportsSubtitleEdit
        ? activeTab.subtitleTracks.filter((s) => s.enabled)
        : [];

      const request = {
        input_path: media.file_path,
        output_path: outputPath,
        output_format: ext,
        total_source_duration: timelineExportPlan.isMultiSource
          ? timelineExportPlan.expectedDuration
          : media.duration || duration,
        is_full_file: isFullFile,
        kept_segments: keptSegments,
        video_clips: timelineExportPlan.exportVideoClips,
        keep_audio_tracks: activeTab.audioTracks
          .filter((tr) => (caps.supportsAudioEdit ? tr.enabled : true) && tr.source_kind === 'internal')
          .map((tr) => ({
            audio_index: tr.audio_index,
            title: tr.title.trim() || `音轨 ${tr.audio_index + 1}`,
            language: tr.language.trim() || null,
            is_default: tr.is_default,
            gain_db: caps.supportsAudioEdit ? tr.gain_db || 0 : 0,
            offset_sec: caps.supportsAudioEdit ? tr.offset_sec || 0 : 0,
            trim_start: caps.supportsAudioEdit ? tr.trim_start || 0 : 0,
            trim_end: caps.supportsAudioEdit ? tr.trim_end ?? null : null,
            sync_with_video: caps.supportsAudioEdit ? tr.sync_with_video !== false : true,
            cut_ranges: caps.supportsAudioEdit
              ? (tr.cut_ranges || []).map((c) => ({ start: c.start, end: c.end }))
              : [],
          })),
        external_audio_tracks: caps.supportsAudioEdit
          ? activeTab.audioTracks
              .filter((tr) => tr.enabled && tr.source_kind === 'external' && tr.file_path)
              .map((tr) => ({
                file_path: tr.file_path!,
                title: tr.title.trim() || '外部音轨',
                language: tr.language.trim() || null,
                is_default: tr.is_default,
                gain_db: tr.gain_db || 0,
                offset_sec: tr.offset_sec || 0,
                trim_start: tr.trim_start || 0,
                trim_end: tr.trim_end ?? null,
                sync_with_video: tr.sync_with_video !== false,
                cut_ranges: (tr.cut_ranges || []).map((c) => ({ start: c.start, end: c.end })),
              }))
          : [],
        mixed_audio_tracks: caps.supportsAudioEdit
          ? activeTab.mixedTracks
              .filter((m) => m.enabled && resolveMixSourceIds(m, activeTab.audioTracks).length >= 2)
              .map((m) => {
                const srcIds = resolveMixSourceIds(m, activeTab.audioTracks);
                const sources = srcIds
                  .map((sid) => activeTab.audioTracks.find((tr) => tr.id === sid))
                  .filter((tr): tr is EditableAudioTrack => Boolean(tr))
                  .map((tr) => ({
                    source_kind: tr.source_kind,
                    audio_index: tr.source_kind === 'internal' ? tr.audio_index : null,
                    file_path: tr.source_kind === 'external' ? tr.file_path ?? null : null,
                    gain_db: (tr.gain_db || 0) + resolveMixGainDb(m, tr),
                    offset_sec: tr.offset_sec || 0,
                    trim_start: tr.trim_start || 0,
                    trim_end: tr.trim_end ?? null,
                    sync_with_video: tr.sync_with_video !== false,
                    cut_ranges: (tr.cut_ranges || []).map((c) => ({ start: c.start, end: c.end })),
                  }));
                return {
                  source_audio_indices: m.source_audio_indices,
                  gains_db: m.source_audio_indices.map((idx) => m.gains_db[idx] ?? 0),
                  sources,
                  title: m.title.trim() || '混合音轨',
                  codec: m.codec,
                  normalize: m.normalize,
                  is_default: m.is_default,
                };
              })
          : [],
        keep_subtitles: advConfig.subtitle_mode !== 'none' && enabledSubtitles.length > 0,
        subtitle_codecs: media.subtitle_tracks.map((s) => s.codec_name),
        subtitle_tracks:
          advConfig.subtitle_mode === 'none'
            ? []
            : enabledSubtitles.map((s) => ({
                source_kind: s.source_kind,
                subtitle_index: s.source_kind === 'internal' ? s.subtitle_index ?? null : null,
                file_path: s.source_kind === 'external' ? s.file_path ?? null : null,
                codec_name: s.codec_name,
                title: s.title.trim(),
                language: s.language.trim() || null,
                is_default: s.is_default,
                delay_sec: s.delay_sec || 0,
              })),
        smart_cut: false,
        keyframes: keyframes,
        mosaic_tracks: activeTab.mosaicTracks || [],
        video_meta: media.video
          ? {
              codec_name: media.video.codec_name,
              fps: media.video.fps,
              width: media.video.width,
              height: media.video.height,
              pix_fmt: media.video.pix_fmt,
              color_space: media.video.color_space,
              color_transfer: media.video.color_transfer,
              color_primaries: media.video.color_primaries,
              color_range: media.video.color_range,
              time_base_den: media.video.time_base_den,
              master_display: media.video.master_display,
              max_cll: media.video.max_cll,
              format_name: media.format_name,
            }
          : null,
        advanced: advConfig,
      };

      try {
        await invoke<string>('start_export', { request });
      } catch (err) {
        setExportProgress({
          status: 'error',
          percent: 0,
          out_time_sec: 0,
          expected_duration_sec: duration,
          speed: '',
          written_bytes: 0,
          message: String(err),
          output_path: outputPath,
        });
      }
    },
    [
      media,
      activeTab,
      keptSegments,
      isFullFile,
      timelineExportPlan,
      duration,
      handleSkimEnd,
      updateActiveTab,
    ]
  );

  const formatCaps = useMemo(() => getMediaFormatCapabilities(media), [media]);
  const effectivePanelTab =
    (activeTab.activePanelTab === 'audio' && !formatCaps.supportsAudioEdit) ||
    (activeTab.activePanelTab === 'subtitle' && !formatCaps.supportsSubtitleEdit)
      ? 'cut'
      : activeTab.activePanelTab;

  const canExport = Boolean(media && keptSegments.length > 0);
  const isBusyWorkspace = isExporting || isLoadingProject;
  const expectedKeptDuration = useMemo(() => {
    if (timelineExportPlan.expectedDuration > 0) return timelineExportPlan.expectedDuration;
    if (isFullFile) return duration;
    return keptSegments.reduce((acc, s) => acc + Math.max(0, s.end - s.start), 0);
  }, [timelineExportPlan.expectedDuration, isFullFile, duration, keptSegments]);
  const enabledAudioOutputCount = useMemo(
    () =>
      formatCaps.supportsAudioEdit
        ? activeTab.audioTracks.filter((tr) => tr.enabled).length +
          activeTab.mixedTracks.filter(
            (m) => m.enabled && resolveMixSourceIds(m, activeTab.audioTracks).length >= 2
          ).length
        : activeTab.audioTracks.filter((tr) => tr.source_kind === 'internal').length,
    [activeTab.audioTracks, activeTab.mixedTracks, formatCaps.supportsAudioEdit]
  );
  const enabledSubtitleOutputCount = useMemo(
    () =>
      formatCaps.supportsSubtitleEdit
        ? activeTab.subtitleTracks.filter((s) => s.enabled).length
        : 0,
    [activeTab.subtitleTracks, formatCaps.supportsSubtitleEdit]
  );

  return (
    <div
      className={`w-full h-full flex flex-col bg-[#090b10] text-zinc-100 overflow-hidden ${
        activeSplitter === 'inspector'
          ? 'cursor-col-resize select-none'
          : activeSplitter === 'timeline'
          ? 'cursor-row-resize select-none'
          : ''
      }`}
    >
      {/* Multi-Tab Strip (Cmd+T new tab, Cmd+W close tab) */}
      <TabBar
        tabs={tabs}
        activeTabId={effectiveActiveTabId}
        disabled={isBusyWorkspace}
        onSelectTab={handleSelectTab}
        onCloseTab={handleCloseTab}
        onNewTab={handleNewTab}
      />

      <TopBar
        media={media}
        toolStatus={toolStatus}
        isExporting={isBusyWorkspace}
        isAnalyzing={activeTab.isAnalyzing}
        canExport={canExport}
        canUndo={historyCounts.past > 0}
        canRedo={historyCounts.future > 0}
        currentProjectName={currentProjectName}
        hasUpdateAvailable={Boolean(updateCheckResult?.has_update)}
        latestVersion={updateCheckResult?.latest_version ?? null}
        isUpdatingApp={
          isCheckingUpdate ||
          updateProgress?.stage === 'downloading' ||
          updateProgress?.stage === 'installing' ||
          updateProgress?.stage === 'restarting'
        }
        onUndo={handleUndo}
        onRedo={handleRedo}
        onSaveProject={() => void handleSaveProject(false)}
        onSaveProjectAs={() => void handleSaveProject(true)}
        onOpenProject={() => void handleOpenProject()}
        onOpenUpdateModal={() => {
          setShowUpdateModal(true);
          if (!updateCheckResult && !isCheckingUpdate) {
            void handleCheckUpdate(false);
          }
        }}
        onImportVideo={handleImportVideo}
        onCloseVideo={handleCloseVideoInTab}
        onOpenDetails={() => setShowDetails(true)}
        onOpenExportModal={() => setShowExportModal(true)}
      />

      {/* Middle Studio Workspace */}
      <div className="flex-1 min-h-0 flex overflow-hidden">
        {/* Left: Native libmpv HDR Video Viewport + Transport Controls */}
        <div className="flex-1 min-w-0 flex flex-col bg-black">
          <VideoViewport
            media={media}
            isNativeReady={isNativeReady}
            syncRevision={viewportSyncRev}
            hideNativeView={
              showDetails ||
              needsLanguageSetup ||
              showUpdateModal ||
              Boolean(pendingProject) ||
              showExportModal ||
              Boolean(pendingCloseAction) ||
              Boolean(mosaicOverlay) ||
              showModelManager
            }
            isDraggingFile={isDraggingFile}
            errorMsg={activeTab.playerError}
            overlayNode={
              mosaicOverlay ? (
                <MosaicViewportOverlay
                  mode={mosaicOverlay.mode}
                  frame={mosaicOverlay.frame}
                  detectedObjects={mosaicOverlay.detectedObjects}
                  isDetecting={mosaicOverlay.isDetecting}
                  isTracking={isTrackingMosaic}
                  trackingMessage={trackProgress?.message}
                  initialBox={mosaicOverlay.initialBox}
                  initialTextQuery={mosaicOverlay.initialTextQuery}
                  sam2Ready={Boolean(aiModelStatus?.sam2Ready)}
                  previewStyle={(() => {
                    const tr = (activeTab.mosaicTracks || []).find(
                      (m) => m.id === (mosaicOverlay.adjustTrackId || selectedMosaicId)
                    );
                    return tr
                      ? {
                          style: tr.style,
                          shape: tr.shape,
                          intensity: tr.intensity,
                          feather: tr.feather,
                          padding: tr.padding,
                          solidColor: tr.solidColor,
                        }
                      : {
                          style: 'pixelate',
                          shape: 'contour',
                          intensity: 45,
                          feather: 15,
                          padding: 0,
                          solidColor: '#000000',
                        };
                  })()}
                  onSam2Segment={handleSam2SegmentOnOverlay}
                  onRunTextSearch={(q) => void handleRunTextSearchInOverlay(q)}
                  onStartTrack={(box, obj, pts) => void handleStartMosaicTrack(box, obj, pts)}
                  onSaveAnchorOnly={handleSaveMosaicAnchorOnly}
                  onRetrackForward={(box) => void handleRetrackMosaicForward(box)}
                  onCancelTracking={handleCancelMosaicTracking}
                  onClose={() => setMosaicOverlay(null)}
                />
              ) : undefined
            }
            onImportVideo={handleImportVideo}
            onOpenProject={() => void handleOpenProject()}
            onTogglePause={handleTogglePause}
          />
          <PlaybackControls
            disabled={!media}
            playerState={playerState}
            duration={duration}
            fps={media?.video?.fps || 30}
            isHdrVideo={Boolean(media?.video?.is_hdr)}
            previewQuality={previewQuality}
            proxyStatus={{
              active: shouldUseSmoothProxy,
              stage:
                activeProxy.timelineSig === playbackTimelineSig ? activeProxy.stage : 'idle',
              percent:
                activeProxy.timelineSig === playbackTimelineSig ? activeProxy.percent : 0,
              quality: effectiveProxyQuality,
            }}
            draftIn={activeTab.draftIn}
            draftOut={activeTab.draftOut}
            audioTracks={formatCaps.supportsAudioEdit ? activeTab.audioTracks : []}
            mixedTracks={formatCaps.supportsAudioEdit ? activeTab.mixedTracks : []}
            activePreviewMixId={activeTab.activePreviewMixId ?? null}
            subtitleTracks={formatCaps.supportsSubtitleEdit ? activeTab.subtitleTracks : []}
            onTogglePause={handleTogglePause}
            onSeek={handleSeek}
            onSeekRelative={handleSeekRelative}
            onStepFrame={handleStepFrame}
            onStepKeyframe={handleStepKeyframe}
            onSetVolume={handleSetVolume}
            onSetSpeed={handleSetSpeed}
            onToggleHdr={handleToggleHdr}
            hdrPassthroughAvailable={toolStatus?.hdr_passthrough_available ?? true}
            onCyclePreviewQuality={handleCyclePreviewQuality}
            onSelectPreviewAudio={handleSelectPreviewAudio}
            onSelectPreviewMix={handlePreviewMixedTrack}
            onSelectPreviewSubtitle={handleSelectPreviewSubtitle}
            onMarkIn={handleMarkIn}
            onMarkOut={handleMarkOut}
            onCommitDraftRange={handleCommitDraftRange}
          />
        </div>

        {/* Draggable Vertical Splitter (Video Workspace ↔ Right Inspector, double-click to reset) */}
        <div
          onPointerDown={startResizeInspector}
          onDoubleClick={resetInspectorWidth}
          title={t('layout.resizeInspectorTitle')}
          className={`w-[5px] shrink-0 cursor-col-resize relative group flex items-center justify-center transition-colors ${
            activeSplitter === 'inspector' ? 'bg-cyan-400/35' : 'bg-transparent hover:bg-cyan-400/20'
          }`}
        >
          <div
            className={`w-[1px] h-full transition-colors ${
              activeSplitter === 'inspector'
                ? 'bg-cyan-400'
                : 'bg-white/[0.08] group-hover:bg-cyan-400/80'
            }`}
          />
        </div>

        {/* Right: Tabbed Inspector (剪辑 | 音轨 | 字幕) */}
        <aside
          style={{ width: `${layoutPrefs.inspectorWidth}px` }}
          className="shrink-0 bg-[#0d1017] flex flex-col overflow-hidden"
        >
          <div className="h-[42px] px-2 border-b border-white/[0.07] flex items-center gap-1 shrink-0">
            <button
              onClick={() => updateActiveTab((prev) => ({ ...prev, activePanelTab: 'cut' }))}
              className={`flex-1 h-8 rounded-lg text-xs font-semibold flex items-center justify-center gap-1.5 transition-colors cursor-pointer ${
                effectivePanelTab === 'cut'
                  ? 'bg-white/[0.1] text-white'
                  : 'text-zinc-400 hover:text-zinc-200 hover:bg-white/[0.04]'
              }`}
            >
              <Scissors className="w-3.5 h-3.5 text-rose-400" />
              <span>{t('panel.cut')}</span>
              {activeTab.ranges.length > 0 && (
                <span className="px-1.5 rounded-full bg-rose-500/25 text-rose-300 text-[10px] font-mono-num">
                  {activeTab.ranges.length}
                </span>
              )}
            </button>

            <button
              disabled={!formatCaps.supportsAudioEdit}
              onClick={() => {
                if (!formatCaps.supportsAudioEdit) return;
                updateActiveTab((prev) => ({ ...prev, activePanelTab: 'audio' }));
              }}
              title={
                !formatCaps.supportsAudioEdit
                  ? t('panel.audioUnsupported', { fmt: formatCaps.container })
                  : undefined
              }
              className={`flex-1 h-8 rounded-lg text-xs font-semibold flex items-center justify-center gap-1.5 transition-colors ${
                !formatCaps.supportsAudioEdit
                  ? 'text-zinc-600 opacity-45 cursor-not-allowed'
                  : effectivePanelTab === 'audio'
                  ? 'bg-white/[0.1] text-white cursor-pointer'
                  : 'text-zinc-400 hover:text-zinc-200 hover:bg-white/[0.04] cursor-pointer'
              }`}
            >
              <Volume2
                className={`w-3.5 h-3.5 ${
                  formatCaps.supportsAudioEdit ? 'text-cyan-400' : 'text-zinc-600'
                }`}
              />
              <span>{t('panel.audio')}</span>
              {formatCaps.supportsAudioEdit &&
                activeTab.audioTracks.length + activeTab.mixedTracks.length > 0 && (
                  <span className="px-1.5 rounded-full bg-cyan-500/20 text-cyan-300 text-[10px] font-mono-num">
                    {activeTab.audioTracks.length + activeTab.mixedTracks.length}
                  </span>
                )}
            </button>

            <button
              disabled={!formatCaps.supportsSubtitleEdit}
              onClick={() => {
                if (!formatCaps.supportsSubtitleEdit) return;
                updateActiveTab((prev) => ({ ...prev, activePanelTab: 'subtitle' }));
              }}
              title={
                !formatCaps.supportsSubtitleEdit
                  ? t('panel.subtitleUnsupported', { fmt: formatCaps.container })
                  : undefined
              }
              className={`flex-1 h-8 rounded-lg text-xs font-semibold flex items-center justify-center gap-1.5 transition-colors ${
                !formatCaps.supportsSubtitleEdit
                  ? 'text-zinc-600 opacity-45 cursor-not-allowed'
                  : effectivePanelTab === 'subtitle'
                  ? 'bg-white/[0.1] text-white cursor-pointer'
                  : 'text-zinc-400 hover:text-zinc-200 hover:bg-white/[0.04] cursor-pointer'
              }`}
            >
              <Subtitles
                className={`w-3.5 h-3.5 ${
                  formatCaps.supportsSubtitleEdit ? 'text-sky-400' : 'text-zinc-600'
                }`}
              />
              <span>{t('panel.subtitle')}</span>
              {formatCaps.supportsSubtitleEdit && activeTab.subtitleTracks.length > 0 && (
                <span className="px-1.5 rounded-full bg-sky-500/20 text-sky-300 text-[10px] font-mono-num">
                  {activeTab.subtitleTracks.length}
                </span>
              )}
            </button>
            <button
              type="button"
              onClick={() => updateActiveTab((prev) => ({ ...prev, activePanelTab: 'mosaic' }))}
              className={`flex-1 h-8 rounded-lg text-xs font-semibold flex items-center justify-center gap-1.5 transition-colors cursor-pointer ${
                effectivePanelTab === 'mosaic'
                  ? 'bg-white/[0.1] text-white'
                  : 'text-zinc-400 hover:text-zinc-200 hover:bg-white/[0.04]'
              }`}
            >
              <ScanSearch className="w-3.5 h-3.5 text-amber-400" />
              <span>{t('panel.mosaicTab')}</span>
              {(activeTab.mosaicTracks?.length || 0) > 0 && (
                <span className="px-1.5 rounded-full bg-amber-500/20 text-amber-300 text-[10px] font-mono-num">
                  {activeTab.mosaicTracks.length}
                </span>
              )}
            </button>
          </div>

          <div className="flex-1 min-h-0 overflow-hidden">
            {effectivePanelTab === 'cut' ? (
              <CutListPanel
                duration={duration}
                currentTime={playerState.time_pos}
                keyframes={keyframes}
                cutMode={activeTab.cutMode}
                ranges={activeTab.ranges}
                keptSegments={keptSegments}
                snapKeyframes={snapKeyframes}
                onCutModeChange={(mode) => {
                  if (mode === activeTab.cutMode) return;
                  recordHistory();
                  updateActiveTab((prev) => ({ ...prev, cutMode: mode }));
                }}
                onAddRange={handleAddRange}
                onAddBatchRanges={handleAddBatchRanges}
                onUpdateRange={handleUpdateRange}
                onDeleteRange={handleDeleteRange}
                onClearRanges={() => {
                  if (activeTab.ranges.length === 0) return;
                  recordHistory();
                  updateActiveTab((prev) => ({ ...prev, ranges: [] }));
                }}
                onSeek={handleSeek}
              />
            ) : effectivePanelTab === 'audio' ? (
              <AudioTrackPanel
                hasMedia={Boolean(media)}
                tracks={activeTab.audioTracks}
                mixedTracks={activeTab.mixedTracks}
                activePreviewAid={playerState.aid}
                activePreviewMixId={activeTab.activePreviewMixId ?? null}
                isBusy={isBusyWorkspace}
                onPreviewTrack={handleSelectPreviewAudio}
                onPreviewMixedTrack={handlePreviewMixedTrack}
                onLivePreviewMixDraft={handleLivePreviewMixDraft}
                onUpdateTrack={handleUpdateAudioTrack}
                onResetTrackTimeline={handleResetAudioTrackTimeline}
                onToggleAllTracks={handleToggleAllAudioTracks}
                onMoveTrack={handleMoveAudioTrack}
                onDeleteTrack={handleDeleteAudioTrack}
                onDeleteCheckedTracks={handleDeleteCheckedAudioTracks}
                onSetDefaultTrack={handleSetDefaultAudioTrack}
                onImportAudioTrack={handleImportAudioTrack}
                onExportSingleAudio={handleExportSingleAudio}
                onExportBatchAudio={handleExportBatchAudio}
                onAddMixedTrack={(mix) => {
                  recordHistory();
                  updateActiveTab((prev) => ({
                    ...prev,
                    mixedTracks: [...prev.mixedTracks, mix],
                  }));
                }}
                onUpdateMixedTrack={(id, patch) => {
                  recordHistory(patch.enabled !== undefined ? undefined : `mix-edit-${id}`);
                  updateActiveTab((prev) => ({
                    ...prev,
                    mixedTracks: prev.mixedTracks.map((m) =>
                      m.id === id ? { ...m, ...patch } : m
                    ),
                  }));
                }}
                onDeleteMixedTrack={(id) => {
                  recordHistory();
                  const wasPreviewing = activeTab.activePreviewMixId === id;
                  updateActiveTab((prev) => ({
                    ...prev,
                    activePreviewMixId: wasPreviewing ? null : prev.activePreviewMixId,
                    mixedTracks: prev.mixedTracks.filter((m) => m.id !== id),
                  }));
                  if (wasPreviewing && activeTab.audioTracks.length > 0) {
                    handleSelectPreviewAudio(activeTab.audioTracks[0].mpv_aid);
                  }
                }}
              />
            ) : effectivePanelTab === 'mosaic' ? (
              <MosaicPanel
                hasMedia={Boolean(media)}
                tracks={activeTab.mosaicTracks || []}
                selectedTrackId={selectedMosaicId}
                modelStatus={aiModelStatus}
                downloadingModelId={downloadingModelId}
                modelProgress={aiModelProgress}
                isTracking={isTrackingMosaic}
                trackProgress={trackProgress}
                trackDirection={trackDirection}
                stopOnSceneCut={stopOnSceneCut}
                onChangeDirection={setTrackDirection}
                onToggleSceneCut={setStopOnSceneCut}
                onOpenModelManager={() => setShowModelManager(true)}
                onDownloadBundle={(bid) => void handleDownloadAiModel(bid)}
                onCancelDownloadModels={handleCancelDownloadAiModels}
                onStartSam2Click={() => void handleStartSam2Click()}
                onStartTextSearch={(q) => void handleStartTextSearch(q)}
                onCancelTracking={handleCancelMosaicTracking}
                onSelectTrack={setSelectedMosaicId}
                onUpdateTrack={handleUpdateMosaicTrack}
                onDeleteTrack={handleDeleteMosaicTrack}
                onJumpToTime={(sec) => handleSeek(sec, true)}
                onAdjustCurrentFrame={(id) => void handleAdjustCurrentFrame(id)}
              />
            ) : (
              <SubtitlePanel
                hasMedia={Boolean(media)}
                subtitles={activeTab.subtitleTracks}
                activePreviewSid={playerState.sid}
                isBusy={isBusyWorkspace}
                onPreviewSubtitle={handleSelectPreviewSubtitle}
                onUpdateSubtitle={handleUpdateSubtitle}
                onToggleAllSubtitles={handleToggleAllSubtitles}
                onSetSubtitleDelay={handleSetSubtitleDelay}
                onBatchShiftSubtitles={handleBatchShiftSubtitles}
                onBatchSetSubtitlesDelay={handleBatchSetSubtitlesDelay}
                onSetDefaultSubtitle={handleSetDefaultSubtitle}
                onDeleteSubtitle={handleDeleteSubtitle}
                onDeleteCheckedSubtitles={handleDeleteCheckedSubtitles}
                onImportSubtitle={handleImportSubtitle}
                onExportSingleSubtitle={handleExportSingleSubtitle}
                onExportBatchSubtitles={handleExportBatchSubtitles}
              />
            )}
          </div>
        </aside>
      </div>

      {/* Draggable Horizontal Splitter (Studio Workspace ↔ Bottom Multi-Track Timeline, double-click to reset) */}
      <div
        onPointerDown={startResizeTimeline}
        onDoubleClick={resetTimelineHeight}
        title={t('layout.resizeTimelineTitle')}
        className={`h-[5px] shrink-0 cursor-row-resize relative group flex items-center justify-center transition-colors ${
          activeSplitter === 'timeline' ? 'bg-cyan-400/35' : 'bg-transparent hover:bg-cyan-400/20'
        }`}
      >
        <div
          className={`h-[1px] w-full transition-colors ${
            activeSplitter === 'timeline'
              ? 'bg-cyan-400'
              : 'bg-white/[0.08] group-hover:bg-cyan-400/80'
          }`}
        />
      </div>

      {/* Bottom Full-Width Multi-Track Precision Timeline (Video + Audio + Mixed Tracks) */}
      <Timeline
        height={layoutPrefs.timelineHeight}
        duration={duration}
        currentTime={playerState.time_pos}
        keyframes={keyframes}
        cutMode={activeTab.cutMode}
        ranges={activeTab.ranges}
        keptSegments={keptSegments}
        draftIn={activeTab.draftIn}
        draftOut={activeTab.draftOut}
        smartCut={activeTab.smartCut}
        skimmingEnabled={skimmingEnabled}
        videoClips={videoClips}
        activeTool={timelineTool}
        selectedItem={selectedTimelineItem}
        audioTracks={activeTab.audioTracks}
        mixedTracks={activeTab.mixedTracks}
        mosaicTracks={activeTab.mosaicTracks || []}
        selectedMosaicId={selectedMosaicId}
        audioWaveforms={audioWaveforms}
        mediaFilePath={media?.file_path || ''}
        supportsAudioEdit={formatCaps.supportsAudioEdit}
        activePreviewAid={playerState.aid}
        activePreviewMixId={activeTab.activePreviewMixId ?? null}
        onChangeTool={setTimelineTool}
        onSelectItem={setSelectedTimelineItem}
        onAddVideoClip={() => void handleAddVideoClip()}
        onTrimVideoClip={handleTrimVideoClip}
        onSplitAllTracksAt={handleSplitAllTracksAt}
        onDeleteSelected={handleDeleteSelectedTimelineItem}
        onToggleSmartCut={() => {
          recordHistory();
          updateActiveTab((prev) => ({ ...prev, smartCut: !prev.smartCut }));
        }}
        onToggleSkimming={handleToggleSkimming}
        onSkimMove={handleSkimMove}
        onSkimEnd={handleSkimEnd}
        onSkimCommit={handleSkimCommit}
        onSeek={handleSeek}
        onUpdateRange={handleUpdateRange}
        onUpdateAudioTrackTimeline={handleUpdateAudioTrackTimeline}
        onResetAudioTrackTimeline={handleResetAudioTrackTimeline}
        onCutAudioTrackRange={handleCutAudioTrackRange}
        onRemoveAudioTrackCut={handleRemoveAudioTrackCut}
        onPreviewAudioTrack={handleSelectPreviewAudio}
        onPreviewMixedTrack={handlePreviewMixedTrack}
        onSelectMosaicTrack={(id, jumpToStart) => {
          setSelectedMosaicId(id);
          updateActiveTab((prev) => ({ ...prev, activePanelTab: 'mosaic' }));
          if (jumpToStart) {
            const mt = (activeTab.mosaicTracks || []).find((m) => m.id === id);
            if (mt) handleSeek(mt.startTime, true);
          }
        }}
        onUpdateMosaicTrackTimeline={handleUpdateMosaicTrackTimeline}
      />

      {/* Top-Left Floating Rounded Toast Notifications (strictly inside top 88px chrome above native video) */}
      {(exportProgress ||
        (!showUpdateModal &&
          updateProgress &&
          (updateProgress.stage === 'downloading' ||
            updateProgress.stage === 'installing' ||
            updateProgress.stage === 'restarting'))) && (
        <div className="fixed top-1.5 left-3 z-50 flex items-start gap-2.5 max-w-[calc(100vw-24px)] pointer-events-none">
          <ExportProgressBar
            progress={exportProgress}
            canCancel={!isLoadingProject}
            onCancel={() => invoke('cancel_export').catch(() => {})}
            onRevealOutput={(p) => invoke('reveal_in_folder', { path: p }).catch(() => {})}
            onDismiss={() => setExportProgress(null)}
          />

          {!showUpdateModal &&
            updateProgress &&
            (updateProgress.stage === 'downloading' ||
              updateProgress.stage === 'installing' ||
              updateProgress.stage === 'restarting') && (
              <div className="pointer-events-auto w-[370px] max-w-[calc(100vw-24px)] max-h-[78px] rounded-2xl border border-emerald-400/55 ring-1 ring-emerald-400/20 bg-[#0b2a1e]/95 backdrop-blur-md shadow-2xl shadow-black/75 px-3.5 py-2.5 text-xs">
                <div className="flex items-center gap-2 text-emerald-50 h-5 min-w-0">
                  <span className="w-2 h-2 rounded-full bg-emerald-400 animate-pulse shrink-0" />
                  <span className="font-medium truncate">
                    {updateProgress.stage === 'downloading'
                      ? t('upd.bannerAutoDownloading', {
                          v: updateCheckResult?.latest_version || '',
                          p: updateProgress.percent.toFixed(0),
                        })
                      : t('upd.bannerInstalling', {
                          v: updateCheckResult?.latest_version || '',
                        })}
                  </span>
                </div>
                <div className="mt-2 flex items-center justify-between gap-2.5 h-7">
                  <div className="flex-1 min-w-0">
                    {updateProgress.stage === 'downloading' && (
                      <div className="h-1.5 rounded-full bg-white/[0.1] overflow-hidden">
                        <div
                          className="h-full bg-gradient-to-r from-emerald-400 to-cyan-400 transition-all duration-200"
                          style={{ width: `${Math.max(2, Math.min(100, updateProgress.percent))}%` }}
                        />
                      </div>
                    )}
                  </div>
                  <div className="flex items-center gap-1.5 shrink-0">
                    <button
                      type="button"
                      onClick={() => setShowUpdateModal(true)}
                      className="h-7 px-3 rounded-lg bg-emerald-500 hover:bg-emerald-400 text-slate-950 text-[11px] font-semibold cursor-pointer transition-colors"
                    >
                      {t('upd.bannerView')}
                    </button>
                    {updateProgress.stage === 'downloading' && (
                      <button
                        type="button"
                        onClick={handleCancelUpdate}
                        className="h-7 px-2.5 rounded-lg bg-rose-500/20 hover:bg-rose-500/30 border border-rose-500/40 text-[11px] text-rose-200 cursor-pointer transition-colors"
                      >
                        {t('upd.cancel')}
                      </button>
                    )}
                  </div>
                </div>
              </div>
            )}
        </div>
      )}

      {/* PotPlayer-style Media Details Modal (native video view auto-hidden while open) */}
      <MediaDetailsModal media={media} open={showDetails} onClose={() => setShowDetails(false)} />

      {/* Software Update & Auto-Update Settings Modal */}
      <UpdateModal
        open={showUpdateModal}
        currentVersion={updateCheckResult?.current_version || APP_VERSION}
        autoUpdateEnabled={autoUpdateEnabled}
        isChecking={isCheckingUpdate}
        checkResult={updateCheckResult}
        checkError={updateCheckError}
        progress={updateProgress}
        isBusyExporting={isExporting}
        onClose={() => setShowUpdateModal(false)}
        onToggleAutoUpdate={handleToggleAutoUpdate}
        onCheckNow={() => void handleCheckUpdate(false)}
        onInstallNow={() => void handleInstallUpdate()}
        onCancelInstall={handleCancelUpdate}
      />

      {/* Missing Media Relink Modal when opening a .hdrcut project with moved/deleted source files */}
      <MissingMediaModal
        open={Boolean(pendingProject) && missingMediaItems.length > 0}
        projectName={pendingProject?.name || ''}
        items={missingMediaItems}
        onLocateItem={(key) => void handleLocateMissingMedia(key)}
        onToggleSkipItem={handleToggleSkipMissingMedia}
        onCancel={handleCancelMissingMedia}
        onConfirm={() => void handleConfirmMissingMedia()}
      />

      {/* Unified Export Modal — Lossless Direct (Default) + Advanced Transcoding (native video view auto-hidden while open) */}
      <ExportModal
        open={showExportModal}
        media={media}
        outputDir={activeTab.outputDir}
        losslessFormat={activeTab.exportFormat}
        expectedDurationSec={expectedKeptDuration}
        keptSegmentCount={keptSegments.length}
        isFullFile={isFullFile}
        smartCut={activeTab.smartCut}
        audioTrackCount={enabledAudioOutputCount}
        subtitleTrackCount={enabledSubtitleOutputCount}
        mosaicTrackCount={(activeTab.mosaicTracks || []).filter((m) => m.enabled).length}
        isBusy={isBusyWorkspace}
        onClose={() => setShowExportModal(false)}
        onPickOutputDir={handlePickOutputDir}
        onLosslessFormatChange={(fmt) => {
          if (fmt === activeTab.exportFormat) return;
          recordHistory();
          updateActiveTab((prev) => ({ ...prev, exportFormat: fmt }));
        }}
        onStartLosslessExport={(outPath, fmt) => void handleStartExport(outPath, fmt)}
        onStartAdvancedExport={(outPath, cfg) => void handleStartAdvancedExport(outPath, cfg)}
      />

      {/* Unsaved Changes Confirmation Modal when closing modified video / tab / window */}
      <UnsavedChangesModal
        open={Boolean(pendingCloseAction)}
        fileNames={pendingCloseAction?.names ?? []}
        onSaveAndClose={() => void handleConfirmSaveAndClose()}
        onDiscardAndClose={() => void handleConfirmDiscardAndClose()}
        onCancel={() => setPendingCloseAction(null)}
      />

      {/* AI Detection & Tracking 5-Tier Model Manager Modal */}
      <AiModelManagerModal
        open={showModelManager}
        modelStatus={aiModelStatus}
        activeModelId={activeAiModelId}
        downloadingModelId={downloadingModelId}
        modelProgress={aiModelProgress}
        onSelectModel={handleSelectAiModel}
        onDownloadModel={(id) => void handleDownloadAiModel(id)}
        onCancelDownload={handleCancelDownloadAiModels}
        onDeleteModel={(id) => void handleDeleteAiModel(id)}
        onImportLocalModel={(kind) => void handleImportLocalModel(kind)}
        onClose={() => setShowModelManager(false)}
      />

      {/* First-Launch Language Selection Modal (English / 简体中文) */}
      <LanguageModal open={needsLanguageSetup} />
    </div>
  );
}

export default App;
