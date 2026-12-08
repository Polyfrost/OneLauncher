use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::options::VideoOptions;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PerformanceModOptions {
    pub sodium_entity_culling: Option<bool>,
    pub sodium_block_face_culling: Option<bool>,
    pub sodium_fog_occlusion: Option<bool>,
    pub sodium_animate_only_visible_textures: Option<bool>,
    pub sodium_no_error_gl_context: Option<bool>,
    pub sodium_chunk_builder_threads: Option<u32>,
    pub sodium_chunk_build_defer_mode: Option<String>,
    pub entityculling_tick_culling: Option<bool>,
    pub entityculling_tracing_distance: Option<u32>,
    pub entityculling_skip_entity_culling: Option<bool>,
    pub entityculling_skip_block_entity_culling: Option<bool>,
    pub shaders_enabled: Option<bool>,
    pub shader_pack: Option<String>,
    pub dynamic_fps_unfocused_limit: Option<u32>,
    pub vulkanmod_present: bool,
    pub vulkanmod_frame_queue_size: Option<u32>,
    pub lunar_lazy_chunk_loading: Option<String>,
    pub lunar_entity_culling: Option<bool>,
    pub lunar_hide_foliage: Option<bool>,
    pub lunar_frame_rate_limit: Option<u32>,
    pub lunar_extra_performance_flags: BTreeMap<String, Value>,
}

pub fn parse_sodium_options_json(json: &str, out: &mut PerformanceModOptions) {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return;
    };

    if let Some(perf) = root.get("performance") {
        if let Some(v) = perf.get("use_entity_culling").and_then(Value::as_bool) {
            out.sodium_entity_culling = Some(v);
        }
        if let Some(v) = perf.get("use_block_face_culling").and_then(Value::as_bool) {
            out.sodium_block_face_culling = Some(v);
        }
        if let Some(v) = perf.get("use_fog_occlusion").and_then(Value::as_bool) {
            out.sodium_fog_occlusion = Some(v);
        }
        if let Some(v) = perf
            .get("animate_only_visible_textures")
            .and_then(Value::as_bool)
        {
            out.sodium_animate_only_visible_textures = Some(v);
        }
        if let Some(v) = perf.get("use_no_error_g_l_context").and_then(Value::as_bool) {
            out.sodium_no_error_gl_context = Some(v);
        }
        if let Some(v) = perf
            .get("chunk_builder_threads")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
        {
            out.sodium_chunk_builder_threads = Some(v);
        }
        if let Some(v) = perf.get("chunk_build_defer_mode").and_then(Value::as_str) {
            out.sodium_chunk_build_defer_mode = Some(v.to_string());
        }
    }
}

pub fn parse_entityculling_json(json: &str, out: &mut PerformanceModOptions) {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return;
    };

    if let Some(v) = root.get("tickCulling").and_then(Value::as_bool) {
        out.entityculling_tick_culling = Some(v);
    }
    if let Some(v) = root
        .get("tracingDistance")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
    {
        out.entityculling_tracing_distance = Some(v);
    }
    if let Some(v) = root.get("skipEntityCulling").and_then(Value::as_bool) {
        out.entityculling_skip_entity_culling = Some(v);
    }
    if let Some(v) = root.get("skipBlockEntityCulling").and_then(Value::as_bool) {
        out.entityculling_skip_block_entity_culling = Some(v);
    }
}

pub(crate) fn is_disabled_shader_pack(raw: &str) -> bool {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'').trim();
    let lower = trimmed.to_ascii_lowercase();
    matches!(lower.as_str(), "" | "(off)" | "off" | "none" | "(none)")
}

pub fn parse_iris_properties(contents: &str, out: &mut PerformanceModOptions) {
    let mut raw_enable_shaders: Option<bool> = None;
    let mut raw_shader_pack: Option<String> = None;

    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, raw_value)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = raw_value.trim();

        match key {
            "enableShaders" => match value.to_ascii_lowercase().as_str() {
                "true" => raw_enable_shaders = Some(true),
                "false" => raw_enable_shaders = Some(false),
                _ => {}
            },
            "shaderPack" => {
                raw_shader_pack = Some(value.to_string());
            }
            _ => {}
        }
    }

    if let Some(pack) = raw_shader_pack {
        if is_disabled_shader_pack(&pack) {
            out.shader_pack = None;
        } else {
            out.shader_pack = Some(pack);
        }
    }

    if raw_enable_shaders.is_some() || out.shader_pack.is_some() {
        let enabled = raw_enable_shaders == Some(true) && out.shader_pack.is_some();
        out.shaders_enabled = Some(enabled);
    }
}

