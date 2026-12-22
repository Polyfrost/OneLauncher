package oneclient.diag;

import java.io.RandomAccessFile;
import java.lang.instrument.Instrumentation;
import java.lang.management.GarbageCollectorMXBean;
import java.lang.management.ManagementFactory;
import java.lang.management.MemoryUsage;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Pure Java 8 (classfile v52) premain entry point for non-Fabric loaders and legacy Java 8/17+
 * instances (e.g. Forge 1.8.9, NeoForge, Vanilla). Zero external library dependencies.
 */
public final class BenchAgentPremain {
    private BenchAgentPremain() {}

    public static void premain(String agentArgs, Instrumentation inst) {
        final Config cfg = loadConfig();
        if (!cfg.active) {
            return;
        }

        System.out.println(
                "[OneClient-Diag] Java8-compatible premain active pass="
                        + cfg.passId
                        + " warmup="
                        + cfg.warmupSecs
                        + "s duration="
                        + cfg.durationSecs
                        + "s (java="
                        + System.getProperty("java.version", "unknown")
                        + ")");

        Thread runner =
                new Thread(
                        new Runnable() {
                            @Override
                            public void run() {
                                runMonitor(cfg);
                            }
                        },
                        "oneclient-diag-premain-monitor");
        runner.setDaemon(true);
        runner.start();
    }

    private static void runMonitor(Config cfg) {
        try {
            waitForWorldOrBoot(45_000L);
            if (cfg.warmupSecs > 0) {
                Thread.sleep(cfg.warmupSecs * 1000L);
            }

            long durationMs = Math.max(1L, cfg.durationSecs) * 1000L;
            long endMs = System.currentTimeMillis() + durationMs;
            long peakHeapBytes = 0L;
            long lastGcMs = readTotalGcMillis();
            long maxGcDeltaMs = 0L;

            while (System.currentTimeMillis() < endMs) {
                try {
                    MemoryUsage usage = ManagementFactory.getMemoryMXBean().getHeapMemoryUsage();
                    if (usage.getUsed() > peakHeapBytes) {
                        peakHeapBytes = usage.getUsed();
                    }
                } catch (Throwable ignored) {
                }

                long curGc = readTotalGcMillis();
                if (lastGcMs >= 0L && curGc >= lastGcMs) {
                    long delta = curGc - lastGcMs;
                    if (delta > maxGcDeltaMs) {
                        maxGcDeltaMs = delta;
                    }
                }
                lastGcMs = curGc;

                Thread.sleep(250L);
            }

            writeFallbackTelemetry(cfg, peakHeapBytes, maxGcDeltaMs);
            System.out.println(
                    "[OneClient-Diag] Premain monitor finishing pass=" + cfg.passId + "; exiting JVM.");

            Thread watchdog =
                    new Thread(
                            new Runnable() {
                                @Override
                                public void run() {
                                    try {
                                        Thread.sleep(5000L);
                                        Runtime.getRuntime().halt(0);
                                    } catch (InterruptedException ignored) {
                                    }
                                }
                            },
                            "oneclient-diag-premain-halt");
            watchdog.setDaemon(true);
            watchdog.start();

            System.exit(0);
        } catch (InterruptedException ignored) {
        } catch (Throwable err) {
            System.err.println("[OneClient-Diag] Premain monitor error: " + err);
        }
    }

