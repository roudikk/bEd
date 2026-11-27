import app.cash.paparazzi.DeviceConfig;
import app.cash.paparazzi.Environment;
import app.cash.paparazzi.PaparazziSdk;
import java.awt.image.BufferedImage;
import java.io.BufferedOutputStream;
import java.io.BufferedReader;
import java.io.DataOutputStream;
import java.io.File;
import java.io.FileDescriptor;
import java.io.FileOutputStream;
import java.io.InputStreamReader;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import kotlin.Unit;
import kotlin.jvm.functions.Function1;
import kotlin.jvm.functions.Function2;

/**
 * bEd's Android Compose preview host: renders an Android module's
 * `@Preview` functions with layoutlib (Android Studio's renderer), through
 * Paparazzi's `PaparazziSdk`. It reads the desktop host's commands on stdin,
 * one a line, fields tab-separated:
 *
 *   open ID CLASS FUNCTION WIDTH HEIGHT DENSITY FONT_SCALE WRAP
 *       renders the preview on a screen that size (pixels) and density:
 *       "done", then its frame; WRAP 1: the frame hugs the content
 *   frame ID NANOS
 *       its frame again (an Android preview is a still)
 *   close ID; and classpath, pointer: nothing to do
 *
 * and answers as the desktop host does, in binary: big-endian ints, strings
 * as their length then UTF-8. A frame is 1, id, width, height, content
 * width and height, then the length and premultiplied RGBA; an error 2, id,
 * message; done 3, id.
 *
 * Its one argument is the listing bEd's init script wrote
 * (bed-preview-android.gradle): the module, its libraries and resources,
 * and where layoutlib's runtime and resources were unpacked.
 */
public final class BedAndroidPreviewHost {
    private static final Map<String, BufferedImage> FRAMES = new LinkedHashMap<>();
    private static BufferedImage last;

    public static void main(String[] args) throws Exception {
        DataOutputStream out = new DataOutputStream(
                new BufferedOutputStream(new FileOutputStream(FileDescriptor.out)));
        // Anything else printed goes to stderr, not into the replies.
        System.setOut(System.err);
        PaparazziSdk sdk;
        try {
            sdk = start(new File(args[0]));
        } catch (Throwable error) {
            error(out, "", error);
            return;
        }
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
        String line;
        while ((line = in.readLine()) != null) {
            if (line.isEmpty()) {
                continue;
            }
            String[] parts = line.split("	", -1);
            String id = parts.length > 1 ? parts[1] : "";
            try {
                switch (parts[0]) {
                    case "open" -> {
                        Method preview = composable(parts[2], parts[3]);
                        configure(sdk, Integer.parseInt(parts[4]), Integer.parseInt(parts[5]),
                                Float.parseFloat(parts[6]), Float.parseFloat(parts[7]),
                                parts.length > 8 && parts[8].equals("1"));
                        last = null;
                        sdk.snapshot(new Function2<Object, Integer, Unit>() {
                            @Override
                            public Unit invoke(Object composer, Integer changed) {
                                try {
                                    call(preview, composer);
                                } catch (Throwable error) {
                                    throw new RuntimeException(error);
                                }
                                return Unit.INSTANCE;
                            }
                        });
                        if (last == null) {
                            throw new IllegalStateException("layoutlib rendered nothing");
                        }
                        FRAMES.put(id, last);
                        synchronized (out) {
                            out.writeInt(3);
                            string(out, id);
                            out.flush();
                        }
                        frame(out, id, last);
                    }
                    case "frame" -> {
                        BufferedImage image = FRAMES.get(id);
                        if (image != null) {
                            frame(out, id, image);
                        }
                    }
                    case "classpath" -> {
                        // Started with it: nothing to load.
                        synchronized (out) {
                            out.writeInt(3);
                            string(out, "");
                            out.flush();
                        }
                    }
                    case "close" -> {
                        FRAMES.remove(id);
                        synchronized (out) {
                            out.writeInt(3);
                            string(out, id);
                            out.flush();
                        }
                    }
                    default -> {}
                }
            } catch (Throwable error) {
                error(out, id, error);
            }
        }
        sdk.teardown();
    }

