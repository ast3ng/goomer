use crate::cli::BackendChoice;
use anyhow::{Context, Result, anyhow};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;
use thiserror::Error;
use url::Url;
use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zvariant::{OwnedObjectPath, OwnedValue, Value};

static HANDLE_COUNTER: AtomicU64 = AtomicU64::new(1);
const RAW_MAGIC: &[u8; 4] = b"GRW0";
const RAW_HEADER_LEN: usize = 20;
const RAW_FORMAT_RGBA8: u32 = 0;
const RAW_FORMAT_BGRA8: u32 = 1;

/// Decoded RGBA8 screen/image buffer ready for OpenGL texture upload.
#[derive(Debug, Clone)]
pub struct CapturedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Options controlling how a screen or image is acquired.
#[derive(Debug, Clone)]
pub struct CaptureOptions {
    pub backend: BackendChoice,
    pub interactive: bool,
    pub capture_flash: bool,
    pub window_animation: bool,
    pub delay_ms: u64,
    pub image_path: Option<PathBuf>,
    pub keep_screenshot: bool,
    pub freeze_overlay: bool,
    pub cursor_shape: String,
    pub border_enabled: bool,
    pub border_color_hex: String,
    pub border_width: f32,
    pub border_alpha: f32,
    pub verbose: bool,
}

/// Reusable capture session keeping a persistent session D-Bus connection for daemon mode.
#[derive(Debug, Default)]
pub struct CaptureSession {
    dbus: Option<Connection>,
}

impl CaptureSession {
    /// Creates a new lazily-connected capture session.
    #[allow(dead_code)]
    pub fn new() -> Self {
        Self { dbus: None }
    }

    fn session_bus(&mut self) -> std::result::Result<&Connection, CaptureError> {
        if self.dbus.is_none() {
            let conn = Connection::session().map_err(|e| {
                CaptureError::BackendUnavailable(format!("failed to connect to session D-Bus: {e}"))
            })?;
            self.dbus = Some(conn);
        }
        Ok(self.dbus.as_ref().expect("dbus connection initialized"))
    }

    fn reset_bus(&mut self) {
        self.dbus = None;
    }

    /// Acquires the screenshot or image according to CLI options, reusing the session D-Bus connection.
    #[allow(dead_code)]
    pub fn capture_screen(
        &mut self,
        opts: &CaptureOptions,
    ) -> std::result::Result<CapturedImage, CaptureError> {
        capture_screen_with_session(Some(self), opts)
    }
}

/// Errors produced by screen capture backends.
#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("screenshot cancelled by user")]
    Cancelled,

    #[error("{0}")]
    PortalPermissionDenied(String),

    #[error("{0}")]
    BackendUnavailable(String),

    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

fn portal_permission_denied_message() -> String {
    "GNOME XDG Screenshot portal denied non-interactive screenshot permission.\n\
     You can either:\n\
       1) Run with `-i` / `--interactive` to use GNOME's interactive screenshot dialog, or\n\
       2) Reset the GNOME screenshot permission store so it prompts again:\n\
          dbus-send --session --print-reply=literal --dest=org.freedesktop.impl.portal.PermissionStore \\\n\
          /org/freedesktop/impl/portal/PermissionStore \\\n\
          org.freedesktop.impl.portal.PermissionStore.DeletePermission \\\n\
          string:'screenshot' string:'screenshot' string:''"
        .to_string()
}

/// Converts a `file://` URI returned by the portal into a local filesystem path.
pub fn file_uri_to_path(uri: &str) -> Result<PathBuf> {
    let parsed = Url::parse(uri).with_context(|| format!("invalid URI `{uri}`"))?;
    if parsed.scheme() != "file" {
        return Err(anyhow!(
            "unsupported URI scheme `{}` in `{uri}` (expected `file://`)",
            parsed.scheme()
        ));
    }
    parsed
        .to_file_path()
        .map_err(|_| anyhow!("cannot convert file URI `{uri}` to local filesystem path"))
}

