import type {
  HDRCutProjectFile,
  MissingMediaItem,
  SavedProjectTab,
  TabSession,
} from '../types/media';

function baseFileName(filePath: string): string {
  const idx = Math.max(filePath.lastIndexOf('/'), filePath.lastIndexOf('\\'));
  return idx >= 0 ? filePath.slice(idx + 1) : filePath;
}

/**
 * Computes a deterministic JSON fingerprint of all real edits on a tab
 * (cut ranges, audio/mixed/subtitle edits, export format & cut strategy),
 * deliberately ignoring volatile playback position / volume / speed / panel tab.
 */
export function computeTabEditSignature(tab: TabSession): string {
  if (!tab.media) return '';
  return JSON.stringify({
    v: tab.media.file_path,
    cm: tab.cutMode,
    sc: tab.smartCut,
    ef: tab.exportFormat,
    r: tab.ranges.map((r) => [Math.round(r.start * 1000), Math.round(r.end * 1000)]),
    a: tab.audioTracks.map((a) => ({
      id: a.id,
      k: a.source_kind,
      i: a.audio_index,
      fp: a.file_path || '',
      t: a.title,
      l: a.language,
      e: a.enabled,
      d: a.is_default,
      g: Math.round((a.gain_db || 0) * 100),
      o: Math.round((a.offset_sec || 0) * 1000),
      ts: Math.round((a.trim_start || 0) * 1000),
      te: a.trim_end == null ? null : Math.round(a.trim_end * 1000),
      sv: a.sync_with_video !== false,
      cr: (a.cut_ranges || []).map((c) => [Math.round(c.start * 1000), Math.round(c.end * 1000)]),
      sp: (a.split_points || []).map((p) => Math.round(p * 1000)),
    })),
    m: tab.mixedTracks.map((m) => ({
      id: m.id,
      si: m.source_audio_indices,
      gb: m.gains_db,
      st: m.source_track_ids || [],
      gi: m.gains_by_id || {},
      t: m.title,
      c: m.codec,
      n: m.normalize,
      e: m.enabled,
      d: m.is_default,
    })),
    s: tab.subtitleTracks.map((s) => ({
      id: s.id,
      k: s.source_kind,
      i: s.subtitle_index ?? null,
      fp: s.file_path || '',
      t: s.title,
      l: s.language,
      e: s.enabled,
      d: s.is_default,
      dl: Math.round((s.delay_sec || 0) * 1000),
    })),
    mo: (tab.mosaicTracks || []).map((mo) => ({
      id: mo.id,
      n: mo.name,
      e: mo.enabled,
      st: mo.style,
      sh: mo.shape,
      in: Math.round(mo.intensity),
      fe: Math.round(mo.feather),
      pa: Math.round(mo.padding),
      sc: mo.solidColor,
      s: Math.round(mo.startTime * 1000),
      ed: Math.round(mo.endTime * 1000),
      kf: mo.keyframes.length,
    })),
    vc: (tab.videoClips || []).map((vc) => ({
      fp: vc.file_path,
      s: Math.round(vc.source_start * 1000),
      e: Math.round(vc.source_end * 1000),
    })),
  });
}

/** Returns true only if the tab has a loaded video with unsaved edits since open or last save. */
export function isTabDirty(tab: TabSession): boolean {
  if (!tab.media) return false;
  if (tab.savedSignature !== undefined) {
    return computeTabEditSignature(tab) !== tab.savedSignature;
  }
  return (
    tab.ranges.length > 0 ||
    tab.mixedTracks.length > 0 ||
    (tab.mosaicTracks?.length || 0) > 0 ||
    tab.audioTracks.some(
      (a) =>
        a.source_kind === 'external' ||
        Math.abs(a.gain_db || 0) > 0.05 ||
        Math.abs(a.offset_sec || 0) > 0.005 ||
        (a.trim_start || 0) > 0.005 ||
        a.trim_end != null ||
        a.sync_with_video === false ||
        (a.cut_ranges?.length || 0) > 0
    ) ||
    tab.subtitleTracks.some(
      (s) => s.source_kind === 'external' || Math.abs(s.delay_sec || 0) > 0.005
    )
  );
}

