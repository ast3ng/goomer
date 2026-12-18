mod camera;
mod capture;
mod cli;
mod config;
mod flashlight;
mod instance;
mod renderer;
mod shaders;
mod wayland;

use anyhow::{Result, anyhow};
use capture::{
    CaptureError, CaptureOptions, CaptureSession, capture_screen, notify_extension_release_freeze,
};
use clap::Parser;
use cli::Cli;
use config::{Config, format_hex_color};
use instance::{AcquireResult, IpcCommand, SingleInstance};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};
use wayland::{DaemonCliOverrides, WaylandOptions, WaylandSession};

fn run_app(cli: Cli) -> Result<ExitCode> {
    if cli.new_config {
        let path = cli.config.unwrap_or_else(Config::default_path);
        Config::write_default(&path)?;
        println!("Generated default config at {}", path.display());
        return Ok(ExitCode::SUCCESS);
    }

    if cli.quit_daemon {
        if SingleInstance::send_only(IpcCommand::QuitDaemon) {
            println!("Signaled goomer daemon to exit.");
        } else {
            println!("No running goomer daemon found.");
        }
        return Ok(ExitCode::SUCCESS);
    }

    if cli.daemon {
        let instance = match SingleInstance::acquire_with_command(IpcCommand::Ping)? {
            AcquireResult::Primary(inst) => inst,
            AcquireResult::SignaledExisting => {
                println!("goomer daemon is already running.");
                return Ok(ExitCode::SUCCESS);
            }
        };

        let (cfg, cfg_path) = Config::load_or_default(cli.config.as_deref())?;
        if cli.verbose {
            eprintln!("Loaded config from {}", cfg_path.display());
        }

        let overrides = DaemonCliOverrides {
            flash: if cli.flash {
                Some(true)
            } else if cli.no_flash {
                Some(false)
            } else {
                None
            },
            window_animation: if cli.window_animation {
                Some(true)
            } else if cli.no_window_animation {
                Some(false)
            } else {
                None
            },
            border: cli.border_override(),
        };

        let capture_opts = CaptureOptions {
            backend: cli.backend,
            interactive: cli.interactive,
            capture_flash: cli.effective_capture_flash(&cfg),
            window_animation: cli.effective_window_animation(&cfg),
            delay_ms: cli.delay,
            image_path: None,
            keep_screenshot: cli.keep_screenshot,
            freeze_overlay: !cli.windowed,
            cursor_shape: cfg.cursor_shape.as_str().to_string(),
            border_enabled: overrides.border.unwrap_or(cfg.border),
            border_color_hex: format_hex_color(cfg.border_color),
            border_width: cfg.border_width,
            border_alpha: cfg.border_alpha,
            verbose: cli.verbose,
        };

        let wayland_opts = WaylandOptions {
            config: cfg,
            config_path: cfg_path,
            custom_shader: cli.shader,
            output_name: cli.output,
            windowed: cli.windowed,
            border_override: overrides.border,
            verbose: cli.verbose,
        };

        let session = WaylandSession::preinit(wayland_opts)?;
        let capture_session = CaptureSession::new();
        session.run_daemon(instance, capture_session, capture_opts, overrides)?;
        return Ok(ExitCode::SUCCESS);
    }

    let t_start = Instant::now();

    let instance = if cli.allow_multiple {
        None
    } else {
        match SingleInstance::acquire()? {
            AcquireResult::Primary(inst) => Some(inst),
            AcquireResult::SignaledExisting => {
                if cli.verbose {
                    eprintln!("Signaled existing goomer instance to exit.");
                }
                return Ok(ExitCode::SUCCESS);
            }
        }
    };

    let (cfg, cfg_path) = Config::load_or_default(cli.config.as_deref())?;
    if cli.verbose {
        eprintln!("Loaded config from {}", cfg_path.display());
    }

    if cli.delay > 0 {
        if cli.verbose {
            eprintln!("Waiting {} ms before capture...", cli.delay);
        }
        thread::sleep(Duration::from_millis(cli.delay));
        if instance.as_ref().is_some_and(|i| i.poll_quit_requested()) {
            return Ok(ExitCode::SUCCESS);
        }
    }

    let capture_flash = cli.effective_capture_flash(&cfg);
    let window_animation = cli.effective_window_animation(&cfg);
    let border_override = cli.border_override();
    let border_enabled = border_override.unwrap_or(cfg.border);

    let capture_opts = CaptureOptions {
        backend: cli.backend,
        interactive: cli.interactive,
        capture_flash,
        window_animation,
        delay_ms: 0,
        image_path: cli.image,
        keep_screenshot: cli.keep_screenshot,
        freeze_overlay: !cli.windowed,
        cursor_shape: cfg.cursor_shape.as_str().to_string(),
        border_enabled,
        border_color_hex: format_hex_color(cfg.border_color),
        border_width: cfg.border_width,
        border_alpha: cfg.border_alpha,
        verbose: cli.verbose,
    };

    let wayland_opts = WaylandOptions {
        config: cfg,
        config_path: cfg_path,
        custom_shader: cli.shader,
        output_name: cli.output,
        windowed: cli.windowed,
        border_override,
        verbose: cli.verbose,
    };

    // Overlap Wayland/EGL/shader initialization with D-Bus screenshot capture and PNG decoding.
    let capture_handle = thread::spawn(move || {
        let t0 = Instant::now();
        let res = capture_screen(&capture_opts);
        (res, t0.elapsed())
    });

    let t_pre = Instant::now();
    let session_res = WaylandSession::preinit(wayland_opts);
    let preinit_elapsed = t_pre.elapsed();

    let (capture_res, capture_elapsed) = capture_handle
        .join()
        .map_err(|_| anyhow!("screenshot capture thread panicked"))?;

    let image = match capture_res {
        Ok(img) => img,
        Err(CaptureError::Cancelled) => {
            notify_extension_release_freeze(None, cli.verbose);
            if cli.verbose {
                eprintln!("Screenshot cancelled by user.");
            }
            return Ok(ExitCode::SUCCESS);
        }
        Err(err) => {
            notify_extension_release_freeze(None, cli.verbose);
            return Err(err.into());
        }
    };

    let session = match session_res {
        Ok(s) => s,
        Err(err) => {
            notify_extension_release_freeze(None, cli.verbose);
            return Err(err);
        }
    };

    if instance.as_ref().is_some_and(|i| i.poll_quit_requested()) {
        notify_extension_release_freeze(None, cli.verbose);
        if cli.verbose {
            eprintln!("Toggle-quit requested during capture; exiting.");
        }
        return Ok(ExitCode::SUCCESS);
    }

    if cli.verbose {
        eprintln!(
            "Captured image: {}x{} ([timing] preinit={:.1}ms, capture={:.1}ms, total_ready={:.1}ms)",
            image.width,
            image.height,
            preinit_elapsed.as_secs_f64() * 1000.0,
            capture_elapsed.as_secs_f64() * 1000.0,
            t_start.elapsed().as_secs_f64() * 1000.0,
        );
    }

    session.run(image, instance)?;

    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run_app(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("goomer error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
