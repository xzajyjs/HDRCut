#![cfg(target_os = "macos")]

use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{class, msg_send, sel};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use parking_lot::Mutex;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use tauri::WebviewWindow;

use crate::mpv_ffi::{
    LibMpv, MpvHandle, MpvOpenGLFbo, MpvOpenGLInitParams, MpvRenderContext, MpvRenderParam,
    MPV_RENDER_PARAM_API_TYPE, MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, MPV_RENDER_PARAM_FLIP_Y,
    MPV_RENDER_PARAM_INVALID, MPV_RENDER_PARAM_OPENGL_FBO, MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
    MPV_RENDER_UPDATE_FRAME,
};

// CGL / OpenGL constants
const K_CGL_PFA_DOUBLE_BUFFER: u32 = 5;
const K_CGL_PFA_COLOR_SIZE: u32 = 8;
const K_CGL_PFA_COLOR_FLOAT: u32 = 58;
const K_CGL_PFA_ACCELERATED: u32 = 73;
const K_CGL_PFA_ALLOW_OFFLINE_RENDERERS: u32 = 96;
const K_CGL_PFA_OPENGL_PROFILE: u32 = 99;
const K_CGL_OGLP_VERSION_3_2_CORE: u32 = 0x3200;

const GL_FRAMEBUFFER_BINDING: u32 = 0x8CA6;
const GL_VIEWPORT: u32 = 0x0BA2;
const GL_RGBA16F: c_int = 0x881A;
const GL_RGBA8: c_int = 0x8058;
const GL_R8: c_int = 0x8229;
const GL_RGBA: u32 = 0x1908;
const GL_RED: u32 = 0x1903;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_HALF_FLOAT: u32 = 0x140B;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_TEXTURE1: u32 = 0x84C1;
const GL_TEXTURE2: u32 = 0x84C2;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_LINEAR: i32 = 0x2601;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_TRIANGLES: u32 = 0x0004;
const GL_BLEND: u32 = 0x0BE2;
const GL_SCISSOR_TEST: u32 = 0x0C11;
const GL_DEPTH_TEST: u32 = 0x0B71;

pub const MAX_LIVE_MOSAICS: usize = 16;
const MASK_TEX_SIDE: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub struct LiveMosaicBox {
    /// Top-down normalized FBO coords [0..1]
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    /// 0 = pixelate, 1 = blur, 2 = solid
    pub style: i32,
    /// 0 = rect, 1 = ellipse, 2 = contour (SAM 2.1 pixel silhouette)
    pub shape: i32,
    /// 0.0 .. 1.0
    pub intensity: f32,
    /// 0.0 .. 1.0
    pub feather: f32,
    /// Solid fill RGB [0..1]
    pub r: f32,
    pub g: f32,
    pub b: f32,
    /// 1 if selected in inspector
    pub selected: i32,
    /// Optional 64×64 (4096-byte) u8 silhouette alpha mask for `shape == 2`
    pub mask_alpha: Option<Vec<u8>>,
}

#[link(name = "OpenGL", kind = "framework")]
extern "C" {
    fn CGLChoosePixelFormat(
        attribs: *const u32,
        pix: *mut *mut c_void,
        npix: *mut i32,
    ) -> i32;
    fn CGLCreateContext(
        pix: *mut c_void,
        share: *mut c_void,
        ctx: *mut *mut c_void,
    ) -> i32;
    fn CGLRetainPixelFormat(pix: *mut c_void) -> *mut c_void;
    fn CGLReleasePixelFormat(pix: *mut c_void);
    fn CGLRetainContext(ctx: *mut c_void) -> *mut c_void;
    fn CGLReleaseContext(ctx: *mut c_void);
    fn CGLSetCurrentContext(ctx: *mut c_void) -> i32;
    fn CGLLockContext(ctx: *mut c_void) -> i32;
    fn CGLUnlockContext(ctx: *mut c_void) -> i32;
    fn glGetIntegerv(pname: u32, params: *mut i32);
    fn glFlush();
    fn glViewport(x: i32, y: i32, width: i32, height: i32);
    fn glDisable(cap: u32);
    fn glGenFramebuffers(n: i32, ids: *mut u32);
    fn glDeleteFramebuffers(n: i32, ids: *const u32);
    fn glBindFramebuffer(target: u32, framebuffer: u32);
    fn glFramebufferTexture2D(
        target: u32,
        attachment: u32,
        textarget: u32,
        texture: u32,
        level: i32,
    );
    fn glCheckFramebufferStatus(target: u32) -> u32;
    fn glGenTextures(n: i32, textures: *mut u32);
    fn glDeleteTextures(n: i32, textures: *const u32);
    fn glActiveTexture(texture: u32);
    fn glBindTexture(target: u32, texture: u32);
    fn glTexImage2D(
        target: u32,
        level: i32,
        internalformat: i32,
        width: i32,
        height: i32,
        border: i32,
        format: u32,
        ty: u32,
        pixels: *const c_void,
    );
    fn glTexParameteri(target: u32, pname: u32, param: i32);
    fn glGenVertexArrays(n: i32, arrays: *mut u32);
    fn glDeleteVertexArrays(n: i32, arrays: *const u32);
    fn glBindVertexArray(array: u32);
    fn glCreateShader(shader_type: u32) -> u32;
    fn glShaderSource(shader: u32, count: i32, string: *const *const c_char, length: *const i32);
    fn glCompileShader(shader: u32);
    fn glGetShaderiv(shader: u32, pname: u32, params: *mut i32);
    fn glDeleteShader(shader: u32);
    fn glCreateProgram() -> u32;
    fn glAttachShader(program: u32, shader: u32);
    fn glLinkProgram(program: u32);
    fn glGetProgramiv(program: u32, pname: u32, params: *mut i32);
    fn glDeleteProgram(program: u32);
    fn glUseProgram(program: u32);
    fn glGetUniformLocation(program: u32, name: *const c_char) -> i32;
    fn glUniform1i(location: i32, v0: i32);
    fn glUniform2f(location: i32, v0: f32, v1: f32);
    fn glUniform4fv(location: i32, count: i32, value: *const f32);
    fn glDrawArrays(mode: u32, first: i32, count: i32);
}

const VS_FULLSCREEN: &str = "#version 150 core\n\
out vec2 vUv;\n\
void main() {\n\
    vec2 pos = vec2((gl_VertexID == 1) ? 3.0 : -1.0, (gl_VertexID == 2) ? 3.0 : -1.0);\n\
    vUv = pos * 0.5 + 0.5;\n\
    gl_Position = vec4(pos, 0.0, 1.0);\n\
}\n\0";

