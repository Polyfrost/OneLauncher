package oneclient.diag.mixin;

import net.minecraft.client.Minecraft;
import net.minecraft.client.gui.screens.DatapackLoadFailureScreen;
import oneclient.diag.BenchRuntime;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

@Mixin(DatapackLoadFailureScreen.class)
public abstract class DatapackLoadFailureScreenMixin {
    @Shadow
    @Final
    private Runnable safeModeCallback;

    @Unique
    private boolean oneclient$bypassQueued;

    @Inject(method = "init", at = @At("TAIL"))
    private void oneclient$autoContinueSafeMode(CallbackInfo ci) {
        if (!BenchRuntime.isActive() || this.oneclient$bypassQueued) {
            return;
        }
        this.oneclient$bypassQueued = true;
        final Runnable cb = this.safeModeCallback;
        if (cb == null) {
            return;
        }
        Minecraft mc = Minecraft.getInstance();
        if (mc != null) {
            mc.execute(() -> {
                System.out.println("[OneClient-Diag] Mixin bypassing DatapackLoadFailureScreen -> Safe Mode");
                cb.run();
            });
        }
    }
}
