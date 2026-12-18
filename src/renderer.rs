use crate::camera::Camera;
use crate::capture::CapturedImage;
use crate::config::Config;
use crate::flashlight::Flashlight;
use crate::shaders::{
    GlApi, default_fragment_shader_source, load_custom_fragment_shader, vertex_shader_source,
};
use anyhow::{Context, Result, anyhow, bail};
use gl::types::{GLenum, GLint, GLsizei, GLuint};
use khronos_egl as egl;
use std::ffi::{CString, c_void};
use std::path::Path;
use std::ptr;
use wayland_sys::client::wl_proxy;
use wayland_sys::egl::{
    wl_egl_window, wl_egl_window_create, wl_egl_window_destroy, wl_egl_window_resize,
};

struct WlEglWindow(*mut wl_egl_window);

impl WlEglWindow {
    fn new(surface_ptr: *mut wl_proxy, width: i32, height: i32) -> Result<Self> {
        let ptr = unsafe { wl_egl_window_create(surface_ptr, width.max(1), height.max(1)) };
        if ptr.is_null() {
            bail!("wl_egl_window_create returned null");
        }
        Ok(Self(ptr))
    }

    fn as_native(&self) -> egl::NativeWindowType {
        self.0 as egl::NativeWindowType
    }

    fn resize(&mut self, width: i32, height: i32) {
        unsafe {
            wl_egl_window_resize(self.0, width.max(1), height.max(1), 0, 0);
        }
    }
}