// Pass 1: Horizontal 25-tap Gaussian blur ONLY inside active blur boxes (+ vertical margin)
const FS_HBLUR: &str = "#version 150 core\n\
in vec2 vUv;\n\
out vec4 fragColor;\n\
uniform sampler2D uSrc;\n\
uniform vec2 uRes;\n\
uniform int uCount;\n\
uniform vec4 uRects[16];\n\
uniform vec4 uParams[16];\n\
void main() {\n\
    vec2 p = vec2(vUv.x, 1.0 - vUv.y);\n\
    float minDim = min(uRes.x, uRes.y);\n\
    float maxRadius = 0.0;\n\
    for (int i = 0; i < uCount; i++) {\n\
        if (int(uParams[i].x + 0.5) != 1) continue;\n\
        vec4 r = uRects[i];\n\
        float rad = clamp(minDim * (0.012 + uParams[i].z * 0.048), 6.0, 110.0);\n\
        float padY = (rad + 4.0) / max(uRes.y, 1.0);\n\
        float padX = 4.0 / max(uRes.x, 1.0);\n\
        if (p.x >= r.x - padX && p.x <= r.z + padX && p.y >= r.y - padY && p.y <= r.w + padY) {\n\
            maxRadius = max(maxRadius, rad);\n\
        }\n\
    }\n\
    if (maxRadius <= 0.5) {\n\
        fragColor = texture(uSrc, vUv);\n\
        return;\n\
    }\n\
    float stepX = (maxRadius / 12.0) / max(uRes.x, 1.0);\n\
    vec4 acc = vec4(0.0);\n\
    float wsum = 0.0;\n\
    for (int k = -12; k <= 12; k++) {\n\
        float t = float(k) / 12.0;\n\
        float w = exp(-2.4 * t * t);\n\
        vec2 uv = vec2(clamp(vUv.x + float(k) * stepX, 0.0005, 0.9995), vUv.y);\n\
        acc += texture(uSrc, uv) * w;\n\
        wsum += w;\n\
    }\n\
    fragColor = acc / wsum;\n\
}\n\0";

// Pass 2: Composite real GPU Pixelation, Vertical Gaussian Blur (625-tap separable 2D!), Solid,
// Ellipse, Rect, AND Pixel-Accurate SAM 2.1 Contour Silhouette Masks + Feathering!
const FS_COMPOSITE: &str = "#version 150 core\n\
in vec2 vUv;\n\
out vec4 fragColor;\n\
uniform sampler2D uSrc;\n\
uniform sampler2D uTmp;\n\
uniform sampler2D uMaskTex;\n\
uniform vec2 uRes;\n\
uniform int uCount;\n\
uniform vec4 uRects[16];\n\
uniform vec4 uParams[16];\n\
uniform vec4 uColors[16];\n\
float sampleContour(int slot, vec2 localUv, float feather) {\n\
    float u = clamp(localUv.x, 0.0, 1.0);\n\
    float v = clamp(localUv.y, 0.0, 1.0);\n\
    float slotH = 1.0 / 16.0;\n\
    float baseV = float(slot) * slotH;\n\
    float tv = baseV + (0.5 / 64.0 + v * (63.0 / 64.0)) * slotH;\n\
    float m = texture(uMaskTex, vec2(u, tv)).r;\n\
    if (feather > 0.05) {\n\
        float du = feather * 0.045;\n\
        float dv = feather * 0.045 * slotH;\n\
        float sum = m * 2.0\n\
            + texture(uMaskTex, vec2(clamp(u - du, 0.0, 1.0), tv)).r\n\
            + texture(uMaskTex, vec2(clamp(u + du, 0.0, 1.0), tv)).r\n\
            + texture(uMaskTex, vec2(u, clamp(tv - dv, baseV + 0.0005, baseV + slotH - 0.0005))).r\n\
            + texture(uMaskTex, vec2(u, clamp(tv + dv, baseV + 0.0005, baseV + slotH - 0.0005))).r;\n\
        m = sum / 6.0;\n\
    }\n\
    float edge = clamp(0.08 + feather * 0.42, 0.06, 0.49);\n\
    return smoothstep(0.5 - edge, 0.5 + edge, m);\n\
}\n\
float shapeAlpha(vec2 p, vec4 r, int shape, float feather, int slot) {\n\
    float rw = max(r.z - r.x, 0.0001);\n\
    float rh = max(r.w - r.y, 0.0001);\n\
    if (shape == 2) {\n\
        if (p.x < r.x || p.x > r.z || p.y < r.y || p.y > r.w) return 0.0;\n\
        vec2 localUv = vec2((p.x - r.x) / rw, (p.y - r.y) / rh);\n\
        return sampleContour(slot, localUv, feather);\n\
    } else if (shape == 1) {\n\
        vec2 c = vec2(r.x + r.z, r.y + r.w) * 0.5;\n\
        vec2 d = (p - c) / (vec2(rw, rh) * 0.5);\n\
        float dist = length(d);\n\
        if (dist >= 1.0) return 0.0;\n\
        if (feather <= 0.005) return 1.0;\n\
        float inner = clamp(1.0 - feather, 0.0, 0.99);\n\
        return 1.0 - smoothstep(inner, 1.0, dist);\n\
    } else {\n\
        if (p.x < r.x || p.x > r.z || p.y < r.y || p.y > r.w) return 0.0;\n\
        if (feather <= 0.005) return 1.0;\n\
        float fNorm = min(rw, rh) * 0.35 * feather;\n\
        float dEdge = min(min(p.x - r.x, r.z - p.x), min(p.y - r.y, r.w - p.y));\n\
        return smoothstep(0.0, max(fNorm, 0.0001), dEdge);\n\
    }\n\
}\n\
float borderMask(vec2 p, vec4 r, int shape, int slot) {\n\
    vec2 px = 2.0 / max(uRes, vec2(1.0));\n\
    if (shape == 2) {\n\
        if (p.x < r.x || p.x > r.z || p.y < r.y || p.y > r.w) return 0.0;\n\
        float rw = max(r.z - r.x, 0.0001);\n\
        float rh = max(r.w - r.y, 0.0001);\n\
        vec2 localUv = vec2((p.x - r.x) / rw, (p.y - r.y) / rh);\n\
        float c = sampleContour(slot, localUv, 0.0);\n\
        float cx = sampleContour(slot, localUv + vec2(px.x / rw, 0.0), 0.0);\n\
        float cy = sampleContour(slot, localUv + vec2(0.0, px.y / rh), 0.0);\n\
        float g = abs(c - cx) + abs(c - cy);\n\
        return g > 0.35 ? 1.0 : 0.0;\n\
    } else if (shape == 1) {\n\
        vec2 c = vec2(r.x + r.z, r.y + r.w) * 0.5;\n\
        vec2 rad = max(vec2(r.z - r.x, r.w - r.y) * 0.5, vec2(0.0001));\n\
        float dist = length((p - c) / rad);\n\
        float bw = max(px.x / rad.x, px.y / rad.y);\n\
        return (dist <= 1.0 + bw * 0.5 && dist >= 1.0 - bw) ? 1.0 : 0.0;\n\
    } else {\n\
        bool outer = p.x >= r.x - px.x * 0.5 && p.x <= r.z + px.x * 0.5 && p.y >= r.y - px.y * 0.5 && p.y <= r.w + px.y * 0.5;\n\
        bool inner = p.x >= r.x + px.x && p.x <= r.z - px.x && p.y >= r.y + px.y && p.y <= r.w - px.y;\n\
        return (outer && !inner) ? 1.0 : 0.0;\n\
    }\n\
}\n\
void main() {\n\
    vec4 col = texture(uSrc, vUv);\n\
    vec2 p = vec2(vUv.x, 1.0 - vUv.y);\n\
    float minDim = min(uRes.x, uRes.y);\n\
    for (int i = 0; i < uCount; i++) {\n\
        vec4 r = uRects[i];\n\
        int style = int(uParams[i].x + 0.5);\n\
        int shape = int(uParams[i].y + 0.5);\n\
        float intensity = clamp(uParams[i].z, 0.0, 1.0);\n\
        float feather = clamp(uParams[i].w, 0.0, 1.0);\n\
        float a = shapeAlpha(p, r, shape, feather, i);\n\
        if (a > 0.001) {\n\
            if (style == 2) {\n\
                col.rgb = mix(col.rgb, uColors[i].rgb, a);\n\
            } else if (style == 1) {\n\
                float rad = clamp(minDim * (0.012 + intensity * 0.048), 6.0, 110.0);\n\
                float stepY = (rad / 12.0) / max(uRes.y, 1.0);\n\
                vec4 acc = vec4(0.0);\n\
                float wsum = 0.0;\n\
                for (int k = -12; k <= 12; k++) {\n\
                    float t = float(k) / 12.0;\n\
                    float w = exp(-2.4 * t * t);\n\
                    vec2 uv = vec2(vUv.x, clamp(vUv.y + float(k) * stepY, 0.0005, 0.9995));\n\
                    acc += texture(uTmp, uv) * w;\n\
                    wsum += w;\n\
                }\n\
                vec3 blurred = (acc / wsum).rgb;\n\
                col.rgb = mix(col.rgb, blurred, a);\n\
            } else {\n\
                float blockPx = clamp(minDim * (0.008 + intensity * 0.044), 4.0, 140.0);\n\
                vec2 cellUv = (floor(vUv * uRes / blockPx) + 0.5) * blockPx / uRes;\n\
                vec3 pix = texture(uSrc, clamp(cellUv, vec2(0.0005), vec2(0.9995))).rgb;\n\
                col.rgb = mix(col.rgb, pix, a);\n\
            }\n\
        }\n\
        if (uColors[i].a > 0.5 && borderMask(p, r, shape, i) > 0.5) {\n\
            col.rgb = mix(col.rgb, vec3(0.13, 0.83, 0.93), 0.85);\n\
        }\n\
    }\n\
    fragColor = col;\n\
}\n\0";

