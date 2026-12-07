package oneclient.diag;

import java.lang.instrument.Instrumentation;
import net.fabricmc.loader.api.entrypoint.PreLaunchEntrypoint;

public class BenchModInit implements PreLaunchEntrypoint {
    @Override
    public void onPreLaunch() {
        BenchRuntime.init(false);
    }

    public static void premain(String args, Instrumentation inst) {
        BenchRuntime.init(true);
    }
}