impl Drop for WlEglWindow {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { wl_egl_window_destroy(self.0) };
            self.0 = ptr::null_mut();
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct UniformLocations {
    tex: GLint,
    resolution: GLint,
    image_size: GLint,
    camera_pos: GLint,
    camera_scale: GLint,
    mirror: GLint,
    mouse: GLint,
    fl_shadow: GLint,
    fl_radius: GLint,
    fl_softness: GLint,
    time: GLint,
    border_width: GLint,
    border_color: GLint,
    border_pulse: GLint,
}

impl UniformLocations {
    unsafe fn query(program: GLuint) -> Self {
        let loc = |name: &str| -> GLint {
            let cstr = CString::new(name).expect("uniform name without NUL");
            unsafe { gl::GetUniformLocation(program, cstr.as_ptr()) }
        };
        Self {
            tex: loc("u_tex"),
            resolution: loc("u_resolution"),
            image_size: loc("u_image_size"),
            camera_pos: loc("u_camera_pos"),
            camera_scale: loc("u_camera_scale"),
            mirror: loc("u_mirror"),
            mouse: loc("u_mouse"),
            fl_shadow: loc("u_fl_shadow"),
            fl_radius: loc("u_fl_radius"),
            fl_softness: loc("u_fl_softness"),
            time: loc("u_time"),
            border_width: loc("u_border_width"),
            border_color: loc("u_border_color"),
            border_pulse: loc("u_border_pulse"),
        }
    }
}

/// Visual status border parameters passed to the fragment shader per frame.
#[derive(Debug, Clone, Copy)]
pub struct BorderRenderState {
    pub width_px: f32,
    pub color: [f32; 4],
    pub pulse: f32,
}

impl BorderRenderState {
    /// Computes physical-pixel border parameters from configuration and entry pulse progress.
    pub fn from_config(config: &Config, enabled: bool, scale_factor: f32, pulse: f32) -> Self {
        if !enabled || config.border_width <= 0.0 || config.border_alpha <= 0.0 {
            return Self {
                width_px: 0.0,
                color: [0.0; 4],
                pulse: 0.0,
            };
        }
        Self {
            width_px: config.border_width * scale_factor.max(1.0),
            color: [
                config.border_color[0],
                config.border_color[1],
                config.border_color[2],
                config.border_alpha,
            ],
            pulse: pulse.clamp(0.0, 1.0),
        }
    }
}

/// Pre-initialized EGL display/context and fragment shader source created
/// before the Wayland window surface is mapped.
pub struct EglPreInit {
    egl: egl::Instance<egl::Static>,
    egl_display: egl::Display,
    egl_config: egl::Config,
    egl_context: egl::Context,
    gl_api: GlApi,
    frag_source: String,
    consumed: bool,
}

impl EglPreInit {
    /// Initializes EGL display/context and loads the fragment shader source without binding a surfaceless FBO.
    pub fn new(wl_display_ptr: *mut c_void, custom_shader_path: Option<&Path>) -> Result<Self> {
        let egl = egl::Instance::new(egl::Static);
        let egl_display = unsafe { egl.get_display(wl_display_ptr as egl::NativeDisplayType) }
            .context("eglGetDisplay failed for Wayland display")?;
        egl.initialize(egl_display)
            .context("eglInitialize failed")?;

        let (egl_config, egl_context, gl_api) = match create_gl_or_gles_context(&egl, egl_display) {
            Ok(v) => v,
            Err(err) => {
                let _ = egl.terminate(egl_display);
                return Err(err);
            }
        };

        let frag_source = match custom_shader_path {
            Some(path) => match load_custom_fragment_shader(path) {
                Ok(s) => s,
                Err(err) => {
                    let _ = egl.destroy_context(egl_display, egl_context);
                    let _ = egl.terminate(egl_display);
                    return Err(err);
                }
            },
            None => default_fragment_shader_source(gl_api).to_string(),
        };

        Ok(Self {
            egl,
            egl_display,
            egl_config,
            egl_context,
            gl_api,
            frag_source,
            consumed: false,
        })
    }
}

impl Drop for EglPreInit {
    fn drop(&mut self) {
        if self.consumed {
            return;
        }
        let _ = self.egl.destroy_context(self.egl_display, self.egl_context);
        let _ = self.egl.terminate(self.egl_display);
    }
}

/// Hardware-accelerated EGL + OpenGL renderer bound to a Wayland surface.
pub struct Renderer {
    egl: egl::Instance<egl::Static>,
    egl_display: egl::Display,
    egl_context: egl::Context,
    egl_surface: egl::Surface,
    wl_egl_window: Option<WlEglWindow>,
    gl_api: GlApi,
    program: GLuint,
    vao: GLuint,
    texture: GLuint,
    uniforms: UniformLocations,
    img_size: [f32; 2],
    viewport_size: [i32; 2],
    current_nearest: bool,
}

impl Renderer {
    /// Creates a Wayland EGL surface and screen texture from a pre-initialized EGL context.
    pub fn from_preinit(
        mut pre: EglPreInit,
        wl_surface_ptr: *mut wl_proxy,
        width: i32,
        height: i32,
        image: &CapturedImage,
    ) -> Result<Self> {
        let wl_egl_window = WlEglWindow::new(wl_surface_ptr, width, height)?;
        let egl_surface = unsafe {
            pre.egl.create_window_surface(
                pre.egl_display,
                pre.egl_config,
                wl_egl_window.as_native(),
                None,
            )
        }
        .context("eglCreateWindowSurface failed")?;

        if let Err(err) = pre.egl.make_current(
            pre.egl_display,
            Some(egl_surface),
            Some(egl_surface),
            Some(pre.egl_context),
        ) {
            let _ = pre.egl.destroy_surface(pre.egl_display, egl_surface);
            return Err(err).context("eglMakeCurrent failed");
        }

        // Critical on Wayland: disable EGL swap interval blocking so wl_surface.frame() drives pacing
        // and Wayland input/ping dispatch never stalls inside eglSwapBuffers.
        if let Err(err) = pre.egl.swap_interval(pre.egl_display, 0) {
            eprintln!("Warning: eglSwapInterval(0) failed: {err}");
        }

        gl::load_with(|name| match pre.egl.get_proc_address(name) {
            Some(f) => f as *const c_void,
            None => ptr::null(),
        });

        let mut vao: GLuint = 0;
        unsafe {
            gl::GenVertexArrays(1, &mut vao);
            gl::BindVertexArray(vao);
        }

        let program = match compile_program(vertex_shader_source(pre.gl_api), &pre.frag_source) {
            Ok(prog) => prog,
            Err(err) => {
                unsafe { gl::DeleteVertexArrays(1, &vao) };
                let _ = pre.egl.make_current(pre.egl_display, None, None, None);
                let _ = pre.egl.destroy_surface(pre.egl_display, egl_surface);
                return Err(err);
            }
        };

        let uniforms = unsafe { UniformLocations::query(program) };
        let texture = unsafe { upload_rgba_texture(image) };
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            gl::BindFramebuffer(gl::FRAMEBUFFER, 0);
            gl::Disable(gl::SCISSOR_TEST);
            gl::Viewport(0, 0, w, h);
        }