struct GlMosaicPost {
    vao: u32,
    prog_hblur: u32,
    prog_comp: u32,
    fbo_src: u32,
    tex_src: u32,
    fbo_tmp: u32,
    tex_tmp: u32,
    tex_mask: u32,
    tex_w: i32,
    tex_h: i32,
    is_float: bool,
    failed: bool,
}

impl GlMosaicPost {
    unsafe fn compile_shader(ty: u32, src: &str) -> Option<u32> {
        let s = glCreateShader(ty);
        if s == 0 {
            return None;
        }
        let ptr = src.as_ptr() as *const c_char;
        glShaderSource(s, 1, &ptr, std::ptr::null());
        glCompileShader(s);
        let mut ok: i32 = 0;
        glGetShaderiv(s, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            glDeleteShader(s);
            return None;
        }
        Some(s)
    }

    unsafe fn link_program(vs_src: &str, fs_src: &str) -> Option<u32> {
        let vs = Self::compile_shader(GL_VERTEX_SHADER, vs_src)?;
        let fs = Self::compile_shader(GL_FRAGMENT_SHADER, fs_src)?;
        let prog = glCreateProgram();
        glAttachShader(prog, vs);
        glAttachShader(prog, fs);
        glLinkProgram(prog);
        glDeleteShader(vs);
        glDeleteShader(fs);
        let mut ok: i32 = 0;
        glGetProgramiv(prog, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            glDeleteProgram(prog);
            return None;
        }
        Some(prog)
    }

    unsafe fn init(is_float: bool) -> Self {
        let Some(prog_hblur) = Self::link_program(VS_FULLSCREEN, FS_HBLUR) else {
            return Self::failed_stub();
        };
        let Some(prog_comp) = Self::link_program(VS_FULLSCREEN, FS_COMPOSITE) else {
            glDeleteProgram(prog_hblur);
            return Self::failed_stub();
        };
        let mut vao = 0u32;
        glGenVertexArrays(1, &mut vao);
        let mut fbo_src = 0u32;
        let mut fbo_tmp = 0u32;
        glGenFramebuffers(1, &mut fbo_src);
        glGenFramebuffers(1, &mut fbo_tmp);
        let mut tex_src = 0u32;
        let mut tex_tmp = 0u32;
        let mut tex_mask = 0u32;
        glGenTextures(1, &mut tex_src);
        glGenTextures(1, &mut tex_tmp);
        glGenTextures(1, &mut tex_mask);
        glBindTexture(GL_TEXTURE_2D, tex_mask);
        let init_zero = vec![255u8; MASK_TEX_SIDE * MASK_TEX_SIDE * MAX_LIVE_MOSAICS];
        glTexImage2D(
            GL_TEXTURE_2D,
            0,
            GL_R8,
            MASK_TEX_SIDE as i32,
            (MASK_TEX_SIDE * MAX_LIVE_MOSAICS) as i32,
            0,
            GL_RED,
            GL_UNSIGNED_BYTE,
            init_zero.as_ptr() as *const c_void,
        );
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        glBindTexture(GL_TEXTURE_2D, 0);
        Self {
            vao,
            prog_hblur,
            prog_comp,
            fbo_src,
            tex_src,
            fbo_tmp,
            tex_tmp,
            tex_mask,
            tex_w: 0,
            tex_h: 0,
            is_float,
            failed: false,
        }
    }

    fn failed_stub() -> Self {
        Self {
            vao: 0,
            prog_hblur: 0,
            prog_comp: 0,
            fbo_src: 0,
            tex_src: 0,
            fbo_tmp: 0,
            tex_tmp: 0,
            tex_mask: 0,
            tex_w: 0,
            tex_h: 0,
            is_float: false,
            failed: true,
        }
    }

