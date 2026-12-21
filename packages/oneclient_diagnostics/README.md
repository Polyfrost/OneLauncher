# `oneclient_diagnostics`

Native, privacy-first automated performance diagnostic and multi-pass benchmarking engine for **OneClient / OneLauncher**.

This crate provides the core auditing, configuration inspection, benchmark planning, embedded JVM telemetry staging, and privacy-redacted report publishing logic used by `oneclient_core` and `oneclient_app`.

## Module Map

| Module | Key Files | Responsibilities |
| :--- | :--- | :--- |
| [`src/env_audit/`](./src/env_audit/) | `mod.rs`, `gpu.rs`, `hardware.rs`, `ram_advisor.rs`, `processes.rs`, `startup.rs`, `event_log.rs` | Native Win32 DXGI GPU & physical RAM detection (`< 1 ms`), discrete/integrated/hybrid GPU classification, heap budget advisor, and opt-in background process, screen-recorder/replay-buffer (`OBS`, `Medal`, `Outplayed`, `ShadowPlay`, `ReLive`, `Game DVR`), Windows `HKCU\...\Run` startup-app, and Windows Event Viewer TDR/OOM/WHEA/crash auditing. |
| [`src/config_scraper/`](./src/config_scraper/) | `mod.rs`, `launchers.rs`, `options.rs`, `mod_configs.rs` | Opt-in config and launcher profile scraping (`options.txt`, Java path, sanitized JVM flags, loader version, window resolution, mod count, and performance mod configs for Sodium, EntityCulling, Iris, Dynamic FPS, VulkanMod) across OneClient, Prism, Modrinth App, Pandora, and Lunar. |
| [`src/benchmark/`](./src/benchmark/) | `mod.rs`, `categories.rs`, `mod_metadata.rs`, `graphics_api.rs`, `world_routing.rs`, `bench_agent.rs` | Parallel JAR metadata parsing (`fabric.mod.json`, `quilt.mod.json`, `mods.toml`, `mcmod.info`, nested JiJ), recursive dependency closure, Standard (3-Pass) / Advanced (5-Pass) / Custom planners with redundant-pass auto-skipping, OpenGL vs. Vulkan API matrix (`KeepDefault`, `preferredGraphicsBackend` on MC `26.2+`, and `VulkanModToggle` renderer partitioning on `< 26.2`), version-matched `level.dat` synthesis, and telemetry agent staging (`0.1% Low FPS`, `p95`/`p99` ms, stutter counts, plus 1 Hz host CPU/RAM pass telemetry). |
| [`src/report/`](./src/report/) | `mod.rs`, `payload.rs`, `upload.rs` | Markdown (with top-of-report Quick Links & **Executive Summary / Automated Bottleneck Analysis**) and JSON report generation, space-aware plain and JSON-escaped user-path & token redaction, `mclo.gs` upload, and clipboard publishing. |
| [`java_agent/`](./java_agent/) | `src/`, `resources/`, `stubs/` | Source for the embedded dual-namespace telemetry harness packaged at [`assets/oneclient-diag-benchmark.jar`](./assets/oneclient-diag-benchmark.jar): Java 8 (`--release 8`) premain entrypoint for legacy instances, plus Java 17 (`--release 17`) runtime and Mixins targeting both Fabric Intermediary (`1.16–1.21.11`, including `DatapackLoadFailureScreen`/`class_5346`) and Mojang unobfuscated (`26.1+`) with 8 minimal compile-time target stubs. |

## Running Tests

```sh
cargo test -p oneclient_diagnostics
```

## Included Examples

The crate ships three runnable examples under [`examples/`](./examples/):

```sh
# Hardware, GPU topology, RAM advisor, and environment audit
cargo run -p oneclient_diagnostics --example env_audit

# Config scraping and benchmark plan generation
cargo run -p oneclient_diagnostics --example module2_diagnostics

# Report rendering, redaction, and publishing preview
cargo run -p oneclient_diagnostics --example publish_report
```

## Integration

- **Async Orchestrator & Crash Recovery:** [`../oneclient_core/src/diagnostics_runner.rs`](../oneclient_core/src/diagnostics_runner.rs)
- **External Launcher Scanner (11 launchers + manual folder):** [`../oneclient_core/src/diagnostics_external.rs`](../oneclient_core/src/diagnostics_external.rs)
- **Desktop UI Modal (Freya):** [`../oneclient_app/src/view/app/cluster/diagnostics.rs`](../oneclient_app/src/view/app/cluster/diagnostics.rs)
