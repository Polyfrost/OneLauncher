package net.minecraft.server;

import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;

public abstract class MinecraftServer {
    public void execute(Runnable runnable) {}

    public Commands getCommands() {
        return null;
    }

    public CommandSourceStack createCommandSourceStack() {
        return null;
    }

    public long getAverageTickTimeNanos() {
        return 0L;
    }
}
