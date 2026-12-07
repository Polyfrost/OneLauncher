package oneclient.diag;

import java.io.File;
import java.lang.management.GarbageCollectorMXBean;
import java.lang.management.ManagementFactory;
import java.lang.management.MemoryMXBean;
import java.lang.reflect.Field;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.Arrays;
import java.util.Collections;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import net.minecraft.client.Minecraft;
import net.minecraft.client.gui.components.Button;
import net.minecraft.client.gui.components.events.GuiEventListener;
import net.minecraft.client.gui.screens.PauseScreen;
import net.minecraft.client.gui.screens.Screen;
import net.minecraft.client.server.IntegratedServer;
import net.minecraft.network.chat.Component;

public final class BenchRuntime {
    private static volatile boolean initialized;
    private static volatile boolean active;
    private static volatile String passId = "unknown";
    private static volatile int warmupSecs = 3;
    private static volatile int durationSecs = 30;

    private static final int MAX_FRAME_SAMPLES = 60_000;
    private static final long[] frameTimesNs = new long[MAX_FRAME_SAMPLES];
    private static int frameSampleCount;
    private static long captureFrameCount;
    private static long lastObservedFrameTimeNs = -1L;

    private enum Stage {
        WAITING_FOR_WORLD,
        WARMUP,
        CAPTURING,
        WAITING_FOR_SPARK_UPLOAD,
        STOPPING
    }

    private static Stage stage = Stage.WAITING_FOR_WORLD;
    private static long stageStartNs;
    private static boolean sparkStarted;
    private static double msptSum;
    private static long msptCount;
    private static long peakHeapBytes;
    private static long lastTotalGcMs = -1L;
    private static long maxGcTickDeltaMs;
    private static boolean fallbackThreadStarted;

    private static final Set<Screen> clickedScreens =
            Collections.newSetFromMap(new IdentityHashMap<>());

    private BenchRuntime() {}

    public static synchronized void init(boolean fromJavaAgent) {
        if (initialized) {
            return;
        }
        initialized = true;
        loadConfig();
        if (!active) {
            return;
        }
        System.out.println(
                "[OneClient-Diag] Benchmark harness active pass="
                        + passId
                        + " warmup="
                        + warmupSecs
                        + "s duration="
                        + durationSecs
                        + "s");

        if (fromJavaAgent
                && BenchRuntime.class.getClassLoader().getResource("net/minecraft/client/Minecraft.class")
                        == null) {
            startLegacyTimingFallbackThread();
        }
    }

    public static boolean isActive() {
        if (!initialized) {
            init(false);
        }
        return active;
    }

    private static void loadConfig() {
        String propActive = System.getProperty("oneclient.diag.active", "");
        String propPass = System.getProperty("oneclient.diag.passId", "");
        String propWarmup = System.getProperty("oneclient.diag.warmupSecs", "");
        String propDuration = System.getProperty("oneclient.diag.durationSecs", "");

        if ("true".equalsIgnoreCase(propActive.trim())) {
            active = true;
        }
        if (!propPass.trim().isEmpty()) {
            passId = propPass.trim();
        }
        warmupSecs = parsePositiveInt(propWarmup, warmupSecs);
        durationSecs = parsePositiveInt(propDuration, durationSecs);

        try {
            Path cfg = Paths.get("config", "oneclient_diag_bench.json");
            if (Files.isRegularFile(cfg)) {
                String json = new String(Files.readAllBytes(cfg), StandardCharsets.UTF_8);
                if (!active && json.contains("\"active\": true")) {
                    active = true;
                }
                if ("unknown".equals(passId)) {
                    String fromJson = matchJsonString(json, "pass_id");
                    if (fromJson != null && !fromJson.isEmpty()) {
                        passId = fromJson;
                    }
                }
                if (propWarmup.isEmpty()) {
                    Integer w = matchJsonInt(json, "warmup_secs");
                    if (w != null && w >= 0) {
                        warmupSecs = w;
                    }
                }
                if (propDuration.isEmpty()) {
                    Integer d = matchJsonInt(json, "sample_duration_secs");
                    if (d != null && d > 0) {
                        durationSecs = d;
                    }
                }
            }
        } catch (Throwable ignored) {
        }
    }