    /** Paparazzi, ready to render the listing's module. */
    private static PaparazziSdk start(File listingFile) throws Exception {
        Map<String, List<String>> listing = read(listingFile);
        Map<String, String> android = new LinkedHashMap<>();
        for (String line : listing.getOrDefault("android", List.of())) {
            int equals = line.indexOf('=');
            if (equals > 0) {
                android.put(line.substring(0, equals), line.substring(equals + 1));
            }
        }
        System.setProperty("paparazzi.layoutlib.runtime.root", android.get("runtime"));
        System.setProperty("paparazzi.layoutlib.resources.root", android.get("resources"));
        List<String> libraryRes = listing.getOrDefault("res-library", List.of());
        // The resources' packages: the module's, and each library's (from its
        // manifest, beside its res folder).
        List<String> packages = new ArrayList<>();
        packages.add(android.get("namespace"));
        Pattern manifestPackage = Pattern.compile("package=\"([^\"]+)\"");
        for (String res : libraryRes) {
            File manifest = new File(new File(res).getParentFile(), "AndroidManifest.xml");
            if (manifest.isFile()) {
                Matcher matcher = manifestPackage.matcher(Files.readString(manifest.toPath()));
                if (matcher.find() && !packages.contains(matcher.group(1))) {
                    packages.add(matcher.group(1));
                }
            }
        }
        // Only those whose R classes are here: an app's runtime R.jar has
        // every library's, a library's (Kotlin Multiplatform's above all) only
        // its own, and Paparazzi loads each package's R.
        packages.removeIf(name -> {
            try {
                Class.forName(name + ".R", false, BedAndroidPreviewHost.class.getClassLoader());
                return false;
            } catch (ClassNotFoundException | LinkageError missing) {
                return true;
            }
        });
        File work = Files.createTempDirectory("bed-android-preview").toFile();
        work.deleteOnExit();
        Environment environment = new Environment(
                work.getAbsolutePath(),
                android.get("namespace"),
                Integer.parseInt(android.getOrDefault("compileSdk", "36")),
                packages,
                listing.getOrDefault("res-local", List.of()),
                List.of(),
                libraryRes,
                listing.getOrDefault("assets", List.of()),
                List.of());
        Function1<BufferedImage, Unit> onFrame = image -> {
            last = image;
            return Unit.INSTANCE;
        };
        defineBuild();
        PaparazziSdk sdk = new PaparazziSdk(environment, new DeviceConfig(), onFrame);
        sdk.setup();
        sdk.prepare();
        return sdk;
    }

    /**
     * layoutlib ships Android's `android.os.Build` as `_Original_Build` (its
     * renderer's host defines the real one): define `Build` and its inner
     * classes from those, renamed, beside them.
     */
    private static void defineBuild() throws Exception {
        try {
            Class.forName("android.os.Build", false, BedAndroidPreviewHost.class.getClassLoader());
            return;
        } catch (ClassNotFoundException missing) {
            // Defined here.
        }
        // Not initialized: its static fields read system properties, which
        // layoutlib's natives answer once it's started.
        Class<?> original = Class.forName("android.os._Original_Build", false, BedAndroidPreviewHost.class.getClassLoader());
        java.lang.invoke.MethodHandles.Lookup lookup =
                java.lang.invoke.MethodHandles.privateLookupIn(original, java.lang.invoke.MethodHandles.lookup());
        net.bytebuddy.jar.asm.commons.Remapper remapper = new net.bytebuddy.jar.asm.commons.Remapper() {
            @Override
            public String map(String name) {
                return name.startsWith("android/os/_Original_Build")
                        ? "android/os/Build" + name.substring("android/os/_Original_Build".length())
                        : name;
            }
        };
        List<String> names = new ArrayList<>();
        names.add("android/os/_Original_Build");
        for (Class<?> inner : original.getDeclaredClasses()) {
            names.add(inner.getName().replace('.', '/'));
        }
        for (String name : names) {
            byte[] bytes;
            try (var stream = original.getClassLoader().getResourceAsStream(name + ".class")) {
                if (stream == null) {
                    continue;
                }
                bytes = stream.readAllBytes();
            }
            net.bytebuddy.jar.asm.ClassReader reader = new net.bytebuddy.jar.asm.ClassReader(bytes);
            net.bytebuddy.jar.asm.ClassWriter writer = new net.bytebuddy.jar.asm.ClassWriter(0);
            reader.accept(new net.bytebuddy.jar.asm.commons.ClassRemapper(writer, remapper), 0);
            lookup.defineClass(writer.toByteArray());
        }
    }

    /** The screen the next snapshot renders on: `width` by `height` pixels
     *  at `density` (1 is 160 dpi), shrunk to the content when `wrap`. */
    private static void configure(PaparazziSdk sdk, int width, int height, float density,
                                  float fontScale, boolean wrap) {
        DeviceConfig base = new DeviceConfig();
        int dpi = Math.max(1, Math.round(density * 160));
        DeviceConfig config = base.copy(
                Math.max(1, height), Math.max(1, width), dpi, dpi,
                width > height ? com.android.resources.ScreenOrientation.LANDSCAPE
                        : com.android.resources.ScreenOrientation.PORTRAIT,
                base.getUiMode(), base.getNightMode(), com.android.resources.Density.create(dpi),
                fontScale, base.getLayoutDirection(), base.getLocale(), base.getRatio(), base.getSize(),
                base.getKeyboard(), base.getTouchScreen(), base.getKeyboardState(), base.getSoftButtons(),
                base.getNavigation(), base.getScreenRound());
        // Paparazzi's own default theme.
        sdk.unsafeUpdateConfig(config, "android:Theme.Material.NoActionBar.Fullscreen",
                wrap ? com.android.ide.common.rendering.api.SessionParams.RenderingMode.SHRINK
                        : com.android.ide.common.rendering.api.SessionParams.RenderingMode.NORMAL);
    }