    private static void waitForWorldOrBoot(long maxWaitMs) throws InterruptedException {
        Path latestLog = Paths.get("logs", "latest.log");
        long start = System.currentTimeMillis();
        long stableFallbackDeadline = start + 18_000L;
        long lastOffset = 0L;

        while (System.currentTimeMillis() - start < maxWaitMs) {
            if (Files.isRegularFile(latestLog)) {
                try {
                    long len = Files.size(latestLog);
                    if (len < lastOffset) {
                        lastOffset = 0L;
                    }
                    if (len > lastOffset) {
                        long readFrom = Math.max(0L, lastOffset - 64L);
                        int toRead = (int) Math.min(262_144L, len - readFrom);
                        if (toRead > 0) {
                            byte[] buf = new byte[toRead];
                            try (RandomAccessFile raf = new RandomAccessFile(latestLog.toFile(), "r")) {
                                raf.seek(readFrom);
                                raf.readFully(buf);
                            }
                            lastOffset = readFrom + toRead;
                            String chunk = new String(buf, StandardCharsets.UTF_8).toLowerCase(Locale.ROOT);
                            if (chunk.contains("logged in")
                                    || chunk.contains("joined game")
                                    || chunk.contains("preparing start region")
                                    || chunk.contains("saving chunks")
                                    || chunk.contains("changing view distance")) {
                                return;
                            }
                        }
                    }
                } catch (Throwable ignored) {
                }
            }
            if (System.currentTimeMillis() >= stableFallbackDeadline) {
                return;
            }
            Thread.sleep(500L);
        }
    }

    private static void writeFallbackTelemetry(
            Config cfg, long peakHeapBytes, long maxGcDeltaMs) {
        try {
            Path outPath = Paths.get("oneclient_diag_telemetry.json");
            if (Files.isRegularFile(outPath)) {
                return;
            }

            Long peakHeapMb =
                    peakHeapBytes > 0L ? Long.valueOf(peakHeapBytes / (1024L * 1024L)) : null;

            List<String> f3Lines = new ArrayList<String>();
            f3Lines.add(
                    "Java: "
                            + System.getProperty("java.version", "unknown")
                            + " ("
                            + System.getProperty("os.arch", "unknown")
                            + ")");
            try {
                MemoryUsage heap = ManagementFactory.getMemoryMXBean().getHeapMemoryUsage();
                long usedMb = heap.getUsed() / (1024L * 1024L);
                long maxMb = heap.getMax() / (1024L * 1024L);
                f3Lines.add("Mem: " + usedMb + " / " + maxMb + " MiB (Peak: " + (peakHeapMb == null ? usedMb : peakHeapMb.longValue()) + " MiB)");
            } catch (Throwable ignored) {
            }

            StringBuilder sb = new StringBuilder();
            sb.append("{\n");
            sb.append("  \"pass_id\": \"").append(escapeJson(cfg.passId)).append("\",\n");
            sb.append("  \"frames_sampled\": null,\n");
            sb.append("  \"avg_fps\": null,\n");
            sb.append("  \"one_percent_low_fps\": null,\n");
            sb.append("  \"zero_point_one_percent_low_fps\": null,\n");
            sb.append("  \"frame_time_p95_ms\": null,\n");
            sb.append("  \"frame_time_p99_ms\": null,\n");
            sb.append("  \"stutter_count_33ms\": null,\n");
            sb.append("  \"stutter_count_50ms\": null,\n");
            sb.append("  \"mspt_avg\": null,\n");
            sb.append("  \"gc_pause_ms_max\": ")
                    .append(String.format(Locale.ROOT, "%.2f", Double.valueOf((double) maxGcDeltaMs)))
                    .append(",\n");
            sb.append("  \"peak_heap_mb\": ")
                    .append(peakHeapMb == null ? "null" : peakHeapMb.toString())
                    .append(",\n");
            sb.append("  \"f3_debug_lines\": [\n");
            for (int i = 0; i < f3Lines.size(); i++) {
                sb.append("    \"").append(escapeJson(f3Lines.get(i))).append("\"");
                if (i + 1 < f3Lines.size()) {
                    sb.append(",");
                }
                sb.append("\n");
            }
            sb.append("  ]\n");
            sb.append("}\n");

            Files.write(outPath, sb.toString().getBytes(StandardCharsets.UTF_8));
        } catch (Throwable err) {
            System.err.println("[OneClient-Diag] Premain telemetry write failed: " + err);
        }
    }

