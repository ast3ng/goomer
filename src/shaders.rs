use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

/// Graphics API target used for shader version headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlApi {
    /// Desktop OpenGL 3.3 Core Profile.
    Desktop33,
    /// OpenGL ES 3.0.
    Gles30,
}

/// Returns the fullscreen-triangle vertex shader source for the given GL API.
pub fn vertex_shader_source(api: GlApi) -> &'static str {
    match api {
        GlApi::Desktop33 => {
            r#"#version 330 core
void main() {
    vec2 pos = vec2(
        float((gl_VertexID & 1) << 2) - 1.0,
        float((gl_VertexID & 2) << 1) - 1.0
    );
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#
        }
        GlApi::Gles30 => {
            r#"#version 300 es
precision highp float;
void main() {
    vec2 pos = vec2(
        float((gl_VertexID & 1) << 2) - 1.0,
        float((gl_VertexID & 2) << 1) - 1.0
    );
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#
        }
    }
}

/// Returns the default fragment shader source for zooming, mirroring, and flashlight effects.
pub fn default_fragment_shader_source(api: GlApi) -> &'static str {
    match api {
        GlApi::Desktop33 => {
            r#"#version 330 core
out vec4 frag_color;

uniform sampler2D u_tex;
uniform vec2 u_resolution;
uniform vec2 u_image_size;
uniform vec2 u_camera_pos;
uniform float u_camera_scale;
uniform float u_mirror;
uniform vec2 u_mouse;
uniform float u_fl_shadow;
uniform float u_fl_radius;
uniform float u_fl_softness;
uniform float u_time;
uniform float u_border_width;
uniform vec4 u_border_color;
uniform float u_border_pulse;

void main() {
    vec2 screen_px = vec2(gl_FragCoord.x, u_resolution.y - gl_FragCoord.y);
    vec2 centered = screen_px - 0.5 * u_resolution;
    centered.x *= u_mirror;
    vec2 img_px = 0.5 * u_image_size + u_camera_pos + centered / u_camera_scale;
    vec2 uv = img_px / u_image_size;

    vec3 color;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        color = vec3(0.08, 0.08, 0.09);
    } else {
        color = texture(u_tex, uv).rgb;
    }

    if (u_fl_shadow > 0.001) {
        float dist = length(screen_px - u_mouse);
        float edge = max(u_fl_radius * u_fl_softness, 1.0);
        float spot = 1.0 - smoothstep(max(u_fl_radius - edge, 0.0), u_fl_radius + edge, dist);
        float shade = mix(1.0 - u_fl_shadow, 1.0, spot);
        color *= shade;
    }

    if (u_border_width > 0.5 && u_border_color.a > 0.001) {
        float edge_dist = min(
            min(screen_px.x, u_resolution.x - screen_px.x),
            min(screen_px.y, u_resolution.y - screen_px.y)
        );
        float bw = u_border_width * (1.0 + 0.6 * u_border_pulse);
        float border_mask = 1.0 - smoothstep(max(bw - 1.0, 0.0), bw, edge_dist);
        float alpha = clamp(u_border_color.a + 0.25 * u_border_pulse, 0.0, 1.0);
        float glow = (1.0 - smoothstep(0.0, bw * 4.0, edge_dist)) * 0.22 * u_border_pulse;
        float mix_factor = clamp(border_mask * alpha + glow, 0.0, 1.0);
        color = mix(color, u_border_color.rgb, mix_factor);
    }

    frag_color = vec4(color, 1.0);
}
"#
        }
        GlApi::Gles30 => {
            r#"#version 300 es
precision highp float;
out vec4 frag_color;

uniform sampler2D u_tex;
uniform vec2 u_resolution;
uniform vec2 u_image_size;
uniform vec2 u_camera_pos;
uniform float u_camera_scale;
uniform float u_mirror;
uniform vec2 u_mouse;
uniform float u_fl_shadow;
uniform float u_fl_radius;
uniform float u_fl_softness;
uniform float u_time;
uniform float u_border_width;
uniform vec4 u_border_color;
uniform float u_border_pulse;

void main() {
    vec2 screen_px = vec2(gl_FragCoord.x, u_resolution.y - gl_FragCoord.y);
    vec2 centered = screen_px - 0.5 * u_resolution;
    centered.x *= u_mirror;
    vec2 img_px = 0.5 * u_image_size + u_camera_pos + centered / u_camera_scale;
    vec2 uv = img_px / u_image_size;

    vec3 color;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        color = vec3(0.08, 0.08, 0.09);
    } else {
        color = texture(u_tex, uv).rgb;
    }

    if (u_fl_shadow > 0.001) {
        float dist = length(screen_px - u_mouse);
        float edge = max(u_fl_radius * u_fl_softness, 1.0);
        float spot = 1.0 - smoothstep(max(u_fl_radius - edge, 0.0), u_fl_radius + edge, dist);
        float shade = mix(1.0 - u_fl_shadow, 1.0, spot);
        color *= shade;
    }

    if (u_border_width > 0.5 && u_border_color.a > 0.001) {
        float edge_dist = min(
            min(screen_px.x, u_resolution.x - screen_px.x),
            min(screen_px.y, u_resolution.y - screen_px.y)
        );
        float bw = u_border_width * (1.0 + 0.6 * u_border_pulse);
        float border_mask = 1.0 - smoothstep(max(bw - 1.0, 0.0), bw, edge_dist);
        float alpha = clamp(u_border_color.a + 0.25 * u_border_pulse, 0.0, 1.0);
        float glow = (1.0 - smoothstep(0.0, bw * 4.0, edge_dist)) * 0.22 * u_border_pulse;
        float mix_factor = clamp(border_mask * alpha + glow, 0.0, 1.0);
        color = mix(color, u_border_color.rgb, mix_factor);
    }

    frag_color = vec4(color, 1.0);
}
"#
        }
    }
}

/// Loads a custom GLSL fragment shader from disk.
pub fn load_custom_fragment_shader(path: &Path) -> Result<String> {
    fs::read_to_string(path)
        .with_context(|| format!("failed to read custom fragment shader `{}`", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_sources_have_expected_headers_and_uniforms() {
        for (api, expected_ver) in [
            (GlApi::Desktop33, "#version 330 core"),
            (GlApi::Gles30, "#version 300 es"),
        ] {
            let vert = vertex_shader_source(api);
            let frag = default_fragment_shader_source(api);
            assert!(vert.starts_with(expected_ver));
            assert!(frag.starts_with(expected_ver));
            for uniform in [
                "u_tex",
                "u_resolution",
                "u_image_size",
                "u_camera_pos",
                "u_camera_scale",
                "u_mirror",
                "u_mouse",
                "u_fl_shadow",
                "u_fl_radius",
                "u_fl_softness",
                "u_time",
                "u_border_width",
                "u_border_color",
                "u_border_pulse",
            ] {
                assert!(frag.contains(uniform), "missing uniform {uniform} in {api:?}");
            }
        }
    }
}
