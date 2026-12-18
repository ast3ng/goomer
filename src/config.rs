use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

/// Idle pointer cursor shape shown while goomer is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    ZoomIn,
    Grab,
    Crosshair,
    Default,
}

impl CursorShape {
    /// Returns the configuration string representation of the cursor shape.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ZoomIn => "zoom-in",
            Self::Grab => "grab",
            Self::Crosshair => "crosshair",
            Self::Default => "default",
        }
    }

    /// Parses a cursor shape name (case-insensitive).
    pub fn parse(val: &str) -> Option<Self> {
        match val.trim().to_ascii_lowercase().as_str() {
            "zoom-in" | "zoom_in" | "zoomin" => Some(Self::ZoomIn),
            "grab" => Some(Self::Grab),
            "crosshair" => Some(Self::Crosshair),
            "default" => Some(Self::Default),
            _ => None,
        }
    }
}

/// Boomer-compatible runtime configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub min_scale: f32,
    pub max_scale: f32,
    pub scroll_speed: f32,
    pub drag_friction: f32,
    pub scale_friction: f32,
    pub flashlight_radius: f32,
    pub flashlight_shadow: f32,
    pub flashlight_softness: f32,
    pub pixelated_zoom: bool,
    pub capture_flash: bool,
    pub window_animation: bool,
    pub cursor_shape: CursorShape,
    pub border: bool,
    pub border_width: f32,
    pub border_color: [f32; 3],
    pub border_alpha: f32,
    pub border_pulse: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_scale: 0.5,
            max_scale: 64.0,
            scroll_speed: 1.5,
            drag_friction: 6.0,
            scale_friction: 6.0,
            flashlight_radius: 200.0,
            flashlight_shadow: 0.8,
            flashlight_softness: 0.15,
            pixelated_zoom: true,
            capture_flash: false,
            window_animation: false,
            cursor_shape: CursorShape::ZoomIn,
            border: true,
            border_width: 3.0,
            border_color: [0x63 as f32 / 255.0, 0xb3 as f32 / 255.0, 0xed as f32 / 255.0],
            border_alpha: 0.75,
            border_pulse: true,
        }
    }
}

/// Formats normalized RGB `[0.0..=1.0]` components as `#rrggbb`.
pub fn format_hex_color(rgb: [f32; 3]) -> String {
    let to_u8 = |c: f32| -> u8 { (c.clamp(0.0, 1.0) * 255.0).round() as u8 };
    format!("#{:02x}{:02x}{:02x}", to_u8(rgb[0]), to_u8(rgb[1]), to_u8(rgb[2]))
}

