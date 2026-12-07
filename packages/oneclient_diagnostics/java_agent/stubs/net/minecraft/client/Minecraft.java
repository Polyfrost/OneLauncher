package net.minecraft.client;

import java.io.File;
import net.minecraft.client.gui.Gui;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.client.server.IntegratedServer;
import net.minecraft.util.thread.ReentrantBlockableEventLoop;

public class Minecraft extends ReentrantBlockableEventLoop<Runnable> {
    public final File gameDirectory = null;
    public final Options options = null;
    public final Gui gui = null;
    public ClientLevel level;
    public LocalPlayer player;

    public static Minecraft getInstance() {
        return null;
    }

    public int getFps() {
        return 0;
    }

    public long getFrameTimeNs() {
        return 0L;
    }

    public IntegratedServer getSingleplayerServer() {
        return null;
    }

    public void stop() {}

    public void tick() {}

    private void runTick(boolean renderLevel) {}
}
