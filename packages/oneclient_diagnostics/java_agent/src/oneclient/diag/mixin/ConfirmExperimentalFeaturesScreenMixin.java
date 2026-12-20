package oneclient.diag.mixin;

import net.minecraft.client.gui.screens.worldselection.ConfirmExperimentalFeaturesScreen;
import oneclient.diag.BenchRuntime;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

@Mixin(ConfirmExperimentalFeaturesScreen.class)
public abstract class ConfirmExperimentalFeaturesScreenMixin {
    @Unique
    private boolean oneclient$bypassQueued;

    @Inject(method = "init", at = @At("TAIL"))
    private void oneclient$autoConfirmExperimentalFeatures(CallbackInfo ci) {
        if (!BenchRuntime.isActive() || this.oneclient$bypassQueued) {
            return;
        }
        this.oneclient$bypassQueued = true;
        BenchRuntime.scheduleKnownScreenBypass(this);
    }
}
