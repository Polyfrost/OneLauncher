import java.io.File;
import java.lang.reflect.Field;
import java.lang.reflect.Modifier;
import java.util.ArrayList;
import java.util.List;

public final class LegacyLaunch {
    public static void main(String[] args) throws Throwable {
        File gameDir = new File(".");
        List<String> gameArgs = new ArrayList<String>();
        for (int i = 0; i < args.length; i++) {
            if (args[i].equals("--gameDir") && i + 1 < args.length) {
                gameDir = new File(args[++i]);
            } else if (args[i].equals("--assetsDir") && i + 1 < args.length) {
                i++;
            } else {
                gameArgs.add(args[i]);
            }
        }

        Class<?> minecraft = Class.forName("net.minecraft.client.Minecraft");
        for (Field field : minecraft.getDeclaredFields()) {
            if (field.getType() == File.class && Modifier.isStatic(field.getModifiers())) {
                field.setAccessible(true);
                field.set(null, gameDir.getAbsoluteFile());
                break;
            }
        }

        minecraft.getMethod("main", String[].class).invoke(null, (Object) gameArgs.toArray(new String[0]));
    }
}