        pre.consumed = true;

        Ok(Self {
            egl: egl::Instance::new(egl::Static),
            egl_display: pre.egl_display,
            egl_context: pre.egl_context,
            egl_surface,
            wl_egl_window: Some(wl_egl_window),
            gl_api: pre.gl_api,
            program,
            vao,
            texture,
            uniforms,
            img_size: [image.width as f32, image.height as f32],
            viewport_size: [w, h],
            current_nearest: false,
        })
    }

    /// Recompiles and swaps in the custom (or default) fragment shader without interrupting rendering on failure.
    pub fn reload_shader(&mut self, custom_shader_path: Option<&Path>) -> Result<()> {
        let frag_src = match custom_shader_path {
            Some(path) => load_custom_fragment_shader(path)?,
            None => default_fragment_shader_source(self.gl_api).to_string(),
        };
        let new_program = compile_program(vertex_shader_source(self.gl_api), &frag_src)?;
        let new_uniforms = unsafe { UniformLocations::query(new_program) };
        unsafe {
            gl::DeleteProgram(self.program);
        }
        self.program = new_program;
        self.uniforms = new_uniforms;
        Ok(())
    }

    /// Resizes the Wayland EGL surface and GL viewport to physical pixel dimensions.
    pub fn resize(&mut self, width: i32, height: i32) {
        let w = width.max(1);
        let h = height.max(1);
        if self.viewport_size == [w, h] {
            return;
        }
        if let Some(ref mut win) = self.wl_egl_window {
            win.resize(w, h);
        }
        unsafe {
            gl::Viewport(0, 0, w, h);
        }
        self.viewport_size = [w, h];
    }

