package net.minecraft.client.gui.components;

import net.minecraft.client.gui.components.events.GuiEventListener;
import net.minecraft.network.chat.Component;

public abstract class AbstractWidget implements GuiEventListener {
    public boolean active;
    public boolean visible;

    public Component getMessage() {
        return null;
    }
}