    unsafe fn ensure_size(&mut self, w: i32, h: i32, orig_fbo: u32) -> bool {
        if self.failed {
            return false;
        }
        if self.tex_w == w && self.tex_h == h {
            return true;
        }
        let int_fmt = if self.is_float { GL_RGBA16F } else { GL_RGBA8 };
        let px_ty = if self.is_float { GL_HALF_FLOAT } else { GL_UNSIGNED_BYTE };
        for (fbo, tex) in [(self.fbo_src, self.tex_src), (self.fbo_tmp, self.tex_tmp)] {
            glBindTexture(GL_TEXTURE_2D, tex);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                int_fmt,
                w,
                h,
                0,
                GL_RGBA,
                px_ty,
                std::ptr::null(),
            );
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            glBindFramebuffer(GL_FRAMEBUFFER, fbo);
            glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
            if glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE {
                glBindFramebuffer(GL_FRAMEBUFFER, orig_fbo);
                self.failed = true;
                return false;
            }
        }
        glBindTexture(GL_TEXTURE_2D, 0);
        glBindFramebuffer(GL_FRAMEBUFFER, orig_fbo);
        self.tex_w = w;
        self.tex_h = h;
        true
    }

    unsafe fn render_post(&self, target_fbo: u32, w: i32, h: i32, boxes: &[LiveMosaicBox]) {
        let count = boxes.len().min(MAX_LIVE_MOSAICS);
        let mut rects = [0.0f32; MAX_LIVE_MOSAICS * 4];
        let mut params = [0.0f32; MAX_LIVE_MOSAICS * 4];
        let mut colors = [0.0f32; MAX_LIVE_MOSAICS * 4];
        let mut has_blur = false;
        let mut has_contour = false;

        for (i, b) in boxes.iter().take(count).enumerate() {
            rects[i * 4] = b.x1;
            rects[i * 4 + 1] = b.y1;
            rects[i * 4 + 2] = b.x2;
            rects[i * 4 + 3] = b.y2;
            params[i * 4] = b.style as f32;
            let eff_shape = if b.shape == 2
                && b.mask_alpha
                    .as_ref()
                    .map(|m| m.len() == MASK_TEX_SIDE * MASK_TEX_SIDE)
                    .unwrap_or(false)
            {
                has_contour = true;
                2
            } else if b.shape == 1 {
                1
            } else {
                0
            };
            params[i * 4 + 1] = eff_shape as f32;
            params[i * 4 + 2] = b.intensity;
            params[i * 4 + 3] = b.feather;
            colors[i * 4] = b.r;
            colors[i * 4 + 1] = b.g;
            colors[i * 4 + 2] = b.b;
            colors[i * 4 + 3] = b.selected as f32;
            if b.style == 1 {
                has_blur = true;
            }
        }

        // Upload compact 64×(64*16) silhouette mask atlas when any active box uses SAM 2.1 contour mode
        if has_contour && self.tex_mask != 0 {
            let slot_len = MASK_TEX_SIDE * MASK_TEX_SIDE;
            let mut atlas = vec![0u8; slot_len * MAX_LIVE_MOSAICS];
            for (i, b) in boxes.iter().take(count).enumerate() {
                if let Some(ref m) = b.mask_alpha {
                    if m.len() == slot_len {
                        atlas[i * slot_len..(i + 1) * slot_len].copy_from_slice(m);
                    }
                }
            }
            glActiveTexture(GL_TEXTURE2);
            glBindTexture(GL_TEXTURE_2D, self.tex_mask);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_R8,
                MASK_TEX_SIDE as i32,
                (MASK_TEX_SIDE * MAX_LIVE_MOSAICS) as i32,
                0,
                GL_RED,
                GL_UNSIGNED_BYTE,
                atlas.as_ptr() as *const c_void,
            );
        }

        glDisable(GL_BLEND);
        glDisable(GL_SCISSOR_TEST);
        glDisable(GL_DEPTH_TEST);
        glViewport(0, 0, w, h);
        glBindVertexArray(self.vao);

        // Pass 1: Horizontal Gaussian Blur into fbo_tmp (only when any box uses Gaussian Blur)
        if has_blur {
            glBindFramebuffer(GL_FRAMEBUFFER, self.fbo_tmp);
            glUseProgram(self.prog_hblur);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, self.tex_src);
            glUniform1i(glGetUniformLocation(self.prog_hblur, c"uSrc".as_ptr()), 0);
            glUniform2f(
                glGetUniformLocation(self.prog_hblur, c"uRes".as_ptr()),
                w as f32,
                h as f32,
            );
            glUniform1i(
                glGetUniformLocation(self.prog_hblur, c"uCount".as_ptr()),
                count as i32,
            );
            glUniform4fv(
                glGetUniformLocation(self.prog_hblur, c"uRects".as_ptr()),
                count as i32,
                rects.as_ptr(),
            );
            glUniform4fv(
                glGetUniformLocation(self.prog_hblur, c"uParams".as_ptr()),
                count as i32,
                params.as_ptr(),
            );
            glDrawArrays(GL_TRIANGLES, 0, 3);
        }

        // Pass 2: Composite real pixelation + vertical Gaussian blur + solid + outline into CAOpenGLLayer FBO
        glBindFramebuffer(GL_FRAMEBUFFER, target_fbo);
        glUseProgram(self.prog_comp);
        glActiveTexture(GL_TEXTURE0);
        glBindTexture(GL_TEXTURE_2D, self.tex_src);
        glActiveTexture(GL_TEXTURE1);
        glBindTexture(
            GL_TEXTURE_2D,
            if has_blur { self.tex_tmp } else { self.tex_src },
        );
        glActiveTexture(GL_TEXTURE2);
        glBindTexture(GL_TEXTURE_2D, self.tex_mask);
        glUniform1i(glGetUniformLocation(self.prog_comp, c"uSrc".as_ptr()), 0);
        glUniform1i(glGetUniformLocation(self.prog_comp, c"uTmp".as_ptr()), 1);
        glUniform1i(glGetUniformLocation(self.prog_comp, c"uMaskTex".as_ptr()), 2);
        glUniform2f(
            glGetUniformLocation(self.prog_comp, c"uRes".as_ptr()),
            w as f32,
            h as f32,
        );
        glUniform1i(
            glGetUniformLocation(self.prog_comp, c"uCount".as_ptr()),
            count as i32,
        );
        glUniform4fv(
            glGetUniformLocation(self.prog_comp, c"uRects".as_ptr()),
            count as i32,
            rects.as_ptr(),
        );
        glUniform4fv(
            glGetUniformLocation(self.prog_comp, c"uParams".as_ptr()),
            count as i32,
            params.as_ptr(),
        );
        glUniform4fv(
            glGetUniformLocation(self.prog_comp, c"uColors".as_ptr()),
            count as i32,
            colors.as_ptr(),
        );
        glDrawArrays(GL_TRIANGLES, 0, 3);

        // Restore clean GL state
        glActiveTexture(GL_TEXTURE2);
        glBindTexture(GL_TEXTURE_2D, 0);
        glActiveTexture(GL_TEXTURE1);
        glBindTexture(GL_TEXTURE_2D, 0);
        glActiveTexture(GL_TEXTURE0);
        glBindTexture(GL_TEXTURE_2D, 0);
        glUseProgram(0);
        glBindVertexArray(0);
        glBindFramebuffer(GL_FRAMEBUFFER, target_fbo);
    }

    unsafe fn destroy(&mut self) {
        if self.prog_hblur != 0 {
            glDeleteProgram(self.prog_hblur);
        }
        if self.prog_comp != 0 {
            glDeleteProgram(self.prog_comp);
        }
        if self.fbo_src != 0 {
            glDeleteFramebuffers(1, &self.fbo_src);
        }
        if self.fbo_tmp != 0 {
            glDeleteFramebuffers(1, &self.fbo_tmp);
        }
        if self.tex_src != 0 {
            glDeleteTextures(1, &self.tex_src);
        }
        if self.tex_tmp != 0 {
            glDeleteTextures(1, &self.tex_tmp);
        }
        if self.tex_mask != 0 {
            glDeleteTextures(1, &self.tex_mask);
        }
        if self.vao != 0 {
            glDeleteVertexArrays(1, &self.vao);
        }
        self.prog_hblur = 0;
        self.prog_comp = 0;
        self.fbo_src = 0;
        self.fbo_tmp = 0;
        self.tex_src = 0;
        self.tex_tmp = 0;
        self.vao = 0;
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGColorSpaceITUR_2100_PQ: *const c_void;
    static kCGColorSpaceITUR_2100_HLG: *const c_void;
    static kCGColorSpaceDisplayP3: *const c_void;
    fn CGColorSpaceCreateWithName(name: *const c_void) -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
}

#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}

extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

static GL_FRAMEWORK_HANDLE: OnceLock<usize> = OnceLock::new();
static ACTIVE_RENDERER: Mutex<Option<Arc<MacRenderState>>> = Mutex::new(None);
static PASSTHROUGH_VIEW_CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
static GL_LAYER_CLASS: OnceLock<&'static AnyClass> = OnceLock::new();