    /** The listing's sections: "[name]" lines, then the section's lines. */
    private static Map<String, List<String>> read(File file) throws Exception {
        Map<String, List<String>> sections = new LinkedHashMap<>();
        List<String> current = null;
        for (String line : Files.readAllLines(file.toPath())) {
            if (line.startsWith("[") && line.endsWith("]")) {
                current = new ArrayList<>();
                sections.put(line.substring(1, line.length() - 1), current);
            } else if (current != null && !line.isBlank()) {
                current.add(line);
            }
        }
        return sections;
    }

    /** The composable `name` in `owner`: the one taking a Composer. */
    private static Method composable(String owner, String name) throws Exception {
        Class<?> type = Class.forName(owner);
        for (Method method : type.getDeclaredMethods()) {
            if (!method.getName().equals(name)) {
                continue;
            }
            for (Class<?> parameter : method.getParameterTypes()) {
                if (parameter.getName().equals("androidx.compose.runtime.Composer")) {
                    method.setAccessible(true);
                    return method;
                }
            }
        }
        throw new NoSuchMethodException(owner + "." + name);
    }

    /** Call a preview: the Composer, then `$changed` as 0 (and a `$default`
     *  mask with every argument defaulted). */
    private static void call(Method preview, Object composer) throws Throwable {
        Class<?>[] types = preview.getParameterTypes();
        Object[] arguments = new Object[types.length];
        int composerAt = -1;
        for (int i = 0; i < types.length; i++) {
            if (types[i].getName().equals("androidx.compose.runtime.Composer")) {
                arguments[i] = composer;
                composerAt = i;
            } else if (types[i] == int.class) {
                // After the Composer: $changed, then (if any) $default.
                arguments[i] = composerAt >= 0 && i > composerAt + 1 ? -1 : 0;
            } else if (types[i] == boolean.class) {
                arguments[i] = false;
            } else if (types[i] == long.class) {
                arguments[i] = 0L;
            } else if (types[i] == float.class) {
                arguments[i] = 0f;
            } else {
                arguments[i] = null;
            }
        }
        Object receiver = Modifier.isStatic(preview.getModifiers())
                ? null
                : preview.getDeclaringClass().getDeclaredConstructor().newInstance();
        preview.invoke(receiver, arguments);
    }

    private static void frame(DataOutputStream out, String id, BufferedImage image) throws Exception {
        int width = image.getWidth();
        int height = image.getHeight();
        byte[] rgba = new byte[width * height * 4];
        int at = 0;
        for (int y = 0; y < height; y++) {
            for (int x = 0; x < width; x++) {
                int argb = image.getRGB(x, y);
                int alpha = argb >>> 24;
                // Premultiplied, as the desktop host's frames are.
                rgba[at++] = (byte) (((argb >> 16) & 0xFF) * alpha / 255);
                rgba[at++] = (byte) (((argb >> 8) & 0xFF) * alpha / 255);
                rgba[at++] = (byte) ((argb & 0xFF) * alpha / 255);
                rgba[at++] = (byte) alpha;
            }
        }
        synchronized (out) {
            out.writeInt(1);
            string(out, id);
            out.writeInt(width);
            out.writeInt(height);
            out.writeInt(width);
            out.writeInt(height);
            out.writeInt(rgba.length);
            out.write(rgba);
            out.flush();
        }
    }

    private static void error(DataOutputStream out, String id, Throwable error) {
        Throwable cause = error;
        while (cause.getCause() != null) {
            cause = cause.getCause();
        }
        cause.printStackTrace();
        String message = (cause.getClass().getName() + ": " + cause.getMessage()).replace('\n', ' ');
        try {
            synchronized (out) {
                out.writeInt(2);
                string(out, id);
                string(out, message);
                out.flush();
            }
        } catch (Exception ignored) {
        }
    }

    private static void string(DataOutputStream out, String text) throws Exception {
        byte[] bytes = text.getBytes(StandardCharsets.UTF_8);
        out.writeInt(bytes.length);
        out.write(bytes);
    }
}