pub fn parse_dynamic_fps_json(json: &str, out: &mut PerformanceModOptions) {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return;
    };

    if let Some(limit) = root
        .get("states")
        .and_then(|s| s.get("unfocused"))
        .and_then(|u| u.get("frame_rate_target"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
    {
        out.dynamic_fps_unfocused_limit = Some(limit);
    }
}

pub fn parse_vulkanmod_settings_json(json: &str, out: &mut PerformanceModOptions) {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return;
    };

    out.vulkanmod_present = true;
    if let Some(queue) = root
        .get("frameQueueSize")
        .or_else(|| root.get("frame_queue_size"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
    {
        out.vulkanmod_frame_queue_size = Some(queue);
    }
}

pub fn parse_lunar_config_json(
    json: &str,
    video: &mut VideoOptions,
    perf: &mut PerformanceModOptions,
) {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return;
    };

    inspect_lunar_value(&root, video, perf);
}

fn inspect_lunar_value(value: &Value, video: &mut VideoOptions, perf: &mut PerformanceModOptions) {
    let Some(obj) = value.as_object() else {
        return;
    };

    for (key, val) in obj {
        let norm_key = key.to_ascii_lowercase();
        match norm_key.as_str() {
            "renderdistance" | "render_distance" | "chunkdistance" => {
                if let Some(n) = extract_u32(val) {
                    video.render_distance = Some(n);
                }
            }
            "simulationdistance" | "simulation_distance" => {
                if let Some(n) = extract_u32(val) {
                    video.simulation_distance = Some(n);
                }
            }
            "maxfps" | "fpslimit" | "frameratelimit" | "frame_rate_limit" => {
                if let Some(n) = extract_u32(val) {
                    video.max_fps = Some(n);
                    perf.lunar_frame_rate_limit = Some(n);
                }
            }
            "vsync" | "enablevsync" | "enable_vsync" => {
                if let Some(b) = extract_bool(val) {
                    video.vsync = Some(b);
                }
            }
            "entityshadows" | "entity_shadows" => {
                if let Some(b) = extract_bool(val) {
                    video.entity_shadows = Some(b);
                }
            }
            "particles" => {
                if let Some(s) = val.as_str() {
                    video.particles = Some(s.to_ascii_lowercase());
                } else if let Some(n) = val.as_u64() {
                    video.particles = Some(n.to_string());
                }
            }
            "entityculling" | "entity_culling" | "smartculling" | "smart_culling" => {
                if let Some(b) = extract_bool(val) {
                    perf.lunar_entity_culling = Some(b);
                }
            }
            "lazychunkloading" | "lazy_chunk_loading" | "chunkloading" | "chunk_loading" => {
                if let Some(s) = val.as_str() {
                    perf.lunar_lazy_chunk_loading = Some(s.to_string());
                } else if let Some(b) = val.as_bool() {
                    perf.lunar_lazy_chunk_loading = Some(b.to_string());
                }
            }
            "hidefoliage" | "hide_foliage" => {
                if let Some(b) = extract_bool(val) {
                    perf.lunar_hide_foliage = Some(b);
                }
            }
            "performance" | "options" | "settings" | "mods" | "video" | "graphics"
            | "entity_culling_mod" => {
                if val.is_object() {
                    inspect_lunar_value(val, video, perf);
                }
            }
            _ => {
                if val.is_object()
                    && (norm_key.contains("perf")
                        || norm_key.contains("cull")
                        || norm_key.contains("render")
                        || norm_key.contains("fps"))
                {
                    inspect_lunar_value(val, video, perf);
                } else if !val.is_object()
                    && (norm_key.contains("cull")
                        || norm_key.contains("chunk")
                        || norm_key.contains("fps")
                        || norm_key.contains("entity")
                        || norm_key.contains("render")
                        || norm_key.contains("shader")
                        || norm_key.contains("shadow"))
                {
                    perf.lunar_extra_performance_flags
                        .insert(key.clone(), val.clone());
                }
            }
        }
    }
}

fn extract_u32(val: &Value) -> Option<u32> {
    if let Some(n) = val.as_u64() {
        return u32::try_from(n).ok();
    }
    if let Some(obj) = val.as_object() {
        return obj.get("value").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
    }
    None
}

fn extract_bool(val: &Value) -> Option<bool> {
    if let Some(b) = val.as_bool() {
        return Some(b);
    }
    if let Some(obj) = val.as_object() {
        return obj
            .get("value")
            .or_else(|| obj.get("enabled"))
            .and_then(Value::as_bool);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_sodium_entityculling_iris_and_dynamic_fps_configs() {
        let mut perf = PerformanceModOptions::default();

        let sodium = r#"{
            "performance": {
                "chunk_builder_threads": 0,
                "chunk_build_defer_mode": "ALWAYS",
                "animate_only_visible_textures": true,
                "use_entity_culling": true,
                "use_fog_occlusion": true,
                "use_block_face_culling": true,
                "use_no_error_g_l_context": true
            }
        }"#;
        parse_sodium_options_json(sodium, &mut perf);
        assert_eq!(perf.sodium_entity_culling, Some(true));
        assert_eq!(perf.sodium_block_face_culling, Some(true));
        assert_eq!(perf.sodium_fog_occlusion, Some(true));
        assert_eq!(perf.sodium_animate_only_visible_textures, Some(true));
        assert_eq!(perf.sodium_no_error_gl_context, Some(true));
        assert_eq!(perf.sodium_chunk_builder_threads, Some(0));
        assert_eq!(perf.sodium_chunk_build_defer_mode.as_deref(), Some("ALWAYS"));

        let entity_culling = r#"{
            "configVersion": 8,
            "tracingDistance": 128,
            "tickCulling": true
        }"#;
        parse_entityculling_json(entity_culling, &mut perf);
        assert_eq!(perf.entityculling_tracing_distance, Some(128));
        assert_eq!(perf.entityculling_tick_culling, Some(true));

        parse_iris_properties("enableShaders=true\nshaderPack=ComplementaryReimagined.zip\n", &mut perf);
        assert_eq!(perf.shaders_enabled, Some(true));
        assert_eq!(
            perf.shader_pack.as_deref(),
            Some("ComplementaryReimagined.zip")
        );

        let mut iris_off = PerformanceModOptions::default();
        parse_iris_properties("enableShaders=true\nshaderPack=(off)\n", &mut iris_off);
        assert_eq!(iris_off.shaders_enabled, Some(false));
        assert_eq!(iris_off.shader_pack, None);

        let dynamic_fps = r#"{"states":{"unfocused":{"frame_rate_target":10}}}"#;
        parse_dynamic_fps_json(dynamic_fps, &mut perf);
        assert_eq!(perf.dynamic_fps_unfocused_limit, Some(10));
    }

    #[test]
    fn parses_modern_lunar_client_json_layouts() {
        let mut video = VideoOptions::default();
        let mut perf = PerformanceModOptions::default();

        let lunar_perf = r#"{
            "performance": {
                "lazyChunkLoading": "VANILLA",
                "entityCulling": true,
                "hideFoliage": false,
                "renderDistance": 12
            },
            "options": {
                "vsync": { "value": false },
                "frameRateLimit": { "value": 240 }
            }
        }"#;

        parse_lunar_config_json(lunar_perf, &mut video, &mut perf);
        assert_eq!(video.render_distance, Some(12));
        assert_eq!(video.vsync, Some(false));
        assert_eq!(video.max_fps, Some(240));
        assert_eq!(perf.lunar_lazy_chunk_loading.as_deref(), Some("VANILLA"));
        assert_eq!(perf.lunar_entity_culling, Some(true));
        assert_eq!(perf.lunar_hide_foliage, Some(false));
        assert_eq!(perf.lunar_frame_rate_limit, Some(240));
    }
}