unsafe extern "C" fn get_gl_proc_address(_ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    let handle = *GL_FRAMEWORK_HANDLE.get_or_init(|| {
        let p = c"/System/Library/Frameworks/OpenGL.framework/OpenGL".as_ptr();
        libc::dlopen(p, libc::RTLD_LAZY | libc::RTLD_LOCAL) as usize
    }) as *mut c_void;
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    libc::dlsym(handle, name)
}

pub struct MacRenderState {
    lib: Arc<LibMpv>,
    cgl_pix: usize,
    cgl_ctx: usize,
    is_float_fbo: bool,
    render_ctx: AtomicUsize,
    parent_view: usize,
    webview: usize,
    child_view: usize,
    gl_layer: usize,
    shutting_down: AtomicBool,
    pending_redraw: AtomicBool,
    render_lock: Mutex<()>,
    live_mosaics: Mutex<Vec<LiveMosaicBox>>,
    gl_post: Mutex<Option<GlMosaicPost>>,
}

unsafe impl Send for MacRenderState {}
unsafe impl Sync for MacRenderState {}

extern "C" fn hit_test_passthrough(
    _this: *mut AnyObject,
    _cmd: Sel,
    _point: NSPoint,
) -> *mut AnyObject {
    std::ptr::null_mut()
}

extern "C" fn layer_copy_pixel_format(
    _this: *mut AnyObject,
    _cmd: Sel,
    _mask: u32,
) -> *mut c_void {
    let guard = ACTIVE_RENDERER.lock();
    if let Some(st) = guard.as_ref() {
        if st.cgl_pix != 0 {
            return unsafe { CGLRetainPixelFormat(st.cgl_pix as *mut c_void) };
        }
    }
    std::ptr::null_mut()
}

extern "C" fn layer_copy_cgl_context(
    _this: *mut AnyObject,
    _cmd: Sel,
    _pf: *mut c_void,
) -> *mut c_void {
    let guard = ACTIVE_RENDERER.lock();
    if let Some(st) = guard.as_ref() {
        if st.cgl_ctx != 0 {
            return unsafe { CGLRetainContext(st.cgl_ctx as *mut c_void) };
        }
    }
    std::ptr::null_mut()
}

extern "C" fn layer_can_draw(
    _this: *mut AnyObject,
    _cmd: Sel,
    _ctx: *mut c_void,
    _pf: *mut c_void,
    _t: f64,
    _ts: *const c_void,
) -> Bool {
    let guard = ACTIVE_RENDERER.lock();
    if let Some(st) = guard.as_ref() {
        if !st.shutting_down.load(Ordering::Acquire) && st.render_ctx.load(Ordering::Acquire) != 0 {
            return Bool::YES;
        }
    }
    Bool::NO
}

extern "C" fn layer_draw(
    this: *mut AnyObject,
    _cmd: Sel,
    cgl_ctx: *mut c_void,
    _pf: *mut c_void,
    _t: f64,
    _ts: *const c_void,
) {
    let st = {
        let guard = ACTIVE_RENDERER.lock();
        guard.clone()
    };
    let Some(st) = st else { return };
    if st.shutting_down.load(Ordering::Acquire) {
        return;
    }
    let Some(_rlock) = st.render_lock.try_lock() else {
        return;
    };
    let rctx = st.render_ctx.load(Ordering::Acquire) as MpvRenderContext;
    if rctx.is_null() || cgl_ctx.is_null() {
        return;
    }

    unsafe {
        CGLLockContext(cgl_ctx);
        CGLSetCurrentContext(cgl_ctx);

        let mut fbo: i32 = 0;
        glGetIntegerv(GL_FRAMEBUFFER_BINDING, &mut fbo);

        let bounds: NSRect = msg_send![this, bounds];
        let scale: f64 = msg_send![this, contentsScale];
        let s = if scale > 0.0 { scale } else { 1.0 };
        let bw = (bounds.size.width * s).round() as i32;
        let bh = (bounds.size.height * s).round() as i32;

        let (w, h) = if bw > 1 && bh > 1 {
            (bw, bh)
        } else {
            let mut vp: [i32; 4] = [0; 4];
            glGetIntegerv(GL_VIEWPORT, vp.as_mut_ptr());
            (vp[2].max(1), vp[3].max(1))
        };

        let boxes = st.live_mosaics.lock().clone();
        let use_post = if !boxes.is_empty() && w > 4 && h > 4 {
            let mut post_guard = st.gl_post.lock();
            if post_guard.is_none() {
                *post_guard = Some(GlMosaicPost::init(st.is_float_fbo));
            }
            if let Some(ref mut post) = *post_guard {
                post.ensure_size(w, h, fbo as u32)
            } else {
                false
            }
        } else {
            false
        };

        let render_fbo = if use_post {
            st.gl_post.lock().as_ref().map(|p| p.fbo_src as i32).unwrap_or(fbo)
        } else {
            fbo
        };

        let mut gl_fbo = MpvOpenGLFbo {
            fbo: render_fbo,
            w,
            h,
            internal_format: if st.is_float_fbo { GL_RGBA16F } else { GL_RGBA8 },
        };
        let mut flip_y: c_int = 1;
        let mut block_target: c_int = 0;

        let mut params = [
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_OPENGL_FBO,
                data: (&mut gl_fbo as *mut MpvOpenGLFbo).cast::<c_void>(),
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_FLIP_Y,
                data: (&mut flip_y as *mut c_int).cast::<c_void>(),
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: (&mut block_target as *mut c_int).cast::<c_void>(),
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];

        (st.lib.render_context_render)(rctx, params.as_mut_ptr());

        if use_post {
            if let Some(ref post) = *st.gl_post.lock() {
                post.render_post(fbo as u32, w, h, &boxes);
            }
        }

        glFlush();
        (st.lib.render_context_report_swap)(rctx);

        CGLUnlockContext(cgl_ctx);
    }
}

extern "C" fn main_thread_redraw_trampoline(_ctx: *mut c_void) {
    let st = {
        let guard = ACTIVE_RENDERER.lock();
        guard.clone()
    };
    let Some(st) = st else { return };
    st.pending_redraw.store(false, Ordering::Release);

    if st.shutting_down.load(Ordering::Acquire) {
        return;
    }

    // Never consume MPV_RENDER_UPDATE_FRAME while the host NSView is still hidden or tiny,
    // because macOS Core Animation ignores [layer setNeedsDisplay] on hidden views!
    if st.child_view != 0 {
        unsafe {
            let child = st.child_view as *mut AnyObject;
            let is_hidden: Bool = msg_send![child, isHidden];
            let frame: NSRect = msg_send![child, frame];
            if is_hidden.as_bool() || frame.size.width < 2.0 || frame.size.height < 2.0 {
                return;
            }
        }
    }

    let rctx = st.render_ctx.load(Ordering::Acquire) as MpvRenderContext;
    if rctx.is_null() {
        return;
    }

    let flags = unsafe { (st.lib.render_context_update)(rctx) };
    if (flags & MPV_RENDER_UPDATE_FRAME) != 0 && st.gl_layer != 0 {
        unsafe {
            let layer = st.gl_layer as *mut AnyObject;
            let _: () = msg_send![layer, setNeedsDisplay];
        }
    }
}