export function serializeProject(
  tabs: TabSession[],
  activeTabId: string,
  projectName: string,
  appVersion: string
): HDRCutProjectFile {
  const activeIdx = Math.max(
    0,
    tabs.findIndex((t) => t.id === activeTabId)
  );

  const savedTabs: SavedProjectTab[] = tabs.map((tab) => ({
    video_path: tab.media?.file_path ?? null,
    video_name: tab.media?.file_name ?? null,
    playback_time: tab.playerState.time_pos || 0,
    volume: tab.playerState.volume ?? 100,
    speed: tab.playerState.speed ?? 1,
    hdr_passthrough: tab.playerState.hdr_passthrough ?? true,
    active_audio_aid: tab.playerState.aid ?? 1,
    active_subtitle_sid: tab.playerState.sid ?? 0,
    active_panel_tab: tab.activePanelTab,
    cut_mode: tab.cutMode,
    ranges: tab.ranges.map((r) => ({ id: r.id, start: r.start, end: r.end })),
    draft_in: tab.draftIn,
    draft_out: tab.draftOut,
    smart_cut: tab.smartCut,
    audio_tracks: tab.audioTracks.map((a) => ({
      id: a.id,
      source_kind: a.source_kind,
      audio_index: a.audio_index,
      file_path: a.file_path,
      file_name: a.file_path ? baseFileName(a.file_path) : a.original_title || a.title,
      title: a.title,
      language: a.language,
      enabled: a.enabled,
      is_default: a.is_default,
      gain_db: a.gain_db || 0,
      offset_sec: a.offset_sec || 0,
      trim_start: a.trim_start || 0,
      trim_end: a.trim_end ?? null,
      sync_with_video: a.sync_with_video !== false,
      cut_ranges: (a.cut_ranges || []).map((r) => ({ id: r.id, start: r.start, end: r.end })),
      split_points: a.split_points ? [...a.split_points] : undefined,
    })),
    mixed_tracks: tab.mixedTracks.map((m) => ({
      ...m,
      source_audio_indices: [...m.source_audio_indices],
      gains_db: { ...m.gains_db },
      source_track_ids: m.source_track_ids ? [...m.source_track_ids] : undefined,
      gains_by_id: m.gains_by_id ? { ...m.gains_by_id } : undefined,
    })),
    subtitle_tracks: tab.subtitleTracks.map((s) => ({
      source_kind: s.source_kind,
      subtitle_index: s.subtitle_index,
      file_path: s.file_path,
      file_name: s.file_path ? baseFileName(s.file_path) : s.title,
      title: s.title,
      language: s.language,
      enabled: s.enabled,
      is_default: s.is_default,
      delay_sec: s.delay_sec || 0,
    })),
    mosaic_tracks: (tab.mosaicTracks || []).map((mo) => ({
      ...mo,
      keyframes: mo.keyframes.map((k) => ({ ...k })),
    })),
    video_clips: (tab.videoClips || []).map((vc) => ({
      ...vc,
      keyframes: undefined,
    })),
    output_dir: tab.outputDir,
    export_format: tab.exportFormat,
  }));

  return {
    format: 'hdrcut-project',
    schema_version: 1,
    app_version: appVersion,
    saved_at: new Date().toISOString(),
    name: projectName,
    active_tab_index: activeIdx,
    tabs: savedTabs,
  };
}

export function parseProjectFile(raw: string): HDRCutProjectFile {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new Error('Invalid JSON in project file');
  }
  const obj = parsed as Partial<HDRCutProjectFile> | null;
  if (!obj || obj.format !== 'hdrcut-project' || !Array.isArray(obj.tabs)) {
    throw new Error('Not a valid HDRCut project (.hdrcut) file');
  }
  return {
    format: 'hdrcut-project',
    schema_version: 1,
    app_version: obj.app_version || '1.0.0',
    saved_at: obj.saved_at || '',
    name: obj.name || 'HDRCut Project',
    active_tab_index:
      typeof obj.active_tab_index === 'number' && obj.active_tab_index >= 0
        ? obj.active_tab_index
        : 0,
    tabs: obj.tabs,
  };
}

