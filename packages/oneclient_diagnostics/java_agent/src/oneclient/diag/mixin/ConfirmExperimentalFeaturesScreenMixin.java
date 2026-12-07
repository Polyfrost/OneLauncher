package oneclient.diag.mixin;

import java.lang.reflect.Field;
import java.lang.reflect.Method;
import net.minecraft.client.Minecraft;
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
        final Object screen = this;
        Minecraft mc = Minecraft.getInstance();
        if (mc != null) {
            mc.execute(() -> {
                try {
                    Field callbackField = ConfirmExperimentalFeaturesScreen.class.getDeclaredField("callback");
                    callbackField.setAccessible(true);
                    Object callback = callbackField.get(screen);
                    if (callback != null) {
                        Method accept = callback.getClass().getMethod("accept", boolean.class);
                        accept.setAccessible(true);
                        System.out.println("[OneClient-Diag] Mixin bypassing ConfirmExperimentalFeaturesScreen -> Proceed");
                        accept.invoke(callback, true);
                    }
                } catch (Throwable err) {
                    System.err.println("[OneClient-Diag] ConfirmExperimentalFeaturesScreen bypass fallback failed: " + err);
                }
            });
        }
    }
}