extern "C" fn force_redraw_trampoline(_ctx: *mut c_void) {
    let st = {
        let guard = ACTIVE_RENDERER.lock();
        guard.clone()
    };
    let Some(st) = st else { return };
    if st.shutting_down.load(Ordering::Acquire) || st.gl_layer == 0 || st.child_view == 0 {
        return;
    }
    unsafe {
        let child = st.child_view as *mut AnyObject;
        let is_hidden: Bool = msg_send![child, isHidden];
        let frame: NSRect = msg_send![child, frame];
        if is_hidden.as_bool() || frame.size.width < 2.0 || frame.size.height < 2.0 {
            return;
        }
        let rctx = st.render_ctx.load(Ordering::Acquire) as MpvRenderContext;
        if !rctx.is_null() {
            let _ = (st.lib.render_context_update)(rctx);
        }
        let layer = st.gl_layer as *mut AnyObject;
        let _: () = msg_send![child, setNeedsDisplay: Bool::YES];
        let _: () = msg_send![layer, setNeedsDisplay];
    }
}

unsafe extern "C" fn mpv_render_update_cb(_cb_ctx: *mut c_void) {
    let st = {
        let guard = ACTIVE_RENDERER.lock();
        guard.clone()
    };
    let Some(st) = st else { return };
    if st.shutting_down.load(Ordering::Acquire) {
        return;
    }
    // Coalesce rapid frame notifications onto the AppKit main queue
    if !st.pending_redraw.swap(true, Ordering::AcqRel) {
        dispatch_async_f(
            &_dispatch_main_q as *const c_void,
            std::ptr::null_mut(),
            main_thread_redraw_trampoline,
        );
    }
}

fn get_passthrough_view_class() -> &'static AnyClass {
    PASSTHROUGH_VIEW_CLASS.get_or_init(|| {
        if let Some(existing) = AnyClass::get(c"HDRCutMpvPassthroughView") {
            return existing;
        }
        let mut builder = ClassBuilder::new(c"HDRCutMpvPassthroughView", class!(NSView))
            .expect("Failed to create HDRCutMpvPassthroughView");
        unsafe {
            builder.add_method(
                sel!(hitTest:),
                hit_test_passthrough
                    as extern "C" fn(*mut AnyObject, Sel, NSPoint) -> *mut AnyObject,
            );
        }
        builder.register()
    })
}

fn get_gl_layer_class() -> &'static AnyClass {
    GL_LAYER_CLASS.get_or_init(|| {
        if let Some(existing) = AnyClass::get(c"HDRCutOpenGLLayer") {
            return existing;
        }
        let superclass = AnyClass::get(c"CAOpenGLLayer")
            .expect("CAOpenGLLayer class not found in QuartzCore");
        let mut builder = ClassBuilder::new(c"HDRCutOpenGLLayer", superclass)
            .expect("Failed to create HDRCutOpenGLLayer");
        unsafe {
            builder.add_method(
                sel!(copyCGLPixelFormatForDisplayMask:),
                layer_copy_pixel_format as extern "C" fn(*mut AnyObject, Sel, u32) -> *mut c_void,
            );
            builder.add_method(
                sel!(copyCGLContextForPixelFormat:),
                layer_copy_cgl_context
                    as extern "C" fn(*mut AnyObject, Sel, *mut c_void) -> *mut c_void,
            );
            builder.add_method(
                sel!(canDrawInCGLContext:pixelFormat:forLayerTime:displayTime:),
                layer_can_draw
                    as extern "C" fn(
                        *mut AnyObject,
                        Sel,
                        *mut c_void,
                        *mut c_void,
                        f64,
                        *const c_void,
                    ) -> Bool,
            );
            builder.add_method(
                sel!(drawInCGLContext:pixelFormat:forLayerTime:displayTime:),
                layer_draw
                    as extern "C" fn(
                        *mut AnyObject,
                        Sel,
                        *mut c_void,
                        *mut c_void,
                        f64,
                        *const c_void,
                    ),
            );
        }
        builder.register()
    })
}

pub struct MacEmbeddedRenderer {
    state: Arc<MacRenderState>,
}

