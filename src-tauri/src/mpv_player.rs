use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::ffi::{c_int, CStr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, WebviewWindow};

use crate::mpv_ffi::{
    LibMpv, MpvEventProperty, MpvHandle, MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED,
    MPV_EVENT_NONE, MPV_EVENT_PROPERTY_CHANGE, MPV_EVENT_SHUTDOWN, MPV_FORMAT_DOUBLE,
    MPV_FORMAT_FLAG, MPV_FORMAT_INT64,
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

pub struct MpvPlayer {
    core: Mutex<Option<MpvCore>>,
    aux_audios: Arc<Mutex<Vec<AuxAudioCore>>>,
    audio_spec: Arc<Mutex<AudioPlaybackSpec>>,
    main_muted: Arc<AtomicBool>,
    last_state: Arc<Mutex<PlayerStateEvent>>,
    file_loaded_seq: Arc<AtomicU64>,
}

impl Default for MpvPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl MpvPlayer {
    pub fn new() -> Self {
        Self {
            core: Mutex::new(None),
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
                hdr_passthrough: true,
            })),
            file_loaded_seq: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Initializes libmpv and embeds its video surface inside the app window.
    /// MUST be called from an async/worker thread (never synchronously on the main UI thread!).
    pub fn ensure_initialized(
        &self,
        app: &AppHandle,
        window: &WebviewWindow,
    ) -> Result<String, String> {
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
            self.audio_spec.clone(),
            self.aux_audios.clone(),
            self.main_muted.clone(),
        );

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

        Ok(loaded_path)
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
        #[cfg(target_os = "macos")]
        {
            let renderer = {
                let guard = self.core.lock();
                guard.as_ref().map(|c| c.mac_renderer.clone())
            };
            if let Some(r) = renderer {
                r.set_bounds(
                    window,
                    x,
                    y,
                    width,
                    height,
                    viewport_height,
                    scale_factor,
                    visible,
                );
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = viewport_height;
            let view = {
                let guard = self.core.lock();
                guard.as_ref().map(|c| c.view.clone())
            };
            if let Some(v) = view {
                let _ = window.run_on_main_thread(move || {
                    v.set_bounds(x, y, width, height, scale_factor, visible);
                });
            }
        }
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

        for _ in 0..120 {
            if self.file_loaded_seq.load(Ordering::SeqCst) > before_seq {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    pub fn stop_and_hide(&self, window: &WebviewWindow) -> Result<(), String> {
        for aux in self.aux_audios.lock().iter_mut() {
            aux.stop();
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
        self.last_state.lock().hdr_passthrough = enabled;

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
        #[cfg(not(target_os = "macos"))]
        {
            let _ = window;
            let val = if enabled { "yes" } else { "no" };
            core.lib.set_prop_str(core.handle, "target-colorspace-hint", val)?;
        }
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
            #[cfg(not(target_os = "macos"))]
            {
                c.view.destroy();
            }
            let lib = c.lib;
            let handle_addr = c.handle as usize;
            std::thread::spawn(move || unsafe {
                let h = handle_addr as MpvHandle;
                (lib.wakeup)(h);
                (lib.terminate_destroy)(h);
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
fn init_mpv_instance_wid(lib: &LibMpv, wid: i64) -> Result<MpvHandle, String> {
    let handle = unsafe { (lib.create)() };
    if handle.is_null() {
        return Err("mpv_create() 返回空指针".to_string());
    }

    lib.set_option_i64(handle, "wid", wid)?;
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

    let _ = lib.set_option_str(handle, "vo", "gpu-next");
    let _ = lib.set_option_str(handle, "gpu-api", "d3d11");
    let _ = lib.set_option_str(handle, "hwdec", "auto-safe");
    let _ = lib.set_option_str(handle, "target-colorspace-hint", "yes");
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

#[allow(clippy::too_many_arguments)]
fn spawn_event_loop(
    app: AppHandle,
    lib: Arc<LibMpv>,
    handle_addr: usize,
    shutdown: Arc<AtomicBool>,
    state: Arc<Mutex<PlayerStateEvent>>,
    file_loaded_seq: Arc<AtomicU64>,
    audio_spec: Arc<Mutex<AudioPlaybackSpec>>,
    aux_audios: Arc<Mutex<Vec<AuxAudioCore>>>,
    main_muted: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let handle = handle_addr as MpvHandle;
        let mut last_emit = Instant::now() - Duration::from_secs(1);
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
                    let _ = app.emit("mpv-file-loaded", ());
                    dirty = true;
                }
                MPV_EVENT_END_FILE => {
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
}