    public static void onRenderFrame(long frameTimeNs) {
        if (!active || stage != Stage.CAPTURING) {
            return;
        }
        if (frameTimeNs <= 0L || frameTimeNs > 10_000_000_000L) {
            return;
        }
        // runTick can fire quickly; avoid double-counting an identical cached nano delta if zero-work
        if (frameTimeNs == lastObservedFrameTimeNs && captureFrameCount > 0) {
            // still possible at locked FPS, so only skip negative/zero; accept actual positive frame times
        }
        lastObservedFrameTimeNs = frameTimeNs;
        captureFrameCount++;
        if (frameSampleCount < MAX_FRAME_SAMPLES) {
            frameTimesNs[frameSampleCount++] = frameTimeNs;
        }
    }

    public static void onClientTick(Minecraft mc) {
        if (!isActive() || mc == null) {
            return;
        }

        if (mc.level == null || mc.player == null) {
            tryAutoBypassConfirmationScreen(mc);
            return;
        }

        if (mc.options != null && mc.options.pauseOnLostFocus) {
            mc.options.pauseOnLostFocus = false;
        }
        if (mc.gui != null && mc.gui.screen() instanceof PauseScreen) {
            mc.gui.setScreen(null);
        }

        long now = System.nanoTime();
        switch (stage) {
            case WAITING_FOR_WORLD:
                stage = Stage.WARMUP;
                stageStartNs = now;
                System.out.println(
                        "[OneClient-Diag] Benchmark world entered for pass="
                                + passId
                                + "; warming up for "
                                + warmupSecs
                                + "s");
                break;

            case WARMUP:
                if (now - stageStartNs >= warmupSecs * 1_000_000_000L) {
                    stage = Stage.CAPTURING;
                    stageStartNs = now;
                    frameSampleCount = 0;
                    captureFrameCount = 0;
                    msptSum = 0.0;
                    msptCount = 0;
                    peakHeapBytes = 0;
                    lastTotalGcMs = readTotalGcMillis();
                    maxGcTickDeltaMs = 0;
                    sparkStarted = tryDispatchServerCommand(mc, "spark profiler start");
                    System.out.println(
                            "[OneClient-Diag] Started "
                                    + durationSecs
                                    + "s capture for pass="
                                    + passId
                                    + " (spark="
                                    + sparkStarted
                                    + ")");
                }
                break;

            case CAPTURING:
                sampleTickMetrics(mc);
                if (now - stageStartNs >= durationSecs * 1_000_000_000L) {
                    double elapsedSecs = (now - stageStartNs) / 1_000_000_000.0;
                    writeTelemetryFile(mc, elapsedSecs);
                    if (sparkStarted) {
                        tryDispatchServerCommand(mc, "spark profiler stop");
                        stage = Stage.WAITING_FOR_SPARK_UPLOAD;
                        stageStartNs = now;
                        System.out.println(
                                "[OneClient-Diag] Capture complete; waiting 5s for Spark upload before exit...");
                    } else {
                        triggerCleanStop(mc);
                    }
                }
                break;

            case WAITING_FOR_SPARK_UPLOAD:
                if (now - stageStartNs >= 5_000_000_000L) {
                    triggerCleanStop(mc);
                }
                break;

            case STOPPING:
                break;
        }
    }