/// Decodes a `GRW0` raw RGBA8/BGRA8 pixel buffer produced by fast capture backends.
pub fn load_raw_image_bytes(bytes: &[u8]) -> Result<CapturedImage> {
    if bytes.len() < RAW_HEADER_LEN || &bytes[0..4] != RAW_MAGIC {
        return Err(anyhow!("invalid GRW0 raw image header"));
    }
    let width = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let height = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let format = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    let stride = u32::from_le_bytes(bytes[16..20].try_into().unwrap());

    if width == 0 || height == 0 {
        return Err(anyhow!("raw image has zero dimensions ({width}x{height})"));
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| anyhow!("raw image width overflow"))?;
    let stride_usize = if stride == 0 {
        row_bytes
    } else {
        stride as usize
    };
    if stride_usize < row_bytes {
        return Err(anyhow!(
            "raw image stride ({stride_usize}) smaller than row size ({row_bytes})"
        ));
    }

    let needed = RAW_HEADER_LEN
        .checked_add(
            stride_usize
                .checked_mul(height as usize)
                .ok_or_else(|| anyhow!("raw image byte size overflow"))?,
        )
        .ok_or_else(|| anyhow!("raw image total size overflow"))?;
    if bytes.len() < needed {
        return Err(anyhow!(
            "raw image truncated: expected at least {needed} bytes, got {}",
            bytes.len()
        ));
    }

    let pixel_bytes = &bytes[RAW_HEADER_LEN..needed];
    let out_len = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| anyhow!("raw image output size overflow"))?;
    let mut rgba = Vec::with_capacity(out_len);

    match format {
        RAW_FORMAT_RGBA8 => {
            if stride_usize == row_bytes {
                rgba.extend_from_slice(pixel_bytes);
            } else {
                for row in pixel_bytes.chunks_exact(stride_usize) {
                    rgba.extend_from_slice(&row[..row_bytes]);
                }
            }
        }
        RAW_FORMAT_BGRA8 => {
            for row in pixel_bytes.chunks_exact(stride_usize) {
                for px in row[..row_bytes].as_chunks::<4>().0 {
                    rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
            }
        }
        _ => return Err(anyhow!("unsupported GRW0 pixel format `{format}`")),
    }

    Ok(CapturedImage {
        width,
        height,
        rgba,
    })
}

/// Loads an image file from disk (`GRW0` raw pixels or PNG/JPEG/BMP/PPM) and converts it to RGBA8.
pub fn load_image_file(path: &Path) -> Result<CapturedImage> {
    let bytes = fs::read(path)
        .with_context(|| format!("failed to read image file `{}`", path.display()))?;
    if bytes.starts_with(RAW_MAGIC) {
        return load_raw_image_bytes(&bytes)
            .with_context(|| format!("failed to decode raw image file `{}`", path.display()));
    }
    let is_png = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));
    let img = if is_png {
        image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
    } else {
        image::load_from_memory(&bytes)
    }
    .with_context(|| format!("failed to decode image file `{}`", path.display()))?;

    let rgba = img.into_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err(anyhow!("image `{}` has zero dimensions", path.display()));
    }
    Ok(CapturedImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

fn is_unavailable_dbus_error_name(name: &str) -> bool {
    matches!(
        name,
        "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.UnknownObject"
            | "org.freedesktop.DBus.Error.UnknownInterface"
            | "org.freedesktop.DBus.Error.UnknownMethod"
    )
}

fn is_dbus_unknown_method(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::MethodError(name, _, _) => {
            name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod"
        }
        zbus::Error::FDO(fdo_err) => {
            matches!(fdo_err.as_ref(), zbus::fdo::Error::UnknownMethod(_))
        }
        _ => false,
    }
}

fn is_dbus_invalid_args(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::MethodError(name, _, _) => {
            name.as_str() == "org.freedesktop.DBus.Error.InvalidArgs"
        }
        zbus::Error::FDO(fdo_err) => {
            matches!(fdo_err.as_ref(), zbus::fdo::Error::InvalidArgs(_))
        }
        _ => false,
    }
}

fn is_dbus_service_missing(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::MethodError(name, _, _) => is_unavailable_dbus_error_name(name.as_str()),
        zbus::Error::FDO(fdo_err) => matches!(
            fdo_err.as_ref(),
            zbus::fdo::Error::ServiceUnknown(_)
                | zbus::fdo::Error::NameHasNoOwner(_)
                | zbus::fdo::Error::UnknownObject(_)
                | zbus::fdo::Error::UnknownInterface(_)
                | zbus::fdo::Error::UnknownMethod(_)
        ),
        _ => false,
    }
}

