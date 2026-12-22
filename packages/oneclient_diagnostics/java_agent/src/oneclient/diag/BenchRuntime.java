package oneclient.diag;

import java.io.File;
import java.io.RandomAccessFile;
import java.lang.management.GarbageCollectorMXBean;
import java.lang.management.ManagementFactory;
import java.lang.management.MemoryMXBean;
import java.lang.management.MemoryUsage;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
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
import java.util.concurrent.Executor;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Namespace-agnostic in-game benchmark runtime supporting both Mojang unobfuscated builds
 * (MC 26.1+) and Fabric Intermediary builds (MC 1.16 - 1.21.11) without hard compile-time
 * references to {@code net.minecraft.*} classes.
 */
public final class BenchRuntime {
    private static volatile boolean initialized;
    private static volatile boolean active;
    private static volatile boolean tickHookConfirmed;
    private static volatile String passId = "unknown";
    private static volatile int warmupSecs = 15;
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
    private static final String BENCHMARK_WORLD_FOLDER = "oneclient_perf_benchmark";
    private static final String BENCHMARK_WORLD_MARKER = ".oneclient_diag_temp";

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
    private static boolean otherWorldReported;
    private static boolean playerPicksWorld;

    // Cached reflection handles resolved once for the runtime Minecraft class so CAPTURING ticks
    // incur near-zero overhead and zero per-tick reflection scans.
    private static volatile Class<?> cachedMcClass;
    private static Field cachedLevelField;
    private static Field cachedPlayerField;
    private static Field cachedOptionsField;
    private static Field cachedPauseOnLostFocusField;
    private static Field cachedGuiField;
    private static Method cachedGuiScreenMethod;
    private static Method cachedGuiSetScreenMethod;
    private static Field cachedDirectScreenField;
    private static Method cachedDirectSetScreenMethod;
    private static Field cachedGameDirField;
    private static Method cachedGetServerMethod;
    private static Field cachedServerField;
    private static Method cachedServerAvgTickNanosMethod;
    private static Method cachedServerAvgTickMsMethod;

    private static final Set<Object> clickedScreens =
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

        ClassLoader cl = BenchRuntime.class.getClassLoader();
        boolean hasOfficialMc =
                cl != null && cl.getResource("net/minecraft/client/Minecraft.class") != null;
        boolean hasIntermediaryMc =
                cl != null && cl.getResource("net/minecraft/class_310.class") != null;

        if (!hasOfficialMc && !hasIntermediaryMc) {
            startLegacyTimingFallbackThread();
        } else {
            startHookVerificationWatchdog();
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

    public static void onClientTick(Object mc) {
        if (!isActive() || mc == null) {
            return;
        }
        if (!tickHookConfirmed) {
            tickHookConfirmed = true;
        }
        ensureMcReflectionInitialized(mc);

        if (!isWorldAndPlayerReady(mc)) {
            if (stage == Stage.WARMUP
                    || stage == Stage.STARTING_SPARK
                    || stage == Stage.CAPTURING) {
                stage = Stage.WAITING_FOR_WORLD;
            }
            tryAutoBypassConfirmationScreen(mc);
            return;
        }

        if (stage != Stage.WAITING_FOR_WORLD) {
            disablePauseOnLostFocus(mc);
            dismissPauseScreenIfOpen(mc);
        }

        long now = System.nanoTime();
        switch (stage) {
            case WAITING_FOR_WORLD:
                if (!isBenchmarkWorld(mc)) {
                    if (!otherWorldReported) {
                        otherWorldReported = true;
                        System.err.println(
                                "[OneClient-Diag] Not in the benchmark world; open '"
                                        + BENCHMARK_WORLD_FOLDER
                                        + "' to start the capture");
                    }
                    return;
                }
                ensureWindowFullscreen(mc);
                lockScene(mc);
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
                    sparkStarted = tryDispatchSparkCommand(mc, "spark profiler start --thread *");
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
                        tryDispatchSparkCommand(mc, "spark profiler stop");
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
                        tryDispatchSparkCommand(mc, "spark profiler cancel");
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
                    tryDispatchSparkCommand(mc, "spark profiler cancel");
                    triggerCleanStop(mc);
                }
                break;

            case STOPPING:
                break;
        }
    }

    private static void ensureMcReflectionInitialized(Object mc) {
        Class<?> cls = mc.getClass();
        if (cachedMcClass == cls) {
            return;
        }
        synchronized (BenchRuntime.class) {
            if (cachedMcClass == cls) {
                return;
            }
            cachedLevelField = findAccessibleField(cls, "level", "field_1687");
            cachedPlayerField = findAccessibleField(cls, "player", "field_1724");
            cachedOptionsField = findAccessibleField(cls, "options", "field_1690");
            if (cachedOptionsField != null) {
                try {
                    Object opts = cachedOptionsField.get(mc);
                    if (opts != null) {
                        cachedPauseOnLostFocusField =
                                findAccessibleField(
                                        opts.getClass(), "pauseOnLostFocus", "field_1837");
                    }
                } catch (Throwable ignored) {
                }
            }

            cachedGuiField = findAccessibleField(cls, "gui");
            if (cachedGuiField != null) {
                try {
                    Object gui = cachedGuiField.get(mc);
                    if (gui != null) {
                        cachedGuiScreenMethod = findZeroArgMethod(gui.getClass(), "screen");
                        cachedGuiSetScreenMethod = findOneArgMethod(gui.getClass(), "setScreen");
                    }
                } catch (Throwable ignored) {
                }
            }
            cachedDirectScreenField = findAccessibleField(cls, "screen", "field_1755");
            cachedDirectSetScreenMethod = findOneArgMethod(cls, "setScreen", "method_1507");
            cachedGameDirField = findAccessibleField(cls, "gameDirectory", "field_1697");
            cachedGetServerMethod =
                    findZeroArgMethod(cls, "getSingleplayerServer", "method_1576");
            cachedServerField = findAccessibleField(cls, "singleplayerServer", "field_1766");

            cachedMcClass = cls;
        }
    }

