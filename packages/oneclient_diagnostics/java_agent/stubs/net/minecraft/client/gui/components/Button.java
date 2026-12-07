package net.minecraft.client.gui.components;

public abstract class Button extends AbstractButton {
    public interface OnPress {
        void onPress(Button button);
    }

    protected final OnPress onPress = null;
}