fn is_dbus_connection_error(err: &zbus::Error) -> bool {
    matches!(err, zbus::Error::InputOutput(_))
}

fn load_and_cleanup_file(
    path: &Path,
    keep_screenshot: bool,
    verbose: bool,
) -> Result<CapturedImage> {
    let image = load_image_file(path)?;
    if !keep_screenshot
        && let Err(e) = fs::remove_file(path)
        && verbose
    {
        eprintln!(
            "Warning: failed to remove temporary screenshot `{}`: {e}",
            path.display()
        );
    }
    Ok(image)
}

fn read_portal_u32_prop(conn: &Connection, prop: &str) -> Option<u32> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.portal.Screenshot", prop),
        )
        .ok()?;
    let val: OwnedValue = reply.body().deserialize().ok()?;
    u32::try_from(val).ok()
}

fn build_request_match_rule(path: &str) -> Result<MatchRule<'_>> {
    MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.portal.Desktop")?
        .interface("org.freedesktop.portal.Request")?
        .member("Response")?
        .path(path)?
        .build()
        .into_result()
}

trait IntoMatchRuleResult<'a> {
    fn into_result(self) -> Result<MatchRule<'a>>;
}

impl<'a> IntoMatchRuleResult<'a> for MatchRule<'a> {
    fn into_result(self) -> Result<MatchRule<'a>> {
        Ok(self)
    }
}

/// Captures the screen via `org.freedesktop.portal.Screenshot` (standard Wayland/GNOME backend).
pub fn capture_portal(
    interactive: bool,
    keep_screenshot: bool,
    verbose: bool,
) -> std::result::Result<CapturedImage, CaptureError> {
    let conn = Connection::session()
        .map_err(|e| CaptureError::BackendUnavailable(format!("failed to connect to session D-Bus: {e}")))?;

    let unique = conn
        .unique_name()
        .ok_or_else(|| CaptureError::Other(anyhow!("session D-Bus connection has no unique name")))?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");

    let seq = HANDLE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let handle_token = format!("goomer_{}_{}", std::process::id(), seq);
    let expected_path = format!("/org/freedesktop/portal/desktop/request/{unique}/{handle_token}");

    // Subscribe to the Request::Response signal BEFORE invoking Screenshot to avoid missing fast responses.
    let rule = build_request_match_rule(&expected_path)?;
    let mut iter = MessageIterator::for_match_rule(rule, &conn, Some(4))
        .context("failed to register D-Bus match rule for portal screenshot response")?;

    let version = read_portal_u32_prop(&conn, "version").unwrap_or(1);
    let targets = read_portal_u32_prop(&conn, "AvailableTargets").unwrap_or(0);
    if verbose {
        eprintln!(
            "Portal Screenshot version={version}, AvailableTargets={targets:#x}, expected_path={expected_path}"
        );
    }

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(handle_token.as_str()));
    options.insert("modal", Value::from(false));
    options.insert("interactive", Value::from(interactive));
    if !interactive && version >= 3 && (targets & 1) != 0 {
        options.insert("target", Value::from(1u32));
    }

    let reply = match conn.call_method(
        Some("org.freedesktop.portal.Desktop"),
        "/org/freedesktop/portal/desktop",
        Some("org.freedesktop.portal.Screenshot"),
        "Screenshot",
        &("", options),
    ) {
        Ok(r) => r,
        Err(e) if is_dbus_service_missing(&e) => {
            return Err(CaptureError::BackendUnavailable(format!(
                "org.freedesktop.portal.Desktop is unavailable: {e}"
            )));
        }
        Err(e) => {
            return Err(CaptureError::Other(anyhow!(
                "org.freedesktop.portal.Screenshot call failed: {e}"
            )));
        }
    };

    let returned_path: OwnedObjectPath = reply
        .body()
        .deserialize()
        .context("unexpected reply body from org.freedesktop.portal.Screenshot")?;

    if returned_path.as_str() != expected_path {
        if verbose {
            eprintln!(
                "Portal returned alternate request path `{}`; re-subscribing",
                returned_path.as_str()
            );
        }
        let alt_rule = build_request_match_rule(returned_path.as_str())?;
        iter = MessageIterator::for_match_rule(alt_rule, &conn, Some(4))
            .context("failed to register fallback D-Bus match rule for portal response")?;
    }

    let msg = iter
        .next()
        .ok_or_else(|| CaptureError::Other(anyhow!("portal response stream ended unexpectedly")))?
        .context("error receiving portal Response signal")?;

    let (response_code, results): (u32, HashMap<String, OwnedValue>) = msg
        .body()
        .deserialize()
        .context("failed to deserialize portal Response signal payload")?;

    match response_code {
        0 => {
            let uri_val = results
                .get("uri")
                .ok_or_else(|| CaptureError::Other(anyhow!("portal response missing `uri` field")))?
                .clone();
            let uri = String::try_from(uri_val)
                .map_err(|e| anyhow!("portal `uri` field is not a string: {e}"))?;
            let path = file_uri_to_path(&uri)?;
            if verbose {
                eprintln!("Portal saved screenshot to {}", path.display());
            }
            Ok(load_and_cleanup_file(&path, keep_screenshot, verbose)?)
        }
        1 => Err(CaptureError::Cancelled),
        _ => Err(CaptureError::PortalPermissionDenied(
            portal_permission_denied_message(),
        )),
    }
}