impl Config {
    /// Returns the default config file path (`$XDG_CONFIG_HOME/goomer/config` or `~/.config/goomer/config`).
    pub fn default_path() -> PathBuf {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from(".config"));
        base.join("goomer").join("config")
    }

    /// Generates the default boomer-compatible configuration file contents.
    pub fn default_config_text() -> String {
        let d = Self::default();
        format!(
            "# goomer configuration file (boomer-compatible key = value format)\n\
             \n\
             # Minimum and maximum zoom scale relative to the initial fit-to-screen view\n\
             min_scale = {min_scale}\n\
             max_scale = {max_scale}\n\
             \n\
             # Zoom speed multiplier for mouse wheel / trackpad / keyboard zoom\n\
             scroll_speed = {scroll_speed}\n\
             \n\
             # Friction controlling drag and zoom momentum decay (higher = stops faster)\n\
             drag_friction = {drag_friction}\n\
             scale_friction = {scale_friction}\n\
             \n\
             # Flashlight (spotlight) defaults\n\
             flashlight_radius = {flashlight_radius}\n\
             flashlight_shadow = {flashlight_shadow}\n\
             flashlight_softness = {flashlight_softness}\n\
             \n\
             # Use nearest-neighbor pixel filtering when zoomed in (>= 2x)\n\
             pixelated_zoom = {pixelated_zoom}\n\
             \n\
             # GNOME visual feedback options (requires goomer@goomer extension v2+ for full effect)\n\
             capture_flash = {capture_flash}\n\
             window_animation = {window_animation}\n\
             \n\
             # Active-mode visual indicators (distinguish frozen zoom view from live desktop)\n\
             # cursor_shape: zoom-in | grab | crosshair | default\n\
             cursor_shape = {cursor_shape}\n\
             border = {border}\n\
             border_width = {border_width}\n\
             border_color = {border_color}\n\
             border_alpha = {border_alpha}\n\
             border_pulse = {border_pulse}\n",
            min_scale = d.min_scale,
            max_scale = d.max_scale,
            scroll_speed = d.scroll_speed,
            drag_friction = d.drag_friction,
            scale_friction = d.scale_friction,
            flashlight_radius = d.flashlight_radius,
            flashlight_shadow = d.flashlight_shadow,
            flashlight_softness = d.flashlight_softness,
            pixelated_zoom = d.pixelated_zoom,
            capture_flash = d.capture_flash,
            window_animation = d.window_animation,
            cursor_shape = d.cursor_shape.as_str(),
            border = d.border,
            border_width = d.border_width,
            border_color = format_hex_color(d.border_color),
            border_alpha = d.border_alpha,
            border_pulse = d.border_pulse,
        )
    }

    /// Parses configuration text in `key = value` format.
    pub fn parse_str(input: &str) -> Result<Self> {
        let mut cfg = Self::default();

        for (idx, raw_line) in input.lines().enumerate() {
            let line_no = idx + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }

            let Some((raw_key, raw_val_and_comment)) = trimmed.split_once('=') else {
                bail!("config line {line_no}: expected `key = value`, got `{trimmed}`");
            };
            let key = raw_key.trim();
            // Strip inline comments, while preserving a leading `#RRGGBB` value.
            let raw_val = raw_val_and_comment.trim();
            let val = if let Some(rest) = raw_val.strip_prefix('#') {
                match rest.split_once('#') {
                    Some((before, _)) => format!("#{}", before.trim()),
                    None => raw_val.to_string(),
                }
            } else {
                match raw_val.split_once('#') {
                    Some((before, _)) => before.trim().to_string(),
                    None => raw_val.to_string(),
                }
            };
            let val = val.as_str();
            if val.is_empty() {
                bail!("config line {line_no}: missing value for `{key}`");
            }

            match key {
                "min_scale" => cfg.min_scale = parse_f32(line_no, key, val)?,
                "max_scale" => cfg.max_scale = parse_f32(line_no, key, val)?,
                "scroll_speed" => cfg.scroll_speed = parse_f32(line_no, key, val)?,
                "drag_friction" => cfg.drag_friction = parse_f32(line_no, key, val)?,
                "scale_friction" => cfg.scale_friction = parse_f32(line_no, key, val)?,
                "flashlight_radius" => cfg.flashlight_radius = parse_f32(line_no, key, val)?,
                "flashlight_shadow" => cfg.flashlight_shadow = parse_f32(line_no, key, val)?,
                "flashlight_softness" => cfg.flashlight_softness = parse_f32(line_no, key, val)?,
                "pixelated_zoom" => cfg.pixelated_zoom = parse_bool(line_no, key, val)?,
                "capture_flash" => cfg.capture_flash = parse_bool(line_no, key, val)?,
                "window_animation" => cfg.window_animation = parse_bool(line_no, key, val)?,
                "cursor_shape" => {
                    cfg.cursor_shape = CursorShape::parse(val).ok_or_else(|| {
                        anyhow::anyhow!(
                            "config line {line_no}: invalid cursor_shape `{val}` (expected zoom-in, grab, crosshair, or default)"
                        )
                    })?;
                }
                "border" => cfg.border = parse_bool(line_no, key, val)?,
                "border_width" => cfg.border_width = parse_f32(line_no, key, val)?,
                "border_color" => cfg.border_color = parse_hex_color(line_no, key, val)?,
                "border_alpha" => cfg.border_alpha = parse_f32(line_no, key, val)?,
                "border_pulse" => cfg.border_pulse = parse_bool(line_no, key, val)?,
                _ => bail!("config line {line_no}: unknown configuration key `{key}`"),
            }
        }

        cfg.validate()?;
        Ok(cfg)
    }

    /// Validates parameter bounds after loading.
    pub fn validate(&self) -> Result<()> {
        if !self.min_scale.is_finite() || self.min_scale <= 0.0 {
            bail!("`min_scale` must be a finite positive number");
        }
        if !self.max_scale.is_finite() || self.max_scale < self.min_scale {
            bail!("`max_scale` must be finite and >= `min_scale`");
        }
        if !self.scroll_speed.is_finite() || self.scroll_speed <= 0.0 {
            bail!("`scroll_speed` must be a finite positive number");
        }
        if !self.drag_friction.is_finite() || self.drag_friction < 0.0 {
            bail!("`drag_friction` must be finite and >= 0");
        }
        if !self.scale_friction.is_finite() || self.scale_friction < 0.0 {
            bail!("`scale_friction` must be finite and >= 0");
        }
        if !self.flashlight_radius.is_finite() || self.flashlight_radius <= 0.0 {
            bail!("`flashlight_radius` must be a finite positive number");
        }
        if !self.flashlight_shadow.is_finite() || !(0.0..=1.0).contains(&self.flashlight_shadow) {
            bail!("`flashlight_shadow` must be within 0.0..=1.0");
        }
        if !self.flashlight_softness.is_finite() || !(0.0..=1.0).contains(&self.flashlight_softness)
        {
            bail!("`flashlight_softness` must be within 0.0..=1.0");
        }
        if !self.border_width.is_finite() || !(0.0..=64.0).contains(&self.border_width) {
            bail!("`border_width` must be finite and within 0.0..=64.0");
        }
        if !self.border_alpha.is_finite() || !(0.0..=1.0).contains(&self.border_alpha) {
            bail!("`border_alpha` must be within 0.0..=1.0");
        }
        if self
            .border_color
            .iter()
            .any(|c| !c.is_finite() || !(0.0..=1.0).contains(c))
        {
            bail!("`border_color` components must be within 0.0..=1.0");
        }
        Ok(())
    }

    /// Loads config from an explicit path (errors if missing) or the default path (returns defaults if missing).
    pub fn load_or_default(path: Option<&Path>) -> Result<(Self, PathBuf)> {
        match path {
            Some(explicit) => {
                let text = fs::read_to_string(explicit).with_context(|| {
                    format!("failed to read config file `{}`", explicit.display())
                })?;
                let cfg = Self::parse_str(&text)?;
                Ok((cfg, explicit.to_path_buf()))
            }
            None => {
                let default_path = Self::default_path();
                if !default_path.exists() {
                    return Ok((Self::default(), default_path));
                }
                let text = fs::read_to_string(&default_path).with_context(|| {
                    format!("failed to read config file `{}`", default_path.display())
                })?;
                let cfg = Self::parse_str(&text)?;
                Ok((cfg, default_path))
            }
        }
    }

    /// Writes the default configuration file, creating parent directories if needed.
    pub fn write_default(path: &Path) -> Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).with_context(|| {
                format!("failed to create config directory `{}`", parent.display())
            })?;
        }
        fs::write(path, Self::default_config_text())
            .with_context(|| format!("failed to write config file `{}`", path.display()))?;
        Ok(())
    }
}