    private static void tryAutoBypassConfirmationScreen(Minecraft mc) {
        if (mc.gui == null) {
            return;
        }
        Screen screen = mc.gui.screen();
        if (screen == null || clickedScreens.contains(screen)) {
            return;
        }
        List<? extends GuiEventListener> children = screen.children();
        if (children == null || children.isEmpty()) {
            return;
        }

        for (GuiEventListener listener : children) {
            if (!(listener instanceof Button)) {
                continue;
            }
            Button btn = (Button) listener;
            if (!btn.active || !btn.visible) {
                continue;
            }
            Component msg = btn.getMessage();
            String label = msg != null ? msg.getString().trim().toLowerCase(Locale.ROOT) : "";
            if (label.contains("i know what i'm doing")
                    || label.equals("proceed")
                    || label.equals("continue")
                    || label.contains("safe mode")) {
                clickedScreens.add(screen);
                try {
                    Field onPressField = Button.class.getDeclaredField("onPress");
                    onPressField.setAccessible(true);
                    Button.OnPress onPress = (Button.OnPress) onPressField.get(btn);
                    if (onPress != null) {
                        System.out.println(
                                "[OneClient-Diag] Auto-clicking confirmation button '"
                                        + label
                                        + "' on "
                                        + screen.getClass().getSimpleName());
                        onPress.onPress(btn);
                        return;
                    }
                } catch (Throwable err) {
                    System.err.println("[OneClient-Diag] Button auto-click failed: " + err);
                }
            }
        }
    }