/// Captures the screen via `org.gnome.Shell.Screenshot` (legacy / privileged GNOME Shell D-Bus API).
pub fn capture_gnome_shell(
    capture_flash: bool,
    keep_screenshot: bool,
    verbose: bool,
) -> std::result::Result<CapturedImage, CaptureError> {
    let conn = Connection::session()
        .map_err(|e| CaptureError::BackendUnavailable(format!("failed to connect to session D-Bus: {e}")))?;

    let seq = HANDLE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = std::env::temp_dir().join(format!("goomer-{}-{seq}.png", std::process::id()));
    let temp_str = temp_path
        .to_str()
        .ok_or_else(|| CaptureError::Other(anyhow!("temporary screenshot path is not valid UTF-8")))?;

    let reply = match conn.call_method(
        Some("org.gnome.Shell.Screenshot"),
        "/org/gnome/Shell/Screenshot",
        Some("org.gnome.Shell.Screenshot"),
        "Screenshot",
        &(false, capture_flash, temp_str),
    ) {
        Ok(r) => r,
        Err(e) if is_dbus_service_missing(&e) => {
            return Err(CaptureError::BackendUnavailable(format!(
                "org.gnome.Shell.Screenshot is unavailable: {e}"
            )));
        }
        Err(e) => {
            return Err(CaptureError::Other(anyhow!(
                "org.gnome.Shell.Screenshot failed (note: modern GNOME restricts this interface to privileged clients; try `--backend portal`): {e}"
            )));
        }
    };

    let (success, filename_used): (bool, String) = reply
        .body()
        .deserialize()
        .context("unexpected reply from org.gnome.Shell.Screenshot")?;

    if !success {
        return Err(CaptureError::Other(anyhow!(
            "org.gnome.Shell.Screenshot returned success=false"
        )));
    }

    let used_path = PathBuf::from(filename_used);
    if verbose {
        eprintln!("GNOME Shell saved screenshot to {}", used_path.display());
    }
    Ok(load_and_cleanup_file(&used_path, keep_screenshot, verbose)?)
}

/// Best-effort sync of window animation preference to the `goomer@goomer` GNOME extension.
pub fn notify_extension_window_animation(
    session: Option<&mut CaptureSession>,
    enabled: bool,
    verbose: bool,
) {
    let owned;
    let conn = match session {
        Some(sess) => match sess.session_bus() {
            Ok(c) => c,
            Err(_) => return,
        },
        None => {
            let Ok(c) = Connection::session() else {
                return;
            };
            owned = c;
            &owned
        }
    };
    if let Err(err) = conn.call_method(
        Some("org.gnome.Shell"),
        "/io/github/goomer/Helper",
        Some("io.github.goomer.Helper"),
        "SetWindowAnimation",
        &(enabled,),
    ) && verbose
        && !is_dbus_service_missing(&err)
    {
        eprintln!("Warning: failed to update extension window animation flag: {err}");
    }
}

