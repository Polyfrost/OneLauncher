package oneclient.diag.mixin;

import net.minecraft.client.Minecraft;
import net.minecraft.client.gui.screens.BackupConfirmScreen;
import oneclient.diag.BenchRuntime;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

@Mixin(BackupConfirmScreen.class)
public abstract class BackupConfirmScreenMixin {
    @Shadow
    @Final
    protected BackupConfirmScreen.Listener onProceed;

    @Unique
    private boolean oneclient$bypassQueued;

    @Inject(method = "init", at = @At("TAIL"))
    private void oneclient$autoProceedBackupWarning(CallbackInfo ci) {
        if (!BenchRuntime.isActive() || this.oneclient$bypassQueued) {
            return;
        }
        this.oneclient$bypassQueued = true;
        final BackupConfirmScreen.Listener listener = this.onProceed;
        if (listener == null) {
            return;
        }
        Minecraft mc = Minecraft.getInstance();
        if (mc != null) {
            mc.execute(() -> {
                System.out.println("[OneClient-Diag] Mixin bypassing BackupConfirmScreen -> I Know What I'm Doing!");
                listener.proceed(false, false);
            });
        }
    }
}
