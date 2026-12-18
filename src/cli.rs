use crate::config::Config;
use clap::{Parser, ValueEnum};
use std::path::PathBuf;

/// Capture backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum BackendChoice {
    /// Automatically choose: gnome-extension (if enabled) -> portal -> grim.
    Auto,
    /// Use the companion `goomer@goomer` GNOME Shell extension via D-Bus (flash-free).
    GnomeExtension,
    /// Use org.freedesktop.portal.Screenshot via D-Bus.
    Portal,
    /// Use org.gnome.Shell.Screenshot via D-Bus.
    GnomeShell,
    /// Use the `grim` CLI tool (wlroots compositors).
    Grim,
}

/// Command-line options for goomer.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "goomer",
    version,
    about = "Wayland + GNOME screen zoomer inspired by tsoding/boomer"
)]
pub struct Cli {
    /// Path to configuration file (defaults to ~/.config/goomer/config).
    #[arg(short = 'c', long = "config", value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Generate a default configuration file and exit.
    #[arg(long = "new-config")]
    pub new_config: bool,

    /// Request GNOME's interactive screenshot picker via XDG portal.
    #[arg(short = 'i', long = "interactive")]
    pub interactive: bool,

    /// Screen capture backend.
    #[arg(long = "backend", value_enum, default_value_t = BackendChoice::Auto)]
    pub backend: BackendChoice,

    /// Load an image file directly instead of capturing the screen.
    #[arg(long = "image", value_name = "PATH")]
    pub image: Option<PathBuf>,

    /// Path to a custom GLSL fragment shader.
    #[arg(long = "shader", value_name = "PATH")]
    pub shader: Option<PathBuf>,

    /// Delay before capturing the screen, in milliseconds.
    #[arg(long = "delay", value_name = "MS", default_value_t = 0)]
    pub delay: u64,

    /// Prefer fullscreening on a specific Wayland output name (e.g. DP-1, eDP-1).
    #[arg(long = "output", value_name = "NAME")]
    pub output: Option<String>,

    /// Open as a regular window instead of fullscreen.
    #[arg(long = "windowed")]
    pub windowed: bool,

    /// Enable the GNOME screenshot flash effect when capturing.
    #[arg(long = "flash", conflicts_with = "no_flash")]
    pub flash: bool,

    /// Disable the GNOME screenshot flash effect when capturing.
    #[arg(long = "no-flash", conflicts_with = "flash")]
    pub no_flash: bool,

    /// Enable GNOME window open/fullscreen/close animations for goomer.
    #[arg(long = "window-animation", conflicts_with = "no_window_animation")]
    pub window_animation: bool,

    /// Disable GNOME window open/fullscreen/close animations for goomer.
    #[arg(long = "no-window-animation", conflicts_with = "window_animation")]
    pub no_window_animation: bool,

    /// Enable the viewport status border while goomer is active.
    #[arg(long = "border", conflicts_with = "no_border")]
    pub border: bool,

    /// Disable the viewport status border while goomer is active.
    #[arg(long = "no-border", conflicts_with = "border")]
    pub no_border: bool,

    /// Allow launching multiple goomer instances instead of toggling the existing one off.
    #[arg(long = "allow-multiple")]
    pub allow_multiple: bool,

    /// Run as a pre-warmed background daemon waiting on the control socket for instant toggle activation.
    #[arg(
        long = "daemon",
        conflicts_with_all = ["image", "allow_multiple", "new_config", "quit_daemon"]
    )]
    pub daemon: bool,

    /// Request a running goomer daemon to exit cleanly.
    #[arg(
        long = "quit-daemon",
        conflicts_with_all = ["daemon", "image", "allow_multiple", "new_config"]
    )]
    pub quit_daemon: bool,

    /// Do not delete temporary screenshot files created by the portal/GNOME backend.
    #[arg(long = "keep-screenshot")]
    pub keep_screenshot: bool,

    /// Print verbose diagnostic logs to stderr.
    #[arg(short = 'v', long = "verbose")]
    pub verbose: bool,
}

impl Cli {
    /// Returns the effective capture flash setting (CLI overrides config).
    pub fn effective_capture_flash(&self, cfg: &Config) -> bool {
        if self.flash {
            true
        } else if self.no_flash {
            false
        } else {
            cfg.capture_flash
        }
    }

    /// Returns the effective window animation setting (CLI overrides config).
    pub fn effective_window_animation(&self, cfg: &Config) -> bool {
        if self.window_animation {
            true
        } else if self.no_window_animation {
            false
        } else {
            cfg.window_animation
        }
    }

    /// Returns an explicit border override if `--border` or `--no-border` was passed.
    pub fn border_override(&self) -> Option<bool> {
        if self.border {
            Some(true)
        } else if self.no_border {
            Some(false)
        } else {
            None
        }
    }
}