/// Best-effort release of the instant GPU freeze overlay in the `goomer@goomer` GNOME extension.
pub fn notify_extension_release_freeze(session: Option<&mut CaptureSession>, verbose: bool) {
    let owned;
    let conn = match session {
        Some(sess) => match sess.session_bus() {
            Ok(c) => c,
            Err(_) => return,
        },
        None => {
            let Ok(c) = Connection::session() else {
                return;
            };
            owned = c;
            &owned
        }
    };
    if let Err(err) = conn.call_method(
        Some("org.gnome.Shell"),
        "/io/github/goomer/Helper",
        Some("io.github.goomer.Helper"),
        "ReleaseFreeze",
        &(),
    ) && verbose
        && !is_dbus_service_missing(&err)
    {
        eprintln!("Warning: failed to release extension freeze overlay: {err}");
    }
}

fn call_extension_capture(
    conn: &Connection,
    opts: &CaptureOptions,
) -> std::result::Result<(bool, String), zbus::Error> {
    let reply = match conn.call_method(
        Some("org.gnome.Shell"),
        "/io/github/goomer/Helper",
        Some("io.github.goomer.Helper"),
        "CaptureScreenFast",
        &(
            false,
            opts.capture_flash,
            opts.window_animation,
            opts.freeze_overlay,
            opts.cursor_shape.as_str(),
            opts.border_enabled,
            opts.border_color_hex.as_str(),
            opts.border_width as f64,
            opts.border_alpha as f64,
        ),
    ) {
        Ok(r) => r,
        Err(e) if is_dbus_unknown_method(&e) || is_dbus_invalid_args(&e) => {
            if opts.verbose {
                eprintln!(
                    "Installed goomer@goomer extension does not support CaptureScreenFast; \
                     re-run `./scripts/install-gnome-extension.sh` (and re-login) to enable instant freeze overlay."
                );
            }
            match conn.call_method(
                Some("org.gnome.Shell"),
                "/io/github/goomer/Helper",
                Some("io.github.goomer.Helper"),
                "CaptureScreen",
                &(false, opts.capture_flash, opts.window_animation),
            ) {
                Ok(r) => r,
                Err(arg_err) if is_dbus_invalid_args(&arg_err) => {
                    eprintln!(
                        "Warning: installed goomer@goomer extension is an older version; \
                         re-run `./scripts/install-gnome-extension.sh` to enable flash/animation toggles."
                    );
                    conn.call_method(
                        Some("org.gnome.Shell"),
                        "/io/github/goomer/Helper",
                        Some("io.github.goomer.Helper"),
                        "CaptureScreen",
                        &(false,),
                    )?
                }
                Err(err) => return Err(err),
            }
        }
        Err(e) => return Err(e),
    };

    let (success, filename): (bool, String) = reply.body().deserialize()?;
    Ok((success, filename))
}

/// Captures the screen via the companion `goomer@goomer` GNOME Shell extension.
pub fn capture_gnome_extension(
    session: Option<&mut CaptureSession>,
    opts: &CaptureOptions,
) -> std::result::Result<CapturedImage, CaptureError> {
    let owned_conn;
    let res = match session {
        Some(sess) => {
            let first = {
                let conn = sess.session_bus()?;
                call_extension_capture(conn, opts)
            };
            match first {
                Err(e) if is_dbus_connection_error(&e) => {
                    sess.reset_bus();
                    let conn = sess.session_bus()?;
                    call_extension_capture(conn, opts)
                }
                other => other,
            }
        }
        None => {
            owned_conn = Connection::session().map_err(|e| {
                CaptureError::BackendUnavailable(format!("failed to connect to session D-Bus: {e}"))
            })?;
            call_extension_capture(&owned_conn, opts)
        }
    };

    let (success, filename) = match res {
        Ok(v) => v,
        Err(e) if is_dbus_service_missing(&e) => {
            return Err(CaptureError::BackendUnavailable(format!(
                "goomer@goomer GNOME extension is not active: {e}"
            )));
        }
        Err(e) => {
            return Err(CaptureError::Other(anyhow!(
                "io.github.goomer.Helper capture failed: {e}"
            )));
        }
    };

    if !success || filename.is_empty() {
        return Err(CaptureError::Other(anyhow!(
            "goomer@goomer extension returned success=false"
        )));
    }

    let path = PathBuf::from(filename);
    if opts.verbose {
        eprintln!(
            "goomer@goomer extension saved screenshot to {}",
            path.display()
        );
    }
    Ok(load_and_cleanup_file(&path, opts.keep_screenshot, opts.verbose)?)
}

