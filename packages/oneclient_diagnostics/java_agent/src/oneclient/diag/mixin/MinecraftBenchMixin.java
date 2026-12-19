package oneclient.diag.mixin;

import net.minecraft.client.Minecraft;
import oneclient.diag.BenchRuntime;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

@Mixin(Minecraft.class)
public abstract class MinecraftBenchMixin {
    @Inject(method = "runTick", at = @At("TAIL"))
    private void oneclient$onRenderFrame(boolean renderLevel, CallbackInfo ci) {
        if (!renderLevel) {
            return;
        }
        BenchRuntime.onRenderFrame(0L);
    }

    @Inject(method = "tick", at = @At("TAIL"))
    private void oneclient$onClientTick(CallbackInfo ci) {
        BenchRuntime.onClientTick(this);
    }
}
