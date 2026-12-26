// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // The GTK webview uses X11, including under XWayland. Its DMA-BUF
    // renderer can produce a blank editor on software or virtual displays.
    // Set the default before GTK starts threads. mpv uses its own OpenGL context.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    hdrcut_lib::run()
}
