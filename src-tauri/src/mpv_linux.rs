use gtk::prelude::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tauri::WebviewWindow;
use x11rb::connection::Connection;
use x11rb::protocol::shape::{ConnectionExt as ShapeExt, SK, SO};
use x11rb::protocol::xproto::{
    ClipOrdering, ConfigureWindowAux, ConnectionExt, CreateWindowAux, StackMode, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;

/// An input-transparent X11 child that owns the window passed to libmpv.
/// Closing its connection releases the child, including after failed mpv initialization.
pub struct NativeVideoView {
    pub wid: i64,
    connection: RustConnection,
    child: Window,
}

impl NativeVideoView {
    pub fn create(window: &WebviewWindow) -> Result<Self, String> {
        let handle = window.window_handle().map_err(|err| err.to_string())?;
        let parent = match handle.as_raw() {
            RawWindowHandle::Xlib(handle) => handle.window as Window,
            RawWindowHandle::Xcb(handle) => handle.window.get(),
            _ => {
                return Err(
                    "视频预览需要 X11 或 XWayland / Playback requires X11 or XWayland".into(),
                )
            }
        };
        let gtk_window = window.gtk_window().map_err(|err| err.to_string())?;
        let display = gtk_window.display().name();
        Self::create_child(Some(display.as_str()), parent).map_err(|err| {
            format!("无法创建 Linux 视频视图 / Failed to create Linux video view: {err}")
        })
    }

    fn create_child(
        display: Option<&str>,
        parent: Window,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let (connection, screen) = RustConnection::connect(display)?;
        let child = connection.generate_id()?;
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                child,
                parent,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new()
                    .background_pixel(connection.setup().roots[screen].black_pixel),
            )?
            .check()?;
        // Keep GTK/WebKit clickable even after mpv creates its own child window.
        connection
            .shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, child, 0, 0, &[])?
            .check()?;
        Ok(Self {
            wid: i64::from(child),
            connection,
            child,
        })
    }

    pub fn set_bounds(
        &self,
        window: &WebviewWindow,
        webview: &impl IsA<gtk::Widget>,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        scale_factor: f64,
        visible: bool,
    ) {
        let origin = window.gtk_window().ok().and_then(|parent| {
            let scale = f64::from(parent.scale_factor());
            webview
                .translate_coordinates(&parent, 0, 0)
                .map(|(x, y)| (f64::from(x) * scale, f64::from(y) * scale))
        });
        let rect = origin
            .filter(|_| visible && width >= 2.0 && height >= 2.0)
            .map(|(offset_x, offset_y)| {
                ConfigureWindowAux::new()
                    .x((x * scale_factor + offset_x).round() as i32)
                    .y((y * scale_factor + offset_y).round() as i32)
                    .width((width * scale_factor).round().max(1.0) as u32)
                    .height((height * scale_factor).round().max(1.0) as u32)
                    .stack_mode(StackMode::ABOVE)
            });
        if let Err(err) = self.update_child(rect) {
            eprintln!("Failed to update the X11 video view: {err}");
        }
    }

    pub fn hide(&self) {
        if let Err(err) = self.update_child(None) {
            eprintln!("Failed to hide the X11 video view: {err}");
        }
    }

    fn update_child(
        &self,
        rect: Option<ConfigureWindowAux>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(rect) = rect {
            self.connection.configure_window(self.child, &rect)?;
            self.connection.map_window(self.child)?;
        } else {
            self.connection.unmap_window(self.child)?;
        }
        self.connection.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpv_ffi::{LibMpv, MPV_EVENT_END_FILE, MPV_EVENT_PLAYBACK_RESTART};
    use crate::mpv_player::init_mpv_instance_wid;
    use std::time::{Duration, Instant};
    use x11rb::protocol::xproto::{ImageFormat, MapState};

    #[test]
    #[ignore = "requires X11, libmpv, and an HDRCUT_TEST_VIDEO color test pattern"]
    fn linux_embedded_playback() {
        let (connection, screen) = RustConnection::connect(None).unwrap();
        let root = connection.setup().roots[screen].root;
        let view = NativeVideoView::create_child(None, root).unwrap();
        view.update_child(Some(ConfigureWindowAux::new().width(320).height(180)))
            .unwrap();
        let geometry = view
            .connection
            .get_geometry(view.child)
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!((geometry.width, geometry.height), (320, 180));
        let input = view
            .connection
            .shape_get_rectangles(view.child, SK::INPUT)
            .unwrap()
            .reply()
            .unwrap();
        assert!(input.rectangles.is_empty());

        let lib = LibMpv::load().unwrap();
        let handle = init_mpv_instance_wid(&lib, view.wid).unwrap();
        let video = std::env::var("HDRCUT_TEST_VIDEO").unwrap();
        let result = lib.run_command(handle, &["loadfile", &video]).map(|_| {
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut started = false;
            while Instant::now() < deadline {
                let event = unsafe { &*(lib.wait_event)(handle, 0.1) };
                started |= event.event_id == MPV_EVENT_PLAYBACK_RESTART;
                if started
                    && view
                        .connection
                        .get_image(ImageFormat::Z_PIXMAP, view.child, 0, 0, 320, 180, u32::MAX)
                        .ok()
                        .and_then(|request| request.reply().ok())
                        .is_some_and(|image| {
                            image
                                .data
                                .chunks_exact(4)
                                .any(|pixel| pixel[0] != pixel[1] || pixel[1] != pixel[2])
                        })
                {
                    return true;
                }
                if event.event_id == MPV_EVENT_END_FILE {
                    break;
                }
            }
            false
        });
        unsafe { (lib.terminate_destroy)(handle) };
        assert!(result.unwrap(), "mpv did not render into the X11 child");

        view.update_child(None).unwrap();
        let attributes = view
            .connection
            .get_window_attributes(view.child)
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!(attributes.map_state, MapState::UNMAPPED);
    }
}