    /// Renders a frame and swaps EGL buffers.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        camera: &Camera,
        flashlight: &Flashlight,
        mouse_px: [f32; 2],
        scale_factor: f32,
        config: &Config,
        filter_override: Option<bool>,
        border: BorderRenderState,
        elapsed_sec: f32,
    ) -> Result<()> {
        let win_size = [self.viewport_size[0] as f32, self.viewport_size[1] as f32];
        let eff_scale = camera.effective_scale(win_size, self.img_size);
        let use_nearest = filter_override.unwrap_or(config.pixelated_zoom && camera.scale >= 2.0);

        unsafe {
            gl::BindTexture(gl::TEXTURE_2D, self.texture);
            if use_nearest != self.current_nearest {
                let mag = if use_nearest {
                    gl::NEAREST as GLint
                } else {
                    gl::LINEAR as GLint
                };
                gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, mag);
                self.current_nearest = use_nearest;
            }

            gl::ClearColor(0.08, 0.08, 0.09, 1.0);
            gl::Clear(gl::COLOR_BUFFER_BIT);
            gl::UseProgram(self.program);
            gl::BindVertexArray(self.vao);
            gl::ActiveTexture(gl::TEXTURE0);

            if self.uniforms.tex >= 0 {
                gl::Uniform1i(self.uniforms.tex, 0);
            }
            if self.uniforms.resolution >= 0 {
                gl::Uniform2f(self.uniforms.resolution, win_size[0], win_size[1]);
            }
            if self.uniforms.image_size >= 0 {
                gl::Uniform2f(self.uniforms.image_size, self.img_size[0], self.img_size[1]);
            }
            if self.uniforms.camera_pos >= 0 {
                gl::Uniform2f(
                    self.uniforms.camera_pos,
                    camera.position[0],
                    camera.position[1],
                );
            }
            if self.uniforms.camera_scale >= 0 {
                gl::Uniform1f(self.uniforms.camera_scale, eff_scale);
            }
            if self.uniforms.mirror >= 0 {
                gl::Uniform1f(self.uniforms.mirror, camera.mirror_sign());
            }
            if self.uniforms.mouse >= 0 {
                gl::Uniform2f(self.uniforms.mouse, mouse_px[0], mouse_px[1]);
            }
            if self.uniforms.fl_shadow >= 0 {
                gl::Uniform1f(self.uniforms.fl_shadow, flashlight.shadow);
            }
            if self.uniforms.fl_radius >= 0 {
                gl::Uniform1f(self.uniforms.fl_radius, flashlight.radius * scale_factor);
            }
            if self.uniforms.fl_softness >= 0 {
                gl::Uniform1f(self.uniforms.fl_softness, config.flashlight_softness);
            }
            if self.uniforms.time >= 0 {
                gl::Uniform1f(self.uniforms.time, elapsed_sec);
            }
            if self.uniforms.border_width >= 0 {
                gl::Uniform1f(self.uniforms.border_width, border.width_px);
            }
            if self.uniforms.border_color >= 0 {
                gl::Uniform4f(
                    self.uniforms.border_color,
                    border.color[0],
                    border.color[1],
                    border.color[2],
                    border.color[3],
                );
            }
            if self.uniforms.border_pulse >= 0 {
                gl::Uniform1f(self.uniforms.border_pulse, border.pulse);
            }

            gl::DrawArrays(gl::TRIANGLES, 0, 3);
        }

        self.egl
            .swap_buffers(self.egl_display, self.egl_surface)
            .context("eglSwapBuffers failed")?;
        Ok(())
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            let _ = self.egl.make_current(
                self.egl_display,
                Some(self.egl_surface),
                Some(self.egl_surface),
                Some(self.egl_context),
            );
            gl::DeleteProgram(self.program);
            gl::DeleteTextures(1, &self.texture);
            gl::DeleteVertexArrays(1, &self.vao);
            let _ = self.egl.make_current(self.egl_display, None, None, None);
            let _ = self.egl.destroy_surface(self.egl_display, self.egl_surface);
            let _ = self.egl.destroy_context(self.egl_display, self.egl_context);
        }
        // Destroy wl_egl_window after EGLSurface is destroyed and before terminating EGLDisplay.
        self.wl_egl_window.take();
        let _ = self.egl.terminate(self.egl_display);
    }
}

fn create_gl_or_gles_context(
    egl: &egl::Instance<egl::Static>,
    display: egl::Display,
) -> Result<(egl::Config, egl::Context, GlApi)> {
    // Try Desktop OpenGL 3.3 Core first.
    if egl.bind_api(egl::OPENGL_API).is_ok() {
        let cfg_attrs = [
            egl::SURFACE_TYPE,
            egl::WINDOW_BIT,
            egl::RENDERABLE_TYPE,
            egl::OPENGL_BIT,
            egl::RED_SIZE,
            8,
            egl::GREEN_SIZE,
            8,
            egl::BLUE_SIZE,
            8,
            egl::NONE,
        ];
        if let Ok(Some(cfg)) = egl.choose_first_config(display, &cfg_attrs) {
            let ctx_attrs = [
                egl::CONTEXT_MAJOR_VERSION,
                3,
                egl::CONTEXT_MINOR_VERSION,
                3,
                egl::CONTEXT_OPENGL_PROFILE_MASK,
                egl::CONTEXT_OPENGL_CORE_PROFILE_BIT,
                egl::NONE,
            ];
            if let Ok(ctx) = egl.create_context(display, cfg, None, &ctx_attrs) {
                return Ok((cfg, ctx, GlApi::Desktop33));
            }
        }
    }

    // Fall back to OpenGL ES 3.0.
    egl.bind_api(egl::OPENGL_ES_API)
        .context("eglBindAPI(OPENGL_ES_API) failed")?;
    let cfg_attrs = [
        egl::SURFACE_TYPE,
        egl::WINDOW_BIT,
        egl::RENDERABLE_TYPE,
        egl::OPENGL_ES3_BIT,
        egl::RED_SIZE,
        8,
        egl::GREEN_SIZE,
        8,
        egl::BLUE_SIZE,
        8,
        egl::NONE,
    ];
    let cfg = egl
        .choose_first_config(display, &cfg_attrs)
        .context("eglChooseConfig failed for OpenGL ES 3.0")?
        .ok_or_else(|| anyhow!("no suitable EGL config found for OpenGL 3.3 or OpenGL ES 3.0"))?;
    let ctx_attrs = [egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE];
    let ctx = egl
        .create_context(display, cfg, None, &ctx_attrs)
        .context("eglCreateContext failed for OpenGL ES 3.0")?;
    Ok((cfg, ctx, GlApi::Gles30))
}

