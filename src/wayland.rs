use crate::camera::Camera;
use crate::capture::{
    CaptureError, CaptureOptions, CaptureSession, CapturedImage, notify_extension_release_freeze,
};
use crate::config::{Config, CursorShape, format_hex_color};
use crate::flashlight::Flashlight;
use crate::instance::{IpcCommand, SingleInstance};
use crate::renderer::{BorderRenderState, EglPreInit, Renderer};
use anyhow::{Context, Result, anyhow};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::ffi::c_void;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use wayland_client::protocol::{
    wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat,
    wl_surface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1, wp_fractional_scale_v1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

// Linux evdev keycodes (from <linux/input-event-codes.h>)
const KEY_ESC: u32 = 1;
const KEY_0: u32 = 11;
const KEY_MINUS: u32 = 12;
const KEY_EQUAL: u32 = 13;
const KEY_Q: u32 = 16;
const KEY_R: u32 = 19;
const KEY_LEFTCTRL: u32 = 29;
const KEY_F: u32 = 33;
const KEY_N: u32 = 49;
const KEY_M: u32 = 50;
const KEY_KPMINUS: u32 = 74;
const KEY_KPPLUS: u32 = 78;
const KEY_RIGHTCTRL: u32 = 97;
const KEY_UP: u32 = 103;
const KEY_LEFT: u32 = 105;
const KEY_RIGHT: u32 = 106;
const KEY_DOWN: u32 = 108;

const BTN_LEFT: u32 = 0x110;
const BTN_MIDDLE: u32 = 0x112;
const BORDER_PULSE_DURATION: f32 = 0.25;

/// Options passed to the Wayland presentation loop.
#[derive(Debug, Clone)]
pub struct WaylandOptions {
    pub config: Config,
    pub config_path: PathBuf,
    pub custom_shader: Option<PathBuf>,
    pub output_name: Option<String>,
    pub windowed: bool,
    pub border_override: Option<bool>,
    pub verbose: bool,
}

#[derive(Debug, Clone)]
struct OutputInfo {
    wl_output: wl_output::WlOutput,
    global_name: u32,
    name: Option<String>,
    scale_factor: i32,
}

struct AppState {
    compositor: Option<wl_compositor::WlCompositor>,
    xdg_wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    fractional_scale_manager: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    cursor_shape_manager: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
    outputs: Vec<OutputInfo>,

    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    xdg_toplevel: Option<xdg_toplevel::XdgToplevel>,
    viewport: Option<wp_viewport::WpViewport>,
    fractional_scale: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,

    pointer: Option<wl_pointer::WlPointer>,
    cursor_shape_device: Option<wp_cursor_shape_device_v1::WpCursorShapeDeviceV1>,
    keyboard: Option<wl_keyboard::WlKeyboard>,

    logical_width: i32,
    logical_height: i32,
    fractional_scale_120: Option<u32>,
    integer_scale: i32,
    configured: bool,
    pending_resize: bool,
    last_applied_viewport: Option<(i32, i32)>,
    last_applied_buffer_scale: i32,

    mouse_logical: [f64; 2],
    last_pointer_enter_serial: Option<u32>,
    ctrl_left: bool,
    ctrl_right: bool,
    axis_accum: f64,
    filter_override: Option<bool>,
    border_override: Option<bool>,

    camera: Camera,
    flashlight: Flashlight,
    config: Config,
    config_path: PathBuf,
    custom_shader: Option<PathBuf>,
    needs_redraw: bool,
    waiting_frame: bool,
    should_quit: bool,
    reload_shader_requested: bool,
    window_gen: u64,
    start_time: Instant,
    last_update: Instant,
    img_size: [f32; 2],
    verbose: bool,
}

impl AppState {
    fn new(opts: WaylandOptions, img_size: [f32; 2]) -> Self {
        let flashlight = Flashlight::from_config(&opts.config);
        let now = Instant::now();
        Self {
            compositor: None,
            xdg_wm_base: None,
            seat: None,
            viewporter: None,
            fractional_scale_manager: None,
            cursor_shape_manager: None,
            outputs: Vec::new(),
            surface: None,
            xdg_surface: None,
            xdg_toplevel: None,
            viewport: None,
            fractional_scale: None,
            pointer: None,
            cursor_shape_device: None,
            keyboard: None,
            logical_width: 1280,
            logical_height: 720,
            fractional_scale_120: None,
            integer_scale: 1,
            configured: false,
            pending_resize: false,
            last_applied_viewport: None,
            last_applied_buffer_scale: 1,
            mouse_logical: [640.0, 360.0],
            last_pointer_enter_serial: None,
            ctrl_left: false,
            ctrl_right: false,
            axis_accum: 0.0,
            filter_override: None,
            border_override: opts.border_override,
            camera: Camera::new(),
            flashlight,
            config: opts.config,
            config_path: opts.config_path,
            custom_shader: opts.custom_shader,
            needs_redraw: true,
            waiting_frame: false,
            should_quit: false,
            reload_shader_requested: false,
            window_gen: 0,
            start_time: now,
            last_update: now,
            img_size,
            verbose: opts.verbose,
        }
    }

    fn reset_for_new_window(&mut self, img_size: [f32; 2]) {
        let now = Instant::now();
        self.camera.reset();
        self.flashlight = Flashlight::from_config(&self.config);
        self.filter_override = None;
        self.ctrl_left = false;
        self.ctrl_right = false;
        self.axis_accum = 0.0;
        self.configured = false;
        self.pending_resize = false;
        self.waiting_frame = false;
        self.last_applied_viewport = None;
        self.last_applied_buffer_scale = 1;
        self.fractional_scale_120 = None;
        self.should_quit = false;
        self.reload_shader_requested = false;
        self.last_pointer_enter_serial = None;
        self.window_gen = self.window_gen.wrapping_add(1);
        self.start_time = now;
        self.last_update = now;
        self.img_size = img_size;
        self.needs_redraw = true;
    }

    fn ctrl_held(&self) -> bool {
        self.ctrl_left || self.ctrl_right
    }

    fn scale_factor(&self) -> f64 {
        if self.viewport.is_some()
            && let Some(s120) = self.fractional_scale_120
            && s120 > 0
        {
            return s120 as f64 / 120.0;
        }
        self.integer_scale.max(1) as f64
    }

    fn physical_size(&self) -> (i32, i32) {
        let scale = self.scale_factor();
        let w = ((self.logical_width.max(1) as f64) * scale).round() as i32;
        let h = ((self.logical_height.max(1) as f64) * scale).round() as i32;
        (w.max(1), h.max(1))
    }

    fn physical_size_f32(&self) -> [f32; 2] {
        let (w, h) = self.physical_size();
        [w as f32, h as f32]
    }

    fn mouse_physical(&self) -> [f32; 2] {
        let scale = self.scale_factor();
        [
            (self.mouse_logical[0] * scale) as f32,
            (self.mouse_logical[1] * scale) as f32,
        ]
    }

    fn sync_surface_scaling(&mut self) {
        let Some(surface) = self.surface.as_ref() else {
            return;
        };
        if let Some(viewport) = self.viewport.as_ref()
            && self.fractional_scale_120.is_some()
        {
            if self.last_applied_buffer_scale != 1 {
                surface.set_buffer_scale(1);
                self.last_applied_buffer_scale = 1;
            }
            let target = (self.logical_width.max(1), self.logical_height.max(1));
            if self.last_applied_viewport != Some(target) {
                viewport.set_destination(target.0, target.1);
                self.last_applied_viewport = Some(target);
            }
        } else {
            let scale = self.integer_scale.max(1);
            if self.last_applied_buffer_scale != scale {
                surface.set_buffer_scale(scale);
                self.last_applied_buffer_scale = scale;
            }
        }
    }

    fn set_cursor_shape(&self, shape: wp_cursor_shape_device_v1::Shape, serial: u32) {
        if let Some(dev) = self.cursor_shape_device.as_ref() {
            dev.set_shape(serial, shape);
        }
    }

    fn idle_cursor_shape(&self) -> wp_cursor_shape_device_v1::Shape {
        match self.config.cursor_shape {
            CursorShape::ZoomIn => wp_cursor_shape_device_v1::Shape::ZoomIn,
            CursorShape::Grab => wp_cursor_shape_device_v1::Shape::Grab,
            CursorShape::Crosshair => wp_cursor_shape_device_v1::Shape::Crosshair,
            CursorShape::Default => wp_cursor_shape_device_v1::Shape::Default,
        }
    }

    fn border_enabled(&self) -> bool {
        self.border_override.unwrap_or(self.config.border)
    }

    fn border_pulse(&self, now: Instant) -> f32 {
        if !self.border_enabled() || !self.config.border_pulse {
            return 0.0;
        }
        let elapsed = now.duration_since(self.start_time).as_secs_f32();
        if elapsed < BORDER_PULSE_DURATION {
            let t = 1.0 - (elapsed / BORDER_PULSE_DURATION).clamp(0.0, 1.0);
            t * t
        } else {
            0.0
        }
    }

    fn is_border_pulsing(&self, now: Instant) -> bool {
        self.border_enabled()
            && self.config.border_pulse
            && now.duration_since(self.start_time).as_secs_f32() < BORDER_PULSE_DURATION
    }

    fn reload_config(&mut self) {
        match Config::load_or_default(Some(&self.config_path)) {
            Ok((new_cfg, _)) => {
                self.config = new_cfg;
                if !self.camera.dragging
                    && let Some(serial) = self.last_pointer_enter_serial
                {
                    self.set_cursor_shape(self.idle_cursor_shape(), serial);
                }
                self.needs_redraw = true;
                if self.verbose {
                    eprintln!("Reloaded config from {}", self.config_path.display());
                }
            }
            Err(_) if !self.config_path.exists() => {
                self.config = Config::default();
                if !self.camera.dragging
                    && let Some(serial) = self.last_pointer_enter_serial
                {
                    self.set_cursor_shape(self.idle_cursor_shape(), serial);
                }
                self.needs_redraw = true;
                eprintln!(
                    "Config file `{}` does not exist; reverted to defaults",
                    self.config_path.display()
                );
            }
            Err(err) => {
                eprintln!("Failed to reload config: {err:#}");
            }
        }
    }
}

delegate_noop!(AppState: ignore wl_compositor::WlCompositor);
delegate_noop!(AppState: ignore wp_viewporter::WpViewporter);
delegate_noop!(AppState: ignore wp_viewport::WpViewport);
delegate_noop!(AppState: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(AppState: ignore wp_cursor_shape_manager_v1::WpCursorShapeManagerV1);
delegate_noop!(AppState: ignore wp_cursor_shape_device_v1::WpCursorShapeDeviceV1);

impl Dispatch<wl_registry::WlRegistry, ()> for AppState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_compositor" => {
                    state.compositor =
                        Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                            name,
                            version.min(6),
                            qh,
                            (),
                        ));
                }
                "xdg_wm_base" => {
                    state.xdg_wm_base =
                        Some(registry.bind::<xdg_wm_base::XdgWmBase, _, _>(
                            name,
                            version.min(5),
                            qh,
                            (),
                        ));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind::<wl_seat::WlSeat, _, _>(
                        name,
                        version.min(8),
                        qh,
                        (),
                    ));
                }
                "wp_viewporter" => {
                    state.viewporter = Some(registry.bind::<wp_viewporter::WpViewporter, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "wp_fractional_scale_manager_v1" => {
                    state.fractional_scale_manager = Some(
                        registry.bind::<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ),
                    );
                }
                "wp_cursor_shape_manager_v1" => {
                    state.cursor_shape_manager = Some(
                        registry.bind::<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ),
                    );
                }
                "wl_output" => {
                    let output = registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        name,
                    );
                    state.outputs.push(OutputInfo {
                        wl_output: output,
                        global_name: name,
                        name: None,
                        scale_factor: 1,
                    });
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                state.outputs.retain(|o| o.global_name != name);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for AppState {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        global_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(info) = state
            .outputs
            .iter_mut()
            .find(|o| o.global_name == *global_name)
        {
            match event {
                wl_output::Event::Name { name } => info.name = Some(name),
                wl_output::Event::Scale { factor } => info.scale_factor = factor.max(1),
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for AppState {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for AppState {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            state.configured = true;
            state.pending_resize = true;
            state.needs_redraw = true;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if width > 0 && height > 0 {
                    state.logical_width = width;
                    state.logical_height = height;
                    state.pending_resize = true;
                    state.needs_redraw = true;
                }
            }
            xdg_toplevel::Event::Close => {
                state.should_quit = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_surface::Event::PreferredBufferScale { factor } => {
                state.integer_scale = factor.max(1);
                state.pending_resize = true;
                state.needs_redraw = true;
            }
            wl_surface::Event::Enter { output } => {
                if let Some(info) = state.outputs.iter().find(|o| o.wl_output == output)
                    && state.integer_scale != info.scale_factor
                    && state.fractional_scale_120.is_none()
                {
                    state.integer_scale = info.scale_factor.max(1);
                    state.pending_resize = true;
                    state.needs_redraw = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && scale > 0
        {
            state.fractional_scale_120 = Some(scale);
            state.pending_resize = true;
            state.needs_redraw = true;
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for AppState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                let ptr = seat.get_pointer(qh, ());
                if let Some(mgr) = state.cursor_shape_manager.as_ref() {
                    state.cursor_shape_device = Some(mgr.get_pointer(&ptr, qh, ()));
                }
                state.pointer = Some(ptr);
            } else if !caps.contains(wl_seat::Capability::Pointer) {
                if let Some(dev) = state.cursor_shape_device.take() {
                    dev.destroy();
                }
                if let Some(ptr) = state.pointer.take() {
                    ptr.release();
                }
            }

            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            } else if !caps.contains(wl_seat::Capability::Keyboard)
                && let Some(kb) = state.keyboard.take()
            {
                kb.release();
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface_x,
                surface_y,
                ..
            } => {
                state.mouse_logical = [surface_x, surface_y];
                state.last_pointer_enter_serial = Some(serial);
                if state.cursor_shape_device.is_none()
                    && let (Some(mgr), Some(ptr)) = (&state.cursor_shape_manager, &state.pointer)
                {
                    state.cursor_shape_device = Some(mgr.get_pointer(ptr, qh, ()));
                }
                let shape = if state.camera.dragging {
                    wp_cursor_shape_device_v1::Shape::Grabbing
                } else {
                    state.idle_cursor_shape()
                };
                state.set_cursor_shape(shape, serial);
                if state.flashlight.enabled {
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.mouse_logical = [surface_x, surface_y];
                if state.camera.dragging {
                    let pos = state.mouse_physical();
                    let win = state.physical_size_f32();
                    let img = state.img_size;
                    state.camera.drag_to(pos, Instant::now(), win, img);
                    state.needs_redraw = true;
                } else if state.flashlight.enabled || state.flashlight.shadow > 0.001 {
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Button {
                serial,
                button,
                state: WEnum::Value(btn_state),
                ..
            } => match (button, btn_state) {
                (BTN_LEFT, wl_pointer::ButtonState::Pressed) => {
                    let pos = state.mouse_physical();
                    state.camera.start_drag(pos, Instant::now());
                    state.set_cursor_shape(wp_cursor_shape_device_v1::Shape::Grabbing, serial);
                }
                (BTN_LEFT, wl_pointer::ButtonState::Released) => {
                    state.camera.end_drag(Instant::now());
                    state.set_cursor_shape(state.idle_cursor_shape(), serial);
                    state.needs_redraw = true;
                }
                (BTN_MIDDLE, wl_pointer::ButtonState::Pressed) => {
                    state.camera.reset();
                    state.needs_redraw = true;
                }
                _ => {}
            },
            wl_pointer::Event::Axis {
                axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
                value,
                ..
            } => {
                state.axis_accum += value;
            }
            wl_pointer::Event::Frame if state.axis_accum.abs() > 0.0 => {
                let steps = -(state.axis_accum / 15.0) as f32;
                if state.ctrl_held() {
                    state.flashlight.adjust_radius(steps, &state.config);
                } else {
                    let pivot = state.mouse_physical();
                    state.camera.zoom_impulse(steps, pivot, &state.config);
                }
                state.axis_accum = 0.0;
                state.needs_redraw = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Leave { .. } => {
                state.ctrl_left = false;
                state.ctrl_right = false;
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(key_state),
                ..
            } => {
                let pressed = key_state == wl_keyboard::KeyState::Pressed;
                match key {
                    KEY_LEFTCTRL => {
                        state.ctrl_left = pressed;
                        return;
                    }
                    KEY_RIGHTCTRL => {
                        state.ctrl_right = pressed;
                        return;
                    }
                    _ => {}
                }

                if !pressed {
                    return;
                }

                let pivot = state.mouse_physical();
                let win = state.physical_size_f32();
                let img = state.img_size;

                match key {
                    KEY_ESC | KEY_Q => {
                        state.should_quit = true;
                    }
                    KEY_0 => {
                        state.camera.reset();
                        state.flashlight.reset(&state.config);
                        state.needs_redraw = true;
                    }
                    KEY_F => {
                        state.flashlight.toggle();
                        state.needs_redraw = true;
                    }
                    KEY_M => {
                        state.camera.toggle_mirror();
                        state.needs_redraw = true;
                    }
                    KEY_N => {
                        state.filter_override = match state.filter_override {
                            None => Some(true),
                            Some(true) => Some(false),
                            Some(false) => None,
                        };
                        state.needs_redraw = true;
                    }
                    KEY_R => {
                        if state.ctrl_held() {
                            state.reload_shader_requested = true;
                        } else {
                            state.reload_config();
                        }
                        state.needs_redraw = true;
                    }
                    KEY_EQUAL | KEY_KPPLUS => {
                        if state.ctrl_held() {
                            state.flashlight.adjust_radius(1.0, &state.config);
                        } else {
                            state.camera.zoom_impulse(1.0, pivot, &state.config);
                        }
                        state.needs_redraw = true;
                    }
                    KEY_MINUS | KEY_KPMINUS => {
                        if state.ctrl_held() {
                            state.flashlight.adjust_radius(-1.0, &state.config);
                        } else {
                            state.camera.zoom_impulse(-1.0, pivot, &state.config);
                        }
                        state.needs_redraw = true;
                    }
                    KEY_UP => {
                        state.camera.pan_impulse(0.0, -1.0, win, img);
                        state.needs_redraw = true;
                    }
                    KEY_DOWN => {
                        state.camera.pan_impulse(0.0, 1.0, win, img);
                        state.needs_redraw = true;
                    }
                    KEY_LEFT => {
                        state.camera.pan_impulse(-1.0, 0.0, win, img);
                        state.needs_redraw = true;
                    }
                    KEY_RIGHT => {
                        state.camera.pan_impulse(1.0, 0.0, win, img);
                        state.needs_redraw = true;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, u64> for AppState {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        window_gen: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            if *window_gen != state.window_gen || state.surface.is_none() {
                return;
            }
            state.waiting_frame = false;
            if state.camera.is_animating()
                || state.flashlight.is_animating(&state.config)
                || state.is_border_pulsing(Instant::now())
            {
                state.needs_redraw = true;
            }
        }
    }
}

/// Wayland and capture CLI overrides that remain active across config reloads in daemon mode.
#[derive(Debug, Clone, Copy, Default)]
pub struct DaemonCliOverrides {
    pub flash: Option<bool>,
    pub window_animation: Option<bool>,
    pub border: Option<bool>,
}

/// Pre-initialized Wayland connection, globals, and EGL context ready for immediate presentation.
pub struct WaylandSession {
    conn: Connection,
    event_queue: wayland_client::EventQueue<AppState>,
    state: AppState,
    opts: WaylandOptions,
    egl_preinit: EglPreInit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveExitReason {
    UserQuit,
    ToggleOff,
    QuitDaemon,
    Disconnected,
}

fn create_and_configure_window(
    conn: &Connection,
    event_queue: &mut wayland_client::EventQueue<AppState>,
    state: &mut AppState,
    opts: &WaylandOptions,
    image: &CapturedImage,
) -> Result<Option<wl_surface::WlSurface>> {
    let qh = event_queue.handle();
    state.reset_for_new_window([image.width as f32, image.height as f32]);

    let compositor = state
        .compositor
        .clone()
        .ok_or_else(|| anyhow!("Wayland compositor does not advertise wl_compositor"))?;
    let wm_base = state
        .xdg_wm_base
        .clone()
        .ok_or_else(|| anyhow!("Wayland compositor does not advertise xdg_wm_base"))?;

    let surface = compositor.create_surface(&qh, ());
    if let Some(vp) = state.viewporter.as_ref() {
        state.viewport = Some(vp.get_viewport(&surface, &qh, ()));
    }
    if let Some(fs_mgr) = state.fractional_scale_manager.as_ref() {
        state.fractional_scale = Some(fs_mgr.get_fractional_scale(&surface, &qh, ()));
    }

    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let xdg_toplevel = xdg_surface.get_toplevel(&qh, ());
    xdg_toplevel.set_title("goomer".to_string());
    xdg_toplevel.set_app_id("goomer".to_string());

    if !opts.windowed {
        let target_output = opts.output_name.as_deref().and_then(|wanted| {
            state
                .outputs
                .iter()
                .find(|o| o.name.as_deref() == Some(wanted))
                .map(|o| &o.wl_output)
        });
        if let Some(wanted) = opts.output_name.as_deref()
            && target_output.is_none()
            && opts.verbose
        {
            eprintln!("Requested output `{wanted}` not found; using compositor default output");
        }
        xdg_toplevel.set_fullscreen(target_output);
    }

    state.surface = Some(surface.clone());
    state.xdg_surface = Some(xdg_surface);
    state.xdg_toplevel = Some(xdg_toplevel);

    surface.commit();
    conn.flush().context("Wayland connection flush failed")?;
    while !state.configured && !state.should_quit {
        event_queue
            .blocking_dispatch(state)
            .context("Wayland configure dispatch failed")?;
    }
    if state.should_quit {
        return Ok(None);
    }

    state.sync_surface_scaling();
    Ok(Some(surface))
}

fn destroy_window_objects(
    conn: &Connection,
    event_queue: &mut wayland_client::EventQueue<AppState>,
    state: &mut AppState,
) {
    if let Some(toplevel) = state.xdg_toplevel.take() {
        toplevel.destroy();
    }
    if let Some(xdg_surface) = state.xdg_surface.take() {
        xdg_surface.destroy();
    }
    if let Some(fs) = state.fractional_scale.take() {
        fs.destroy();
    }
    if let Some(vp) = state.viewport.take() {
        vp.destroy();
    }
    if let Some(surface) = state.surface.take() {
        surface.destroy();
    }
    state.configured = false;
    state.waiting_frame = false;
    state.pending_resize = false;
    state.last_applied_viewport = None;
    state.last_applied_buffer_scale = 1;
    let _ = conn.flush();
    let _ = event_queue.dispatch_pending(state);
}

fn run_active_loop(
    conn: &Connection,
    event_queue: &mut wayland_client::EventQueue<AppState>,
    state: &mut AppState,
    surface: &wl_surface::WlSurface,
    renderer: &mut Renderer,
    instance: Option<&SingleInstance>,
    mut capture_session: Option<&mut CaptureSession>,
) -> Result<ActiveExitReason> {
    let qh = event_queue.handle();

    // Center the cursor reference before pointer motion arrives.
    state.mouse_logical = [
        state.logical_width as f64 * 0.5,
        state.logical_height as f64 * 0.5,
    ];
    state.start_time = Instant::now();
    state.last_update = state.start_time;
    state.pending_resize = false;
    state.needs_redraw = true;
    let mut released_freeze = false;

    while !state.should_quit {
        event_queue
            .dispatch_pending(state)
            .context("Wayland dispatch_pending failed")?;
        if state.should_quit {
            return Ok(ActiveExitReason::UserQuit);
        }

        let now = Instant::now();
        let dt = now.duration_since(state.last_update).as_secs_f32();
        state.last_update = now;

        let win_f32 = state.physical_size_f32();
        state
            .camera
            .update(dt, win_f32, state.img_size, &state.config);
        state.flashlight.update(dt, &state.config);

        let animating = state.camera.is_animating()
            || state.flashlight.is_animating(&state.config)
            || state.is_border_pulsing(now);

        if state.reload_shader_requested {
            state.reload_shader_requested = false;
            match renderer.reload_shader(state.custom_shader.as_deref()) {
                Ok(()) => {
                    if state.verbose {
                        eprintln!("Reloaded shader successfully");
                    }
                    state.needs_redraw = true;
                }
                Err(err) => {
                    eprintln!("Shader reload error (keeping active shader): {err:#}");
                }
            }
        }

        if state.pending_resize {
            state.sync_surface_scaling();
            let (pw, ph) = state.physical_size();
            renderer.resize(pw, ph);
            state.pending_resize = false;
            state.needs_redraw = true;
        }

        if !state.waiting_frame && (state.needs_redraw || animating) {
            surface.frame(&qh, state.window_gen);
            state.waiting_frame = true;

            let mouse_px = state.mouse_physical();
            let scale_f32 = state.scale_factor() as f32;
            let elapsed = now.duration_since(state.start_time).as_secs_f32();
            let border = BorderRenderState::from_config(
                &state.config,
                state.border_enabled(),
                scale_f32,
                state.border_pulse(now),
            );
            renderer.render(
                &state.camera,
                &state.flashlight,
                mouse_px,
                scale_f32,
                &state.config,
                state.filter_override,
                border,
                elapsed,
            )?;
            state.needs_redraw = false;
        }

        conn.flush().context("Wayland connection flush failed")?;
        if !released_freeze {
            released_freeze = true;
            notify_extension_release_freeze(capture_session.as_deref_mut(), state.verbose);
        }

        if let Some(inst) = instance {
            for cmd in inst.poll_commands() {
                match cmd {
                    IpcCommand::Toggle => return Ok(ActiveExitReason::ToggleOff),
                    IpcCommand::QuitDaemon => return Ok(ActiveExitReason::QuitDaemon),
                    IpcCommand::Ping => {}
                }
            }
        }

        let Some(read_guard) = event_queue.prepare_read() else {
            continue;
        };

        let wl_fd = read_guard.connection_fd();
        let ipc_fd = instance.map(|i| i.as_fd());
        let mut poll_fds = Vec::with_capacity(2);
        poll_fds.push(PollFd::new(&wl_fd, PollFlags::IN));
        if let Some(ref fd) = ipc_fd {
            poll_fds.push(PollFd::new(fd, PollFlags::IN));
        }

        let timeout = if state.waiting_frame || animating {
            Some(Timespec {
                tv_sec: 0,
                tv_nsec: Duration::from_millis(16).as_nanos() as _,
            })
        } else {
            None
        };

        match poll(&mut poll_fds, timeout.as_ref()) {
            Ok(n) if n > 0 => {
                let wl_revents = poll_fds[0].revents();
                let ipc_ready = poll_fds
                    .get(1)
                    .is_some_and(|p| p.revents().contains(PollFlags::IN));

                if wl_revents.contains(PollFlags::IN) {
                    read_guard
                        .read()
                        .context("Wayland socket read failed")?;
                } else {
                    drop(read_guard);
                    if wl_revents.intersects(PollFlags::ERR | PollFlags::HUP) {
                        return Ok(ActiveExitReason::Disconnected);
                    }
                }

                if ipc_ready && let Some(inst) = instance {
                    for cmd in inst.poll_commands() {
                        match cmd {
                            IpcCommand::Toggle => return Ok(ActiveExitReason::ToggleOff),
                            IpcCommand::QuitDaemon => return Ok(ActiveExitReason::QuitDaemon),
                            IpcCommand::Ping => {}
                        }
                    }
                }
            }
            Ok(_) => {
                drop(read_guard);
                if state.waiting_frame && animating {
                    // Safety fallback if compositor skipped a frame callback while occluded.
                    state.waiting_frame = false;
                }
            }
            Err(rustix::io::Errno::INTR) => {
                drop(read_guard);
            }
            Err(err) => {
                drop(read_guard);
                return Err(err).context("poll on Wayland display fd failed");
            }
        }
    }

    Ok(ActiveExitReason::UserQuit)
}

impl WaylandSession {
    /// Connects to Wayland, discovers globals/outputs, and pre-initializes EGL + shaders
    /// without creating or mapping any window surface yet.
    pub fn preinit(opts: WaylandOptions) -> Result<Self> {
        let conn = Connection::connect_to_env()
            .context("failed to connect to Wayland display (is WAYLAND_DISPLAY set?)")?;
        let mut event_queue = conn.new_event_queue::<AppState>();
        let qh = event_queue.handle();

        let mut state = AppState::new(opts.clone(), [1.0, 1.0]);
        let display = conn.display();
        display.get_registry(&qh, ());

        // Two roundtrips: first discovers globals, second receives output names/scales & seat caps.
        event_queue
            .roundtrip(&mut state)
            .context("initial Wayland registry roundtrip failed")?;
        event_queue
            .roundtrip(&mut state)
            .context("secondary Wayland globals roundtrip failed")?;

        if state.compositor.is_none() {
            return Err(anyhow!("Wayland compositor does not advertise wl_compositor"));
        }
        if state.xdg_wm_base.is_none() {
            return Err(anyhow!("Wayland compositor does not advertise xdg_wm_base"));
        }

        let wl_display_ptr = conn.backend().display_ptr() as *mut c_void;
        let egl_preinit = EglPreInit::new(wl_display_ptr, opts.custom_shader.as_deref())?;

        Ok(Self {
            conn,
            event_queue,
            state,
            opts,
            egl_preinit,
        })
    }

    /// Creates the fullscreen/windowed Wayland surface, uploads the captured image, and runs the event loop.
    pub fn run(self, image: CapturedImage, instance: Option<SingleInstance>) -> Result<()> {
        let Self {
            conn,
            mut event_queue,
            mut state,
            opts,
            egl_preinit,
        } = self;

        let Some(surface) =
            create_and_configure_window(&conn, &mut event_queue, &mut state, &opts, &image)?
        else {
            notify_extension_release_freeze(None, state.verbose);
            return Ok(());
        };

        let (init_w, init_h) = state.physical_size();
        let wl_surface_ptr = surface.id().as_ptr();
        let mut renderer =
            Renderer::from_preinit(egl_preinit, wl_surface_ptr, init_w, init_h, &image)?;

        let _ = run_active_loop(
            &conn,
            &mut event_queue,
            &mut state,
            &surface,
            &mut renderer,
            instance.as_ref(),
            None,
        )?;
        Ok(())
    }

    /// Runs a pre-warmed background daemon loop waiting on the IPC socket for instant toggle activation.
    pub fn run_daemon(
        self,
        instance: SingleInstance,
        mut capture_session: CaptureSession,
        mut capture_opts: CaptureOptions,
        cli_overrides: DaemonCliOverrides,
    ) -> Result<()> {
        let Self {
            conn,
            mut event_queue,
            mut state,
            opts,
            egl_preinit,
        } = self;

        let mut renderer = Renderer::from_preinit_detached(egl_preinit);
        if state.verbose {
            eprintln!(
                "goomer daemon ready (listening on {})",
                SingleInstance::socket_path().display()
            );
        }

        loop {
            event_queue
                .dispatch_pending(&mut state)
                .context("Wayland dispatch_pending failed in daemon idle loop")?;
            conn.flush().context("Wayland connection flush failed")?;

            let mut activate = false;
            let mut exit_daemon = false;
            for cmd in instance.poll_commands() {
                match cmd {
                    IpcCommand::Toggle => activate = true,
                    IpcCommand::QuitDaemon => exit_daemon = true,
                    IpcCommand::Ping => {}
                }
            }
            if exit_daemon {
                break;
            }

            if !activate {
                let Some(read_guard) = event_queue.prepare_read() else {
                    continue;
                };
                let wl_fd = read_guard.connection_fd();
                let ipc_fd = instance.as_fd();
                let mut poll_fds = [
                    PollFd::new(&wl_fd, PollFlags::IN),
                    PollFd::new(&ipc_fd, PollFlags::IN),
                ];

                match poll(&mut poll_fds, None) {
                    Ok(_) => {
                        let wl_revents = poll_fds[0].revents();
                        let ipc_ready = poll_fds[1].revents().contains(PollFlags::IN);
                        if wl_revents.contains(PollFlags::IN) {
                            read_guard
                                .read()
                                .context("Wayland socket read failed in daemon idle loop")?;
                        } else {
                            drop(read_guard);
                            if wl_revents.intersects(PollFlags::ERR | PollFlags::HUP) {
                                break;
                            }
                        }

                        if ipc_ready {
                            for cmd in instance.poll_commands() {
                                match cmd {
                                    IpcCommand::Toggle => activate = true,
                                    IpcCommand::QuitDaemon => exit_daemon = true,
                                    IpcCommand::Ping => {}
                                }
                            }
                        }
                    }
                    Err(rustix::io::Errno::INTR) => {
                        drop(read_guard);
                    }
                    Err(err) => {
                        drop(read_guard);
                        return Err(err).context("poll in daemon idle loop failed");
                    }
                }
                if exit_daemon {
                    break;
                }
                if !activate {
                    continue;
                }
            }

            // Refresh configuration before each capture so edits apply immediately in daemon mode.
            if state.config_path.exists() {
                match Config::load_or_default(Some(&state.config_path)) {
                    Ok((new_cfg, _)) => state.config = new_cfg,
                    Err(err) => {
                        eprintln!(
                            "Warning: failed to reload config `{}`: {err:#}",
                            state.config_path.display()
                        );
                    }
                }
            }
            capture_opts.capture_flash = cli_overrides
                .flash
                .unwrap_or(state.config.capture_flash);
            capture_opts.window_animation = cli_overrides
                .window_animation
                .unwrap_or(state.config.window_animation);
            capture_opts.border_enabled = cli_overrides.border.unwrap_or(state.config.border);
            capture_opts.cursor_shape = state.config.cursor_shape.as_str().to_string();
            capture_opts.border_color_hex = format_hex_color(state.config.border_color);
            capture_opts.border_width = state.config.border_width;
            capture_opts.border_alpha = state.config.border_alpha;

            let t_cap = Instant::now();
            let image = match capture_session.capture_screen(&capture_opts) {
                Ok(img) => img,
                Err(CaptureError::Cancelled) => {
                    notify_extension_release_freeze(Some(&mut capture_session), state.verbose);
                    continue;
                }
                Err(err) => {
                    notify_extension_release_freeze(Some(&mut capture_session), state.verbose);
                    eprintln!("goomer daemon capture error: {err:#}");
                    continue;
                }
            };
            let cap_elapsed = t_cap.elapsed();

            let mut aborted_during_capture = false;
            let mut quit_during_capture = false;
            for cmd in instance.poll_commands() {
                match cmd {
                    IpcCommand::Toggle => aborted_during_capture = true,
                    IpcCommand::QuitDaemon => quit_during_capture = true,
                    IpcCommand::Ping => {}
                }
            }
            if quit_during_capture {
                notify_extension_release_freeze(Some(&mut capture_session), state.verbose);
                break;
            }
            if aborted_during_capture {
                notify_extension_release_freeze(Some(&mut capture_session), state.verbose);
                continue;
            }

            let t_win = Instant::now();
            let Some(surface) = create_and_configure_window(
                &conn,
                &mut event_queue,
                &mut state,
                &opts,
                &image,
            )?
            else {
                destroy_window_objects(&conn, &mut event_queue, &mut state);
                notify_extension_release_freeze(Some(&mut capture_session), state.verbose);
                continue;
            };

            let (init_w, init_h) = state.physical_size();
            let wl_surface_ptr = surface.id().as_ptr();
            if let Err(err) = renderer.attach_surface(wl_surface_ptr, init_w, init_h, &image) {
                destroy_window_objects(&conn, &mut event_queue, &mut state);
                notify_extension_release_freeze(Some(&mut capture_session), state.verbose);
                return Err(err);
            }

            if state.verbose {
                eprintln!(
                    "Daemon presented {}x{} ([daemon timing] capture={:.1}ms, window_ready={:.1}ms)",
                    image.width,
                    image.height,
                    cap_elapsed.as_secs_f64() * 1000.0,
                    t_win.elapsed().as_secs_f64() * 1000.0,
                );
            }

            let exit_reason = run_active_loop(
                &conn,
                &mut event_queue,
                &mut state,
                &surface,
                &mut renderer,
                Some(&instance),
                Some(&mut capture_session),
            )?;

            renderer.detach_surface();
            destroy_window_objects(&conn, &mut event_queue, &mut state);

            match exit_reason {
                ActiveExitReason::QuitDaemon | ActiveExitReason::Disconnected => break,
                ActiveExitReason::UserQuit | ActiveExitReason::ToggleOff => {}
            }
        }

        Ok(())
    }
}
