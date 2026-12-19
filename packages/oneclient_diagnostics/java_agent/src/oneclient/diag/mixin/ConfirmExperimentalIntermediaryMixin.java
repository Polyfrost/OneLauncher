package oneclient.diag.mixin;

import net.minecraft.class_7745;
import oneclient.diag.BenchRuntime;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Fabric Intermediary (MC 1.19.3 - 1.21.11) bypass hook for
 * {@code ConfirmExperimentalFeaturesScreen} ({@code class_7745}).
 */
@Mixin(value = class_7745.class, remap = false)
public abstract class ConfirmExperimentalIntermediaryMixin {
    @Unique
    private boolean oneclient$bypassQueued;

    @Inject(method = "method_25426()V", at = @At("TAIL"), remap = false, require = 0)
    private void oneclient$autoConfirmIntermediaryExperimental(CallbackInfo ci) {
        if (!BenchRuntime.isActive() || this.oneclient$bypassQueued) {
            return;
        }
        this.oneclient$bypassQueued = true;
        BenchRuntime.scheduleKnownScreenBypass(this);
    }
}
