export interface ToolStatus {
  ffmpeg: string | null;
  ffprobe: string | null;
  mkvmerge: string | null;
  libmpv_available: boolean;
  libmpv_path: string | null;
  hdr_passthrough_available: boolean;
}

export interface UpdateCheckResult {
  current_version: string;
  latest_version: string;
  has_update: boolean;
  release_name: string;
  release_notes: string;
  release_url: string;
  published_at: string;
  asset_name: string | null;
  asset_url: string | null;
  asset_size: number;
  can_self_update: boolean;
  self_update_note: string | null;
}

export interface UpdateProgressEvent {
  stage: 'downloading' | 'installing' | 'restarting' | 'error' | 'cancelled';
  percent: number;
  downloaded_bytes: number;
  total_bytes: number;
  message: string;
}

export interface VideoStreamInfo {
  stream_index: number;
  codec_name: string;
  codec_long_name: string;
  profile: string | null;
  level: number | null;
  width: number;
  height: number;
  sar: string | null;
  dar: string | null;
  fps: number;
  fps_display: string;
  pix_fmt: string | null;
  bit_depth: number | null;
  chroma_location: string | null;
  field_order: string | null;
  has_b_frames: number | null;
  color_space: string | null;
  color_transfer: string | null;
  color_primaries: string | null;
  color_range: string | null;
  time_base_den: number;
  master_display: string | null;
  max_cll: string | null;
  is_hdr: boolean;
  hdr_format: string | null;
  bit_rate: number | null;
}

export interface AudioStreamInfo {
  stream_index: number;
  audio_index: number;
  mpv_aid: number;
  codec_name: string;
  codec_long_name: string;
  profile: string | null;
  channels: number;
  channel_layout: string;
  sample_rate: number;
  bit_rate: number | null;
  language: string | null;
  title: string | null;
  is_default: boolean;
}

export interface SubtitleStreamInfo {
  stream_index: number;
  subtitle_index: number;
  mpv_sid: number;
  codec_name: string;
  codec_long_name: string;
  language: string | null;
  title: string | null;
  is_default: boolean;
  is_forced: boolean;
}

export interface MediaInfo {
  file_path: string;
  file_name: string;
  file_size: number;
  format_name: string;
  format_long_name: string;
  nb_streams: number;
  nb_chapters: number;
  encoder_tag: string | null;
  duration: number;
  bit_rate: number | null;
  video: VideoStreamInfo | null;
  audio_tracks: AudioStreamInfo[];
  subtitle_tracks: SubtitleStreamInfo[];
  keyframes: number[];
  keyframe_source: string;
}

export interface ExternalAudioInfo {
  file_path: string;
  file_name: string;
  codec_name: string;
  channels: number;
  channel_layout: string;
  sample_rate: number;
  bit_rate: number | null;
  language: string | null;
  title: string | null;
  duration: number;
}

export interface ExternalSubtitleInfo {
  file_path: string;
  file_name: string;
  codec_name: string;
  title: string;
  language: string | null;
}

export interface PlayerStateEvent {
  time_pos: number;
  duration: number;
  paused: boolean;
  volume: number;
  speed: number;
  aid: number;
  sid: number;
  eof_reached: boolean;
  hdr_passthrough: boolean;
}

export type CutMode = 'remove' | 'keep';

export interface CutRange {
  id: string;
  start: number;
  end: number;
  label?: string;
}

export interface EditableAudioTrack {
  id: string;
  source_kind: 'internal' | 'external';
  /** 0-based source audio stream index for internal tracks */
  audio_index: number;
  /** External file path when source_kind === 'external' */
  file_path?: string;
  mpv_aid: number;
  codec_name: string;
  channel_layout: string;
  sample_rate: number;
  bit_rate: number | null;
  language: string;
  title: string;
  original_title: string;
  enabled: boolean;
  is_default: boolean;
  /** Per-track gain adjustment in dB (-24..+12, default 0) */
  gain_db?: number;
  /** Source media duration in seconds (for multi-track timeline bounds) */
  source_duration?: number;
  /** Timeline shift in seconds (+ = right/later, - = left/earlier) */
  offset_sec?: number;
  /** Independent head trim in seconds relative to source audio start (>= 0) */
  trim_start?: number;
  /** Independent tail trim in seconds relative to source audio start (null/undefined = full source) */
  trim_end?: number | null;
  /** Whether global [I]/[O] video cut ranges also cut this audio track (default true) */
  sync_with_video?: boolean;
  /** Independent per-track cut-out ranges (in timeline seconds) */
  cut_ranges?: CutRange[];
  /** Razor-tool split timestamps (in timeline seconds) separating independently selectable audio segments */
  split_points?: number[];
}

export type TimelineTool = 'select' | 'razor';

