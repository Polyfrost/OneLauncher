use oneclient_common::domain::GraphicsBackend;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VideoOptions {
    pub render_distance: Option<u32>,
    pub simulation_distance: Option<u32>,
    pub max_fps: Option<u32>,
    pub vsync: Option<bool>,
    pub fullscreen: Option<bool>,
    pub graphics_mode: Option<String>,
    pub graphics_preset: Option<String>,
    pub entity_distance_scaling: Option<f32>,
    pub entity_shadows: Option<bool>,
    pub biome_blend_radius: Option<u32>,
    pub mipmap_levels: Option<u32>,
    pub particles: Option<String>,
    pub render_clouds: Option<String>,
    pub ambient_occlusion: Option<String>,
    pub preferred_graphics_backend: Option<GraphicsBackend>,
    pub optifine_fast_render: Option<bool>,
    pub optifine_chunk_updates: Option<u32>,
    pub optifine_smooth_fps: Option<bool>,
}

#[must_use]
pub fn parse_options_txt(contents: &str) -> VideoOptions {
    let mut out = VideoOptions::default();

    for line in contents.lines() {
        let trimmed = line.trim();
        let Some((key, raw_value)) = trimmed.split_once(':') else {
            continue;
        };
        let value = strip_wrapping_quotes(raw_value.trim());

        match key {
            "renderDistance" => out.render_distance = value.parse().ok(),
            "simulationDistance" => out.simulation_distance = value.parse().ok(),
            "maxFps" => out.max_fps = value.parse().ok(),
            "enableVsync" => out.vsync = parse_bool(value),
            "fullscreen" => out.fullscreen = parse_bool(value),
            "graphicsMode" => out.graphics_mode = Some(normalize_graphics_mode(value)),
            "graphicsPreset" => {
                if !value.is_empty() {
                    out.graphics_preset = Some(value.to_string());
                }
            }
            "entityDistanceScaling" => out.entity_distance_scaling = value.parse().ok(),
            "entityShadows" => out.entity_shadows = parse_bool(value),
            "biomeBlendRadius" => out.biome_blend_radius = value.parse().ok(),
            "mipmapLevels" => out.mipmap_levels = value.parse().ok(),
            "particles" => out.particles = Some(normalize_particles(value)),
            "renderClouds" => {
                if !value.is_empty() {
                    out.render_clouds = Some(value.to_string());
                }
            }
            "ao" => {
                if !value.is_empty() {
                    out.ambient_occlusion = Some(value.to_string());
                }
            }
            "preferredGraphicsBackend" => {
                out.preferred_graphics_backend = parse_graphics_backend(raw_value.trim());
            }
            _ => {}
        }
    }

    out
}

pub fn merge_optifine_options_txt(video: &mut VideoOptions, contents: &str) {
    for line in contents.lines() {
        let trimmed = line.trim();
        let Some((key, raw_value)) = trimmed.split_once(':') else {
            continue;
        };
        let value = strip_wrapping_quotes(raw_value.trim());

        match key {
            "ofFastRender" => video.optifine_fast_render = parse_bool(value),
            "ofChunkUpdates" => video.optifine_chunk_updates = value.parse().ok(),
            "ofSmoothFps" => video.optifine_smooth_fps = parse_bool(value),
            _ => {}
        }
    }
}

pub(crate) fn parse_graphics_backend(raw: &str) -> Option<GraphicsBackend> {
    if let Ok(backend) = serde_json::from_str::<GraphicsBackend>(raw) {
        return Some(backend);
    }

    match strip_wrapping_quotes(raw).to_ascii_lowercase().as_str() {
        "default" => Some(GraphicsBackend::Default),
        "opengl" | "gl" => Some(GraphicsBackend::OpenGl),
        "vulkan" | "vk" => Some(GraphicsBackend::Vulkan),
        _ => None,
    }
}

fn strip_wrapping_quotes(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(value)
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn normalize_graphics_mode(value: &str) -> String {
    match value {
        "0" => "fast".to_string(),
        "1" => "fancy".to_string(),
        "2" => "fabulous".to_string(),
        other => other.to_ascii_lowercase(),
    }
}

fn normalize_particles(value: &str) -> String {
    match value {
        "0" => "all".to_string(),
        "1" => "decreased".to_string(),
        "2" => "minimal".to_string(),
        other => other.to_ascii_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_oneclient_and_prism_options_txt() {
        let sample = "\
ao:true\r\n\
biomeBlendRadius:2\r\n\
enableVsync:false\r\n\
entityDistanceScaling:1.0\r\n\
entityShadows:false\r\n\
preferredGraphicsBackend:\"default\"\r\n\
graphicsPreset:\"custom\"\r\n\
fullscreen:true\r\n\
graphicsMode:1\r\n\
maxFps:260\r\n\
mipmapLevels:4\r\n\
particles:0\r\n\
renderClouds:\"true\"\r\n\
renderDistance:16\r\n\
simulationDistance:12\r\n";

        let opts = parse_options_txt(sample);
        assert_eq!(opts.render_distance, Some(16));
        assert_eq!(opts.simulation_distance, Some(12));
        assert_eq!(opts.max_fps, Some(260));
        assert_eq!(opts.vsync, Some(false));
        assert_eq!(opts.fullscreen, Some(true));
        assert_eq!(opts.graphics_mode.as_deref(), Some("fancy"));
        assert_eq!(opts.graphics_preset.as_deref(), Some("custom"));
        assert_eq!(opts.entity_distance_scaling, Some(1.0));
        assert_eq!(opts.entity_shadows, Some(false));
        assert_eq!(opts.biome_blend_radius, Some(2));
        assert_eq!(opts.mipmap_levels, Some(4));
        assert_eq!(opts.particles.as_deref(), Some("all"));
        assert_eq!(opts.render_clouds.as_deref(), Some("true"));
        assert_eq!(opts.ambient_occlusion.as_deref(), Some("true"));
        assert_eq!(opts.preferred_graphics_backend, Some(GraphicsBackend::Default));
    }

    #[test]
    fn parses_vulkan_backend_and_optifine_options() {
        let mut opts = parse_options_txt("preferredGraphicsBackend:\"vulkan\"\nrenderDistance:20\n");
        assert_eq!(opts.preferred_graphics_backend, Some(GraphicsBackend::Vulkan));
        assert_eq!(opts.render_distance, Some(20));

        merge_optifine_options_txt(&mut opts, "ofFastRender:true\nofChunkUpdates:3\nofSmoothFps:false\n");
        assert_eq!(opts.optifine_fast_render, Some(true));
        assert_eq!(opts.optifine_chunk_updates, Some(3));
        assert_eq!(opts.optifine_smooth_fps, Some(false));
    }
}
