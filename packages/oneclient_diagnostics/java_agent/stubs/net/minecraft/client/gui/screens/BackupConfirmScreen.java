package net.minecraft.client.gui.screens;

public class BackupConfirmScreen extends Screen {
    public interface Listener {
        void proceed(boolean makeBackup, boolean eraseCache);
    }

    protected final Listener onProceed = null;
}
