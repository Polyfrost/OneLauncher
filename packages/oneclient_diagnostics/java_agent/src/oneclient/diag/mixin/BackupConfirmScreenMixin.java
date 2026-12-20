package oneclient.diag.mixin;

import net.minecraft.client.gui.screens.BackupConfirmScreen;
import oneclient.diag.BenchRuntime;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

@Mixin(BackupConfirmScreen.class)
public abstract class BackupConfirmScreenMixin {
    @Unique
    private boolean oneclient$bypassQueued;

    @Inject(method = "init", at = @At("TAIL"))
    private void oneclient$autoProceedBackupWarning(CallbackInfo ci) {
        if (!BenchRuntime.isActive() || this.oneclient$bypassQueued) {
            return;
        }
        this.oneclient$bypassQueued = true;
        BenchRuntime.scheduleKnownScreenBypass(this);
    }
}