fn parse_f32(line_no: usize, key: &str, val: &str) -> Result<f32> {
    val.parse::<f32>()
        .with_context(|| format!("config line {line_no}: invalid float `{val}` for `{key}`"))
}

fn parse_bool(line_no: usize, key: &str, val: &str) -> Result<bool> {
    match val.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => bail!("config line {line_no}: invalid boolean `{val}` for `{key}`"),
    }
}

fn parse_hex_color(line_no: usize, key: &str, val: &str) -> Result<[f32; 3]> {
    let hex = val.strip_prefix('#').unwrap_or(val);
    if hex.len() != 6 || !hex.is_ascii() {
        bail!("config line {line_no}: invalid hex color `{val}` for `{key}` (expected `#RRGGBB`)");
    }
    let r = u8::from_str_radix(&hex[0..2], 16)
        .with_context(|| format!("config line {line_no}: invalid hex color `{val}` for `{key}`"))?;
    let g = u8::from_str_radix(&hex[2..4], 16)
        .with_context(|| format!("config line {line_no}: invalid hex color `{val}` for `{key}`"))?;
    let b = u8::from_str_radix(&hex[4..6], 16)
        .with_context(|| format!("config line {line_no}: invalid hex color `{val}` for `{key}`"))?;
    Ok([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn default_config_text_round_trips() {
        let text = Config::default_config_text();
        let parsed = Config::parse_str(&text).expect("default config should parse");
        assert_eq!(parsed, Config::default());
    }

    #[test]
    fn parses_comments_and_whitespace() {
        let input = r#"
            # leading comment
            min_scale = 0.25 # inline comment
            max_scale=128.0
            scroll_speed = 2.0
            drag_friction = 4.5
            scale_friction = 7.0
            flashlight_radius = 150.0
            flashlight_shadow = 0.9
            flashlight_softness = 0.25
            pixelated_zoom = off
            capture_flash = true
            window_animation = yes
            cursor_shape = crosshair
            border = off
            border_width = 4.0
            border_color = #ff8800 # inline comment after hex
            border_alpha = 0.5
            border_pulse = false
        "#;
        let cfg = Config::parse_str(input).expect("valid config");
        assert_eq!(cfg.min_scale, 0.25);
        assert_eq!(cfg.max_scale, 128.0);
        assert_eq!(cfg.scroll_speed, 2.0);
        assert_eq!(cfg.drag_friction, 4.5);
        assert_eq!(cfg.scale_friction, 7.0);
        assert_eq!(cfg.flashlight_radius, 150.0);
        assert_eq!(cfg.flashlight_shadow, 0.9);
        assert_eq!(cfg.flashlight_softness, 0.25);
        assert!(!cfg.pixelated_zoom);
        assert!(cfg.capture_flash);
        assert!(cfg.window_animation);
        assert_eq!(cfg.cursor_shape, CursorShape::Crosshair);
        assert!(!cfg.border);
        assert_eq!(cfg.border_width, 4.0);
        assert_eq!(format_hex_color(cfg.border_color), "#ff8800");
        assert_eq!(cfg.border_alpha, 0.5);
        assert!(!cfg.border_pulse);
    }

    #[test]
    fn rejects_invalid_syntax_and_bounds() {
        assert!(Config::parse_str("min_scale 1.0").is_err());
        assert!(Config::parse_str("unknown_key = 1.0").is_err());
        assert!(Config::parse_str("min_scale = 0.0").is_err());
        assert!(Config::parse_str("min_scale = 10.0\nmax_scale = 2.0").is_err());
        assert!(Config::parse_str("flashlight_shadow = 1.5").is_err());
        assert!(Config::parse_str("pixelated_zoom = maybe").is_err());
        assert!(Config::parse_str("cursor_shape = pointer").is_err());
        assert!(Config::parse_str("border_width = -1.0").is_err());
        assert!(Config::parse_str("border_width = 100.0").is_err());
        assert!(Config::parse_str("border_alpha = 1.5").is_err());
        assert!(Config::parse_str("border_color = #12345").is_err());
        assert!(Config::parse_str("border_color = #zzzzzz").is_err());
    }

    #[test]
    fn explicit_missing_path_errors_and_write_default_creates_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("nested").join("config");
        assert!(Config::load_or_default(Some(&path)).is_err());

        Config::write_default(&path).unwrap();
        let (loaded, used_path) = Config::load_or_default(Some(&path)).unwrap();
        assert_eq!(used_path, path);
        assert_eq!(loaded, Config::default());
    }
}