impl MacEmbeddedRenderer {
    /// Creates an embedded CAOpenGLLayer inside the Tauri window's content NSView
    /// and binds libmpv's OpenGL render context directly to it (16-bit float EDR HDR!).
    /// MUST be called from a background/async thread (dispatches AppKit creation to main thread).
    pub fn create(
        window: &WebviewWindow,
        lib: Arc<LibMpv>,
        mpv_handle: MpvHandle,
    ) -> Result<Self, String> {
        // 1. Choose 64-bit float OpenGL 3.2 Core pixel format for true 10-bit/16-bit EDR HDR
        let mut cgl_pix: *mut c_void = std::ptr::null_mut();
        let mut npix: i32 = 0;
        let mut is_float_fbo = true;

        let float_attribs: [u32; 10] = [
            K_CGL_PFA_OPENGL_PROFILE,
            K_CGL_OGLP_VERSION_3_2_CORE,
            K_CGL_PFA_ACCELERATED,
            K_CGL_PFA_DOUBLE_BUFFER,
            K_CGL_PFA_ALLOW_OFFLINE_RENDERERS,
            K_CGL_PFA_COLOR_FLOAT,
            K_CGL_PFA_COLOR_SIZE,
            64,
            0,
            0,
        ];

        let err = unsafe { CGLChoosePixelFormat(float_attribs.as_ptr(), &mut cgl_pix, &mut npix) };
        if err != 0 || cgl_pix.is_null() {
            is_float_fbo = false;
            let fallback_attribs: [u32; 7] = [
                K_CGL_PFA_OPENGL_PROFILE,
                K_CGL_OGLP_VERSION_3_2_CORE,
                K_CGL_PFA_ACCELERATED,
                K_CGL_PFA_DOUBLE_BUFFER,
                K_CGL_PFA_ALLOW_OFFLINE_RENDERERS,
                0,
                0,
            ];
            let err2 =
                unsafe { CGLChoosePixelFormat(fallback_attribs.as_ptr(), &mut cgl_pix, &mut npix) };
            if err2 != 0 || cgl_pix.is_null() {
                return Err(format!("CGLChoosePixelFormat 失败: {err2}"));
            }
        }

        let mut cgl_ctx: *mut c_void = std::ptr::null_mut();
        let ctx_err = unsafe { CGLCreateContext(cgl_pix, std::ptr::null_mut(), &mut cgl_ctx) };
        if ctx_err != 0 || cgl_ctx.is_null() {
            unsafe { CGLReleasePixelFormat(cgl_pix) };
            return Err(format!("CGLCreateContext 失败: {ctx_err}"));
        }

        // 2. Bind CGL context and initialize libmpv OpenGL Render Context
        let mut rctx: MpvRenderContext = std::ptr::null_mut();
        let create_rc = unsafe {
            CGLLockContext(cgl_ctx);
            CGLSetCurrentContext(cgl_ctx);

            let api_type = c"opengl";
            let mut gl_init = MpvOpenGLInitParams {
                get_proc_address: Some(get_gl_proc_address),
                get_proc_address_ctx: std::ptr::null_mut(),
            };
            let mut params = [
                MpvRenderParam {
                    param_type: MPV_RENDER_PARAM_API_TYPE,
                    data: api_type.as_ptr() as *mut c_void,
                },
                MpvRenderParam {
                    param_type: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                    data: (&mut gl_init as *mut MpvOpenGLInitParams).cast::<c_void>(),
                },
                MpvRenderParam {
                    param_type: MPV_RENDER_PARAM_INVALID,
                    data: std::ptr::null_mut(),
                },
            ];
            let rc = (lib.render_context_create)(&mut rctx, mpv_handle, params.as_mut_ptr());

            CGLSetCurrentContext(std::ptr::null_mut());
            CGLUnlockContext(cgl_ctx);
            rc
        };

        if create_rc < 0 || rctx.is_null() {
            unsafe {
                CGLReleaseContext(cgl_ctx);
                CGLReleasePixelFormat(cgl_pix);
            }
            return Err(format!(
                "mpv_render_context_create 失败: {}",
                lib.err_to_string(create_rc)
            ));
        }

        // 3. Create layer-hosting child NSView + HDRCutOpenGLLayer attached to WKWebView's superview
        let (tx, rx) = std::sync::mpsc::channel::<Result<(usize, usize, usize, usize), String>>();
        let scale = window.scale_factor().unwrap_or(2.0);
        window
            .with_webview(move |webview| {
                let wv_ptr = webview.inner() as *mut AnyObject;
                let res = create_cocoa_layer_view(wv_ptr, scale);
                let _ = tx.send(res);
            })
            .map_err(|e| format!("主线程创建视频层失败: {e}"))?;

        let (parent_view, webview_ptr, child_view, gl_layer) = rx
            .recv()
            .map_err(|_| "创建视频层主线程通道断开".to_string())??;

        let state = Arc::new(MacRenderState {
            lib: lib.clone(),
            cgl_pix: cgl_pix as usize,
            cgl_ctx: cgl_ctx as usize,
            is_float_fbo,
            render_ctx: AtomicUsize::new(rctx as usize),
            parent_view,
            webview: webview_ptr,
            child_view,
            gl_layer,
            shutting_down: AtomicBool::new(false),
            pending_redraw: AtomicBool::new(false),
            render_lock: Mutex::new(()),
            live_mosaics: Mutex::new(Vec::new()),
            gl_post: Mutex::new(None),
        });

        *ACTIVE_RENDERER.lock() = Some(state.clone());

        // 4. Hook libmpv frame-ready update callback
        unsafe {
            (lib.render_context_set_update_callback)(
                rctx,
                Some(mpv_render_update_cb),
                std::ptr::null_mut(),
            );
        }

        Ok(Self { state })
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
        let st = self.state.clone();
        let _ = window.run_on_main_thread(move || {
            if st.shutting_down.load(Ordering::Acquire) {
                return;
            }
            unsafe {
                let parent = st.parent_view as *mut AnyObject;
                let wv = st.webview as *mut AnyObject;
                let child = st.child_view as *mut AnyObject;
                let layer = st.gl_layer as *mut AnyObject;
                if parent.is_null() || wv.is_null() || child.is_null() || layer.is_null() {
                    return;
                }

                if !visible || width < 2.0 || height < 2.0 {
                    let _: () = msg_send![child, setHidden: Bool::YES];
                    return;
                }

                // Anchor directly to the WKWebView frame and CSS viewport_height (`window.innerHeight`).
                // In bottom-up Cocoa coordinates, the bottom of the CSS viewport always aligns with
                // `wv_frame.origin.y`, regardless of macOS titlebar / contentLayoutRect / fullscreen!
                let wv_frame: NSRect = msg_send![wv, frame];
                let ref_height = if viewport_height > 0.0 {
                    viewport_height
                } else {
                    wv_frame.size.height
                };
                let is_flipped: Bool = msg_send![parent, isFlipped];
                let cocoa_x = wv_frame.origin.x + x;
                let cocoa_y = if is_flipped.as_bool() {
                    let top_inset = (wv_frame.size.height - ref_height).max(0.0);
                    wv_frame.origin.y + top_inset + y
                } else {
                    wv_frame.origin.y + (ref_height - y - height)
                };

                let rect = NSRect::new(NSPoint::new(cocoa_x, cocoa_y), NSSize::new(width, height));
                if std::env::var_os("HDRCUT_DEBUG_BOUNDS").is_some() {
                    let parent_bounds: NSRect = msg_send![parent, bounds];
                    let win: *mut AnyObject = msg_send![parent, window];
                    let layout_rect: NSRect = if !win.is_null() {
                        msg_send![win, contentLayoutRect]
                    } else {
                        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0))
                    };
                    eprintln!(
                        "[HDRCUT_BOUNDS] css=({x:.1},{y:.1},{width:.1},{height:.1}) vp_h={viewport_height:.1} | parent_bounds=({:.1},{:.1},{:.1},{:.1}) flipped={} | wv_frame=({:.1},{:.1},{:.1},{:.1}) | layout=({:.1},{:.1},{:.1},{:.1}) => child_rect=({:.1},{:.1},{:.1},{:.1})",
                        parent_bounds.origin.x, parent_bounds.origin.y, parent_bounds.size.width, parent_bounds.size.height,
                        is_flipped.as_bool(),
                        wv_frame.origin.x, wv_frame.origin.y, wv_frame.size.width, wv_frame.size.height,
                        layout_rect.origin.x, layout_rect.origin.y, layout_rect.size.width, layout_rect.size.height,
                        rect.origin.x, rect.origin.y, rect.size.width, rect.size.height
                    );
                }
                let was_hidden: Bool = msg_send![child, isHidden];
                // Disable implicit Core Animation timing so resizing tracks the viewport 1:1 with zero lag,
                // and let `child setFrame:` drive its hosted layer frame (never overwrite layer.frame origin to 0,0!).
                if let Some(catx) = AnyClass::get(c"CATransaction") {
                    let _: () = msg_send![catx, begin];
                    let _: () = msg_send![catx, setDisableActions: Bool::YES];
                }
                if was_hidden.as_bool() {
                    // Re-assert child NSView above WKWebView whenever transitioning from hidden -> visible
                    let _: () = msg_send![parent, addSubview: child, positioned: 1isize, relativeTo: wv];
                }
                let _: () = msg_send![child, setFrame: rect];
                if scale_factor > 0.0 {
                    let _: () = msg_send![layer, setContentsScale: scale_factor];
                }
                let _: () = msg_send![child, setHidden: Bool::NO];
                let _: () = msg_send![child, setNeedsDisplay: Bool::YES];
                let _: () = msg_send![layer, setNeedsDisplay];
                if let Some(catx) = AnyClass::get(c"CATransaction") {
                    let _: () = msg_send![catx, commit];
                }
                // After unhiding, drain any deferred MPV_RENDER_UPDATE_FRAME and guarantee a Core Animation draw pass
                if was_hidden.as_bool() {
                    let rctx = st.render_ctx.load(Ordering::Acquire) as MpvRenderContext;
                    if !rctx.is_null() {
                        let _ = (st.lib.render_context_update)(rctx);
                    }
                    dispatch_async_f(
                        &_dispatch_main_q as *const c_void,
                        std::ptr::null_mut(),
                        force_redraw_trampoline,
                    );
                }
            }
        });
    }

    /// Schedules a safe main-queue redraw of the CAOpenGLLayer (e.g., immediately after file load).
    pub fn request_redraw(&self) {
        if self.state.shutting_down.load(Ordering::Acquire) {
            return;
        }
        unsafe {
            dispatch_async_f(
                &_dispatch_main_q as *const c_void,
                std::ptr::null_mut(),
                force_redraw_trampoline,
            );
        }
    }

    /// Configures macOS Core Animation EDR (Extended Dynamic Range) & ColorSpace
    /// for true HDR10 PQ / HLG passthrough or SDR tone-mapping.
    pub fn set_hdr_mode(&self, window: &WebviewWindow, hdr_kind: Option<&str>, passthrough: bool) {
        let st = self.state.clone();
        let kind = hdr_kind.map(|s| s.to_lowercase());
        let _ = window.run_on_main_thread(move || {
            if st.shutting_down.load(Ordering::Acquire) || st.gl_layer == 0 {
                return;
            }
            unsafe {
                let layer = st.gl_layer as *mut AnyObject;
                let enable_edr = passthrough && kind.is_some();
                let _: () = msg_send![
                    layer,
                    setWantsExtendedDynamicRangeContent: if enable_edr { Bool::YES } else { Bool::NO }
                ];

                let cs_name = if enable_edr {
                    if kind.as_deref().unwrap_or("").contains("hlg") {
                        kCGColorSpaceITUR_2100_HLG
                    } else {
                        kCGColorSpaceITUR_2100_PQ
                    }
                } else {
                    kCGColorSpaceDisplayP3
                };

                let cs = CGColorSpaceCreateWithName(cs_name);
                if !cs.is_null() {
                    let _: () = msg_send![layer, setColorspace: cs];
                    CGColorSpaceRelease(cs);
                }
                let _: () = msg_send![layer, setNeedsDisplay];
            }
        });
    }

    pub fn set_live_mosaics(&self, boxes: Vec<LiveMosaicBox>) {
        let changed = {
            let mut guard = self.state.live_mosaics.lock();
            if *guard == boxes {
                false
            } else {
                *guard = boxes;
                true
            }
        };
        if changed && !self.state.shutting_down.load(Ordering::Acquire) && self.state.gl_layer != 0
        {
            extern "C" fn redraw_layer_cb(ptr: *mut c_void) {
                let layer = ptr as *mut AnyObject;
                if !layer.is_null() {
                    unsafe {
                        let _: () = msg_send![layer, setNeedsDisplay];
                    }
                }
            }
            unsafe {
                dispatch_async_f(
                    &_dispatch_main_q as *const c_void,
                    self.state.gl_layer as *mut c_void,
                    redraw_layer_cb,
                );
            }
        }
    }

    pub fn shutdown(&self) {
        self.state.shutting_down.store(true, Ordering::SeqCst);

        // Detach active global reference first
        {
            let mut active = ACTIVE_RENDERER.lock();
            if active
                .as_ref()
                .map(|a| Arc::ptr_eq(a, &self.state))
                .unwrap_or(false)
            {
                *active = None;
            }
        }

        // Destroy mpv render context safely under GL context lock
        let _rlock = self.state.render_lock.lock();
        let rctx = self.state.render_ctx.swap(0, Ordering::SeqCst) as MpvRenderContext;
        let cgl_ctx = self.state.cgl_ctx as *mut c_void;
        let cgl_pix = self.state.cgl_pix as *mut c_void;

        if !rctx.is_null() {
            unsafe {
                (self.state.lib.render_context_set_update_callback)(rctx, None, std::ptr::null_mut());
                if !cgl_ctx.is_null() {
                    CGLLockContext(cgl_ctx);
                    CGLSetCurrentContext(cgl_ctx);
                    if let Some(ref mut post) = *self.state.gl_post.lock() {
                        post.destroy();
                    }
                    *self.state.gl_post.lock() = None;
                    (self.state.lib.render_context_free)(rctx);
                    CGLSetCurrentContext(std::ptr::null_mut());
                    CGLUnlockContext(cgl_ctx);
                } else {
                    (self.state.lib.render_context_free)(rctx);
                }
            }
        }

        // Remove child NSView asynchronously on the main queue (never blocks!)
        let child_addr = self.state.child_view;
        let layer_addr = self.state.gl_layer;
        if child_addr != 0 {
            extern "C" fn remove_view_cb(ptr: *mut c_void) {
                let packed = unsafe { Box::from_raw(ptr as *mut (usize, usize)) };
                let (child_addr, layer_addr) = *packed;
                unsafe {
                    let child = child_addr as *mut AnyObject;
                    if !child.is_null() {
                        let _: () = msg_send![child, setHidden: Bool::YES];
                        let _: () = msg_send![child, removeFromSuperview];
                        let _: () = msg_send![child, release];
                    }
                    let layer = layer_addr as *mut AnyObject;
                    if !layer.is_null() {
                        let _: () = msg_send![layer, release];
                    }
                }
            }
            let boxed = Box::into_raw(Box::new((child_addr, layer_addr))) as *mut c_void;
            unsafe {
                dispatch_async_f(&_dispatch_main_q as *const c_void, boxed, remove_view_cb);
            }
        }

        unsafe {
            if !cgl_ctx.is_null() {
                CGLReleaseContext(cgl_ctx);
            }
            if !cgl_pix.is_null() {
                CGLReleasePixelFormat(cgl_pix);
            }
        }
    }
}