    private static boolean isWorldAndPlayerReady(Object mc) {
        try {
            Object level = cachedLevelField != null ? cachedLevelField.get(mc) : null;
            Object player = cachedPlayerField != null ? cachedPlayerField.get(mc) : null;
            return level != null && player != null;
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static void disablePauseOnLostFocus(Object mc) {
        try {
            if (cachedOptionsField == null) {
                return;
            }
            Object opts = cachedOptionsField.get(mc);
            if (opts == null) {
                return;
            }
            Field pauseField = cachedPauseOnLostFocusField;
            if (pauseField == null) {
                pauseField = findAccessibleField(opts.getClass(), "pauseOnLostFocus", "field_1837");
                cachedPauseOnLostFocusField = pauseField;
            }
            if (pauseField != null && pauseField.getBoolean(opts)) {
                pauseField.setBoolean(opts, false);
            }
        } catch (Throwable ignored) {
        }
    }

    private static Object getCurrentScreen(Object mc) {
        try {
            if (cachedGuiField != null) {
                Object gui = cachedGuiField.get(mc);
                if (gui != null) {
                    if (cachedGuiScreenMethod == null) {
                        cachedGuiScreenMethod = findZeroArgMethod(gui.getClass(), "screen");
                    }
                    if (cachedGuiScreenMethod != null) {
                        return cachedGuiScreenMethod.invoke(gui);
                    }
                }
            }
            if (cachedDirectScreenField != null) {
                return cachedDirectScreenField.get(mc);
            }
        } catch (Throwable ignored) {
        }
        return null;
    }

    private static void dismissPauseScreenIfOpen(Object mc) {
        Object screen = getCurrentScreen(mc);
        if (screen == null) {
            return;
        }
        String simple = screen.getClass().getSimpleName();
        if (!"PauseScreen".equals(simple) && !"class_433".equals(simple)) {
            return;
        }
        try {
            if (cachedGuiField != null) {
                Object gui = cachedGuiField.get(mc);
                if (gui != null) {
                    if (cachedGuiSetScreenMethod == null) {
                        cachedGuiSetScreenMethod = findOneArgMethod(gui.getClass(), "setScreen");
                    }
                    if (cachedGuiSetScreenMethod != null) {
                        cachedGuiSetScreenMethod.invoke(gui, new Object[] {null});
                        return;
                    }
                }
            }
            if (cachedDirectSetScreenMethod != null) {
                cachedDirectSetScreenMethod.invoke(mc, new Object[] {null});
            }
        } catch (Throwable ignored) {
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

    private static void ensureWindowFullscreen(Object mc) {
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
                Object isFs = invokeZeroArgAny(window, "isFullscreen", "method_4498");
                if (Boolean.FALSE.equals(isFs)) {
                    invokeZeroArgAny(window, "toggleFullScreen", "method_4500");
                    System.out.println("[OneClient-Diag] Enforced Window.toggleFullScreen() in-game");
                }
            }
        } catch (Throwable ignored) {
        }
    }

    private static Object resolveWindow(Object mc) {
        Object direct = invokeZeroArgAny(mc, "getWindow", "method_22683");
        if (direct != null) {
            return direct;
        }
        Field wf = findAccessibleField(mc.getClass(), "window", "field_1704");
        if (wf != null) {
            try {
                Object val = wf.get(mc);
                if (val != null) {
                    return val;
                }
            } catch (Throwable ignored) {
            }
        }
        for (Method m : mc.getClass().getMethods()) {
            if (m.getParameterCount() == 0
                    && (m.getReturnType().getName().endsWith("Window")
                            || m.getReturnType().getName().endsWith("class_1041"))) {
                try {
                    return m.invoke(mc);
                } catch (Throwable ignored) {
                }
            }
        }
        return null;
    }

    /**
     * Schedules a known confirmation screen bypass on the Minecraft client thread (used by both
     * unobfuscated and Intermediary screen mixins).
     */
    public static void scheduleKnownScreenBypass(final Object screen) {
        if (screen == null || !isActive()) {
            return;
        }
        Object mc = resolveMinecraftSingleton(screen.getClass().getClassLoader());
        if (mc instanceof Executor) {
            ((Executor) mc)
                    .execute(
                            () -> {
                                tryBypassScreenDirectCallbacks(screen);
                            });
        } else {
            tryBypassScreenDirectCallbacks(screen);
        }
    }

    private static Object resolveMinecraftSingleton(ClassLoader cl) {
        String[] candidates = {"net.minecraft.client.Minecraft", "net.minecraft.class_310"};
        String[] methods = {"getInstance", "method_1551"};
        for (String cn : candidates) {
            try {
                Class<?> mcCls = Class.forName(cn, false, cl);
                for (String mn : methods) {
                    try {
                        Method m = mcCls.getMethod(mn);
                        Object inst = m.invoke(null);
                        if (inst != null) {
                            return inst;
                        }
                    } catch (NoSuchMethodException ignored) {
                    }
                }
            } catch (Throwable ignored) {
            }
        }
        return null;
    }

    private static boolean tryBypassScreenDirectCallbacks(Object screen) {
        if (screen == null || clickedScreens.contains(screen) || !isOpeningBenchmarkWorld()) {
            return false;
        }
        String clsName = screen.getClass().getName();
        try {
            // 1. BackupConfirmScreen / net.minecraft.class_405 -> listener.proceed(false, false)
            if (clsName.endsWith("BackupConfirmScreen") || clsName.endsWith("class_405")) {
                Field f = findAccessibleField(screen.getClass(), "onProceed", "field_46857", "field_2366");
                Object listener = f != null ? f.get(screen) : null;
                if (listener != null) {
                    for (Method m : listener.getClass().getMethods()) {
                        Class<?>[] pts = m.getParameterTypes();
                        if (pts.length == 2 && pts[0] == boolean.class && pts[1] == boolean.class) {
                            clickedScreens.add(screen);
                            m.setAccessible(true);
                            System.out.println(
                                    "[OneClient-Diag] Bypassing BackupConfirmScreen ("
                                            + screen.getClass().getSimpleName()
                                            + ") -> proceed(false, false)");
                            m.invoke(listener, Boolean.FALSE, Boolean.FALSE);
                            return true;
                        }
                    }
                }
            }

            // 2. ConfirmExperimentalFeaturesScreen / net.minecraft.class_7745 -> callback.accept(true)
            if (clsName.endsWith("ConfirmExperimentalFeaturesScreen")
                    || clsName.endsWith("class_7745")) {
                Field f = findAccessibleField(screen.getClass(), "callback", "field_40447");
                Object cb = f != null ? f.get(screen) : null;
                if (cb != null) {
                    Method accept = cb.getClass().getMethod("accept", boolean.class);
                    clickedScreens.add(screen);
                    accept.setAccessible(true);
                    System.out.println(
                            "[OneClient-Diag] Bypassing ConfirmExperimentalFeaturesScreen ("
                                    + screen.getClass().getSimpleName()
                                    + ") -> accept(true)");
                    accept.invoke(cb, Boolean.TRUE);
                    return true;
                }
            }

            // 3. DatapackLoadFailureScreen / net.minecraft.class_5346 -> safeModeCallback.run()
            if (clsName.endsWith("DatapackLoadFailureScreen") || clsName.endsWith("class_5346")) {
                Field f =
                        findAccessibleField(
                                screen.getClass(),
                                "safeModeCallback",
                                "field_46860",
                                "field_25266");
                Object cb = f != null ? f.get(screen) : null;
                if (cb instanceof Runnable) {
                    clickedScreens.add(screen);
                    System.out.println(
                            "[OneClient-Diag] Bypassing DatapackLoadFailureScreen ("
                                    + screen.getClass().getSimpleName()
                                    + ") -> Safe Mode");
                    ((Runnable) cb).run();
                    return true;
                }
            }
        } catch (Throwable err) {
            System.err.println("[OneClient-Diag] Direct screen callback bypass error: " + err);
        }
        return false;
    }

    private static void tryAutoBypassConfirmationScreen(Object mc) {
        Object screen = getCurrentScreen(mc);
        if (screen == null || clickedScreens.contains(screen)) {
            return;
        }
        String screenName = screen.getClass().getSimpleName();
        if ("SelectWorldScreen".equals(screenName) || "class_526".equals(screenName)) {
            playerPicksWorld = true;
        }
        if (!isOpeningBenchmarkWorld()) {
            return;
        }
        if (tryBypassScreenDirectCallbacks(screen)) {
            return;
        }

        Object rawChildren = invokeZeroArgAny(screen, "children", "method_25396");
        if (!(rawChildren instanceof Collection<?>)) {
            return;
        }
        Collection<?> children = (Collection<?>) rawChildren;
        if (children.isEmpty()) {
            return;
        }

        for (Object widget : children) {
            if (widget == null) {
                continue;
            }
            Field onPressField = findAccessibleField(widget.getClass(), "onPress", "field_22767");
            if (onPressField == null) {
                continue;
            }
            Field activeField = findAccessibleField(widget.getClass(), "active", "field_22763");
            Field visibleField = findAccessibleField(widget.getClass(), "visible", "field_22764");
            try {
                if (activeField != null && !activeField.getBoolean(widget)) {
                    continue;
                }
                if (visibleField != null && !visibleField.getBoolean(widget)) {
                    continue;
                }
            } catch (Throwable ignored) {
            }

            Object msg = invokeZeroArgAny(widget, "getMessage", "method_25369");
            if (msg == null) {
                Field msgField = findAccessibleField(widget.getClass(), "message", "field_22754");
                if (msgField != null) {
                    try {
                        msg = msgField.get(widget);
                    } catch (Throwable ignored) {
                    }
                }
            }
            Object rawText = msg != null ? invokeZeroArgAny(msg, "getString") : null;
            String label =
                    rawText instanceof String
                            ? ((String) rawText).trim().toLowerCase(Locale.ROOT)
                            : "";
            if (label.contains("i know what i'm doing")
                    || label.equals("proceed")
                    || label.equals("continue")
                    || label.contains("safe mode")) {
                clickedScreens.add(screen);
                try {
                    Object onPress = onPressField.get(widget);
                    if (onPress != null) {
                        for (Method pm : onPress.getClass().getMethods()) {
                            if ("onPress".equals(pm.getName()) && pm.getParameterCount() == 1) {
                                pm.setAccessible(true);
                                System.out.println(
                                        "[OneClient-Diag] Auto-clicking confirmation button '"
                                                + label
                                                + "' on "
                                                + screen.getClass().getSimpleName());
                                pm.invoke(onPress, widget);
                                return;
                            }
                        }
                    }
                } catch (Throwable err) {
                    System.err.println("[OneClient-Diag] Button auto-click failed: " + err);
                }
            }
        }
    }

    /**
     * Prompts can also be about the player's own save, such as an upgrade without a backup. Minecraft
     * writes session.lock when it opens a save, so the newest one belongs to the save being opened.
     * Older versions ask first when a save is picked from the world list, so using the list counts too.
     */
    private static boolean isOpeningBenchmarkWorld() {
        if (playerPicksWorld) {
            return false;
        }
        Path saves = Paths.get("saves");
        Path benchmark = saves.resolve(BENCHMARK_WORLD_FOLDER);
        if (!Files.isRegularFile(benchmark.resolve(BENCHMARK_WORLD_MARKER))) {
            return false;
        }
        long opened =
                Math.max(
                        benchmark.resolve("session.lock").toFile().lastModified(),
                        ManagementFactory.getRuntimeMXBean().getStartTime());
        File[] others = saves.toFile().listFiles();
        if (others == null) {
            return false;
        }
        for (File save : others) {
            if (!BENCHMARK_WORLD_FOLDER.equals(save.getName())
                    && new File(save, "session.lock").lastModified() >= opened) {
                return false;
            }
        }
        return true;
    }

    private static Object resolveSingleplayerServer(Object mc) {
        try {
            if (cachedGetServerMethod != null) {
                Object srv = cachedGetServerMethod.invoke(mc);
                if (srv != null) {
                    return srv;
                }
            }
            if (cachedServerField != null) {
                return cachedServerField.get(mc);
            }
        } catch (Throwable ignored) {
        }
        return null;
    }

    /**
     * Gives every pass the same view: Minecraft spawns the player at a random spot around the world
     * spawn. Dropping from above the terrain lands on the surface without knowing its height, and
     * creative mode takes no fall damage.
     */
    private static void lockScene(Object mc) {
        dispatchServerCommand(mc, "gamemode creative @a");
        // The gamerule was renamed in 1.21.11, a version rejects the name it doesn't know
        dispatchServerCommand(mc, "gamerule doDaylightCycle false");
        dispatchServerCommand(mc, "gamerule advance_time false");
        dispatchServerCommand(mc, "time set 6000");
        dispatchServerCommand(mc, "weather clear 6000");
        dispatchServerCommand(mc, "tp @a 0.5 200 0.5 0 15");
    }

    /** The player can open one of their own saves by hand, which must never be changed or measured. */
    private static boolean isBenchmarkWorld(Object mc) {
        Object server = resolveSingleplayerServer(mc);
        if (server == null) {
            return false;
        }
        Field storageField =
                findAccessibleField(server.getClass(), "storageSource", "field_23784");
        try {
            Object storage = storageField == null ? null : storageField.get(server);
            Object levelId =
                    storage != null
                            ? invokeZeroArgAny(storage, "getLevelId", "method_27005")
                            // Before 1.16
                            : invokeZeroArgAny(server, "getLevelIdName", "method_3865");
            Path marker =
                    resolveGameDirectory(mc)
                            .toPath()
                            .resolve("saves")
                            .resolve(BENCHMARK_WORLD_FOLDER)
                            .resolve(BENCHMARK_WORLD_MARKER);
            return BENCHMARK_WORLD_FOLDER.equals(levelId) && Files.isRegularFile(marker);
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static boolean tryDispatchSparkCommand(Object mc, String command) {
        ClassLoader cl = mc.getClass().getClassLoader();
        return cl != null
                && cl.getResource("me/lucko/spark/common/SparkPlatform.class") != null
                && dispatchServerCommand(mc, command);
    }

    private static boolean dispatchServerCommand(Object mc, final String command) {
        try {
            final Object server = resolveSingleplayerServer(mc);
            if (!(server instanceof Executor)) {
                return false;
            }
            ((Executor) server)
                    .execute(
                            () -> {
                                try {
                                    Object commands =
                                            invokeZeroArgAny(
                                                    server, "getCommands", "method_3734");
                                    Object sourceStack =
                                            invokeZeroArgAny(
                                                    server,
                                                    "createCommandSourceStack",
                                                    "method_3739");
                                    if (commands == null || sourceStack == null) {
                                        return;
                                    }
                                    Method perform =
                                            findCommandMethod(
                                                    commands.getClass(),
                                                    sourceStack,
                                                    "performPrefixedCommand",
                                                    "method_44252",
                                                    "performCommand",
                                                    "method_9249");
                                    if (perform != null) {
                                        perform.invoke(commands, sourceStack, command);
                                    }
                                } catch (Throwable ignored) {
                                }
                            });
            return true;
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static void sampleTickMetrics(Object mc) {
        try {
            Object server = resolveSingleplayerServer(mc);
            if (server != null) {
                Double mspt = readServerMspt(server);
                if (mspt != null && mspt >= 0.0 && mspt < 10_000.0) {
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

    private static Double readServerMspt(Object server) {
        try {
            Method nanosMethod = cachedServerAvgTickNanosMethod;
            if (nanosMethod == null && cachedServerAvgTickMsMethod == null) {
                nanosMethod =
                        findZeroArgMethod(
                                server.getClass(), "getAverageTickTimeNanos", "method_54834");
                if (nanosMethod != null) {
                    cachedServerAvgTickNanosMethod = nanosMethod;
                } else {
                    cachedServerAvgTickMsMethod =
                            findZeroArgMethod(
                                    server.getClass(),
                                    "getCurrentSmoothedTickTime",
                                    "getAverageTickTime",
                                    "method_54832");
                }
            }
            if (cachedServerAvgTickNanosMethod != null) {
                Object val = cachedServerAvgTickNanosMethod.invoke(server);
                if (val instanceof Number) {
                    return Double.valueOf(((Number) val).longValue() / 1_000_000.0);
                }
            }
            if (cachedServerAvgTickMsMethod != null) {
                Object val = cachedServerAvgTickMsMethod.invoke(server);
                if (val instanceof Number) {
                    return Double.valueOf(((Number) val).doubleValue());
                }
            }
        } catch (Throwable ignored) {
        }
        return null;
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

    private static File resolveGameDirectory(Object mc) {
        if (mc != null && cachedGameDirField != null) {
            try {
                Object val = cachedGameDirField.get(mc);
                if (val instanceof File) {
                    return (File) val;
                }
            } catch (Throwable ignored) {
            }
        }
        return new File(".");
    }

    private static int resolveReportedFps(Object mc) {
        if (mc == null) {
            return 0;
        }
        Object res = invokeZeroArgAny(mc, "getFps", "method_47599");
        if (res instanceof Number) {
            return ((Number) res).intValue();
        }
        Field staticFps = findAccessibleField(mc.getClass(), "fps", "field_1738");
        if (staticFps != null) {
            try {
                Object val =
                        Modifier.isStatic(staticFps.getModifiers())
                                ? staticFps.get(null)
                                : staticFps.get(mc);
                if (val instanceof Number) {
                    return ((Number) val).intValue();
                }
            } catch (Throwable ignored) {
            }
        }
        return 0;
    }

    private static void writeTelemetryFile(Object mc, double elapsedSecs) {
        try {
            File baseDir = resolveGameDirectory(mc);
            Path outPath = baseDir.toPath().resolve("oneclient_diag_telemetry.json");

            Double avgFps = null;
            Double onePercentLow = null;
            Double zeroPointOnePercentLow = null;
            Double frameTimeP95Ms = null;
            Double frameTimeP99Ms = null;
            Long stutter33ms = null;
            Long stutter50ms = null;
            if (frameSampleCount >= 10) {
                double totalSampleNs = 0.0;
                long s33 = 0L;
                long s50 = 0L;
                for (int i = 0; i < frameSampleCount; i++) {
                    long delta = frameTimesNs[i];
                    totalSampleNs += delta;
                    if (delta > 33_333_333L) {
                        s33++;
                        if (delta > 50_000_000L) {
                            s50++;
                        }
                    }
                }
                stutter33ms = Long.valueOf(s33);
                stutter50ms = Long.valueOf(s50);
                if (totalSampleNs > 0.0) {
                    avgFps = frameSampleCount / (totalSampleNs / 1_000_000_000.0);
                    long[] sorted = Arrays.copyOf(frameTimesNs, frameSampleCount);
                    Arrays.sort(sorted);
                    onePercentLow =
                            computeTimeWeightedTailLowFps(
                                    sorted, frameSampleCount, totalSampleNs, 0.01);
                    zeroPointOnePercentLow =
                            computeTimeWeightedTailLowFps(
                                    sorted, frameSampleCount, totalSampleNs, 0.001);
                    if (onePercentLow != null && zeroPointOnePercentLow != null) {
                        zeroPointOnePercentLow =
                                Double.valueOf(
                                        Math.min(
                                                onePercentLow.doubleValue(),
                                                zeroPointOnePercentLow.doubleValue()));
                    }
                    frameTimeP95Ms = computePercentileFrameTimeMs(sorted, frameSampleCount, 0.95);
                    frameTimeP99Ms = computePercentileFrameTimeMs(sorted, frameSampleCount, 0.99);
                }
            } else if (captureFrameCount > 0 && elapsedSecs > 0.5) {
                avgFps = captureFrameCount / elapsedSecs;
            } else {
                int reportedFps = resolveReportedFps(mc);
                if (reportedFps > 0) {
                    avgFps = (double) reportedFps;
                }
            }

            Double msptAvg = msptCount > 0 ? (msptSum / msptCount) : null;
            Double gcMax = Double.valueOf(maxGcTickDeltaMs);
            Long peakHeapMb =
                    peakHeapBytes > 0 ? Long.valueOf(peakHeapBytes / (1024L * 1024L)) : null;
            List<String> f3Lines = captureF3DebugLines(mc, avgFps, msptAvg);

            StringBuilder sb = new StringBuilder();
            sb.append("{\n");
            sb.append("  \"pass_id\": \"").append(escapeJson(passId)).append("\",\n");
            sb.append("  \"frames_sampled\": ").append(captureFrameCount).append(",\n");
            sb.append("  \"avg_fps\": ").append(fmtOpt(avgFps)).append(",\n");
            sb.append("  \"one_percent_low_fps\": ").append(fmtOpt(onePercentLow)).append(",\n");
            sb.append("  \"zero_point_one_percent_low_fps\": ")
                    .append(fmtOpt(zeroPointOnePercentLow))
                    .append(",\n");
            sb.append("  \"frame_time_p95_ms\": ").append(fmtOpt(frameTimeP95Ms)).append(",\n");
            sb.append("  \"frame_time_p99_ms\": ").append(fmtOpt(frameTimeP99Ms)).append(",\n");
            sb.append("  \"stutter_count_33ms\": ")
                    .append(stutter33ms == null ? "null" : stutter33ms)
                    .append(",\n");
            sb.append("  \"stutter_count_50ms\": ")
                    .append(stutter50ms == null ? "null" : stutter50ms)
                    .append(",\n");
            sb.append("  \"mspt_avg\": ").append(fmtOpt(msptAvg)).append(",\n");
            sb.append("  \"gc_pause_ms_max\": ").append(fmtOpt(gcMax)).append(",\n");
            sb.append("  \"peak_heap_mb\": ")
                    .append(peakHeapMb == null ? "null" : peakHeapMb)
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
            System.out.println(
                    "[OneClient-Diag] Wrote telemetry to "
                            + outPath
                            + " (avgFps="
                            + fmtOpt(avgFps)
                            + ", 1%Low="
                            + fmtOpt(onePercentLow)
                            + ", 0.1%Low="
                            + fmtOpt(zeroPointOnePercentLow)
                            + ", p95="
                            + fmtOpt(frameTimeP95Ms)
                            + "ms, p99="
                            + fmtOpt(frameTimeP99Ms)
                            + "ms, stutters33="
                            + stutter33ms
                            + ", stutters50="
                            + stutter50ms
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
        return computeTimeWeightedTailLowFps(samples, count, 0.01);
    }

    public static Double computeTimeWeightedZeroPointOnePercentLowFps(long[] samples, int count) {
        return computeTimeWeightedTailLowFps(samples, count, 0.001);
    }

    private static Double computeTimeWeightedTailLowFps(
            long[] samples, int count, double tailFraction) {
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
        long[] sorted = Arrays.copyOf(samples, count);
        Arrays.sort(sorted);
        return computeTimeWeightedTailLowFps(sorted, count, totalSampleNs, tailFraction);
    }

    private static Double computeTimeWeightedTailLowFps(
            long[] sortedAscNs, int count, double totalSampleNs, double tailFraction) {
        if (sortedAscNs == null || count < 10 || count > sortedAscNs.length || totalSampleNs <= 0.0) {
            return null;
        }
        double avgFps = count / (totalSampleNs / 1_000_000_000.0);
        double targetTailNs = totalSampleNs * tailFraction;
        if (targetTailNs <= 0.0) {
            return null;
        }
        double remainingNs = targetTailNs;
        double weightedFrames = 0.0;
        for (int i = count - 1; i >= 0 && remainingNs > 0.0; i--) {
            double d = (double) sortedAscNs[i];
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

    private static Double computePercentileFrameTimeMs(
            long[] sortedAscNs, int count, double quantile) {
        if (sortedAscNs == null || count <= 0 || count > sortedAscNs.length) {
            return null;
        }
        int idx = Math.min(count - 1, Math.max(0, (int) Math.ceil(quantile * count) - 1));
        return Double.valueOf(sortedAscNs[idx] / 1_000_000.0);
    }

    private static void triggerCleanStop(Object mc) {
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
                                System.out.println(
                                        "[OneClient-Diag] Forcing clean JVM exit after timeout.");
                                Runtime.getRuntime().halt(0);
                            } catch (InterruptedException ignored) {
                            }
                        },
                        "oneclient-diag-halt-watchdog");
        watchdog.setDaemon(true);
        watchdog.start();

        if (mc != null) {
            Method stopMethod =
                    findZeroArgMethod(
                            mc.getClass(), "scheduleStop", "method_1592", "stop", "method_1490");
            if (stopMethod != null) {
                try {
                    stopMethod.invoke(mc);
                    return;
                } catch (Throwable ignored) {
                }
            }
        }
        System.exit(0);
    }

    private static void startHookVerificationWatchdog() {
        Thread verifier =
                new Thread(
                        () -> {
                            try {
                                Thread.sleep(75_000L);
                                if (!tickHookConfirmed && stage == Stage.WAITING_FOR_WORLD) {
                                    System.out.println(
                                            "[OneClient-Diag] No client tick hook observed after 75s; activating fallback timer.");
                                    startLegacyTimingFallbackThread();
                                }
                            } catch (InterruptedException ignored) {
                            }
                        },
                        "oneclient-diag-hook-verifier");
        verifier.setDaemon(true);
        verifier.start();
    }

    private static synchronized void startLegacyTimingFallbackThread() {
        if (fallbackThreadStarted) {
            return;
        }
        fallbackThreadStarted = true;
        Thread t =
                new Thread(
                        () -> {
                            try {
                                Thread.sleep((long) (warmupSecs + durationSecs + 15) * 1000L);
                                if (tickHookConfirmed) {
                                    return;
                                }
                                System.out.println(
                                        "[OneClient-Diag] Fallback timer halting process.");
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
            Object mc, Double avgFps, Double msptAvg) {
        Set<String> collected = new LinkedHashSet<>();

        try {
            Object overlay = resolveDebugOverlay(mc);
            if (overlay != null) {
                // Attempt 1: MC 1.20 - 1.21.10 DebugScreenOverlay / DebugHud list getters
                appendStringCollection(
                        collected, invokeZeroArgAny(overlay, "getDebugInfo"));
                appendStringCollection(
                        collected,
                        invokeZeroArgAny(overlay, "getGameInformation", "method_1835"));
                appendStringCollection(
                        collected,
                        invokeZeroArgAny(overlay, "getSystemInformation", "method_1839"));

                // Attempt 2: MC 1.21.11 (Intermediary) & MC 26.x (Unobfuscated) DebugScreenEntries
                if (collected.isEmpty()) {
                    collectModernDebugEntries(mc, overlay, collected);
                }
            }
        } catch (Throwable err) {
            System.err.println("[OneClient-Diag] F3 overlay capture fallback: " + err);
        }

        // Guarantee key runtime F3 diagnostics if overlay extraction was minimal or stripped
        if (collected.size() < 4 && mc != null) {
            try {
                Field fpsStringField =
                        findAccessibleField(mc.getClass(), "fpsString", "field_1730");
                if (fpsStringField != null) {
                    Object val = fpsStringField.get(mc);
                    if (val instanceof String && !((String) val).trim().isEmpty()) {
                        collected.add((String) val);
                    }
                }
            } catch (Throwable ignored) {
            }
            if (avgFps != null) {
                collected.add(
                        String.format(
                                Locale.ROOT,
                                "Benchmark Avg FPS: %.1f (mc.getFps=%d)",
                                avgFps,
                                resolveReportedFps(mc)));
            }
            if (msptAvg != null) {
                collected.add(
                        String.format(
                                Locale.ROOT, "Integrated Server Avg MSPT: %.2f ms", msptAvg));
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

    private static Object resolveDebugOverlay(Object mc) {
        if (mc == null) {
            return null;
        }
        Object direct = invokeZeroArgAny(mc, "getDebugOverlay", "method_53526");
        if (direct != null) {
            return direct;
        }
        Field f = findAccessibleField(mc.getClass(), "debugOverlay", "field_1703");
        if (f != null) {
            try {
                Object val = f.get(mc);
                if (val != null) {
                    return val;
                }
            } catch (Throwable ignored) {
            }
        }
        for (Method m : mc.getClass().getMethods()) {
            if (m.getParameterCount() == 0
                    && (m.getReturnType().getName().contains("DebugScreenOverlay")
                            || m.getReturnType().getName().endsWith("class_340"))) {
                try {
                    return m.invoke(mc);
                } catch (Throwable ignored) {
                }
            }
        }
        return null;
    }

    private static void collectModernDebugEntries(
            Object mc, Object overlay, Set<String> collected) {
        try {
            ClassLoader cl = mc.getClass().getClassLoader();
            Class<?> entriesClass;
            Class<?> displayerClass;
            Class<?> entryClass;
            boolean intermediary = false;
            try {
                entriesClass =
                        Class.forName(
                                "net.minecraft.client.gui.components.debug.DebugScreenEntries",
                                false,
                                cl);
                displayerClass =
                        Class.forName(
                                "net.minecraft.client.gui.components.debug.DebugScreenDisplayer",
                                false,
                                cl);
                entryClass =
                        Class.forName(
                                "net.minecraft.client.gui.components.debug.DebugScreenEntry",
                                false,
                                cl);
            } catch (ClassNotFoundException e) {
                entriesClass = Class.forName("net.minecraft.class_11631", false, cl);
                displayerClass = Class.forName("net.minecraft.class_11630", false, cl);
                entryClass = Class.forName("net.minecraft.class_11632", false, cl);
                intermediary = true;
            }

            Method allEntriesMethod =
                    findZeroArgMethod(entriesClass, "allEntries", "method_72761");
            if (allEntriesMethod == null) {
                return;
            }
            Object allEntriesObj = allEntriesMethod.invoke(null);
            if (!(allEntriesObj instanceof Map<?, ?>)) {
                return;
            }
            @SuppressWarnings("unchecked")
            Map<Object, Object> allEntries = (Map<Object, Object>) allEntriesObj;

            Object level = cachedLevelField != null ? cachedLevelField.get(mc) : null;
            Object clientChunk = invokeZeroArgAny(overlay, "getClientChunk", "method_1834");
            Object serverChunk = invokeZeroArgAny(overlay, "getServerChunk", "method_1836");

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
                                    if (args.length == 1 && args[0] instanceof String) {
                                        if ("addPriorityLine".equals(name)
                                                || "method_72745".equals(name)) {
                                            priorityLines.add((String) args[0]);
                                        } else {
                                            regularLines.add((String) args[0]);
                                        }
                                    } else if (args.length == 2) {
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
            String expectedDisplay = intermediary ? "method_72751" : "display";
            for (Method m : entryClass.getMethods()) {
                if (m.getParameterCount() == 4
                        && (expectedDisplay.equals(m.getName())
                                || "display".equals(m.getName())
                                || "method_72751".equals(m.getName()))) {
                    displayMethod = m;
                    break;
                }
            }
            if (displayMethod == null) {
                return;
            }

            List<Object> orderedEntries = new ArrayList<>();
            try {
                Field debugEntriesField =
                        findAccessibleField(mc.getClass(), "debugEntries", "field_61504");
                if (debugEntriesField != null) {
                    Object entryList = debugEntriesField.get(mc);
                    Object enabledIds =
                            invokeZeroArgAny(entryList, "getCurrentlyEnabled", "method_72771");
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

    private static Object invokeZeroArgAny(Object target, String... methodNames) {
        if (target == null) {
            return null;
        }
        Method m = findZeroArgMethod(target.getClass(), methodNames);
        if (m == null) {
            return null;
        }
        try {
            return m.invoke(target);
        } catch (Throwable ignored) {
            return null;
        }
    }

    private static Method findZeroArgMethod(Class<?> startCls, String... methodNames) {
        for (String methodName : methodNames) {
            Class<?> cls = startCls;
            while (cls != null) {
                try {
                    Method m = cls.getDeclaredMethod(methodName);
                    m.setAccessible(true);
                    return m;
                } catch (NoSuchMethodException ignored) {
                    cls = cls.getSuperclass();
                } catch (Throwable ignored) {
                    break;
                }
            }
            try {
                Method pub = startCls.getMethod(methodName);
                pub.setAccessible(true);
                return pub;
            } catch (Throwable ignored) {
            }
        }
        return null;
    }

    private static Method findOneArgMethod(Class<?> startCls, String... methodNames) {
        for (String methodName : methodNames) {
            Class<?> cls = startCls;
            while (cls != null) {
                for (Method m : cls.getDeclaredMethods()) {
                    if (methodName.equals(m.getName()) && m.getParameterCount() == 1) {
                        try {
                            m.setAccessible(true);
                            return m;
                        } catch (Throwable ignored) {
                        }
                    }
                }
                cls = cls.getSuperclass();
            }
        }
        return null;
    }

    private static Method findCommandMethod(
            Class<?> startCls, Object sourceStack, String... methodNames) {
        for (String methodName : methodNames) {
            Class<?> cls = startCls;
            while (cls != null) {
                for (Method m : cls.getDeclaredMethods()) {
                    Class<?>[] pts = m.getParameterTypes();
                    if (methodName.equals(m.getName())
                            && pts.length == 2
                            && pts[0].isInstance(sourceStack)
                            && pts[1] == String.class) {
                        try {
                            m.setAccessible(true);
                            return m;
                        } catch (Throwable ignored) {
                        }
                    }
                }
                cls = cls.getSuperclass();
            }
        }
        return null;
    }

    private static Field findAccessibleField(Class<?> cls, String... names) {
        for (String name : names) {
            Class<?> cur = cls;
            while (cur != null) {
                try {
                    Field f = cur.getDeclaredField(name);
                    f.setAccessible(true);
                    return f;
                } catch (NoSuchFieldException ignored) {
                    cur = cur.getSuperclass();
                } catch (Throwable ignored) {
                    break;
                }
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

    private static long getLatestLogSize(Object mc) {
        try {
            File baseDir = resolveGameDirectory(mc);
            Path logPath = baseDir.toPath().resolve("logs").resolve("latest.log");
            if (Files.isRegularFile(logPath)) {
                return Files.size(logPath);
            }
        } catch (Throwable ignored) {
        }
        return 0L;
    }

    private static boolean hasNewSparkUploadUrl(Object mc, long offset) {
        try {
            File baseDir = resolveGameDirectory(mc);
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
