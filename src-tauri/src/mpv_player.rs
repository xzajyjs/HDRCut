use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::ffi::{c_int, CStr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, WebviewWindow};

use crate::mpv_ffi::{
    LibMpv, MpvEventEndFile, MpvEventProperty, MpvHandle, MPV_END_FILE_REASON_ERROR,
    MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED, MPV_EVENT_NONE, MPV_EVENT_PROPERTY_CHANGE,
    MPV_EVENT_SHUTDOWN, MPV_FORMAT_DOUBLE, MPV_FORMAT_FLAG, MPV_FORMAT_INT64,
};

#[cfg(target_os = "macos")]
use crate::mpv_mac_gl::MacEmbeddedRenderer;
#[cfg(not(target_os = "macos"))]
use crate::mpv_view::NativeVideoView;

#[derive(Deserialize, Clone, Debug)]
pub struct AudioCutInterval {
    pub start: f64,
    pub end: f64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct PreviewMixSource {
    #[serde(default)]
    pub file_path: String,
    pub mpv_aid: i64,
    #[serde(default)]
    pub is_external: bool,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default)]
    pub offset_sec: f64,
    #[serde(default)]
    pub trim_start: f64,
    #[serde(default)]
    pub trim_end: Option<f64>,
    #[serde(default)]
    pub source_duration: f64,
    #[serde(default)]
    pub cut_ranges: Vec<AudioCutInterval>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct AudioPlaybackSpec {
    /// "none" | "single" | "mix"
    pub mode: String,
    #[serde(default)]
    pub file_path: String,
    #[serde(default)]
    pub mpv_aid: i64,
    #[serde(default)]
    pub is_external: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default)]
    pub offset_sec: f64,
    #[serde(default)]
    pub trim_start: f64,
    #[serde(default)]
    pub trim_end: Option<f64>,
    #[serde(default)]
    pub source_duration: f64,
    #[serde(default)]
    pub cut_ranges: Vec<AudioCutInterval>,
    #[serde(default)]
    pub mix_sources: Vec<PreviewMixSource>,
    #[serde(default)]
    pub mix_normalize: bool,
}

impl Default for AudioPlaybackSpec {
    fn default() -> Self {
        Self {
            mode: "single".into(),
            file_path: String::new(),
            mpv_aid: 1,
            is_external: false,
            enabled: true,
            gain_db: 0.0,
            offset_sec: 0.0,
            trim_start: 0.0,
            trim_end: None,
            source_duration: 0.0,
            cut_ranges: Vec::new(),
            mix_sources: Vec::new(),
            mix_normalize: false,
        }
    }
}

/// Evaluates whether an audio clip window (`offset_sec`, `trim_start`, `trim_end`, `cut_ranges`)
/// is audible at timeline position `t`.
pub fn is_audio_window_audible_at(
    enabled: bool,
    offset_sec: f64,
    trim_start: f64,
    trim_end: Option<f64>,
    source_duration: f64,
    cut_ranges: &[AudioCutInterval],
    t: f64,
) -> bool {
    if !enabled {
        return false;
    }
    let ts = trim_start.max(0.0);
    let clip_start = offset_sec + ts;
    let eff_end = trim_end.unwrap_or_else(|| {
        if source_duration > 0.05 {
            source_duration
        } else {
            1e9
        }
    });
    let clip_end = offset_sec + eff_end.max(ts);
    if t < clip_start - 0.015 || t > clip_end + 0.015 {
        return false;
    }
    for c in cut_ranges {
        if c.end > c.start + 0.01 && t >= c.start && t <= c.end {
            return false;
        }
    }
    true
}

pub fn is_single_spec_audible_at(spec: &AudioPlaybackSpec, t: f64) -> bool {
    is_audio_window_audible_at(
        spec.enabled,
        spec.offset_sec,
        spec.trim_start,
        spec.trim_end,
        spec.source_duration,
        &spec.cut_ranges,
        t,
    )
}