/// Captures the screen via `grim` (for wlroots compositors such as Sway or Hyprland).
pub fn capture_grim() -> std::result::Result<CapturedImage, CaptureError> {
    let output = match Command::new("grim").args(["-t", "ppm", "-"]).output() {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(CaptureError::BackendUnavailable(
                "`grim` executable not found in PATH".to_string(),
            ));
        }
        Err(e) => {
            return Err(CaptureError::Other(anyhow!("failed to spawn `grim`: {e}")));
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CaptureError::Other(anyhow!(
            "`grim` exited with {}: {}",
            output.status,
            stderr.trim()
        )));
    }

    let img = image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Pnm)
        .context("failed to decode PPM output from `grim`")?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err(CaptureError::Other(anyhow!("`grim` returned an empty image")));
    }
    Ok(CapturedImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Acquires the screenshot or image according to CLI options.
pub fn capture_screen(opts: &CaptureOptions) -> std::result::Result<CapturedImage, CaptureError> {
    capture_screen_with_session(None, opts)
}

fn capture_screen_with_session(
    mut session: Option<&mut CaptureSession>,
    opts: &CaptureOptions,
) -> std::result::Result<CapturedImage, CaptureError> {
    if opts.delay_ms > 0 {
        if opts.verbose {
            eprintln!("Waiting {} ms before capture...", opts.delay_ms);
        }
        thread::sleep(Duration::from_millis(opts.delay_ms));
    }

    if let Some(ref path) = opts.image_path {
        if opts.verbose {
            eprintln!("Loading image from {}", path.display());
        }
        notify_extension_window_animation(session.as_deref_mut(), opts.window_animation, opts.verbose);
        return Ok(load_image_file(path)?);
    }

    match opts.backend {
        BackendChoice::Auto => {
            if opts.interactive {
                notify_extension_window_animation(
                    session.as_deref_mut(),
                    opts.window_animation,
                    opts.verbose,
                );
                return capture_portal(true, opts.keep_screenshot, opts.verbose);
            }

            match capture_gnome_extension(session.as_deref_mut(), opts) {
                Ok(img) => Ok(img),
                Err(CaptureError::BackendUnavailable(ext_err)) => {
                    if opts.verbose {
                        eprintln!("Extension unavailable ({ext_err}); trying XDG portal...");
                    }
                    match capture_portal(false, opts.keep_screenshot, opts.verbose) {
                        Ok(img) => Ok(img),
                        Err(CaptureError::BackendUnavailable(portal_err)) => {
                            if opts.verbose {
                                eprintln!(
                                    "Portal unavailable ({portal_err}); falling back to grim..."
                                );
                            }
                            capture_grim().map_err(|grim_err| {
                                CaptureError::BackendUnavailable(format!(
                                    "no screenshot backend available: extension ({ext_err}); portal ({portal_err}); grim ({grim_err})"
                                ))
                            })
                        }
                        Err(err) => Err(err),
                    }
                }
                Err(err) => Err(err),
            }
        }
        BackendChoice::GnomeExtension => capture_gnome_extension(session, opts),
        BackendChoice::Portal => {
            notify_extension_window_animation(
                session.as_deref_mut(),
                opts.window_animation,
                opts.verbose,
            );
            capture_portal(opts.interactive, opts.keep_screenshot, opts.verbose)
        }
        BackendChoice::GnomeShell => {
            notify_extension_window_animation(
                session.as_deref_mut(),
                opts.window_animation,
                opts.verbose,
            );
            capture_gnome_shell(opts.capture_flash, opts.keep_screenshot, opts.verbose)
        }
        BackendChoice::Grim => {
            notify_extension_window_animation(
                session,
                opts.window_animation,
                opts.verbose,
            );
            capture_grim()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};
    use tempfile::NamedTempFile;

    #[test]
    fn converts_file_uris_including_spaces_and_utf8() {
        let plain = file_uri_to_path("file:///tmp/screenshot.png").unwrap();
        assert_eq!(plain, PathBuf::from("/tmp/screenshot.png"));

        let spaces = file_uri_to_path("file:///home/user/My%20Pictures/shot%201.png").unwrap();
        assert_eq!(
            spaces,
            PathBuf::from("/home/user/My Pictures/shot 1.png")
        );

        let cjk = file_uri_to_path("file:///tmp/%E6%88%AA%E5%9B%BE.png").unwrap();
        assert_eq!(cjk, PathBuf::from("/tmp/截图.png"));

        assert!(file_uri_to_path("https://example.com/a.png").is_err());
        assert!(file_uri_to_path("not a uri").is_err());
    }

    #[test]
    fn loads_synthetic_rgba_png_file() {
        let mut buf: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::new(4, 4);
        for (x, y, px) in buf.enumerate_pixels_mut() {
            *px = Rgba([(x * 40) as u8, (y * 50) as u8, 200, 255]);
        }
        let tmp = NamedTempFile::with_suffix(".png").unwrap();
        buf.save(tmp.path()).unwrap();

        let loaded = load_image_file(tmp.path()).unwrap();
        assert_eq!(loaded.width, 4);
        assert_eq!(loaded.height, 4);
        assert_eq!(loaded.rgba.len(), 4 * 4 * 4);
        assert_eq!(&loaded.rgba[0..4], &[0, 0, 200, 255]);
        assert_eq!(&loaded.rgba[4..8], &[40, 0, 200, 255]);
    }

    #[test]
    fn permission_denied_message_contains_actionable_guidance() {
        let err = CaptureError::PortalPermissionDenied(portal_permission_denied_message());
        let msg = err.to_string();
        assert!(msg.contains("--interactive"));
        assert!(msg.contains("org.freedesktop.impl.portal.PermissionStore"));
        assert!(msg.contains("DeletePermission"));
    }

    #[test]
    fn classifies_unavailable_dbus_error_names() {
        for err in [
            "org.freedesktop.DBus.Error.ServiceUnknown",
            "org.freedesktop.DBus.Error.NameHasNoOwner",
            "org.freedesktop.DBus.Error.UnknownObject",
            "org.freedesktop.DBus.Error.UnknownInterface",
            "org.freedesktop.DBus.Error.UnknownMethod",
        ] {
            assert!(is_unavailable_dbus_error_name(err), "expected unavailable: {err}");
        }
        assert!(!is_unavailable_dbus_error_name(
            "org.freedesktop.DBus.Error.AccessDenied"
        ));
    }

    #[test]
    fn loads_raw_grw0_rgba8_and_bgra8_with_stride() {
        // 2x2 RGBA8 with stride 12 (8 bytes pixels + 4 bytes padding per row)
        let mut rgba_raw = Vec::new();
        rgba_raw.extend_from_slice(RAW_MAGIC);
        rgba_raw.extend_from_slice(&2u32.to_le_bytes());
        rgba_raw.extend_from_slice(&2u32.to_le_bytes());
        rgba_raw.extend_from_slice(&RAW_FORMAT_RGBA8.to_le_bytes());
        rgba_raw.extend_from_slice(&12u32.to_le_bytes());
        rgba_raw.extend_from_slice(&[10, 20, 30, 255, 40, 50, 60, 255, 0, 0, 0, 0]);
        rgba_raw.extend_from_slice(&[70, 80, 90, 255, 100, 110, 120, 255, 0, 0, 0, 0]);

        let decoded = load_raw_image_bytes(&rgba_raw).unwrap();
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 2);
        assert_eq!(
            decoded.rgba,
            vec![10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255]
        );

        // 1x1 BGRA8 saved to disk
        let mut bgra_raw = Vec::new();
        bgra_raw.extend_from_slice(RAW_MAGIC);
        bgra_raw.extend_from_slice(&1u32.to_le_bytes());
        bgra_raw.extend_from_slice(&1u32.to_le_bytes());
        bgra_raw.extend_from_slice(&RAW_FORMAT_BGRA8.to_le_bytes());
        bgra_raw.extend_from_slice(&4u32.to_le_bytes());
        bgra_raw.extend_from_slice(&[30, 20, 10, 255]); // B, G, R, A

        let tmp = NamedTempFile::new().unwrap();
        fs::write(tmp.path(), &bgra_raw).unwrap();
        let loaded = load_image_file(tmp.path()).unwrap();
        assert_eq!(loaded.width, 1);
        assert_eq!(loaded.height, 1);
        assert_eq!(loaded.rgba, vec![10, 20, 30, 255]);
    }
}
