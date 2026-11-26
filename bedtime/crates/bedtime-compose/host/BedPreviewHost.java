import java.io.BufferedOutputStream;
import java.io.BufferedReader;
import java.io.DataOutputStream;
import java.io.FileDescriptor;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.PrintWriter;
import java.io.StringWriter;
import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.lang.reflect.Proxy;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * bEd's Compose preview host: renders `@Preview` functions with Compose
 * Desktop's `ImageComposeScene`, for bEd to show in its preview panel.
 *
 * Everything Compose is reached by reflection, so this compiles against the
 * JDK alone and runs with whatever Compose version the project has. A
 * composable is called with the Compose compiler's calling convention: its
 * parameters (defaults asked for), then the `Composer`, a `$changed` int per
 * ten parameters, and a `$default` mask per 31.
 *
 * Everything loads in one class loader: Compose and coroutines load
 * resources through their own loader (kotlinx's worker threads use it), so
 * the project's classes and resources must be in it too. After a rebuild bEd
 * starts another host.
 *
 * Commands, one a line on stdin, fields tab-separated:
 *   classpath PATH-LIST-FILE        what to load (first, once)
 *   open ID CLASS METHOD W H DENSITY FONT_SCALE WRAP
 *                                   WRAP 1: the frame hugs the content
 *   frame ID NANOS                  render at that time since opening
 *   pointer ID KIND X Y NANOS DX DY TOUCH
 *                                   KIND: press, release, move, scroll;
 *                                   TOUCH 1: a finger (drags scroll lists)
 *   close ID
 * Replies on stdout, binary (big-endian): an int kind, then
 *   1 frame: ID, width, height, content width, content height, RGBA bytes
 *   2 error: ID, message
 *   3 done:  ID
 * strings as an int length and UTF-8. The project's own printing goes to
 * stderr.
 */
public final class BedPreviewHost {
    private static DataOutputStream out;
    private static URLClassLoader loader;
    private static final Map<String, Scene> scenes = new HashMap<>();

    private static final class Scene {
        final Object scene;
        final int width;
        final int height;
        final boolean wrap;

        Scene(Object scene, int width, int height, boolean wrap) {
            this.scene = scene;
            this.width = width;
            this.height = height;
            this.wrap = wrap;
        }
    }

    public static void main(String[] arguments) throws IOException {
        out = new DataOutputStream(new BufferedOutputStream(new FileOutputStream(FileDescriptor.out), 1 << 20));
        System.setOut(System.err);
        System.setProperty("java.awt.headless", "true");
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
        for (String line; (line = in.readLine()) != null; ) {
            if (line.isEmpty()) {
                continue;
            }
            String[] fields = line.split("\t", -1);
            String id = fields.length > 1 ? fields[1] : "";
            try {
                handle(fields);
            } catch (Throwable error) {
                reportError(fields[0].equals("open") || fields[0].equals("frame") || fields[0].equals("pointer") ? id : "", error);
            }
            out.flush();
        }
    }

    private static void handle(String[] f) throws Throwable {
        switch (f[0]) {
            case "classpath" -> {
                loader = new URLClassLoader(urls(f[1]), ClassLoader.getPlatformClassLoader());
                Thread.currentThread().setContextClassLoader(loader);
                done("");
            }
            case "open" -> open(f[1], f[2], f[3], Integer.parseInt(f[4]), Integer.parseInt(f[5]),
                    Float.parseFloat(f[6]), Float.parseFloat(f[7]), f.length > 8 && f[8].equals("1"));
            case "frame" -> frame(f[1], Long.parseLong(f[2]));
            case "pointer" -> pointer(f);
            case "close" -> {
                Scene scene = scenes.remove(f[1]);
                if (scene != null) {
                    call(scene.scene, "close");
                }
                done(f[1]);
            }
            default -> throw new IllegalArgumentException("Unknown command " + f[0]);
        }
    }

    private static URL[] urls(String listFile) throws IOException {
        List<URL> found = new ArrayList<>();
        for (String line : Files.readAllLines(Path.of(listFile), StandardCharsets.UTF_8)) {
            if (!line.isBlank()) {
                found.add(Path.of(line.trim()).toUri().toURL());
            }
        }
        return found.toArray(new URL[0]);
    }

    private static Class<?> type(String name) throws ClassNotFoundException {
        return Class.forName(name, true, loader);
    }

    // Opening: a scene whose content is the preview.

    private static void open(String id, String className, String methodName, int width, int height,
                             float density, float fontScale, boolean wrap) throws Throwable {
        Scene old = scenes.remove(id);
        if (old != null) {
            call(old.scene, "close");
        }
        Method preview = composable(type(className), methodName);
        Object content = lambda(preview);
        Object scene = newScene(width, height, density, fontScale, content);
        scenes.put(id, new Scene(scene, width, height, wrap));
        done(id);
    }

    /** The composable function `name` in `owner`: the one taking a Composer. */
    private static Method composable(Class<?> owner, String name) throws NoSuchMethodException {
        for (Method method : owner.getDeclaredMethods()) {
            if (method.getName().equals(name) && composerIndex(method) >= 0) {
                method.setAccessible(true);
                return method;
            }
        }
        throw new NoSuchMethodException(owner.getName() + "." + name + " isn't a composable function here");
    }

    private static int composerIndex(Method method) {
        Class<?>[] parameters = method.getParameterTypes();
        for (int i = 0; i < parameters.length; i++) {
            if (parameters[i].getName().equals("androidx.compose.runtime.Composer")) {
                return i;
            }
        }
        return -1;
    }

    /** Call `preview` as the compiler would, every parameter left to its default. */
    private static void invoke(Method preview, Object composer) throws Throwable {
        Class<?>[] parameters = preview.getParameterTypes();
        int at = composerIndex(preview);
        int real = at;
        int changed = Math.max(1, (real + 9) / 10);
        int defaults = parameters.length - at - 1 - changed;
        if (real > 0 && defaults <= 0) {
            throw new IllegalStateException(preview.getName() + " has parameters without defaults; previews can't fill them");
        }
        Object[] arguments = new Object[parameters.length];
        for (int i = 0; i < real; i++) {
            arguments[i] = zero(parameters[i]);
        }
        arguments[at] = composer;
        for (int i = at + 1; i < parameters.length; i++) {
            arguments[i] = 0;
        }
        for (int i = 0; i < defaults; i++) {
            int covered = Math.min(31, real - i * 31);
            arguments[at + 1 + changed + i] = covered >= 31 ? -1 : (1 << covered) - 1;
        }
        Object receiver = null;
        if (!Modifier.isStatic(preview.getModifiers())) {
            receiver = instance(preview.getDeclaringClass());
        }
        try {
            preview.invoke(receiver, arguments);
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }

    private static Object zero(Class<?> type) {
        if (!type.isPrimitive()) return null;
        if (type == boolean.class) return false;
        if (type == char.class) return (char) 0;
        if (type == byte.class) return (byte) 0;
        if (type == short.class) return (short) 0;
        if (type == int.class) return 0;
        if (type == long.class) return 0L;
        if (type == float.class) return 0f;
        return 0d;
    }

    /** An `object`'s instance, or a new one. */
    private static Object instance(Class<?> owner) throws Exception {
        try {
            return owner.getField("INSTANCE").get(null);
        } catch (NoSuchFieldException e) {
            Constructor<?> constructor = owner.getDeclaredConstructor();
            constructor.setAccessible(true);
            return constructor.newInstance();
        }
    }

    /** A `@Composable () -> Unit` (a Function2 of the composer and $changed) calling `preview`, in inspection mode. */
    private static Object lambda(Method preview) throws Exception {
        Class<?> function2 = type("kotlin.jvm.functions.Function2");
        Object unit = type("kotlin.Unit").getField("INSTANCE").get(null);
        Object inner = function(function2, unit, composer -> invoke(preview, composer));
        Object provided = inspectionMode();
        if (provided == null) {
            return inner;
        }
        Method provider = null;
        for (Method method : type("androidx.compose.runtime.CompositionLocalKt").getMethods()) {
            Class<?>[] p = method.getParameterTypes();
            if (method.getName().equals("CompositionLocalProvider") && p.length == 4
                    && p[0].getName().equals("androidx.compose.runtime.ProvidedValue")) {
                provider = method;
            }
        }
        if (provider == null) {
            return inner;
        }
        Method found = provider;
        return function(function2, unit, composer -> {
            try {
                found.invoke(null, provided, inner, composer, 0);
            } catch (InvocationTargetException e) {
                throw e.getCause();
            }
        });
    }

    /** `LocalInspectionMode provides true`, so previews can tell they're previews. */
    private static Object inspectionMode() {
        try {
            Object local = type("androidx.compose.ui.platform.InspectionModeKt").getMethod("getLocalInspectionMode").invoke(null);
            for (Method method : local.getClass().getMethods()) {
                if (method.getName().equals("provides") && method.getParameterCount() == 1) {
                    return method.invoke(local, true);
                }
            }
        } catch (Throwable ignored) {
        }
        return null;
    }

    private interface Body {
        void run(Object composer) throws Throwable;
    }

    private static Object function(Class<?> function2, Object unit, Body body) {
        InvocationHandler handler = (proxy, method, args) -> switch (method.getName()) {
            case "invoke" -> {
                body.run(args[0]);
                yield unit;
            }
            case "hashCode" -> System.identityHashCode(proxy);
            case "equals" -> proxy == args[0];
            case "toString" -> "bed preview";
            default -> null;
        };
        return Proxy.newProxyInstance(function2.getClassLoader(), new Class<?>[]{function2}, handler);
    }

    private static Object newScene(int width, int height, float density, float fontScale, Object content) throws Throwable {
        Class<?> sceneType = type("androidx.compose.ui.ImageComposeScene");
        Object densityValue = type("androidx.compose.ui.unit.DensityKt")
                .getMethod("Density", float.class, float.class).invoke(null, density, fontScale);
        Object unconfined = type("kotlinx.coroutines.Dispatchers").getMethod("getUnconfined").invoke(null);
        for (Constructor<?> constructor : sceneType.getConstructors()) {
            Class<?>[] p = constructor.getParameterTypes();
            Object[] arguments = new Object[p.length];
            int ints = 0;
            boolean usable = true;
            for (int i = 0; i < p.length && usable; i++) {
                String name = p[i].getName();
                if (p[i] == int.class && ints < 2) {
                    arguments[i] = ints++ == 0 ? width : height;
                } else if (name.equals("androidx.compose.ui.unit.Density")) {
                    arguments[i] = densityValue;
                } else if (name.equals("kotlin.coroutines.CoroutineContext")) {
                    arguments[i] = unconfined;
                } else if (name.equals("androidx.compose.ui.unit.LayoutDirection")) {
                    arguments[i] = p[i].getField("Ltr").get(null);
                } else if (name.equals("kotlin.jvm.functions.Function2")) {
                    arguments[i] = content;
                } else {
                    usable = false;
                }
            }
            if (usable && ints == 2) {
                try {
                    return constructor.newInstance(arguments);
                } catch (InvocationTargetException e) {
                    throw e.getCause();
                }
            }
        }
        throw new IllegalStateException("This Compose has no ImageComposeScene this host can make");
    }

    // Frames.

    private static void frame(String id, long nanos) throws Throwable {
        Scene scene = scene(id);
        Object image = call(scene.scene, "render", nanos);
        int width = (int) call(image, "getWidth");
        int height = (int) call(image, "getHeight");
        int contentWidth = width;
        int contentHeight = height;
        // A component hugs its content; a screen, or anything that won't be
        // measured unbounded (a scrolling list), fills the frame.
        for (Method method : scene.wrap ? scene.scene.getClass().getMethods() : new Method[0]) {
            if (method.getName().startsWith("calculateContentSize") && method.getParameterCount() == 0
                    && method.getReturnType() == long.class) {
                try {
                    long size = (long) method.invoke(scene.scene);
                    contentWidth = Math.max(1, Math.min(width, (int) (size >> 32)));
                    contentHeight = Math.max(1, Math.min(height, (int) size));
                } catch (InvocationTargetException ignored) {
                }
            }
        }
        byte[] rgba = pixels(image, width, height);
        out.writeInt(1);
        string(id);
        out.writeInt(width);
        out.writeInt(height);
        out.writeInt(contentWidth);
        out.writeInt(contentHeight);
        out.writeInt(rgba.length);
        out.write(rgba);
    }

    /** The image's pixels as RGBA, premultiplied. */
    private static byte[] pixels(Object image, int width, int height) throws Throwable {
        Object pixmap = call(image, "peekPixels");
        if (pixmap == null) {
            throw new IllegalStateException("The frame isn't in memory");
        }
        Object info = call(pixmap, "getInfo");
        String colorType = String.valueOf(call(info, "getColorType"));
        int rowBytes = (int) call(pixmap, "getRowBytes");
        byte[] buffer = (byte[]) call(call(pixmap, "getBuffer"), "getBytes");
        byte[] rgba = new byte[width * height * 4];
        boolean bgra = colorType.startsWith("BGRA");
        for (int y = 0; y < height; y++) {
            int from = y * rowBytes;
            int to = y * width * 4;
            for (int x = 0; x < width; x++, from += 4, to += 4) {
                rgba[to] = buffer[from + (bgra ? 2 : 0)];
                rgba[to + 1] = buffer[from + 1];
                rgba[to + 2] = buffer[from + (bgra ? 0 : 2)];
                rgba[to + 3] = buffer[from + 3];
            }
        }
        return rgba;
    }

    // Input.

    private static void pointer(String[] f) throws Throwable {
        Scene scene = scene(f[1]);
        int kind = switch (f[2]) {
            case "press" -> 1;
            case "release" -> 2;
            case "move" -> 3;
            case "enter" -> 4;
            case "exit" -> 5;
            case "scroll" -> 6;
            default -> throw new IllegalArgumentException("Unknown pointer event " + f[2]);
        };
        long position = offset(Float.parseFloat(f[3]), Float.parseFloat(f[4]));
        long millis = Long.parseLong(f[5]) / 1_000_000L;
        long scroll = f.length > 7 ? offset(Float.parseFloat(f[6]), Float.parseFloat(f[7])) : 0L;
        // PointerType: Mouse 1, Touch 2.
        int type = f.length > 8 && f[8].equals("1") ? 2 : 1;
        // sendPointerEvent(eventType, position, scrollDelta, timeMillis, ...) with
        // its value classes as ints and longs; the rest left to their defaults.
        for (Method method : scene.scene.getClass().getMethods()) {
            if (!method.getName().startsWith("sendPointerEvent") || !method.getName().endsWith("$default")) {
                continue;
            }
            Class<?>[] p = method.getParameterTypes();
            if (p.length < 5 || p[1] != int.class || p[2] != long.class) {
                continue;
            }
            Object[] arguments = new Object[p.length];
            for (int i = 0; i < p.length; i++) {
                arguments[i] = zero(p[i]);
            }
            arguments[0] = scene.scene;
            arguments[1] = kind;
            arguments[2] = position;
            int declared = p.length - 3; // the receiver, the mask, the marker
            int given = 2;
            if (p.length > 3 && p[3] == long.class) {
                arguments[3] = scroll;
                given = 3;
            }
            if (p.length > 4 && p[4] == long.class) {
                arguments[4] = millis;
                given = 4;
                if (p.length > 5 && p[5] == int.class) {
                    arguments[5] = type;
                    given = 5;
                }
            }
            int mask = 0;
            for (int i = given; i < declared && i < 31; i++) {
                mask |= 1 << i;
            }
            arguments[p.length - 2] = mask;
            try {
                method.invoke(null, arguments);
            } catch (InvocationTargetException e) {
                throw e.getCause();
            }
            done(f[1]);
            return;
        }
        throw new IllegalStateException("This Compose's ImageComposeScene takes no pointer events this host knows");
    }

    private static long offset(float x, float y) {
        return ((long) Float.floatToRawIntBits(x) << 32) | (Float.floatToRawIntBits(y) & 0xFFFFFFFFL);
    }

    // Plumbing.

    private static Scene scene(String id) {
        Scene scene = scenes.get(id);
        if (scene == null) {
            throw new IllegalStateException("No preview " + id + " is open");
        }
        return scene;
    }

    private static Object call(Object target, String name, Object... arguments) throws Throwable {
        for (Method method : target.getClass().getMethods()) {
            if (method.getName().equals(name) && method.getParameterCount() == arguments.length) {
                try {
                    return method.invoke(target, arguments);
                } catch (InvocationTargetException e) {
                    throw e.getCause();
                }
            }
        }
        throw new NoSuchMethodException(target.getClass().getName() + "." + name);
    }

    private static void done(String id) throws IOException {
        out.writeInt(3);
        string(id);
    }

    private static void reportError(String id, Throwable error) throws IOException {
        StringWriter trace = new StringWriter();
        error.printStackTrace(new PrintWriter(trace));
        out.writeInt(2);
        string(id);
        string(trace.toString());
    }

    private static void string(String value) throws IOException {
        byte[] bytes = value.getBytes(StandardCharsets.UTF_8);
        out.writeInt(bytes.length);
        out.write(bytes);
    }
}
