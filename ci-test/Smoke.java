import java.nio.ByteBuffer;
import org.lwjgl.Version;
import org.lwjgl.system.JNI;
import org.lwjgl.system.MemoryUtil;
import org.lwjgl.system.windows.WindowProc;

public class Smoke {
    public static void main(String[] args) throws Exception {
        System.out.println("LWJGL " + Version.getVersion());
        ByteBuffer buffer = MemoryUtil.memAlloc(64);
        buffer.putInt(0, 42);
        MemoryUtil.memFree(buffer);
        WindowProc proc = WindowProc.create((hwnd, msg, w, l) -> hwnd + msg + w + l);
        for (int i = 0; i < 50; i++) {
            Thread thread = new Thread(() -> {
                long result = JNI.callPPPP(1L, 2, 3L, 4L, proc.address());
                if (result != 10L) {
                    System.out.println("BAD callback result " + result);
                    System.exit(3);
                }
            });
            thread.start();
            thread.join();
        }
        proc.free();
        System.out.println("smoke ok");
    }
}
