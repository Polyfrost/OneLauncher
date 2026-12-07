package net.minecraft.network.chat;

public interface Component {
    default String getString() {
        return "";
    }
}
