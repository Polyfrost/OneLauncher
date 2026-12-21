package oneclient.diag.mixin;

import oneclient.diag.BenchRuntime;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Pseudo;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/** Fabric Intermediary (MC 1.16 - 1.21.11) {@code DatapackLoadFailureScreen} ({@code class_5346}). */
@Pseudo
@Mixin(targets = "net.minecraft.class_5346", remap = false)
public class DatapackLoadFailureIntermediaryMixin {
    @Inject(method = "method_25426()V", at = @At("TAIL"), remap = false, require = 0)
    private void oneclientDiag$autoSafeModeIntermediary(CallbackInfo ci) {
        if (!BenchRuntime.isActive()) {
            return;
        }
        BenchRuntime.scheduleKnownScreenBypass(this);
    }
}