fn create_cocoa_layer_view(
    wv_ptr: *mut AnyObject,
    scale: f64,
) -> Result<(usize, usize, usize, usize), String> {
    if wv_ptr.is_null() {
        return Err("WKWebView 指针为空".to_string());
    }

    unsafe {
        let parent_ptr: *mut AnyObject = msg_send![wv_ptr, superview];
        if parent_ptr.is_null() {
            return Err("WKWebView superview 为空".to_string());
        }

        let layer_cls = get_gl_layer_class();
        let layer: *mut AnyObject = msg_send![layer_cls, alloc];
        let layer: *mut AnyObject = msg_send![layer, init];
        if layer.is_null() {
            return Err("创建 HDRCutOpenGLLayer 失败".to_string());
        }

        let _: () = msg_send![layer, setAsynchronous: Bool::NO];
        let _: () = msg_send![layer, setOpaque: Bool::YES];
        let _: () = msg_send![layer, setNeedsDisplayOnBoundsChange: Bool::YES];
        let _: () = msg_send![layer, setWantsExtendedDynamicRangeContent: Bool::NO];
        let _: () = msg_send![layer, setContentsScale: scale];

        let view_cls = get_passthrough_view_class();
        let view: *mut AnyObject = msg_send![view_cls, alloc];
        let init_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
        let view: *mut AnyObject = msg_send![view, initWithFrame: init_rect];
        if view.is_null() {
            let _: () = msg_send![layer, release];
            return Err("创建嵌入式 NSView 失败".to_string());
        }

        // Layer-hosting NSView: setLayer BEFORE setWantsLayer:YES
        let _: () = msg_send![view, setLayer: layer];
        let _: () = msg_send![view, setWantsLayer: Bool::YES];
        let _: () = msg_send![view, setHidden: Bool::YES];
        // Add directly above WKWebView inside its exact superview (NSWindowAbove = 1)
        let _: () = msg_send![parent_ptr, addSubview: view, positioned: 1isize, relativeTo: wv_ptr];

        Ok((
            parent_ptr as usize,
            wv_ptr as usize,
            view as usize,
            layer as usize,
        ))
    }
}