fn format_gain_af(gain_db: f64) -> String {
    if gain_db.abs() > 0.05 {
        format!("volume={:.2}dB", gain_db.clamp(-48.0, 24.0))
    } else {
        String::new()
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct PlayerStateEvent {
    pub time_pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub volume: f64,
    pub speed: f64,
    pub aid: i64,
    pub sid: i64,
    pub eof_reached: bool,
    pub hdr_passthrough: bool,
}

/// Dedicated audio-only libmpv handle (`vo=null, vid=no`) used for:
/// 1) Offset single audio tracks (decouples audio seeking from 4K HDR video demuxing)
/// 2) Multi-track Mixed Audio preview (one handle per source track, supporting arbitrary
///    independent offsets, trims, cuts, external files & live dB gains without lavfi stalls!).
struct AuxAudioCore {
    lib: Arc<LibMpv>,
    handle: MpvHandle,
    shutdown: Arc<AtomicBool>,
    file_loaded_seq: Arc<AtomicU64>,
    loaded_path: String,
    loaded_aid: i64,
    applied_af: String,
    is_paused: bool,
    is_muted: bool,
}

unsafe impl Send for AuxAudioCore {}
unsafe impl Sync for AuxAudioCore {}

impl AuxAudioCore {
    fn create(lib: Arc<LibMpv>) -> Result<Self, String> {
        let handle = unsafe { (lib.create)() };
        if handle.is_null() {
            return Err("创建独立音频 libmpv 实例失败".into());
        }
        let _ = lib.set_option_str(handle, "vo", "null");
        let _ = lib.set_option_str(handle, "vid", "no");
        let _ = lib.set_option_str(handle, "idle", "yes");
        let _ = lib.set_option_str(handle, "keep-open", "yes");
        let _ = lib.set_option_str(handle, "osc", "no");
        let _ = lib.set_option_str(handle, "osd-level", "0");
        let _ = lib.set_option_str(handle, "input-default-bindings", "no");
        let _ = lib.set_option_str(handle, "audio-display", "no");
        let _ = lib.set_option_str(handle, "sub-auto", "no");
        let _ = lib.set_option_str(handle, "audio-file-auto", "no");
        let _ = lib.set_option_str(handle, "hr-seek", "yes");
        let _ = lib.set_option_str(handle, "cache", "yes");
        let _ = lib.set_option_str(handle, "demuxer-max-bytes", "64MiB");
        let _ = lib.set_option_str(handle, "demuxer-readahead-secs", "5");

        let rc = unsafe { (lib.initialize)(handle) };
        if rc < 0 {
            unsafe { (lib.terminate_destroy)(handle) };
            return Err(format!("独立音频 mpv_initialize 失败: {}", lib.err_to_string(rc)));
        }

        let shutdown = Arc::new(AtomicBool::new(false));
        let file_loaded_seq = Arc::new(AtomicU64::new(0));
        {
            let lib_drain = lib.clone();
            let handle_addr = handle as usize;
            let shut = shutdown.clone();
            let seq = file_loaded_seq.clone();
            std::thread::spawn(move || {
                let h = handle_addr as MpvHandle;
                while !shut.load(Ordering::Relaxed) {
                    let ev_ptr = unsafe { (lib_drain.wait_event)(h, 0.05) };
                    if ev_ptr.is_null() {
                        continue;
                    }
                    let ev = unsafe { &*ev_ptr };
                    match ev.event_id {
                        MPV_EVENT_SHUTDOWN => break,
                        MPV_EVENT_FILE_LOADED => {
                            seq.fetch_add(1, Ordering::SeqCst);
                        }
                        _ => {}
                    }
                }
            });
        }

        Ok(Self {
            lib,
            handle,
            shutdown,
            file_loaded_seq,
            loaded_path: String::new(),
            loaded_aid: 0,
            applied_af: String::new(),
            is_paused: true,
            is_muted: true,
        })
    }

    fn ensure_loaded(&mut self, file_path: &str, aid: i64, gain_db: f64, volume: f64, speed: f64) {
        if file_path.is_empty() {
            return;
        }
        if self.loaded_path != file_path {
            let before = self.file_loaded_seq.load(Ordering::SeqCst);
            let _ = self.lib.set_prop_flag(self.handle, "pause", true);
            let _ = self.lib.set_prop_flag(self.handle, "mute", true);
            self.is_paused = true;
            self.is_muted = true;
            if self
                .lib
                .run_command_async(self.handle, &["loadfile", file_path, "replace"])
                .is_ok()
            {
                for _ in 0..80 {
                    if self.file_loaded_seq.load(Ordering::SeqCst) > before {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                self.loaded_path = file_path.to_string();
                self.loaded_aid = 0;
            }
        }
        if self.loaded_aid != aid && aid > 0 {
            let _ = self.lib.set_prop_i64(self.handle, "aid", aid);
            self.loaded_aid = aid;
        }
        let next_af = format_gain_af(gain_db);
        if self.applied_af != next_af {
            let _ = self.lib.set_prop_str(self.handle, "af", &next_af);
            self.applied_af = next_af;
        }
        let _ = self
            .lib
            .set_prop_f64(self.handle, "volume", volume.clamp(0.0, 150.0));
        let _ = self
            .lib
            .set_prop_f64(self.handle, "speed", speed.clamp(0.25, 4.0));
    }

    fn pause_and_mute(&mut self) {
        if !self.is_paused {
            let _ = self.lib.set_prop_flag(self.handle, "pause", true);
            self.is_paused = true;
        }
        if !self.is_muted {
            let _ = self.lib.set_prop_flag(self.handle, "mute", true);
            self.is_muted = true;
        }
    }

    fn stop(&mut self) {
        let _ = self.lib.run_command_async(self.handle, &["stop"]);
        self.loaded_path.clear();
        self.loaded_aid = 0;
        self.applied_af.clear();
        self.is_paused = true;
        self.is_muted = true;
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_window(
        &mut self,
        enabled: bool,
        offset_sec: f64,
        trim_start: f64,
        trim_end: Option<f64>,
        source_duration: f64,
        cut_ranges: &[AudioCutInterval],
        video_t: f64,
        video_paused: bool,
        force_seek: bool,
    ) {
        let audible = is_audio_window_audible_at(
            enabled,
            offset_sec,
            trim_start,
            trim_end,
            source_duration,
            cut_ranges,
            video_t,
        );
        let audio_t = video_t - offset_sec;
        let in_source = audio_t >= -0.02
            && (source_duration <= 0.05 || audio_t <= source_duration + 0.05);

        if video_paused || !audible || !in_source {
            self.pause_and_mute();
            return;
        }

        let target_t = audio_t.max(0.0);
        let need_seek = if force_seek || self.is_paused {
            true
        } else {
            let cur_pos = self.lib.get_prop_f64(self.handle, "time-pos").unwrap_or(-1.0);
            cur_pos < 0.0 || (cur_pos - target_t).abs() > 0.22
        };

        if need_seek {
            let ts = format!("{target_t:.3}");
            let _ = self
                .lib
                .run_command_async(self.handle, &["seek", &ts, "absolute+exact"]);
        }
        if self.is_muted {
            let _ = self.lib.set_prop_flag(self.handle, "mute", false);
            self.is_muted = false;
        }
        if self.is_paused {
            let _ = self.lib.set_prop_flag(self.handle, "pause", false);
            self.is_paused = false;
        }
    }

    fn shutdown(self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let lib = self.lib;
        let handle_addr = self.handle as usize;
        std::thread::spawn(move || unsafe {
            let h = handle_addr as MpvHandle;
            (lib.wakeup)(h);
            (lib.terminate_destroy)(h);
        });
    }
}

fn sync_aux_pool_for_spec(
    pool: &mut [AuxAudioCore],
    spec: &AudioPlaybackSpec,
    video_t: f64,
    video_paused: bool,
    force_seek: bool,
) {
    if spec.mode == "single" && spec.enabled && spec.offset_sec.abs() >= 0.01 {
        if let Some(aux0) = pool.get_mut(0) {
            aux0.sync_window(
                spec.enabled,
                spec.offset_sec,
                spec.trim_start,
                spec.trim_end,
                spec.source_duration,
                &spec.cut_ranges,
                video_t,
                video_paused,
                force_seek,
            );
        }
        for extra in pool.iter_mut().skip(1) {
            extra.pause_and_mute();
        }
    } else if spec.mode == "mix" && spec.enabled && !spec.mix_sources.is_empty() {
        for (i, src) in spec.mix_sources.iter().enumerate() {
            if let Some(aux) = pool.get_mut(i) {
                aux.sync_window(
                    true,
                    src.offset_sec,
                    src.trim_start,
                    src.trim_end,
                    src.source_duration,
                    &src.cut_ranges,
                    video_t,
                    video_paused,
                    force_seek,
                );
            }
        }
        for extra in pool.iter_mut().skip(spec.mix_sources.len()) {
            extra.pause_and_mute();
        }
    } else {
        for aux in pool.iter_mut() {
            aux.pause_and_mute();
        }
    }
}

struct MpvCore {
    lib: Arc<LibMpv>,
    handle: MpvHandle,
    #[cfg(target_os = "macos")]
    mac_renderer: Arc<MacEmbeddedRenderer>,
    #[cfg(not(target_os = "macos"))]
    view: Arc<NativeVideoView>,
    shutdown: Arc<AtomicBool>,
    current_hdr_kind: Mutex<Option<String>>,
    applied_main_af: Mutex<String>,
}

unsafe impl Send for MpvCore {}
unsafe impl Sync for MpvCore {}

#[derive(Clone, Copy, Debug)]
struct SavedBounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    viewport_height: f64,
    scale_factor: f64,
    visible: bool,
}

pub struct MpvPlayer {
    init_lock: Mutex<()>,
    core: Mutex<Option<MpvCore>>,
    last_bounds: Mutex<Option<SavedBounds>>,
    aux_audios: Arc<Mutex<Vec<AuxAudioCore>>>,
    audio_spec: Arc<Mutex<AudioPlaybackSpec>>,
    main_muted: Arc<AtomicBool>,
    last_state: Arc<Mutex<PlayerStateEvent>>,
    file_loaded_seq: Arc<AtomicU64>,
    file_end_seq: Arc<AtomicU64>,
    last_load_error: Arc<Mutex<Option<String>>>,
    mosaic_tracks: Arc<Mutex<Vec<crate::mosaic::MosaicTrack>>>,
    selected_mosaic_id: Arc<Mutex<Option<String>>>,
}

impl Default for MpvPlayer {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct TimelinePlaySegment {
    pub file_path: String,
    pub source_start: f64,
    pub source_end: f64,
    #[serde(default)]
    pub source_duration: f64,
}

/// Builds a native libmpv `edl://` URI (using exact UTF-8 byte lengths) for 0ms gapless C-level
/// playback across multi-clip timelines, head/tail trims, and deleted segments.
/// Contiguous segments of the same file are merged first, and a single untrimmed full file
/// passes through as a plain path.
pub fn build_mpv_timeline_uri(segments: &[TimelinePlaySegment]) -> Option<String> {
    let mut merged: Vec<TimelinePlaySegment> = Vec::new();
    for seg in segments {
        if seg.file_path.is_empty() || seg.source_end <= seg.source_start + 0.02 {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if last.file_path == seg.file_path
                && (seg.source_start - last.source_end).abs() < 0.05
            {
                last.source_end = last.source_end.max(seg.source_end);
                continue;
            }
        }
        merged.push(seg.clone());
    }
    if merged.is_empty() {
        return None;
    }

    if merged.len() == 1 {
        let s = &merged[0];
        let full_head = s.source_start <= 0.02;
        let full_tail = s.source_duration > 0.05 && s.source_end >= s.source_duration - 0.05;
        if full_head && full_tail {
            return Some(s.file_path.clone());
        }
    }

    let parts: Vec<String> = merged
        .iter()
        .map(|s| {
            let start = s.source_start.max(0.0);
            let dur = (s.source_end - start).max(0.05);
            // mpv EDL spec requires exact UTF-8 byte length for `%<len>%<path>`
            format!("%{}%{},{:.6},{:.6}", s.file_path.len(), s.file_path, start, dur)
        })
        .collect();
    Some(format!("edl://{}", parts.join(";")))
}

impl MpvPlayer {
    pub fn new() -> Self {
        Self {
            init_lock: Mutex::new(()),
            core: Mutex::new(None),
            last_bounds: Mutex::new(None),
            aux_audios: Arc::new(Mutex::new(Vec::new())),
            audio_spec: Arc::new(Mutex::new(AudioPlaybackSpec::default())),
            main_muted: Arc::new(AtomicBool::new(false)),
            last_state: Arc::new(Mutex::new(PlayerStateEvent {
                time_pos: 0.0,
                duration: 0.0,
                paused: true,
                volume: 100.0,
                speed: 1.0,
                aid: 1,
                sid: 1,
                eof_reached: false,
                hdr_passthrough: !cfg!(target_os = "linux"),
            })),
            file_loaded_seq: Arc::new(AtomicU64::new(0)),
            file_end_seq: Arc::new(AtomicU64::new(0)),
            last_load_error: Arc::new(Mutex::new(None)),
            mosaic_tracks: Arc::new(Mutex::new(Vec::new())),
            selected_mosaic_id: Arc::new(Mutex::new(None)),
        }
    }

    /// Initializes libmpv and embeds its video surface inside the app window.
    /// MUST be called from an async/worker thread (never synchronously on the main UI thread!).
    pub fn ensure_initialized(
        &self,
        app: &AppHandle,
        window: &WebviewWindow,
    ) -> Result<String, String> {
        let _init_guard = self.init_lock.lock();
        {
            let guard = self.core.lock();
            if let Some(c) = guard.as_ref() {
                return Ok(c.lib.loaded_path.to_string_lossy().to_string());
            }
        }

        let lib = LibMpv::load()?;
        let loaded_path = lib.loaded_path.to_string_lossy().to_string();

        #[cfg(target_os = "macos")]
        let (handle, mac_renderer) = {
            let handle = init_mpv_instance_macos(&lib)?;
            let renderer = match MacEmbeddedRenderer::create(window, lib.clone(), handle) {
                Ok(r) => Arc::new(r),
                Err(e) => {
                    unsafe { (lib.terminate_destroy)(handle) };
                    return Err(e);
                }
            };
            (handle, renderer)
        };

        #[cfg(not(target_os = "macos"))]
        let (handle, view) = {
            let (tx, rx) = std::sync::mpsc::channel::<Result<NativeVideoView, String>>();
            let win_clone = window.clone();
            window
                .run_on_main_thread(move || {
                    let res = NativeVideoView::create(&win_clone);
                    let _ = tx.send(res);
                })
                .map_err(|e| format!("无法调度主线程创建视频视图: {e}"))?;

            let view = Arc::new(
                rx.recv()
                    .map_err(|_| "主线程创建视频视图通道断开".to_string())??,
            );
            let handle = init_mpv_instance_wid(&lib, view.wid)?;
            (handle, view)
        };

        let _ = lib.observe(handle, 1, "time-pos", MPV_FORMAT_DOUBLE);
        let _ = lib.observe(handle, 2, "duration", MPV_FORMAT_DOUBLE);
        let _ = lib.observe(handle, 3, "pause", MPV_FORMAT_FLAG);
        let _ = lib.observe(handle, 4, "volume", MPV_FORMAT_DOUBLE);
        let _ = lib.observe(handle, 5, "speed", MPV_FORMAT_DOUBLE);
        let _ = lib.observe(handle, 6, "aid", MPV_FORMAT_INT64);
        let _ = lib.observe(handle, 7, "eof-reached", MPV_FORMAT_FLAG);
        let _ = lib.observe(handle, 8, "sid", MPV_FORMAT_INT64);

        let shutdown = Arc::new(AtomicBool::new(false));
        spawn_event_loop(
            app.clone(),
            lib.clone(),
            handle as usize,
            shutdown.clone(),
            self.last_state.clone(),
            self.file_loaded_seq.clone(),
            self.file_end_seq.clone(),
            self.last_load_error.clone(),
            self.audio_spec.clone(),
            self.aux_audios.clone(),
            self.main_muted.clone(),
            self.mosaic_tracks.clone(),
            self.selected_mosaic_id.clone(),
            #[cfg(target_os = "macos")]
            mac_renderer.clone(),
        );

        {
            let mut guard = self.core.lock();
            *guard = Some(MpvCore {
                lib,
                handle,
                #[cfg(target_os = "macos")]
                mac_renderer,
                #[cfg(not(target_os = "macos"))]
                view,
                shutdown,
                current_hdr_kind: Mutex::new(None),
                applied_main_af: Mutex::new(String::new()),
            });
        }

        // Replay any early viewport bounds captured before player_init completed
        if let Some(b) = *self.last_bounds.lock() {
            self.apply_saved_bounds(window, b);
        }

        Ok(loaded_path)
    }

    pub fn set_mosaic_tracks(
        &self,
        tracks: Vec<crate::mosaic::MosaicTrack>,
        selected_id: Option<String>,
    ) {
        *self.mosaic_tracks.lock() = tracks.clone();
        *self.selected_mosaic_id.lock() = selected_id.clone();

        let cur_t = self.last_state.lock().time_pos;
        let guard = self.core.lock();
        if let Some(c) = guard.as_ref() {
            #[cfg(target_os = "macos")]
            {
                let boxes = build_live_mosaic_boxes(
                    &c.lib,
                    c.handle,
                    &tracks,
                    selected_id.as_deref(),
                    cur_t,
                );
                c.mac_renderer.set_live_mosaics(boxes);
            }
            #[cfg(not(target_os = "macos"))]
            {
                let mut dummy = String::new();
                update_mosaic_osd_overlay(
                    &c.lib,
                    c.handle,
                    &tracks,
                    selected_id.as_deref(),
                    cur_t,
                    &mut dummy,
                );
            }
        }
    }

    fn apply_saved_bounds(&self, window: &WebviewWindow, b: SavedBounds) {
        #[cfg(target_os = "macos")]
        {
            let renderer = {
                let guard = self.core.lock();
                guard.as_ref().map(|c| c.mac_renderer.clone())
            };
            if let Some(r) = renderer {
                r.set_bounds(
                    window,
                    b.x,
                    b.y,
                    b.width,
                    b.height,
                    b.viewport_height,
                    b.scale_factor,
                    b.visible,
                );
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = b.viewport_height;
            let view = {
                let guard = self.core.lock();
                guard.as_ref().map(|c| c.view.clone())
            };
            if let Some(v) = view {
                #[cfg(target_os = "linux")]
                {
                    let window_handle = window.clone();
                    let _ = window.with_webview(move |webview| {
                        v.set_bounds(
                            &window_handle,
                            &webview.inner(),
                            b.x,
                            b.y,
                            b.width,
                            b.height,
                            b.scale_factor,
                            b.visible,
                        );
                    });
                }
                #[cfg(not(target_os = "linux"))]
                let _ = window.run_on_main_thread(move || {
                    v.set_bounds(b.x, b.y, b.width, b.height, b.scale_factor, b.visible);
                });
            }
        }
    }

    pub fn set_bounds(
        &self,
        window: &WebviewWindow,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        viewport_height: f64,
        scale_factor: f64,
        visible: bool,
    ) {
        let saved = SavedBounds {
            x,
            y,
            width,
            height,
            viewport_height,
            scale_factor,
            visible,
        };
        *self.last_bounds.lock() = Some(saved);
        self.apply_saved_bounds(window, saved);
    }

    pub fn load_timeline(
        &self,
        window: &WebviewWindow,
        segments: &[TimelinePlaySegment],
        hdr_format: Option<&str>,
        start_time: Option<f64>,
        start_paused: Option<bool>,
    ) -> Result<(), String> {
        let uri = build_mpv_timeline_uri(segments)
            .ok_or_else(|| "时间轴没有可播放的视频片段".to_string())?;
        self.load_file(window, &uri, hdr_format, start_time, start_paused)
    }

    pub fn load_file(
        &self,
        window: &WebviewWindow,
        path: &str,
        hdr_format: Option<&str>,
        start_time: Option<f64>,
        start_paused: Option<bool>,
    ) -> Result<(), String> {
        for aux in self.aux_audios.lock().iter_mut() {
            aux.stop();
        }
        *self.audio_spec.lock() = AudioPlaybackSpec {
            mode: "single".into(),
            file_path: path.to_string(),
            mpv_aid: 1,
            is_external: false,
            enabled: true,
            gain_db: 0.0,
            offset_sec: 0.0,
            trim_start: 0.0,
            trim_end: None,
            source_duration: 0.0,
            cut_ranges: Vec::new(),
            mix_sources: Vec::new(),
            mix_normalize: false,
        };
        self.main_muted.store(false, Ordering::SeqCst);

        let before_seq = self.file_loaded_seq.load(Ordering::SeqCst);
        let before_end_seq = self.file_end_seq.load(Ordering::SeqCst);
        *self.last_load_error.lock() = None;
        {
            let guard = self.core.lock();
            let core = guard.as_ref().ok_or("播放器尚未初始化")?;

            *core.current_hdr_kind.lock() = hdr_format.map(|s| s.to_string());
            *core.applied_main_af.lock() = String::new();
            let hdr_on = self.last_state.lock().hdr_passthrough;

            #[cfg(target_os = "macos")]
            {
                apply_macos_hdr_profile(&core.lib, core.handle, &core.mac_renderer, window, hdr_format, hdr_on);
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = window;
                let _ = hdr_on;
            }

            let start_val = match start_time {
                Some(t) if t > 0.05 => format!("{t:.3}"),
                _ => "none".to_string(),
            };
            let _ = core.lib.set_prop_str(core.handle, "lavfi-complex", "");
            let _ = core.lib.set_prop_str(core.handle, "af", "");
            let _ = core.lib.set_prop_f64(core.handle, "audio-delay", 0.0);
            let _ = core.lib.set_prop_flag(core.handle, "mute", false);
            let _ = core.lib.set_prop_str(core.handle, "start", &start_val);
            let _ = core.lib.set_prop_f64(core.handle, "sub-delay", 0.0);
            let _ = core
                .lib
                .set_prop_flag(core.handle, "pause", start_paused.unwrap_or(true));

            core.lib
                .run_command_async(core.handle, &["loadfile", path, "replace"])?;
        }

        for _ in 0..150 {
            if self.file_loaded_seq.load(Ordering::SeqCst) > before_seq {
                break;
            }
            if self.file_end_seq.load(Ordering::SeqCst) > before_end_seq {
                if let Some(err) = self.last_load_error.lock().clone() {
                    return Err(format!("libmpv 打开视频失败: {err}"));
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // Re-assert native surface bounds & force a fresh macOS CAOpenGLLayer paint right after load
        if let Some(b) = *self.last_bounds.lock() {
            if b.visible {
                self.apply_saved_bounds(window, b);
            }
        }
        #[cfg(target_os = "macos")]
        {
            let renderer = self.core.lock().as_ref().map(|c| c.mac_renderer.clone());
            if let Some(r) = renderer {
                r.request_redraw();
            }
        }
        Ok(())
    }

    pub fn stop_and_hide(&self, window: &WebviewWindow) -> Result<(), String> {
        for aux in self.aux_audios.lock().iter_mut() {
            aux.stop();
        }
        if let Some(ref mut b) = *self.last_bounds.lock() {
            b.visible = false;
        }
        let guard = self.core.lock();
        if let Some(core) = guard.as_ref() {
            let _ = core.lib.run_command_async(core.handle, &["stop"]);
            *core.current_hdr_kind.lock() = None;
            #[cfg(target_os = "macos")]
            {
                core.mac_renderer
                    .set_bounds(window, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, false);
            }
            #[cfg(not(target_os = "macos"))]
            {
                let v = core.view.clone();
                let _ = window.run_on_main_thread(move || {
                    #[cfg(target_os = "linux")]
                    v.hide();
                    #[cfg(not(target_os = "linux"))]
                    v.set_bounds(0.0, 0.0, 0.0, 0.0, 1.0, false);
                });
            }
        }
        let mut st = self.last_state.lock();
        st.time_pos = 0.0;
        st.duration = 0.0;
        st.paused = true;
        st.eof_reached = false;
        Ok(())
    }

    pub fn toggle_pause(&self) -> Result<bool, String> {
        let (next, cur_t) = {
            let guard = self.core.lock();
            let core = guard.as_ref().ok_or("播放器尚未初始化")?;
            let paused = core.lib.get_prop_flag(core.handle, "pause").unwrap_or(false);
            let next = !paused;
            let mut cur_t = core.lib.get_prop_f64(core.handle, "time-pos").unwrap_or(0.0);
            if !next && core.lib.get_prop_flag(core.handle, "eof-reached").unwrap_or(false) {
                let _ = core.lib.run_command_async(core.handle, &["seek", "0", "absolute"]);
                cur_t = 0.0;
            }
            core.lib.set_prop_flag(core.handle, "pause", next)?;
            (next, cur_t)
        };
        self.sync_audio_for_state(cur_t, next, true);
        Ok(next)
    }

    pub fn set_pause(&self, paused: bool) -> Result<(), String> {
        let cur_t = {
            let guard = self.core.lock();
            let core = guard.as_ref().ok_or("播放器尚未初始化")?;
            core.lib.set_prop_flag(core.handle, "pause", paused)?;
            core.lib.get_prop_f64(core.handle, "time-pos").unwrap_or(0.0)
        };
        self.sync_audio_for_state(cur_t, paused, true);
        Ok(())
    }

    pub fn seek_absolute(&self, seconds: f64, exact: bool) -> Result<(), String> {
        let clamped = seconds.max(0.0);
        let paused = {
            let guard = self.core.lock();
            let core = guard.as_ref().ok_or("播放器尚未初始化")?;
            let t = format!("{clamped:.3}");
            let mode = if exact {
                "absolute+exact"
            } else {
                "absolute+keyframes"
            };
            core.lib.run_command_async(core.handle, &["seek", &t, mode])?;
            self.last_state.lock().paused
        };
        self.sync_audio_for_state(clamped, paused, true);
        Ok(())
    }

    pub fn seek_relative(&self, delta: f64) -> Result<(), String> {
        let (next_t, paused) = {
            let guard = self.core.lock();
            let core = guard.as_ref().ok_or("播放器尚未初始化")?;
            let d = format!("{delta:.3}");
            core.lib.run_command_async(core.handle, &["seek", &d, "relative"])?;
            let st = self.last_state.lock();
            ((st.time_pos + delta).max(0.0), st.paused)
        };
        self.sync_audio_for_state(next_t, paused, true);
        Ok(())
    }

    pub fn frame_step(&self, forward: bool) -> Result<(), String> {
        for aux in self.aux_audios.lock().iter_mut() {
            aux.pause_and_mute();
        }
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        let cmd = if forward { "frame-step" } else { "frame-back-step" };
        core.lib.run_command_async(core.handle, &[cmd])
    }

    /// Unified audio playback state controller:
    /// - `mode == "none"` or `!enabled`: immediately silences playback.
    /// - `mode == "single"` with `offset_sec == 0`: native video handle + live `af=volume` + real-time trim/cut mute-gate.
    /// - `mode == "single"` with `offset_sec != 0`: dedicated audio-only `AuxAudioCore` (`vid=no`) so video NEVER stalls.
    /// - `mode == "mix"`: dedicated `AuxAudioCore` per source track so ANY combination of internal/external tracks,
    ///   independent offsets, trims, cuts, and live dB gains plays smoothly without lavfi demuxer stalls!
    pub fn set_audio_playback_spec(&self, spec: AudioPlaybackSpec) -> Result<(), String> {
        *self.audio_spec.lock() = spec.clone();

        let (lib, cur_t, paused, volume, speed) = {
            let guard = self.core.lock();
            let core = guard.as_ref().ok_or("播放器尚未初始化")?;
            let st = self.last_state.lock();
            let cur_t = core.lib.get_prop_f64(core.handle, "time-pos").unwrap_or(st.time_pos);
            let paused = core.lib.get_prop_flag(core.handle, "pause").unwrap_or(st.paused);
            (core.lib.clone(), cur_t, paused, st.volume, st.speed)
        };

        // Branch A: Silenced / all audio unchecked
        if spec.mode == "none" || !spec.enabled {
            for aux in self.aux_audios.lock().iter_mut() {
                aux.pause_and_mute();
            }
            let guard = self.core.lock();
            let core = guard.as_ref().ok_or("播放器尚未初始化")?;
            let _ = core.lib.set_prop_str(core.handle, "lavfi-complex", "");
            let _ = core.lib.set_prop_f64(core.handle, "audio-delay", 0.0);
            let _ = core.lib.set_prop_str(core.handle, "aid", "no");
            let _ = core.lib.set_prop_flag(core.handle, "mute", true);
            self.main_muted.store(true, Ordering::SeqCst);
            self.last_state.lock().aid = 0;
            return Ok(());
        }

        // Branch B: Mixed audio track -> Multi-AuxAudioCore real-time mixing!
        // Works seamlessly regardless of source offsets, head/tail trims, independent cuts, or external files!
        if spec.mode == "mix" {
            let valid_sources: Vec<&PreviewMixSource> = spec
                .mix_sources
                .iter()
                .filter(|s| !s.file_path.is_empty() && s.mpv_aid > 0)
                .collect();

            if valid_sources.is_empty() {
                for aux in self.aux_audios.lock().iter_mut() {
                    aux.pause_and_mute();
                }
                return Ok(());
            }

            // Decouple main video handle so video plays smoothly with zero demuxer blocking
            {
                let guard = self.core.lock();
                let core = guard.as_ref().ok_or("播放器尚未初始化")?;
                let _ = core.lib.set_prop_str(core.handle, "lavfi-complex", "");
                let _ = core.lib.set_prop_f64(core.handle, "audio-delay", 0.0);
                let _ = core.lib.set_prop_str(core.handle, "aid", "no");
                let _ = core.lib.set_prop_flag(core.handle, "mute", false);
                self.main_muted.store(false, Ordering::SeqCst);
            }
            self.last_state.lock().aid = -1;

            // Optional anti-clip normalization (`-20 * log10(N)` dB per source, matching `amix normalize=1`)
            let norm_db = if spec.mix_normalize && valid_sources.len() > 1 {
                -20.0 * (valid_sources.len() as f64).log10()
            } else {
                0.0
            };

            let mut pool = self.aux_audios.lock();
            while pool.len() < valid_sources.len() {
                pool.push(AuxAudioCore::create(lib.clone())?);
            }
            for (i, src) in valid_sources.iter().enumerate() {
                let target_aux_aid = if src.is_external { 1 } else { src.mpv_aid.max(1) };
                pool[i].ensure_loaded(
                    &src.file_path,
                    target_aux_aid,
                    src.gain_db + norm_db,
                    volume,
                    speed,
                );
            }
            sync_aux_pool_for_spec(&mut pool, &spec, cur_t, paused, true);
            return Ok(());
        }

        // Branch C: Single track with non-zero offset -> dedicated `aux_audios[0]` (`vid=no`)
        if spec.offset_sec.abs() >= 0.01 && !spec.file_path.is_empty() {
            {
                let guard = self.core.lock();
                let core = guard.as_ref().ok_or("播放器尚未初始化")?;
                let _ = core.lib.set_prop_str(core.handle, "lavfi-complex", "");
                let _ = core.lib.set_prop_f64(core.handle, "audio-delay", 0.0);
                let _ = core.lib.set_prop_str(core.handle, "aid", "no");
                let _ = core.lib.set_prop_flag(core.handle, "mute", false);
                self.main_muted.store(false, Ordering::SeqCst);
            }
            self.last_state.lock().aid = spec.mpv_aid.max(1);

            let mut pool = self.aux_audios.lock();
            if pool.is_empty() {
                pool.push(AuxAudioCore::create(lib)?);
            }
            let target_aux_aid = if spec.is_external { 1 } else { spec.mpv_aid.max(1) };
            pool[0].ensure_loaded(&spec.file_path, target_aux_aid, spec.gain_db, volume, speed);
            sync_aux_pool_for_spec(&mut pool, &spec, cur_t, paused, true);
            return Ok(());
        }

        // Branch D: Single track with 0 offset -> native main handle + live `af=volume` + trim/cut mute gate
        for aux in self.aux_audios.lock().iter_mut() {
            aux.pause_and_mute();
        }
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        let _ = core.lib.set_prop_str(core.handle, "lavfi-complex", "");
        let _ = core.lib.set_prop_f64(core.handle, "audio-delay", 0.0);

        let next_af = format_gain_af(spec.gain_db);
        {
            let mut cur_af = core.applied_main_af.lock();
            if *cur_af != next_af {
                let _ = core.lib.set_prop_str(core.handle, "af", &next_af);
                *cur_af = next_af;
            }
        }

        if spec.mpv_aid <= 0 {
            let _ = core.lib.set_prop_str(core.handle, "aid", "no");
            let _ = core.lib.set_prop_flag(core.handle, "mute", true);
            self.main_muted.store(true, Ordering::SeqCst);
            self.last_state.lock().aid = 0;
        } else {
            let _ = core.lib.set_prop_i64(core.handle, "aid", spec.mpv_aid);
            let audible = is_single_spec_audible_at(&spec, cur_t);
            let _ = core.lib.set_prop_flag(core.handle, "mute", !audible);
            self.main_muted.store(!audible, Ordering::SeqCst);
            self.last_state.lock().aid = spec.mpv_aid;
        }
        Ok(())
    }

    fn sync_audio_for_state(&self, video_t: f64, paused: bool, force_seek: bool) {
        let spec = self.audio_spec.lock().clone();
        if !spec.enabled || spec.mode == "none" {
            for aux in self.aux_audios.lock().iter_mut() {
                aux.pause_and_mute();
            }
            return;
        }
        if spec.mode == "mix" || (spec.mode == "single" && spec.offset_sec.abs() >= 0.01) {
            let mut pool = self.aux_audios.lock();
            sync_aux_pool_for_spec(&mut pool, &spec, video_t, paused, force_seek);
        } else if spec.mode == "single" {
            let audible = is_single_spec_audible_at(&spec, video_t);
            let want_muted = !audible;
            if self.main_muted.swap(want_muted, Ordering::SeqCst) != want_muted {
                if let Some(core) = self.core.lock().as_ref() {
                    let _ = core.lib.set_prop_flag(core.handle, "mute", want_muted);
                }
            }
        }
    }

    pub fn set_audio_track(&self, aid: i64) -> Result<(), String> {
        for aux in self.aux_audios.lock().iter_mut() {
            aux.pause_and_mute();
        }
        {
            let mut spec = self.audio_spec.lock();
            spec.mode = if aid <= 0 { "none".into() } else { "single".into() };
            spec.mpv_aid = aid.max(0);
            spec.enabled = aid > 0;
            spec.offset_sec = 0.0;
        }
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        let _ = core.lib.set_prop_str(core.handle, "lavfi-complex", "");
        let _ = core.lib.set_prop_f64(core.handle, "audio-delay", 0.0);
        let res = if aid <= 0 {
            let _ = core.lib.set_prop_flag(core.handle, "mute", true);
            self.main_muted.store(true, Ordering::SeqCst);
            core.lib.set_prop_str(core.handle, "aid", "no")
        } else {
            let _ = core.lib.set_prop_flag(core.handle, "mute", false);
            self.main_muted.store(false, Ordering::SeqCst);
            core.lib.set_prop_i64(core.handle, "aid", aid)
        };
        if res.is_ok() {
            self.last_state.lock().aid = aid.max(0);
        }
        res
    }

    pub fn set_audio_delay(&self, seconds: f64) -> Result<(), String> {
        let mut spec = self.audio_spec.lock().clone();
        spec.offset_sec = seconds;
        self.set_audio_playback_spec(spec)
    }

    pub fn set_audio_mix(
        &self,
        sources: &[PreviewMixSource],
        normalize: bool,
    ) -> Result<(), String> {
        let spec = AudioPlaybackSpec {
            mode: "mix".into(),
            enabled: true,
            mix_sources: sources.to_vec(),
            mix_normalize: normalize,
            ..Default::default()
        };
        self.set_audio_playback_spec(spec)
    }

    pub fn set_subtitle_track(&self, sid: i64) -> Result<(), String> {
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        let res = if sid <= 0 {
            core.lib.set_prop_str(core.handle, "sid", "no")
        } else {
            core.lib.set_prop_i64(core.handle, "sid", sid)
        };
        if res.is_ok() {
            self.last_state.lock().sid = sid.max(0);
        }
        res
    }

    pub fn add_subtitle_file(&self, path: &str) -> Result<i64, String> {
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        core.lib
            .run_command(core.handle, &["sub-add", path, "select"])?;
        let assigned_sid = core.lib.get_prop_i64(core.handle, "sid").unwrap_or(0);
        self.last_state.lock().sid = assigned_sid.max(0);
        Ok(assigned_sid)
    }

    pub fn remove_subtitle_track(&self, sid: i64) -> Result<(), String> {
        if sid <= 0 {
            return Ok(());
        }
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        let id_str = sid.to_string();
        let _ = core.lib.run_command(core.handle, &["sub-remove", &id_str]);
        Ok(())
    }

    pub fn set_sub_delay(&self, seconds: f64) -> Result<(), String> {
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        core.lib.set_prop_f64(core.handle, "sub-delay", seconds)
    }

    pub fn add_audio_file(&self, path: &str) -> Result<i64, String> {
        for aux in self.aux_audios.lock().iter_mut() {
            aux.pause_and_mute();
        }
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        let _ = core.lib.set_prop_str(core.handle, "lavfi-complex", "");
        let _ = core.lib.set_prop_f64(core.handle, "audio-delay", 0.0);
        let _ = core.lib.set_prop_flag(core.handle, "mute", false);
        self.main_muted.store(false, Ordering::SeqCst);
        core.lib
            .run_command(core.handle, &["audio-add", path, "select"])?;
        let assigned_aid = core.lib.get_prop_i64(core.handle, "aid").unwrap_or(1);
        self.last_state.lock().aid = assigned_aid.max(0);
        Ok(assigned_aid)
    }

    pub fn remove_audio_track(&self, aid: i64) -> Result<(), String> {
        if aid <= 0 {
            return Ok(());
        }
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        let id_str = aid.to_string();
        let _ = core.lib.run_command(core.handle, &["audio-remove", &id_str]);
        Ok(())
    }

    pub fn set_volume(&self, volume: f64) -> Result<(), String> {
        let clamped = volume.clamp(0.0, 150.0);
        for aux in self.aux_audios.lock().iter() {
            let _ = aux.lib.set_prop_f64(aux.handle, "volume", clamped);
        }
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        core.lib.set_prop_f64(core.handle, "volume", clamped)
    }

    pub fn set_speed(&self, speed: f64) -> Result<(), String> {
        let clamped = speed.clamp(0.25, 4.0);
        for aux in self.aux_audios.lock().iter() {
            let _ = aux.lib.set_prop_f64(aux.handle, "speed", clamped);
        }
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        core.lib.set_prop_f64(core.handle, "speed", clamped)
    }

    pub fn set_hdr_passthrough(&self, window: &WebviewWindow, enabled: bool) -> Result<(), String> {
        let guard = self.core.lock();
        let core = guard.as_ref().ok_or("播放器尚未初始化")?;
        self.last_state.lock().hdr_passthrough = enabled && !cfg!(target_os = "linux");

        #[cfg(target_os = "macos")]
        {
            let kind = core.current_hdr_kind.lock().clone();
            apply_macos_hdr_profile(
                &core.lib,
                core.handle,
                &core.mac_renderer,
                window,
                kind.as_deref(),
                enabled,
            );
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = window;
            let val = if enabled { "yes" } else { "no" };
            core.lib.set_prop_str(core.handle, "target-colorspace-hint", val)?;
        }
        #[cfg(target_os = "linux")]
        let _ = (core, window);
        Ok(())
    }

    pub fn shutdown(&self) {
        let drained: Vec<AuxAudioCore> = self.aux_audios.lock().drain(..).collect();
        for aux in drained {
            aux.shutdown();
        }
        let core = self.core.lock().take();
        if let Some(c) = core {
            c.shutdown.store(true, Ordering::SeqCst);
            #[cfg(target_os = "macos")]
            {
                c.mac_renderer.shutdown();
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            {
                c.view.destroy();
            }
            #[cfg(target_os = "linux")]
            let view = c.view;
            let lib = c.lib;
            let handle_addr = c.handle as usize;
            std::thread::spawn(move || unsafe {
                let h = handle_addr as MpvHandle;
                (lib.wakeup)(h);
                (lib.terminate_destroy)(h);
                #[cfg(target_os = "linux")]
                drop(view);
            });
        }
    }
}

#[cfg(target_os = "macos")]
fn apply_macos_hdr_profile(
    lib: &LibMpv,
    handle: MpvHandle,
    renderer: &MacEmbeddedRenderer,
    window: &WebviewWindow,
    hdr_format: Option<&str>,
    passthrough: bool,
) {
    if passthrough {
        if let Some(kind) = hdr_format {
            let low = kind.to_lowercase();
            let _ = lib.set_prop_str(handle, "target-prim", "bt.2020");
            if low.contains("hlg") {
                let _ = lib.set_prop_str(handle, "target-trc", "hlg");
            } else {
                let _ = lib.set_prop_str(handle, "target-trc", "pq");
            }
            renderer.set_hdr_mode(window, Some(kind), true);
            return;
        }
    }
    let _ = lib.set_prop_str(handle, "target-prim", "display-p3");
    let _ = lib.set_prop_str(handle, "target-trc", "auto");
    let _ = lib.set_prop_str(handle, "tone-mapping", "spline");
    renderer.set_hdr_mode(window, None, false);
}

#[cfg(target_os = "macos")]
fn init_mpv_instance_macos(lib: &LibMpv) -> Result<MpvHandle, String> {
    let handle = unsafe { (lib.create)() };
    if handle.is_null() {
        return Err("mpv_create() 返回空指针".to_string());
    }

    lib.set_option_str(handle, "vo", "libmpv")?;
    let _ = lib.set_option_str(handle, "hwdec", "videotoolbox");
    let _ = lib.set_option_str(handle, "video-timing-offset", "0");
    let _ = lib.set_option_str(handle, "idle", "yes");
    let _ = lib.set_option_str(handle, "keep-open", "yes");
    let _ = lib.set_option_str(handle, "osc", "no");
    let _ = lib.set_option_str(handle, "osd-level", "0");
    let _ = lib.set_option_str(handle, "input-default-bindings", "no");
    let _ = lib.set_option_str(handle, "input-vo-keyboard", "no");
    let _ = lib.set_option_str(handle, "audio-display", "no");
    let _ = lib.set_option_str(handle, "sub-auto", "no");
    let _ = lib.set_option_str(handle, "audio-file-auto", "no");
    let _ = lib.set_option_str(handle, "video-sync", "audio");
    let _ = lib.set_option_str(handle, "framedrop", "vo");
    let _ = lib.set_option_str(handle, "gapless-audio", "weak");
    let _ = lib.set_option_str(handle, "tone-mapping", "spline");
    let _ = lib.set_option_str(handle, "hdr-compute-peak", "yes");

    let _ = lib.set_option_str(handle, "hr-seek", "yes");
    let _ = lib.set_option_str(handle, "hr-seek-framedrop", "yes");
    let _ = lib.set_option_str(handle, "cache", "yes");
    let _ = lib.set_option_str(handle, "demuxer-max-bytes", "256MiB");
    let _ = lib.set_option_str(handle, "demuxer-max-back-bytes", "128MiB");
    let _ = lib.set_option_str(handle, "demuxer-readahead-secs", "10");

    let rc = unsafe { (lib.initialize)(handle) };
    if rc < 0 {
        unsafe { (lib.terminate_destroy)(handle) };
        return Err(format!("mpv_initialize 失败: {}", lib.err_to_string(rc)));
    }

    Ok(handle)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn init_mpv_instance_wid(lib: &LibMpv, wid: i64) -> Result<MpvHandle, String> {
    let handle = unsafe { (lib.create)() };
    if handle.is_null() {
        return Err("mpv_create() 返回空指针".to_string());
    }

    if let Err(err) = lib.set_option_i64(handle, "wid", wid) {
        unsafe { (lib.terminate_destroy)(handle) };
        return Err(err);
    }
    let _ = lib.set_option_str(handle, "idle", "yes");
    let _ = lib.set_option_str(handle, "keep-open", "yes");
    let _ = lib.set_option_str(handle, "osc", "no");
    let _ = lib.set_option_str(handle, "osd-level", "0");
    let _ = lib.set_option_str(handle, "input-default-bindings", "no");
    let _ = lib.set_option_str(handle, "input-vo-keyboard", "no");
    let _ = lib.set_option_str(handle, "cursor-autohide", "no");
    let _ = lib.set_option_str(handle, "audio-display", "no");
    let _ = lib.set_option_str(handle, "sub-auto", "no");
    let _ = lib.set_option_str(handle, "audio-file-auto", "no");
    let _ = lib.set_option_str(handle, "video-sync", "audio");
    let _ = lib.set_option_str(handle, "framedrop", "vo");
    let _ = lib.set_option_str(handle, "gapless-audio", "weak");

    #[cfg(target_os = "linux")]
    {
        // Virtual desktops can report a working EGL context without presenting frames.
        let software = std::env::var("HDRCUT_X11_SOFTWARE").as_deref() == Ok("1");
        let _ = lib.set_option_str(handle, "vo", if software { "x11" } else { "gpu,x11" });
        let _ = lib.set_option_str(handle, "hwdec", if software { "no" } else { "auto-safe" });
        let _ = lib.set_option_str(handle, "gpu-api", "opengl");
        let _ = lib.set_option_str(handle, "gpu-context", "x11egl");
        let _ = lib.set_option_str(handle, "target-prim", "bt.709");
        let _ = lib.set_option_str(handle, "target-trc", "bt.1886");
        let _ = lib.set_option_str(handle, "tone-mapping", "mobius");
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = lib.set_option_str(handle, "vo", "gpu-next");
        let _ = lib.set_option_str(handle, "gpu-api", "d3d11");
        let _ = lib.set_option_str(handle, "hwdec", "auto-safe");
        let _ = lib.set_option_str(handle, "target-colorspace-hint", "yes");
        let _ = lib.set_option_str(handle, "tone-mapping", "spline");
    }
    let _ = lib.set_option_str(handle, "hdr-compute-peak", "yes");

    let _ = lib.set_option_str(handle, "hr-seek", "yes");
    let _ = lib.set_option_str(handle, "hr-seek-framedrop", "yes");
    let _ = lib.set_option_str(handle, "cache", "yes");
    let _ = lib.set_option_str(handle, "demuxer-max-bytes", "256MiB");
    let _ = lib.set_option_str(handle, "demuxer-max-back-bytes", "128MiB");
    let _ = lib.set_option_str(handle, "demuxer-readahead-secs", "10");

    let rc = unsafe { (lib.initialize)(handle) };
    if rc < 0 {
        unsafe { (lib.terminate_destroy)(handle) };
        return Err(format!("mpv_initialize 失败: {}", lib.err_to_string(rc)));
    }

    Ok(handle)
}

/// Resolves `(osd_w, osd_h, off_x, off_y, draw_w, draw_h)` of the actual rendered video frame
/// inside libmpv's viewport — accurately handling rotated portrait clips and multi-clip EDL aspect switches!
fn resolve_video_draw_rect(lib: &LibMpv, handle: MpvHandle) -> (f64, f64, f64, f64, f64, f64) {
    if let (Some(w), Some(h), Some(ml), Some(mr), Some(mt), Some(mb)) = (
        lib.get_prop_i64(handle, "osd-dimensions/w"),
        lib.get_prop_i64(handle, "osd-dimensions/h"),
        lib.get_prop_i64(handle, "osd-dimensions/ml"),
        lib.get_prop_i64(handle, "osd-dimensions/mr"),
        lib.get_prop_i64(handle, "osd-dimensions/mt"),
        lib.get_prop_i64(handle, "osd-dimensions/mb"),
    ) {
        let dw = (w - ml - mr) as f64;
        let dh = (h - mt - mb) as f64;
        if w > 16 && h > 16 && dw > 4.0 && dh > 4.0 {
            return (w as f64, h as f64, ml as f64, mt as f64, dw, dh);
        }
    }

    let osd_w = lib.get_prop_i64(handle, "osd-width").unwrap_or(1280).max(16) as f64;
    let osd_h = lib.get_prop_i64(handle, "osd-height").unwrap_or(720).max(16) as f64;
    let mut vid_w = lib
        .get_prop_f64(handle, "video-out-params/dw")
        .or_else(|| lib.get_prop_f64(handle, "video-params/dw"))
        .unwrap_or(osd_w)
        .max(1.0);
    let mut vid_h = lib
        .get_prop_f64(handle, "video-out-params/dh")
        .or_else(|| lib.get_prop_f64(handle, "video-params/dh"))
        .unwrap_or(osd_h)
        .max(1.0);
    let rot = lib
        .get_prop_i64(handle, "video-out-params/rotate")
        .or_else(|| lib.get_prop_i64(handle, "video-params/rotate"))
        .unwrap_or(0);
    if rot.unsigned_abs() % 180 == 90 {
        std::mem::swap(&mut vid_w, &mut vid_h);
    }

    let scale = (osd_w / vid_w).min(osd_h / vid_h);
    let draw_w = vid_w * scale;
    let draw_h = vid_h * scale;
    let off_x = (osd_w - draw_w) * 0.5;
    let off_y = (osd_h - draw_h) * 0.5;
    (osd_w, osd_h, off_x, off_y, draw_w, draw_h)
}

#[cfg(target_os = "macos")]
fn build_live_mosaic_boxes(
    lib: &LibMpv,
    handle: MpvHandle,
    tracks: &[crate::mosaic::MosaicTrack],
    selected_id: Option<&str>,
    cur_t: f64,
) -> Vec<crate::mpv_mac_gl::LiveMosaicBox> {
    let active: Vec<(
        &crate::mosaic::MosaicTrack,
        crate::mosaic::NormalizedBox,
        Option<(usize, usize, Vec<u8>)>,
    )> = tracks
        .iter()
        .filter_map(|t| t.sample_box_and_mask(cur_t).map(|(b, m)| (t, b, m)))
        .collect();
    if active.is_empty() {
        return Vec::new();
    }

    let (osd_w, osd_h, off_x, off_y, draw_w, draw_h) = resolve_video_draw_rect(lib, handle);

    active
        .into_iter()
        .take(crate::mpv_mac_gl::MAX_LIVE_MOSAICS)
        .map(|(track, b, mask_opt)| {
            let x1 = ((off_x + b.x * draw_w) / osd_w).clamp(0.0, 1.0) as f32;
            let y1 = ((off_y + b.y * draw_h) / osd_h).clamp(0.0, 1.0) as f32;
            let x2 = ((off_x + (b.x + b.w) * draw_w) / osd_w).clamp(0.0, 1.0) as f32;
            let y2 = ((off_y + (b.y + b.h) * draw_h) / osd_h).clamp(0.0, 1.0) as f32;
            let style = match track.style.as_str() {
                "blur" => 1,
                "solid" => 2,
                _ => 0,
            };
            let mask_alpha = mask_opt.and_then(|(mw, mh, px)| {
                if mw == 64 && mh == 64 && px.len() == 4096 {
                    Some(px)
                } else {
                    None
                }
            });
            let shape = if track.shape == "contour" && mask_alpha.is_some() {
                2
            } else if track.shape == "ellipse" {
                1
            } else {
                0
            };
            let (sr, sg, sb) = track.parse_solid_rgb();
            crate::mpv_mac_gl::LiveMosaicBox {
                x1,
                y1,
                x2,
                y2,
                style,
                shape,
                intensity: (track.intensity / 100.0).clamp(0.0, 1.0) as f32,
                feather: (track.feather / 100.0).clamp(0.0, 1.0) as f32,
                r: sr as f32 / 255.0,
                g: sg as f32 / 255.0,
                b: sb as f32 / 255.0,
                selected: if selected_id == Some(track.id.as_str()) { 1 } else { 0 },
                mask_alpha,
            }
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn ass_ellipse_path(x1: f64, y1: f64, x2: f64, y2: f64) -> String {
    let cx = (x1 + x2) * 0.5;
    let cy = (y1 + y2) * 0.5;
    let rx = (x2 - x1) * 0.5;
    let ry = (y2 - y1) * 0.5;
    let kx = rx * 0.552_284_75;
    let ky = ry * 0.552_284_75;
    format!(
        "m {:.0} {:.0} b {:.0} {:.0} {:.0} {:.0} {:.0} {:.0} b {:.0} {:.0} {:.0} {:.0} {:.0} {:.0} b {:.0} {:.0} {:.0} {:.0} {:.0} {:.0} b {:.0} {:.0} {:.0} {:.0} {:.0} {:.0}",
        cx, y1,
        cx + kx, y1, x2, cy - ky, x2, cy,
        x2, cy + ky, cx + kx, y2, cx, y2,
        cx - kx, y2, x1, cy + ky, x1, cy,
        x1, cy - ky, cx - kx, y1, cx, y1
    )
}

#[cfg(not(target_os = "macos"))]
fn ass_rect_path(x1: f64, y1: f64, x2: f64, y2: f64) -> String {
    format!(
        "m {:.0} {:.0} l {:.0} {:.0} {:.0} {:.0} {:.0} {:.0}",
        x1, y1, x2, y1, x2, y2, x1, y2
    )
}

/// Render live moving mosaic preview directly onto mpv's GPU OSD layer without breaking
/// hardware decoding or 10-bit HDR passthrough!
#[cfg(not(target_os = "macos"))]
fn update_mosaic_osd_overlay(
    lib: &LibMpv,
    handle: MpvHandle,
    tracks: &[crate::mosaic::MosaicTrack],
    selected_id: Option<&str>,
    cur_t: f64,
    last_payload: &mut String,
) {
    let active_boxes: Vec<(&crate::mosaic::MosaicTrack, crate::mosaic::NormalizedBox)> = tracks
        .iter()
        .filter_map(|t| t.sample_box(cur_t).map(|b| (t, b)))
        .collect();

    if active_boxes.is_empty() {
        if !last_payload.is_empty() {
            let _ = lib.run_command(handle, &["osd-overlay", "42", "none", ""]);
            last_payload.clear();
        }
        return;
    }

    let (osd_w, osd_h, off_x, off_y, draw_w, draw_h) = resolve_video_draw_rect(lib, handle);

    let mut lines: Vec<String> = Vec::new();
    for (track, b) in active_boxes {
        let x1 = off_x + b.x * draw_w;
        let y1 = off_y + b.y * draw_h;
        let x2 = off_x + (b.x + b.w) * draw_w;
        let y2 = off_y + (b.y + b.h) * draw_h;
        let bw = (x2 - x1).max(4.0);
        let bh = (y2 - y1).max(4.0);
        let is_ellipse = track.shape == "ellipse";
        let blur_px = ((track.feather / 100.0) * bw.min(bh) * 0.14).round() as i32;
        let shape_draw = if is_ellipse {
            ass_ellipse_path(x1, y1, x2, y2)
        } else {
            ass_rect_path(x1, y1, x2, y2)
        };

        match track.style.as_str() {
            "solid" => {
                let (r, g, bl) = track.parse_solid_rgb();
                let bgr = format!("{bl:02X}{g:02X}{r:02X}");
                lines.push(format!(
                    "{{\\an7\\pos(0,0)\\bord0\\shad0\\blur{blur_px}\\1c&H{bgr}&\\1a&H00&\\p1}}{shape_draw}"
                ));
            }
            "blur" => {
                let extra_blur = (blur_px + ((track.intensity / 100.0) * 18.0).round() as i32).max(6);
                lines.push(format!(
                    "{{\\an7\\pos(0,0)\\bord0\\shad0\\blur{extra_blur}\\1c&H2A2622&\\1a&H02&\\p1}}{shape_draw}"
                ));
            }
            _ => {
                // "pixelate": solid opaque backing + crisp checkerboard mosaic grid preview
                lines.push(format!(
                    "{{\\an7\\pos(0,0)\\bord0\\shad0\\blur{blur_px}\\1c&H201D1A&\\1a&H14&\\p1}}{shape_draw}"
                ));
                let cell = (bw.min(bh) * (0.08 + (track.intensity / 100.0) * 0.14)).clamp(10.0, 44.0);
                let cols = ((bw / cell).ceil() as usize).clamp(2, 12);
                let rows = ((bh / cell).ceil() as usize).clamp(2, 12);
                let cw = bw / cols as f64;
                let ch = bh / rows as f64;
                let cx = (x1 + x2) * 0.5;
                let cy = (y1 + y2) * 0.5;
                let rx = (bw * 0.5).max(1.0);
                let ry = (bh * 0.5).max(1.0);
                let mut light_cells = String::new();
                let mut mid_cells = String::new();
                for r in 0..rows {
                    for c in 0..cols {
                        let px1 = x1 + c as f64 * cw;
                        let py1 = y1 + r as f64 * ch;
                        let px2 = (px1 + cw).min(x2);
                        let py2 = (py1 + ch).min(y2);
                        if is_ellipse {
                            let dx = ((px1 + px2) * 0.5 - cx) / rx;
                            let dy = ((py1 + py2) * 0.5 - cy) / ry;
                            if dx * dx + dy * dy > 0.96 {
                                continue;
                            }
                        }
                        let rect = format!(
                            "m {:.0} {:.0} l {:.0} {:.0} {:.0} {:.0} {:.0} {:.0} ",
                            px1, py1, px2, py1, px2, py2, px1, py2
                        );
                        if (r + c) % 2 == 0 {
                            light_cells.push_str(&rect);
                        } else if (r * 3 + c) % 3 == 0 {
                            mid_cells.push_str(&rect);
                        }
                    }
                }
                if !light_cells.is_empty() {
                    lines.push(format!(
                        "{{\\an7\\pos(0,0)\\bord0\\shad0\\1c&H524A44&\\1a&H28&\\p1}}{light_cells}"
                    ));
                }
                if !mid_cells.is_empty() {
                    lines.push(format!(
                        "{{\\an7\\pos(0,0)\\bord0\\shad0\\1c&H38332E&\\1a&H22&\\p1}}{mid_cells}"
                    ));
                }
            }
        }

        // Subtle cyan outline around the currently selected mosaic track
        if selected_id == Some(track.id.as_str()) {
            lines.push(format!(
                "{{\\an7\\pos(0,0)\\1a&HFF&\\3c&HEED322&\\3a&H25&\\bord2\\shad0\\p1}}{shape_draw}"
            ));
        }
    }

    let payload = lines.join("\n");
    if payload != *last_payload {
        let rx_s = (osd_w.round() as i64).to_string();
        let ry_s = (osd_h.round() as i64).to_string();
        let _ = lib.run_command(
            handle,
            &["osd-overlay", "42", "ass-events", &payload, &rx_s, &ry_s],
        );
        *last_payload = payload;
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_event_loop(
    app: AppHandle,
    lib: Arc<LibMpv>,
    handle_addr: usize,
    shutdown: Arc<AtomicBool>,
    state: Arc<Mutex<PlayerStateEvent>>,
    file_loaded_seq: Arc<AtomicU64>,
    file_end_seq: Arc<AtomicU64>,
    last_load_error: Arc<Mutex<Option<String>>>,
    audio_spec: Arc<Mutex<AudioPlaybackSpec>>,
    aux_audios: Arc<Mutex<Vec<AuxAudioCore>>>,
    main_muted: Arc<AtomicBool>,
    mosaic_tracks: Arc<Mutex<Vec<crate::mosaic::MosaicTrack>>>,
    selected_mosaic_id: Arc<Mutex<Option<String>>>,
    #[cfg(target_os = "macos")] mac_renderer: Arc<MacEmbeddedRenderer>,
) {
    std::thread::spawn(move || {
        let handle = handle_addr as MpvHandle;
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        #[cfg(not(target_os = "macos"))]
        let mut last_osd_payload = String::new();
        let mut dirty = false;

        while !shutdown.load(Ordering::Relaxed) {
            let ev_ptr = unsafe { (lib.wait_event)(handle, 0.03) };
            if ev_ptr.is_null() {
                continue;
            }
            let ev = unsafe { &*ev_ptr };
            match ev.event_id {
                MPV_EVENT_SHUTDOWN => break,
                MPV_EVENT_NONE => {
                    if dirty && last_emit.elapsed() >= Duration::from_millis(33) {
                        let snap = state.lock().clone();
                        let _ = app.emit("mpv-state", snap);
                        last_emit = Instant::now();
                        dirty = false;
                    }
                }
                MPV_EVENT_FILE_LOADED => {
                    file_loaded_seq.fetch_add(1, Ordering::SeqCst);
                    #[cfg(target_os = "macos")]
                    mac_renderer.request_redraw();
                    let _ = app.emit("mpv-file-loaded", ());
                    dirty = true;
                }
                MPV_EVENT_END_FILE => {
                    if !ev.data.is_null() {
                        let ef = unsafe { &*(ev.data as *const MpvEventEndFile) };
                        if ef.reason == MPV_END_FILE_REASON_ERROR {
                            let msg = if ef.error < 0 {
                                lib.err_to_string(ef.error)
                            } else {
                                "未知解码/打开错误".to_string()
                            };
                            *last_load_error.lock() = Some(msg);
                        }
                    }
                    file_end_seq.fetch_add(1, Ordering::SeqCst);
                    for aux in aux_audios.lock().iter_mut() {
                        aux.pause_and_mute();
                    }
                    dirty = true;
                }
                MPV_EVENT_PROPERTY_CHANGE => {
                    if !ev.data.is_null() {
                        let prop = unsafe { &*(ev.data as *const MpvEventProperty) };
                        if !prop.name.is_null() && !prop.data.is_null() {
                            let name = unsafe { CStr::from_ptr(prop.name).to_string_lossy() };
                            let mut immediate = false;
                            let mut time_or_pause_changed = false;
                            let (cur_t, cur_paused) = {
                                let mut st = state.lock();
                                match (name.as_ref(), prop.format) {
                                    ("time-pos", MPV_FORMAT_DOUBLE) => {
                                        st.time_pos = unsafe { *(prop.data as *const f64) };
                                        dirty = true;
                                        time_or_pause_changed = true;
                                    }
                                    ("duration", MPV_FORMAT_DOUBLE) => {
                                        st.duration = unsafe { *(prop.data as *const f64) };
                                        immediate = true;
                                    }
                                    ("pause", MPV_FORMAT_FLAG) => {
                                        st.paused = unsafe { *(prop.data as *const c_int) } != 0;
                                        immediate = true;
                                        time_or_pause_changed = true;
                                    }
                                    ("volume", MPV_FORMAT_DOUBLE) => {
                                        st.volume = unsafe { *(prop.data as *const f64) };
                                        immediate = true;
                                    }
                                    ("speed", MPV_FORMAT_DOUBLE) => {
                                        st.speed = unsafe { *(prop.data as *const f64) };
                                        immediate = true;
                                    }
                                    ("aid", MPV_FORMAT_INT64) => {
                                        let raw_aid = unsafe { *(prop.data as *const i64) };
                                        let spec = audio_spec.lock();
                                        let using_aux = spec.mode == "single"
                                            && spec.enabled
                                            && spec.offset_sec.abs() >= 0.01;
                                        let using_mix = spec.mode == "mix" && spec.enabled;
                                        if using_aux {
                                            st.aid = spec.mpv_aid;
                                        } else if using_mix {
                                            st.aid = -1;
                                        } else {
                                            st.aid = raw_aid.max(0);
                                        }
                                        immediate = true;
                                    }
                                    ("sid", MPV_FORMAT_INT64) => {
                                        st.sid = unsafe { *(prop.data as *const i64) }.max(0);
                                        immediate = true;
                                    }
                                    ("eof-reached", MPV_FORMAT_FLAG) => {
                                        st.eof_reached =
                                            unsafe { *(prop.data as *const c_int) } != 0;
                                        immediate = true;
                                        if st.eof_reached {
                                            for aux in aux_audios.lock().iter_mut() {
                                                aux.pause_and_mute();
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                                (st.time_pos, st.paused)
                            };

                            // Real-time trim/cut mute-gate + multi-aux sync (~30Hz!)
                            if time_or_pause_changed {
                                let spec = audio_spec.lock().clone();
                                if spec.enabled
                                    && (spec.mode == "mix"
                                        || (spec.mode == "single" && spec.offset_sec.abs() >= 0.01))
                                {
                                    let mut pool = aux_audios.lock();
                                    sync_aux_pool_for_spec(&mut pool, &spec, cur_t, cur_paused, false);
                                } else if spec.mode == "single" && spec.enabled {
                                    let audible = is_single_spec_audible_at(&spec, cur_t);
                                    let want_muted = !audible;
                                    if main_muted.swap(want_muted, Ordering::SeqCst) != want_muted {
                                        let _ = lib.set_prop_flag(handle, "mute", want_muted);
                                    }
                                }

                                // Real-time dynamic mosaic GPU post-process (macOS) / OSD preview (Windows) (~30Hz!)
                                #[cfg(target_os = "macos")]
                                {
                                    let m_tracks = mosaic_tracks.lock().clone();
                                    let sel = selected_mosaic_id.lock().clone();
                                    let boxes = build_live_mosaic_boxes(
                                        &lib,
                                        handle,
                                        &m_tracks,
                                        sel.as_deref(),
                                        cur_t,
                                    );
                                    mac_renderer.set_live_mosaics(boxes);
                                }
                                #[cfg(not(target_os = "macos"))]
                                {
                                    let m_tracks = mosaic_tracks.lock().clone();
                                    if !m_tracks.is_empty() || !last_osd_payload.is_empty() {
                                        let sel = selected_mosaic_id.lock().clone();
                                        update_mosaic_osd_overlay(
                                            &lib,
                                            handle,
                                            &m_tracks,
                                            sel.as_deref(),
                                            cur_t,
                                            &mut last_osd_payload,
                                        );
                                    }
                                }
                            }

                            if immediate || (dirty && last_emit.elapsed() >= Duration::from_millis(33))
                            {
                                let snap = state.lock().clone();
                                let _ = app.emit("mpv-state", snap);
                                last_emit = Instant::now();
                                dirty = false;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_single_audio_audibility_trim_offset_and_cuts() {
        let spec = AudioPlaybackSpec {
            mode: "single".into(),
            enabled: true,
            offset_sec: 10.0,
            trim_start: 5.0,
            trim_end: Some(40.0),
            source_duration: 60.0,
            cut_ranges: vec![AudioCutInterval { start: 25.0, end: 30.0 }],
            ..Default::default()
        };
        assert!(!is_single_spec_audible_at(&spec, 0.0));
        assert!(!is_single_spec_audible_at(&spec, 14.5));
        assert!(is_single_spec_audible_at(&spec, 15.0));
        assert!(is_single_spec_audible_at(&spec, 24.5));
        assert!(!is_single_spec_audible_at(&spec, 27.0));
        assert!(is_single_spec_audible_at(&spec, 30.5));
        assert!(is_single_spec_audible_at(&spec, 50.0));
        assert!(!is_single_spec_audible_at(&spec, 50.5));

        let mut disabled = spec.clone();
        disabled.enabled = false;
        assert!(!is_single_spec_audible_at(&disabled, 20.0));
    }

    #[test]
    fn test_build_mpv_timeline_uri_merges_and_encodes_utf8_byte_len() {
        // Untrimmed single clip (even split in half without deleting) collapses to plain path
        let p_zh = "/Users/test/本地视频/样片.mp4".to_string();
        let plain = build_mpv_timeline_uri(&[
            TimelinePlaySegment {
                file_path: p_zh.clone(),
                source_start: 0.0,
                source_end: 10.0,
                source_duration: 25.0,
            },
            TimelinePlaySegment {
                file_path: p_zh.clone(),
                source_start: 10.0,
                source_end: 25.0,
                source_duration: 25.0,
            },
        ])
        .unwrap();
        assert_eq!(plain, p_zh);

        // Two distinct files build exact UTF-8 byte-length EDL URI
        let p2 = "/tmp/clip2.mp4".to_string();
        let edl = build_mpv_timeline_uri(&[
            TimelinePlaySegment {
                file_path: p_zh.clone(),
                source_start: 1.5,
                source_end: 8.0,
                source_duration: 25.0,
            },
            TimelinePlaySegment {
                file_path: p2.clone(),
                source_start: 0.0,
                source_end: 5.0,
                source_duration: 5.0,
            },
        ])
        .unwrap();
        assert_eq!(
            edl,
            format!(
                "edl://%{}%{},1.500000,6.500000;%{}%{},0.000000,5.000000",
                p_zh.len(),
                p_zh,
                p2.len(),
                p2
            )
        );
    }
}