    private static long readTotalGcMillis() {
        long sum = 0L;
        try {
            for (GarbageCollectorMXBean bean : ManagementFactory.getGarbageCollectorMXBeans()) {
                long t = bean.getCollectionTime();
                if (t > 0L) {
                    sum += t;
                }
            }
        } catch (Throwable ignored) {
        }
        return sum;
    }

    private static final class Config {
        boolean active;
        String passId = "unknown";
        int warmupSecs = 15;
        int durationSecs = 30;
    }

    private static Config loadConfig() {
        Config cfg = new Config();
        String propActive = System.getProperty("oneclient.diag.active", "");
        String propPass = System.getProperty("oneclient.diag.passId", "");
        String propWarmup = System.getProperty("oneclient.diag.warmupSecs", "");
        String propDuration = System.getProperty("oneclient.diag.durationSecs", "");

        if ("true".equalsIgnoreCase(propActive.trim())) {
            cfg.active = true;
        }
        if (!propPass.trim().isEmpty()) {
            cfg.passId = propPass.trim();
        }
        cfg.warmupSecs = parsePositiveInt(propWarmup, cfg.warmupSecs);
        cfg.durationSecs = parsePositiveInt(propDuration, cfg.durationSecs);

        try {
            Path cfgFile = Paths.get("config", "oneclient_diag_bench.json");
            if (Files.isRegularFile(cfgFile)) {
                String json = new String(Files.readAllBytes(cfgFile), StandardCharsets.UTF_8);
                if (!cfg.active && json.contains("\"active\": true")) {
                    cfg.active = true;
                }
                if ("unknown".equals(cfg.passId)) {
                    String parsedPass = matchJsonString(json, "pass_id");
                    if (parsedPass != null && !parsedPass.isEmpty()) {
                        cfg.passId = parsedPass;
                    }
                }
                if (propWarmup.isEmpty()) {
                    Integer w = matchJsonInt(json, "warmup_secs");
                    if (w != null && w.intValue() >= 0) {
                        cfg.warmupSecs = w.intValue();
                    }
                }
                if (propDuration.isEmpty()) {
                    Integer d = matchJsonInt(json, "sample_duration_secs");
                    if (d != null && d.intValue() > 0) {
                        cfg.durationSecs = d.intValue();
                    }
                }
            }
        } catch (Throwable ignored) {
        }
        return cfg;
    }

    private static int parsePositiveInt(String raw, int fallback) {
        if (raw == null || raw.trim().isEmpty()) {
            return fallback;
        }
        try {
            int val = Integer.parseInt(raw.trim());
            return val > 0 ? val : fallback;
        } catch (NumberFormatException ignored) {
            return fallback;
        }
    }

    private static String matchJsonString(String json, String key) {
        Pattern p = Pattern.compile("\"" + Pattern.quote(key) + "\"\\s*:\\s*\"([^\"]*)\"");
        Matcher m = p.matcher(json);
        return m.find() ? m.group(1) : null;
    }

    private static Integer matchJsonInt(String json, String key) {
        Pattern p = Pattern.compile("\"" + Pattern.quote(key) + "\"\\s*:\\s*(\\d+)");
        Matcher m = p.matcher(json);
        if (!m.find()) {
            return null;
        }
        try {
            return Integer.valueOf(Integer.parseInt(m.group(1)));
        } catch (NumberFormatException ignored) {
            return null;
        }
    }

    private static String escapeJson(String s) {
        StringBuilder sb = new StringBuilder(s.length() + 8);
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            switch (c) {
                case '\\':
                    sb.append("\\\\");
                    break;
                case '"':
                    sb.append("\\\"");
                    break;
                case '\n':
                    sb.append("\\n");
                    break;
                case '\r':
                    sb.append("\\r");
                    break;
                case '\t':
                    sb.append("\\t");
                    break;
                default:
                    if (c >= 0x20) {
                        sb.append(c);
                    }
                    break;
            }
        }
        return sb.toString();
    }
}
