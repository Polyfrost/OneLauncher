package oneclient.diag;

import java.io.File;
import java.io.RandomAccessFile;
import java.lang.management.GarbageCollectorMXBean;
import java.lang.management.ManagementFactory;
import java.lang.management.MemoryMXBean;
import java.lang.management.MemoryUsage;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collection;
import java.util.Collections;
import java.util.IdentityHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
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
    private static long lastFrameWallNs = -1L;

    private enum Stage {
        WAITING_FOR_WORLD,
        WARMUP,
        STARTING_SPARK,
        CAPTURING,
        WAITING_FOR_SPARK_UPLOAD,
        STOPPING
    }

    private static Stage stage = Stage.WAITING_FOR_WORLD;
    private static long stageStartNs;
    private static boolean sparkStarted;
    private static long sparkLogStartOffset;
    private static long lastSparkPollNs;
    private static long sparkUrlSeenNs = -1L;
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
            lastFrameWallNs = -1L;
            return;
        }
        long nowNs = System.nanoTime();
        if (lastFrameWallNs > 0L) {
            long deltaNs = nowNs - lastFrameWallNs;
            if (deltaNs > 0L && deltaNs < 10_000_000_000L) {
                captureFrameCount++;
                if (frameSampleCount < MAX_FRAME_SAMPLES) {
                    frameTimesNs[frameSampleCount++] = deltaNs;
                }
            }
        }
        lastFrameWallNs = nowNs;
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
                ensureWindowFullscreen(mc);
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
                    sparkStarted = tryDispatchServerCommand(mc, "spark profiler start --thread *");
                    if (sparkStarted) {
                        stage = Stage.STARTING_SPARK;
                        stageStartNs = now;
                    } else {
                        beginCaptureStage(now);
                    }
                }
                break;

            case STARTING_SPARK:
                if (now - stageStartNs >= 250_000_000L) {
                    beginCaptureStage(now);
                }
                break;

            case CAPTURING:
                sampleTickMetrics(mc);
                if (now - stageStartNs >= durationSecs * 1_000_000_000L) {
                    double elapsedSecs = (now - stageStartNs) / 1_000_000_000.0;
                    writeTelemetryFile(mc, elapsedSecs);
                    if (sparkStarted) {
                        sparkLogStartOffset = getLatestLogSize(mc);
                        lastSparkPollNs = now;
                        sparkUrlSeenNs = -1L;
                        tryDispatchServerCommand(mc, "spark profiler stop");
                        stage = Stage.WAITING_FOR_SPARK_UPLOAD;
                        stageStartNs = now;
                        System.out.println(
                                "[OneClient-Diag] Capture complete; waiting up to 20s for Spark upload before exit...");
                    } else {
                        triggerCleanStop(mc);
                    }
                }
                break;

            case WAITING_FOR_SPARK_UPLOAD:
                if (sparkUrlSeenNs > 0L) {
                    if (now - sparkUrlSeenNs >= 500_000_000L) {
                        tryDispatchServerCommand(mc, "spark profiler cancel");
                        triggerCleanStop(mc);
                    }
                    break;
                }
                if (now - lastSparkPollNs >= 250_000_000L) {
                    lastSparkPollNs = now;
                    if (hasNewSparkUploadUrl(mc, sparkLogStartOffset)) {
                        sparkUrlSeenNs = now;
                        System.out.println(
                                "[OneClient-Diag] Detected Spark upload URL; stopping after 500ms settle window...");
                        break;
                    }
                }
                if (now - stageStartNs >= 20_000_000_000L) {
                    tryDispatchServerCommand(mc, "spark profiler cancel");
                    triggerCleanStop(mc);
                }
                break;

            case STOPPING:
                break;
        }
    }

    private static void beginCaptureStage(long nowNs) {
        stage = Stage.CAPTURING;
        stageStartNs = nowNs;
        frameSampleCount = 0;
        captureFrameCount = 0;
        lastFrameWallNs = -1L;
        msptSum = 0.0;
        msptCount = 0;
        peakHeapBytes = 0;
        lastTotalGcMs = readTotalGcMillis();
        maxGcTickDeltaMs = 0;
        System.out.println(
                "[OneClient-Diag] Started "
                        + durationSecs
                        + "s capture for pass="
                        + passId
                        + " (spark="
                        + sparkStarted
                        + ")");
    }

    private static void ensureWindowFullscreen(Minecraft mc) {
        if (mc == null) {
            return;
        }
        try {
            ClassLoader cl = mc.getClass().getClassLoader();
            Class<?> fsMgrClass = Class.forName("dev.kirant.cwb.FullscreenManager", false, cl);
            Object mgr = fsMgrClass.getMethod("getInstance").invoke(null);
            if (mgr != null) {
                Object curMode = fsMgrClass.getMethod("getFullscreenMode").invoke(mgr);
                if (curMode != null && "OFF".equals(curMode.toString())) {
                    @SuppressWarnings({"rawtypes", "unchecked"})
                    Class<? extends Enum> modeEnum =
                            (Class<? extends Enum>)
                                    Class.forName("dev.kirant.cwb.FullscreenMode", false, cl);
                    @SuppressWarnings({"rawtypes", "unchecked"})
                    Object exclusive = Enum.valueOf(modeEnum, "EXCLUSIVE");
                    fsMgrClass.getMethod("setFullscreenMode", modeEnum).invoke(mgr, exclusive);
                    System.out.println(
                            "[OneClient-Diag] Enforced CWB FullscreenMode.EXCLUSIVE in-game");
                }
            }
        } catch (Throwable ignored) {
        }

        try {
            Object window = resolveWindow(mc);
            if (window != null) {
                Object isFs = invokeZeroArg(window, "isFullscreen");
                if (Boolean.FALSE.equals(isFs)) {
                    invokeZeroArg(window, "toggleFullScreen");
                    System.out.println("[OneClient-Diag] Enforced Window.toggleFullScreen() in-game");
                }
            }
        } catch (Throwable ignored) {
        }
    }

    private static Object resolveWindow(Minecraft mc) {
        Object direct = invokeZeroArg(mc, "getWindow");
        if (direct != null) {
            return direct;
        }
        for (Method m : mc.getClass().getMethods()) {
            if (m.getParameterCount() == 0
                    && m.getReturnType().getName().endsWith("Window")) {
                try {
                    return m.invoke(mc);
                } catch (Throwable ignored) {
                }
            }
        }
        for (Field f : mc.getClass().getDeclaredFields()) {
            if (f.getType().getName().endsWith("Window")) {
                try {
                    f.setAccessible(true);
                    return f.get(mc);
                } catch (Throwable ignored) {
                }
            }
        }
        return null;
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
            if (frameSampleCount >= 10) {
                double totalSampleNs = 0.0;
                for (int i = 0; i < frameSampleCount; i++) {
                    totalSampleNs += frameTimesNs[i];
                }
                if (totalSampleNs > 0.0) {
                    avgFps = frameSampleCount / (totalSampleNs / 1_000_000_000.0);
                }
                onePercentLow = computeTimeWeightedOnePercentLowFps(frameTimesNs, frameSampleCount);
            } else if (captureFrameCount > 0 && elapsedSecs > 0.5) {
                avgFps = captureFrameCount / elapsedSecs;
            } else {
                int reportedFps = mc.getFps();
                if (reportedFps > 0) {
                    avgFps = (double) reportedFps;
                }
            }

            Double msptAvg = msptCount > 0 ? (msptSum / msptCount) : null;
            Double gcMax = Double.valueOf(maxGcTickDeltaMs);
            Long peakHeapMb = peakHeapBytes > 0 ? Long.valueOf(peakHeapBytes / (1024L * 1024L)) : null;
            List<String> f3Lines = captureF3DebugLines(mc, avgFps, msptAvg);

            StringBuilder sb = new StringBuilder();
            sb.append("{\n");
            sb.append("  \"pass_id\": \"").append(escapeJson(passId)).append("\",\n");
            sb.append("  \"frames_sampled\": ").append(captureFrameCount).append(",\n");
            sb.append("  \"avg_fps\": ").append(fmtOpt(avgFps)).append(",\n");
            sb.append("  \"one_percent_low_fps\": ").append(fmtOpt(onePercentLow)).append(",\n");
            sb.append("  \"mspt_avg\": ").append(fmtOpt(msptAvg)).append(",\n");
            sb.append("  \"gc_pause_ms_max\": ").append(fmtOpt(gcMax)).append(",\n");
            sb.append("  \"peak_heap_mb\": ").append(peakHeapMb == null ? "null" : peakHeapMb).append(",\n");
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
            System.out.println(
                    "[OneClient-Diag] Wrote telemetry to "
                            + outPath
                            + " (avgFps="
                            + fmtOpt(avgFps)
                            + ", 1%Low="
                            + fmtOpt(onePercentLow)
                            + ", mspt="
                            + fmtOpt(msptAvg)
                            + ", f3Lines="
                            + f3Lines.size()
                            + ")");
        } catch (Throwable err) {
            System.err.println("[OneClient-Diag] Failed to write telemetry file: " + err);
        }
    }

    public static Double computeTimeWeightedOnePercentLowFps(long[] samples, int count) {
        if (samples == null || count < 10 || count > samples.length) {
            return null;
        }
        double totalSampleNs = 0.0;
        for (int i = 0; i < count; i++) {
            if (samples[i] > 0L) {
                totalSampleNs += samples[i];
            }
        }
        if (totalSampleNs <= 0.0) {
            return null;
        }
        double avgFps = count / (totalSampleNs / 1_000_000_000.0);
        long[] sorted = Arrays.copyOf(samples, count);
        Arrays.sort(sorted);

        double targetTailNs = totalSampleNs * 0.01;
        if (targetTailNs <= 0.0) {
            return null;
        }
        double remainingNs = targetTailNs;
        double weightedFrames = 0.0;
        for (int i = count - 1; i >= 0 && remainingNs > 0.0; i--) {
            double d = (double) sorted[i];
            if (d <= 0.0) {
                continue;
            }
            if (d >= remainingNs) {
                weightedFrames += remainingNs / d;
                remainingNs = 0.0;
                break;
            }
            weightedFrames += 1.0;
            remainingNs -= d;
        }
        if (weightedFrames <= 0.0) {
            return null;
        }
        double lowFps = weightedFrames / (targetTailNs / 1_000_000_000.0);
        return Double.valueOf(Math.min(avgFps, lowFps));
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
                                Thread.sleep(15_000L);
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

    private static List<String> captureF3DebugLines(
            Minecraft mc, Double avgFps, Double msptAvg) {
        Set<String> collected = new LinkedHashSet<>();

        try {
            Object overlay = resolveDebugOverlay(mc);
            if (overlay != null) {
                // Attempt 1: MC 1.20 - 1.21 / modded methods on DebugScreenOverlay
                appendStringCollection(collected, invokeZeroArg(overlay, "getDebugInfo"));
                appendStringCollection(collected, invokeZeroArg(overlay, "getGameInformation"));
                appendStringCollection(collected, invokeZeroArg(overlay, "getSystemInformation"));

                // Attempt 2: MC 26.x DebugScreenEntries + DebugScreenDisplayer
                if (collected.isEmpty()) {
                    collectModern26DebugEntries(mc, overlay, collected);
                }
            }
        } catch (Throwable err) {
            System.err.println("[OneClient-Diag] F3 overlay capture fallback: " + err);
        }

        // Guarantee key runtime F3 diagnostics if overlay extraction was minimal or stripped
        if (collected.size() < 4) {
            try {
                Field fpsStringField = findFieldByName(mc.getClass(), "fpsString");
                if (fpsStringField != null) {
                    fpsStringField.setAccessible(true);
                    Object val = fpsStringField.get(mc);
                    if (val instanceof String && !((String) val).trim().isEmpty()) {
                        collected.add((String) val);
                    }
                }
            } catch (Throwable ignored) {
            }
            if (avgFps != null) {
                collected.add(
                        String.format(Locale.ROOT, "Benchmark Avg FPS: %.1f (mc.getFps=%d)", avgFps, mc.getFps()));
            }
            if (msptAvg != null) {
                collected.add(String.format(Locale.ROOT, "Integrated Server Avg MSPT: %.2f ms", msptAvg));
            }
            try {
                MemoryUsage heap = ManagementFactory.getMemoryMXBean().getHeapMemoryUsage();
                long usedMb = heap.getUsed() / (1024L * 1024L);
                long maxMb = heap.getMax() / (1024L * 1024L);
                collected.add(
                        "Java: "
                                + System.getProperty("java.version", "unknown")
                                + " ("
                                + System.getProperty("os.arch", "unknown")
                                + ") | Heap: "
                                + usedMb
                                + " / "
                                + maxMb
                                + " MiB");
            } catch (Throwable ignored) {
            }
        }

        List<String> out = new ArrayList<>();
        for (String line : collected) {
            if (line == null) {
                continue;
            }
            String clean = stripMcFormattingCodes(line).trim();
            if (!clean.isEmpty()) {
                out.add(clean);
                if (out.size() >= 80) {
                    break;
                }
            }
        }
        return out;
    }

    private static Object resolveDebugOverlay(Minecraft mc) {
        Object direct = invokeZeroArg(mc, "getDebugOverlay");
        if (direct != null) {
            return direct;
        }
        for (Method m : mc.getClass().getMethods()) {
            if (m.getParameterCount() == 0
                    && m.getReturnType().getName().contains("DebugScreenOverlay")) {
                try {
                    return m.invoke(mc);
                } catch (Throwable ignored) {
                }
            }
        }
        for (Field f : mc.getClass().getDeclaredFields()) {
            if (f.getType().getName().contains("DebugScreenOverlay")) {
                try {
                    f.setAccessible(true);
                    return f.get(mc);
                } catch (Throwable ignored) {
                }
            }
        }
        return null;
    }

    private static void collectModern26DebugEntries(
            Minecraft mc, Object overlay, Set<String> collected) {
        try {
            ClassLoader cl = mc.getClass().getClassLoader();
            Class<?> entriesClass =
                    Class.forName("net.minecraft.client.gui.components.debug.DebugScreenEntries", false, cl);
            Class<?> displayerClass =
                    Class.forName("net.minecraft.client.gui.components.debug.DebugScreenDisplayer", false, cl);
            Class<?> entryClass =
                    Class.forName("net.minecraft.client.gui.components.debug.DebugScreenEntry", false, cl);

            Object allEntriesObj = entriesClass.getMethod("allEntries").invoke(null);
            if (!(allEntriesObj instanceof Map<?, ?>)) {
                return;
            }
            @SuppressWarnings("unchecked")
            Map<Object, Object> allEntries = (Map<Object, Object>) allEntriesObj;

            Object level = null;
            try {
                Field levelField = findFieldByName(mc.getClass(), "level");
                if (levelField != null) {
                    levelField.setAccessible(true);
                    level = levelField.get(mc);
                }
            } catch (Throwable ignored) {
            }
            Object clientChunk = invokeZeroArg(overlay, "getClientChunk");
            Object serverChunk = invokeZeroArg(overlay, "getServerChunk");

            final List<String> priorityLines = new ArrayList<>();
            final List<String> regularLines = new ArrayList<>();
            final List<String> groupLines = new ArrayList<>();

            Object displayerProxy =
                    Proxy.newProxyInstance(
                            cl,
                            new Class<?>[] {displayerClass},
                            (proxy, method, args) -> {
                                String name = method.getName();
                                if (args != null) {
                                    if ("addPriorityLine".equals(name) && args.length == 1 && args[0] instanceof String) {
                                        priorityLines.add((String) args[0]);
                                    } else if ("addLine".equals(name) && args.length == 1 && args[0] instanceof String) {
                                        regularLines.add((String) args[0]);
                                    } else if ("addToGroup".equals(name) && args.length == 2) {
                                        if (args[1] instanceof String) {
                                            groupLines.add((String) args[1]);
                                        } else if (args[1] instanceof Collection<?>) {
                                            for (Object item : (Collection<?>) args[1]) {
                                                if (item instanceof String) {
                                                    groupLines.add((String) item);
                                                }
                                            }
                                        }
                                    }
                                }
                                return null;
                            });

            Method displayMethod = null;
            for (Method m : entryClass.getMethods()) {
                if ("display".equals(m.getName()) && m.getParameterCount() == 4) {
                    displayMethod = m;
                    break;
                }
            }
            if (displayMethod == null) {
                return;
            }

            List<Object> orderedEntries = new ArrayList<>();
            try {
                Field debugEntriesField = findFieldByName(mc.getClass(), "debugEntries");
                if (debugEntriesField != null) {
                    debugEntriesField.setAccessible(true);
                    Object entryList = debugEntriesField.get(mc);
                    Object enabledIds = invokeZeroArg(entryList, "getCurrentlyEnabled");
                    if (enabledIds instanceof Collection<?>) {
                        for (Object id : (Collection<?>) enabledIds) {
                            Object entry = allEntries.get(id);
                            if (entry != null) {
                                orderedEntries.add(entry);
                            }
                        }
                    }
                }
            } catch (Throwable ignored) {
            }
            if (orderedEntries.isEmpty()) {
                orderedEntries.addAll(allEntries.values());
            }

            for (Object entry : orderedEntries) {
                try {
                    displayMethod.invoke(entry, displayerProxy, level, clientChunk, serverChunk);
                } catch (Throwable ignored) {
                }
            }

            collected.addAll(priorityLines);
            collected.addAll(regularLines);
            collected.addAll(groupLines);
        } catch (Throwable ignored) {
        }
    }

    private static Object invokeZeroArg(Object target, String methodName) {
        if (target == null) {
            return null;
        }
        Class<?> cls = target.getClass();
        while (cls != null) {
            try {
                Method m = cls.getDeclaredMethod(methodName);
                m.setAccessible(true);
                return m.invoke(target);
            } catch (NoSuchMethodException ignored) {
                cls = cls.getSuperclass();
            } catch (Throwable ignored) {
                return null;
            }
        }
        return null;
    }

    private static Field findFieldByName(Class<?> cls, String name) {
        Class<?> cur = cls;
        while (cur != null) {
            try {
                return cur.getDeclaredField(name);
            } catch (NoSuchFieldException ignored) {
                cur = cur.getSuperclass();
            }
        }
        return null;
    }

    private static void appendStringCollection(Set<String> target, Object maybeCollection) {
        if (!(maybeCollection instanceof Collection<?>)) {
            return;
        }
        for (Object item : (Collection<?>) maybeCollection) {
            if (item instanceof String) {
                target.add((String) item);
            }
        }
    }

    private static String stripMcFormattingCodes(String s) {
        StringBuilder out = new StringBuilder(s.length());
        for (int i = 0; i < s.length(); i++) {
            char ch = s.charAt(i);
            if (ch == '\u00A7' && i + 1 < s.length()) {
                i++;
                continue;
            }
            out.append(ch);
        }
        return out.toString();
    }

    private static String fmtOpt(Double val) {
        return val == null ? "null" : String.format(Locale.ROOT, "%.2f", val);
    }

    private static long getLatestLogSize(Minecraft mc) {
        try {
            File baseDir = mc.gameDirectory != null ? mc.gameDirectory : new File(".");
            Path logPath = baseDir.toPath().resolve("logs").resolve("latest.log");
            if (Files.isRegularFile(logPath)) {
                return Files.size(logPath);
            }
        } catch (Throwable ignored) {
        }
        return 0L;
    }

    private static boolean hasNewSparkUploadUrl(Minecraft mc, long offset) {
        try {
            File baseDir = mc.gameDirectory != null ? mc.gameDirectory : new File(".");
            Path logPath = baseDir.toPath().resolve("logs").resolve("latest.log");
            if (!Files.isRegularFile(logPath)) {
                return false;
            }
            long len = Files.size(logPath);
            if (len <= 0L) {
                return false;
            }
            long start = (offset >= 0L && offset <= len) ? offset : Math.max(0L, len - 65_536L);
            int toRead = (int) Math.min(262_144L, len - start);
            if (toRead <= 0) {
                return false;
            }
            byte[] buf = new byte[toRead];
            try (RandomAccessFile raf = new RandomAccessFile(logPath.toFile(), "r")) {
                raf.seek(start);
                raf.readFully(buf);
            }
            String chunk = new String(buf, StandardCharsets.UTF_8);
            return chunk.contains("https://spark.lucko.me/");
        } catch (Throwable ignored) {
            return false;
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
                    if (c < 0x20) {
                        sb.append(String.format(Locale.ROOT, "\\u%04x", (int) c));
                    } else {
                        sb.append(c);
                    }
                    break;
            }
        }
        return sb.toString();
    }
}