    private static boolean tryDispatchServerCommand(Minecraft mc, String command) {
        try {
            if (BenchRuntime.class
                            .getClassLoader()
                            .getResource("me/lucko/spark/common/SparkPlatform.class")
                    == null) {
                return false;
            }
            IntegratedServer server = mc.getSingleplayerServer();
            if (server == null) {
                return false;
            }
            server.execute(
                    () -> {
                        try {
                            server.getCommands()
                                    .performPrefixedCommand(
                                            server.createCommandSourceStack(), command);
                        } catch (Throwable ignored) {
                        }
                    });
            return true;
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static void sampleTickMetrics(Minecraft mc) {
        try {
            IntegratedServer server = mc.getSingleplayerServer();
            if (server != null) {
                double mspt = server.getAverageTickTimeNanos() / 1_000_000.0;
                if (mspt >= 0.0 && mspt < 10_000.0) {
                    msptSum += mspt;
                    msptCount++;
                }
            }
        } catch (Throwable ignored) {
        }

        try {
            MemoryMXBean mem = ManagementFactory.getMemoryMXBean();
            long used = mem.getHeapMemoryUsage().getUsed();
            if (used > peakHeapBytes) {
                peakHeapBytes = used;
            }
        } catch (Throwable ignored) {
        }

        long currentGc = readTotalGcMillis();
        if (lastTotalGcMs >= 0 && currentGc >= lastTotalGcMs) {
            long delta = currentGc - lastTotalGcMs;
            if (delta > maxGcTickDeltaMs) {
                maxGcTickDeltaMs = delta;
            }
        }
        lastTotalGcMs = currentGc;
    }

    private static long readTotalGcMillis() {
        long sum = 0;
        try {
            for (GarbageCollectorMXBean bean : ManagementFactory.getGarbageCollectorMXBeans()) {
                long t = bean.getCollectionTime();
                if (t > 0) {
                    sum += t;
                }
            }
        } catch (Throwable ignored) {
        }
        return sum;
    }

    private static void writeTelemetryFile(Minecraft mc, double elapsedSecs) {
        try {
            File baseDir = mc.gameDirectory != null ? mc.gameDirectory : new File(".");
            Path outPath = baseDir.toPath().resolve("oneclient_diag_telemetry.json");

            Double avgFps = null;
            Double onePercentLow = null;
            if (captureFrameCount > 0 && elapsedSecs > 0.5) {
                avgFps = captureFrameCount / elapsedSecs;
            } else {
                int reportedFps = mc.getFps();
                if (reportedFps > 0) {
                    avgFps = (double) reportedFps;
                }
            }

            if (frameSampleCount >= 10) {
                long[] sorted = Arrays.copyOf(frameTimesNs, frameSampleCount);
                Arrays.sort(sorted);
                int lowCount = Math.max(1, (int) Math.ceil(frameSampleCount * 0.01));
                double slowestSumNs = 0.0;
                for (int i = frameSampleCount - lowCount; i < frameSampleCount; i++) {
                    slowestSumNs += sorted[i];
                }
                double slowestAvgNs = slowestSumNs / lowCount;
                if (slowestAvgNs > 0.0) {
                    onePercentLow = 1_000_000_000.0 / slowestAvgNs;
                }
            }

            Double msptAvg = msptCount > 0 ? (msptSum / msptCount) : null;
            Double gcMax = Double.valueOf(maxGcTickDeltaMs);
            Long peakHeapMb = peakHeapBytes > 0 ? Long.valueOf(peakHeapBytes / (1024L * 1024L)) : null;

            StringBuilder sb = new StringBuilder();
            sb.append("{\n");
            sb.append("  \"pass_id\": \"").append(escapeJson(passId)).append("\",\n");
            sb.append("  \"frames_sampled\": ").append(captureFrameCount).append(",\n");
            sb.append("  \"avg_fps\": ").append(fmtOpt(avgFps)).append(",\n");
            sb.append("  \"one_percent_low_fps\": ").append(fmtOpt(onePercentLow)).append(",\n");
            sb.append("  \"mspt_avg\": ").append(fmtOpt(msptAvg)).append(",\n");
            sb.append("  \"gc_pause_ms_max\": ").append(fmtOpt(gcMax)).append(",\n");
            sb.append("  \"peak_heap_mb\": ").append(peakHeapMb == null ? "null" : peakHeapMb).append("\n");
            sb.append("}\n");

            Files.write(outPath, sb.toString().getBytes(StandardCharsets.UTF_8));
            System.out.println(
                    "[OneClient-Diag] Wrote telemetry to "
                            + outPath
                            + " (avgFps="
                            + fmtOpt(avgFps)
                            + ", 1%Low="
                            + fmtOpt(onePercentLow)
                            + ", mspt="
                            + fmtOpt(msptAvg)
                            + ")");
        } catch (Throwable err) {
            System.err.println("[OneClient-Diag] Failed to write telemetry file: " + err);
        }
    }

    private static void triggerCleanStop(Minecraft mc) {
        if (stage == Stage.STOPPING) {
            return;
        }
        stage = Stage.STOPPING;
        System.out.println("[OneClient-Diag] Auto-closing Minecraft after pass=" + passId);

        Thread watchdog =
                new Thread(
                        () -> {
                            try {
                                Thread.sleep(10_000L);
                                System.out.println("[OneClient-Diag] Forcing clean JVM exit after timeout.");
                                Runtime.getRuntime().halt(0);
                            } catch (InterruptedException ignored) {
                            }
                        },
                        "oneclient-diag-halt-watchdog");
        watchdog.setDaemon(true);
        watchdog.start();

        mc.stop();
    }

    private static void startLegacyTimingFallbackThread() {
        if (fallbackThreadStarted) {
            return;
        }
        fallbackThreadStarted = true;
        Thread t =
                new Thread(
                        () -> {
                            try {
                                Thread.sleep((long) (warmupSecs + durationSecs + 15) * 1000L);
                                System.out.println("[OneClient-Diag] Fallback timer halting process.");
                                System.exit(0);
                            } catch (InterruptedException ignored) {
                            }
                        },
                        "oneclient-diag-legacy-timer");
        t.setDaemon(true);
        t.start();
    }

    private static int parsePositiveInt(String raw, int defaultVal) {
        if (raw == null || raw.trim().isEmpty()) {
            return defaultVal;
        }
        try {
            int parsed = Integer.parseInt(raw.trim());
            return parsed > 0 ? parsed : defaultVal;
        } catch (NumberFormatException ignored) {
            return defaultVal;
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

    private static String fmtOpt(Double val) {
        return val == null ? "null" : String.format(Locale.ROOT, "%.2f", val);
    }

    private static String escapeJson(String s) {
        return s.replace("\\", "\\\\").replace("\"", "\\\"");
    }
}
