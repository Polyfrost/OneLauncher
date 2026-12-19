package oneclient.diag.mixin;

import net.minecraft.class_310;
import oneclient.diag.BenchRuntime;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Fabric Intermediary (MC 1.16 - 1.21.11) client tick & render-frame hooks on {@code class_310}
 * ({@code Minecraft}). Enabled automatically by {@link BenchMixinPlugin} only when running in the
 * {@code intermediary} runtime namespace.
 */
@Mixin(value = class_310.class, remap = false)
public abstract class MinecraftIntermediaryBenchMixin {
    @Inject(method = "method_1523(Z)V", at = @At("TAIL"), remap = false, require = 0)
    private void oneclient$onIntermediaryRenderFrame(boolean renderLevel, CallbackInfo ci) {
        if (!renderLevel) {
            return;
        }
        BenchRuntime.onRenderFrame(0L);
    }

    @Inject(method = "method_1574()V", at = @At("TAIL"), remap = false, require = 0)
    private void oneclient$onIntermediaryClientTick(CallbackInfo ci) {
        BenchRuntime.onClientTick(this);
    }
}