export interface TimelineVideoClip {
  id: string;
  file_path: string;
  file_name: string;
  /** Full original duration of the source video file (seconds) */
  source_duration: number;
  /** Non-destructive in-point in source file seconds (>= 0) */
  source_start: number;
  /** Non-destructive out-point in source file seconds (<= source_duration) */
  source_end: number;
  codec_name?: string;
  width?: number;
  height?: number;
  fps?: number;
  pix_fmt?: string | null;
  color_transfer?: string | null;
  color_primaries?: string | null;
  color_space?: string | null;
  hdr_format?: string | null;
  keyframes?: number[];
  has_audio?: boolean;
}

export type TimelineSelection =
  | { kind: 'video'; clipId: string }
  | { kind: 'audio'; trackId: string; segStart: number; segEnd: number }
  | { kind: 'mosaic'; trackId: string }
  | null;

export interface EditableSubtitleTrack {
  id: string;
  source_kind: 'internal' | 'external';
  subtitle_index?: number;
  file_path?: string;
  mpv_sid: number;
  codec_name: string;
  codec_long_name: string;
  language: string;
  title: string;
  enabled: boolean;
  is_default: boolean;
  /** Time offset in seconds (+ = delay/later, - = advance/earlier) */
  delay_sec: number;
}

export type MosaicStyle = 'pixelate' | 'blur' | 'solid';
export type MosaicShape = 'rect' | 'ellipse' | 'contour';

