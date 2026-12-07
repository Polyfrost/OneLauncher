package net.minecraft.client.gui.screens;

import java.util.Collections;
import java.util.List;
import net.minecraft.client.gui.components.events.GuiEventListener;
import net.minecraft.network.chat.Component;

public abstract class Screen {
    protected void init() {}

    public List<? extends GuiEventListener> children() {
        return Collections.emptyList();
    }

    public Component getTitle() {
        return null;
    }
}