export interface ProjectMediaRef {
  key: string;
  tabIndex: number;
  tabLabel: string;
  kind: 'video' | 'audio' | 'subtitle';
  trackIndex?: number;
  originalPath: string;
  fileName: string;
}

export function collectProjectMediaRefs(project: HDRCutProjectFile): ProjectMediaRef[] {
  const refs: ProjectMediaRef[] = [];
  project.tabs.forEach((tab, tabIndex) => {
    const tabLabel = tab.video_name || `Tab #${tabIndex + 1}`;
    if (tab.video_path) {
      refs.push({
        key: `tab_${tabIndex}_video`,
        tabIndex,
        tabLabel,
        kind: 'video',
        originalPath: tab.video_path,
        fileName: tab.video_name || baseFileName(tab.video_path),
      });
    }
    (tab.audio_tracks || []).forEach((a, idx) => {
      if (a.source_kind === 'external' && a.file_path) {
        refs.push({
          key: `tab_${tabIndex}_audio_${idx}`,
          tabIndex,
          tabLabel,
          kind: 'audio',
          trackIndex: idx,
          originalPath: a.file_path,
          fileName: a.file_name || baseFileName(a.file_path),
        });
      }
    });
    (tab.subtitle_tracks || []).forEach((s, idx) => {
      if (s.source_kind === 'external' && s.file_path) {
        refs.push({
          key: `tab_${tabIndex}_sub_${idx}`,
          tabIndex,
          tabLabel,
          kind: 'subtitle',
          trackIndex: idx,
          originalPath: s.file_path,
          fileName: s.file_name || baseFileName(s.file_path),
        });
      }
    });
  });
  return refs;
}

/** Applies relinked paths & skipped flags onto a cloned project before hydration. */
export function applyRelinkDecisions(
  project: HDRCutProjectFile,
  missingItems: MissingMediaItem[]
): HDRCutProjectFile {
  const byKey = new Map(missingItems.map((m) => [m.key, m]));
  const clonedTabs: SavedProjectTab[] = project.tabs.map((tab, tabIndex) => {
    const vidMissing = byKey.get(`tab_${tabIndex}_video`);
    let nextVideoPath = tab.video_path;
    let nextVideoName = tab.video_name;
    if (vidMissing) {
      if (vidMissing.relinkedPath) {
        nextVideoPath = vidMissing.relinkedPath;
        nextVideoName = baseFileName(vidMissing.relinkedPath);
      } else {
        // Skipped or unresolved main video -> load tab without video
        nextVideoPath = null;
        nextVideoName = null;
      }
    }

    const nextAudio = (tab.audio_tracks || []).flatMap((a, idx) => {
      if (a.source_kind !== 'external') return [a];
      const item = byKey.get(`tab_${tabIndex}_audio_${idx}`);
      if (!item) return [a];
      if (item.relinkedPath) {
        return [{ ...a, file_path: item.relinkedPath, file_name: baseFileName(item.relinkedPath) }];
      }
      return [];
    });

    const nextSubs = (tab.subtitle_tracks || []).flatMap((s, idx) => {
      if (s.source_kind !== 'external') return [s];
      const item = byKey.get(`tab_${tabIndex}_sub_${idx}`);
      if (!item) return [s];
      if (item.relinkedPath) {
        return [{ ...s, file_path: item.relinkedPath, file_name: baseFileName(item.relinkedPath) }];
      }
      return [];
    });

    return {
      ...tab,
      video_path: nextVideoPath,
      video_name: nextVideoName,
      audio_tracks: nextVideoPath ? nextAudio : [],
      subtitle_tracks: nextVideoPath ? nextSubs : [],
      mixed_tracks: nextVideoPath ? tab.mixed_tracks || [] : [],
    };
  });

  return { ...project, tabs: clonedTabs };
}