export interface NormalizedBox {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface PromptPoint {
  x: number;
  y: number;
  /** 1 = foreground positive click, 0 = background negative click */
  label: number;
}

export interface SegmentPreviewResult {
  box: NormalizedBox;
  maskW: number;
  maskH: number;
  maskBits: string;
  iou: number;
  objectScore: number;
}

export interface MosaicKeyframe {
  time: number;
  x: number;
  y: number;
  w: number;
  h: number;
  confidence: number;
  isManual?: boolean;
  maskW?: number;
  maskH?: number;
  maskBits?: string;
}

export interface MosaicTrack {
  id: string;
  name: string;
  classLabel?: string | null;
  enabled: boolean;
  style: MosaicStyle;
  shape: MosaicShape;
  intensity: number;
  feather: number;
  padding: number;
  solidColor: string;
  startTime: number;
  endTime: number;
  keyframes: MosaicKeyframe[];
}

export interface DetectedObject {
  id: number;
  classId: number;
  label: string;
  labelZh: string;
  confidence: number;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface CapturedFrame {
  imageDataUrl: string;
  width: number;
  height: number;
}

export type AiModelId = 'yolo11n' | 'yolo11s' | 'yolo11m' | 'yolo11l' | 'yolo11x';

export interface AiModelItemStatus {
  id: AiModelId;
  filename: string;
  tierRank: number;
  installed: boolean;
  sizeBytes: number;
  approxBytes: number;
  speedRating: number;
  accuracyRating: number;
  sampleFps: number;
  reanchorInterval: number;
}

export interface AiModelStatus {
  detectorReady: boolean;
  trackerReady: boolean;
  sam2Ready: boolean;
  sam2SizeBytes: number;
  sam2ApproxBytes: number;
  textSearchReady: boolean;
  textSearchSizeBytes: number;
  textSearchApproxBytes: number;
  detectorSizeBytes: number;
  trackerSizeBytes: number;
  totalSizeBytes: number;
  modelsDir: string;
  aiBackend?: string;
  models: AiModelItemStatus[];
}

export interface AiModelProgressEvent {
  status: 'downloading' | 'verifying' | 'done' | 'error' | 'cancelled';
  model: string;
  percent: number;
  downloadedBytes: number;
  totalBytes: number;
  message: string;
}

export interface TrackProgressEvent {
  status: 'running' | 'done' | 'cancelled' | 'error';
  phase: 'forward' | 'backward';
  currentTime: number;
  framesProcessed: number;
  confidence: number;
  message: string;
}

export interface TrackResult {
  keyframes: MosaicKeyframe[];
  startTime: number;
  endTime: number;
  stopReasonForward: string;
  stopReasonBackward?: string | null;
  framesProcessed: number;
  elapsedMs: number;
}

export interface TabSession {
  id: string;
  media: MediaInfo | null;
  isAnalyzing: boolean;
  playerError: string | null;
  playerState: PlayerStateEvent;
  activePanelTab: 'cut' | 'audio' | 'subtitle' | 'mosaic';
  cutMode: CutMode;
  ranges: CutRange[];
  draftIn: number | null;
  draftOut: number | null;
  smartCut: boolean;
  audioTracks: EditableAudioTrack[];
  mixedTracks: MixedAudioTrackConfig[];
  subtitleTracks: EditableSubtitleTrack[];
  mosaicTracks: MosaicTrack[];
  /** Sequential magnetic video clips on V1 (supports appended videos, edge trims, razor splits & segment delete) */
  videoClips: TimelineVideoClip[];
  activePreviewMixId?: string | null;
  /** Deterministic edit-state fingerprint captured on load/save to detect unsaved changes */
  savedSignature?: string;
  outputDir: string;
  exportFormat: 'mkv' | 'mp4';
}

export interface MixedAudioTrackConfig {
  id: string;
  source_audio_indices: number[];
  gains_db: Record<number, number>;
  /** Unified track IDs supporting both internal and external audio tracks */
  source_track_ids?: string[];
  /** Per-track gain in dB keyed by EditableAudioTrack.id */
  gains_by_id?: Record<string, number>;
  title: string;
  codec: 'flac' | 'pcm_s24le' | 'aac';
  normalize: boolean;
  enabled: boolean;
  is_default: boolean;
}

export interface ExportSegment {
  start: number;
  end: number;
}

export interface ExportProgressEvent {
  status: 'running' | 'done' | 'cancelled' | 'error';
  percent: number;
  out_time_sec: number;
  expected_duration_sec: number;
  speed: string;
  written_bytes: number;
  message: string;
  output_path: string;
  eta_sec?: number | null;
  write_bytes_per_sec?: number | null;
  elapsed_sec?: number | null;
}

export interface SavedProjectAudioTrack {
  id?: string;
  source_kind: 'internal' | 'external';
  audio_index: number;
  file_path?: string;
  file_name?: string;
  title: string;
  language: string;
  enabled: boolean;
  is_default: boolean;
  gain_db?: number;
  offset_sec?: number;
  trim_start?: number;
  trim_end?: number | null;
  sync_with_video?: boolean;
  cut_ranges?: CutRange[];
  split_points?: number[];
}

export interface SavedProjectSubtitleTrack {
  source_kind: 'internal' | 'external';
  subtitle_index?: number;
  file_path?: string;
  file_name?: string;
  title: string;
  language: string;
  enabled: boolean;
  is_default: boolean;
  delay_sec: number;
}

export interface SavedProjectTab {
  video_path: string | null;
  video_name: string | null;
  playback_time: number;
  volume: number;
  speed: number;
  hdr_passthrough: boolean;
  active_audio_aid: number;
  active_subtitle_sid: number;
  active_panel_tab: 'cut' | 'audio' | 'subtitle' | 'mosaic';
  cut_mode: CutMode;
  ranges: CutRange[];
  draft_in: number | null;
  draft_out: number | null;
  smart_cut: boolean;
  audio_tracks: SavedProjectAudioTrack[];
  mixed_tracks: MixedAudioTrackConfig[];
  subtitle_tracks: SavedProjectSubtitleTrack[];
  mosaic_tracks?: MosaicTrack[];
  video_clips?: TimelineVideoClip[];
  output_dir: string;
  export_format: 'mkv' | 'mp4';
}

export interface HDRCutProjectFile {
  format: 'hdrcut-project';
  schema_version: 1;
  app_version: string;
  saved_at: string;
  name: string;
  active_tab_index: number;
  tabs: SavedProjectTab[];
}

export interface MissingMediaItem {
  key: string;
  tabIndex: number;
  tabLabel: string;
  kind: 'video' | 'audio' | 'subtitle';
  trackIndex?: number;
  originalPath: string;
  fileName: string;
  relinkedPath: string | null;
  skipped: boolean;
}

export type AdvancedContainerFormat = 'mp4' | 'mkv' | 'mov' | 'webm' | 'avi' | 'ts' | 'flv' | 'm4v';
export type AdvancedVideoCodec = 'h264' | 'hevc' | 'av1' | 'vp9' | 'prores' | 'mpeg4';
export type RateControlMode = 'crf' | 'bitrate' | 'target_size';
export type EncodingPreset = 'ultrafast' | 'veryfast' | 'fast' | 'medium' | 'slow';
export type TonemapAlgorithm = 'hable' | 'mobius' | 'reinhard' | 'bt2390';
export type ColorDepthMode = 'auto' | '8bit' | '10bit';
export type AudioExportMode =
  | 'copy'
  | 'aac_320'
  | 'aac_192'
  | 'aac_128'
  | 'opus_160'
  | 'mp3_192'
  | 'flac'
  | 'none';
export type SubtitleExportMode = 'keep' | 'none';
export type VideoRotationMode = 'none' | 'cw90' | 'rot180' | 'ccw90' | 'hflip' | 'vflip';

export interface AdvancedExportConfig {
  container: AdvancedContainerFormat;
  video_codec: AdvancedVideoCodec;
  width: number | null;
  height: number | null;
  fps: number | null;
  rate_control: RateControlMode;
  crf: number | null;
  video_bitrate_kbps: number | null;
  target_size_mb: number | null;
  preset: EncodingPreset;
  use_hw_accel: boolean;
  hdr_to_sdr: boolean;
  tonemap_algo: TonemapAlgorithm;
  color_depth: ColorDepthMode;
  audio_mode: AudioExportMode;
  subtitle_mode: SubtitleExportMode;
  faststart: boolean;
  rotation: VideoRotationMode;
}