unsafe fn upload_rgba_texture(image: &CapturedImage) -> GLuint {
    let mut tex: GLuint = 0;
    unsafe {
        gl::GenTextures(1, &mut tex);
        gl::BindTexture(gl::TEXTURE_2D, tex);
        gl::PixelStorei(gl::UNPACK_ALIGNMENT, 1);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE as GLint);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE as GLint);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as GLint);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::LINEAR as GLint);
        gl::TexImage2D(
            gl::TEXTURE_2D,
            0,
            gl::RGBA8 as GLint,
            image.width as GLsizei,
            image.height as GLsizei,
            0,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            image.rgba.as_ptr() as *const c_void,
        );
    }
    tex
}

fn compile_shader(kind: GLenum, source: &str) -> Result<GLuint> {
    let cstr = CString::new(source).context("shader source contains interior NUL byte")?;
    unsafe {
        let shader = gl::CreateShader(kind);
        if shader == 0 {
            bail!("glCreateShader failed");
        }
        gl::ShaderSource(shader, 1, &cstr.as_ptr(), ptr::null());
        gl::CompileShader(shader);

        let mut ok: GLint = 0;
        gl::GetShaderiv(shader, gl::COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut len: GLint = 0;
            gl::GetShaderiv(shader, gl::INFO_LOG_LENGTH, &mut len);
            let mut buf = vec![0u8; len.max(1) as usize];
            gl::GetShaderInfoLog(shader, buf.len() as GLsizei, ptr::null_mut(), buf.as_mut_ptr() as *mut _);
            gl::DeleteShader(shader);
            let msg = String::from_utf8_lossy(&buf);
            bail!("shader compilation failed:\n{}", msg.trim_end_matches('\0'));
        }
        Ok(shader)
    }
}

fn compile_program(vert_src: &str, frag_src: &str) -> Result<GLuint> {
    let vert = compile_shader(gl::VERTEX_SHADER, vert_src)?;
    let frag = match compile_shader(gl::FRAGMENT_SHADER, frag_src) {
        Ok(f) => f,
        Err(e) => {
            unsafe { gl::DeleteShader(vert) };
            return Err(e);
        }
    };

    unsafe {
        let prog = gl::CreateProgram();
        if prog == 0 {
            gl::DeleteShader(vert);
            gl::DeleteShader(frag);
            bail!("glCreateProgram failed");
        }
        gl::AttachShader(prog, vert);
        gl::AttachShader(prog, frag);
        gl::LinkProgram(prog);
        gl::DeleteShader(vert);
        gl::DeleteShader(frag);

        let mut ok: GLint = 0;
        gl::GetProgramiv(prog, gl::LINK_STATUS, &mut ok);
        if ok == 0 {
            let mut len: GLint = 0;
            gl::GetProgramiv(prog, gl::INFO_LOG_LENGTH, &mut len);
            let mut buf = vec![0u8; len.max(1) as usize];
            gl::GetProgramInfoLog(prog, buf.len() as GLsizei, ptr::null_mut(), buf.as_mut_ptr() as *mut _);
            gl::DeleteProgram(prog);
            let msg = String::from_utf8_lossy(&buf);
            bail!("shader program link failed:\n{}", msg.trim_end_matches('\0'));
        }
        Ok(prog)
    }
}
