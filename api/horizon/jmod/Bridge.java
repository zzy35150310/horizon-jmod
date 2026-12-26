package horizon.jmod;

import java.io.File;
import java.io.InputStream;
import java.io.PrintWriter;
import java.io.StringWriter;
import java.lang.reflect.Modifier;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Enumeration;
import java.util.List;
import java.util.jar.Attributes;
import java.util.jar.JarEntry;
import java.util.jar.JarFile;
import java.util.jar.Manifest;

/**
 * 加载器和 Java 模组之间的桥。这个类由 Horizon 的原生模组 horizon_jmod 在启动时自动加载，
 * 模组作者不需要直接用它，只用 {@link JavaMod} 和 {@link Host} 就够了。
 */
public final class Bridge {

    private Bridge() {}

    static final Host HOST = new Host();
    private static final List<JavaMod> MODS = new ArrayList<JavaMod>();

    // 由 Rust 加载器注册（RegisterNatives）
    private static native void nativeLog(int level, String message);
    private static native boolean nativeBroadcast(String message);
    private static native boolean nativeTell(long playerHi, long playerLo, String message);

    static void log(int level, String message) {
        nativeLog(level, message);
    }

    static boolean broadcast(String message) {
        return nativeBroadcast(message);
    }

    static boolean tell(long playerHi, long playerLo, String message) {
        return nativeTell(playerHi, playerLo, message);
    }

    private static String trace(Throwable t) {
        StringWriter sw = new StringWriter();
        t.printStackTrace(new PrintWriter(sw));
        return sw.toString();
    }

    private static String shortError(Throwable t) {
        StringBuilder sb = new StringBuilder();
        Throwable cur = t;
        while (cur != null) {
            if (sb.length() > 0) {
                sb.append(" <- ");
            }
            sb.append(cur.getClass().getSimpleName());
            if (cur.getMessage() != null) {
                sb.append(": ").append(cur.getMessage());
            }
            cur = cur.getCause();
        }
        return sb.toString();
    }

    private static String findMainClassFromJar(JarFile jar) throws Exception {
        Manifest mf = jar.getManifest();
        if (mf != null) {
            String value = mf.getMainAttributes().getValue("Horizon-JMod");
            if (value != null && !value.trim().isEmpty()) {
                return value.trim();
            }
        }
        JarEntry txt = jar.getJarEntry("horizon-jmod.txt");
        if (txt != null) {
            try (InputStream in = jar.getInputStream(txt)) {
                byte[] bytes = in.readAllBytes();
                String text = new String(bytes, StandardCharsets.UTF_8);
                for (String raw : text.split("\\R")) {
                    String line = raw.trim();
                    if (!line.isEmpty() && !line.startsWith("#")) {
                        return line;
                    }
                }
            }
        }
        return null;
    }

    private static String findNameFromManifest(JarFile jar, String fallback) {
        try {
            Manifest mf = jar.getManifest();
            if (mf != null) {
                String value = mf.getMainAttributes().getValue("Implementation-Title");
                if (value != null && !value.trim().isEmpty()) {
                    return value.trim();
                }
            }
        } catch (Throwable ignored) {
        }
        return fallback;
    }

    private static String findVersionFromManifest(JarFile jar) {
        try {
            Manifest mf = jar.getManifest();
            if (mf != null) {
                String value = mf.getMainAttributes().getValue("Implementation-Version");
                if (value != null && !value.trim().isEmpty()) {
                    return value.trim();
                }
            }
        } catch (Throwable ignored) {
        }
        return "";
    }

    /** 没写入口类名时，扫描 jar 里所有类，找第一个实现 JavaMod 的具体类。 */
    private static Class<?> scanForModClass(JarFile jar, URLClassLoader loader) {
        Enumeration<JarEntry> entries = jar.entries();
        while (entries.hasMoreElements()) {
            JarEntry entry = entries.nextElement();
            String name = entry.getName();
            if (!name.endsWith(".class") || name.contains("$") || name.startsWith("META-INF/")) {
                continue;
            }
            if (name.equals("module-info.class") || name.endsWith("/module-info.class")
                    || name.equals("package-info.class")) {
                continue;
            }
            String className = name.substring(0, name.length() - ".class".length()).replace('/', '.');
            try {
                Class<?> cls = Class.forName(className, false, loader);
                if (JavaMod.class.isAssignableFrom(cls)
                        && !cls.isInterface()
                        && !Modifier.isAbstract(cls.getModifiers())) {
                    return cls;
                }
            } catch (Throwable ignored) {
                // 不是模组入口，继续找下一个
            }
        }
        return null;
    }

    /**
     * 由 Rust 加载器调用：加载一个 .jar，实例化入口类并调用 onLoad。
     *
     * @return 成功："OK\t名称\t版本"；失败："ERR\t原因"
     */
    public static String loadJar(String jarPath) {
        try {
            File file = new File(jarPath);
            JarFile jar;
            try {
                jar = new JarFile(file);
            } catch (Throwable t) {
                return "ERR\t打不开 jar：" + shortError(t);
            }
            try {
                String name = findNameFromManifest(jar, file.getName());
                String version = findVersionFromManifest(jar);
                String mainClass = findMainClassFromJar(jar);

                URLClassLoader loader = new URLClassLoader(
                        new URL[] { file.toURI().toURL() }, Bridge.class.getClassLoader());
                boolean keepLoader = false;
                try {
                    Class<?> cls;
                    if (mainClass != null) {
                        cls = Class.forName(mainClass, true, loader);
                    } else {
                        cls = scanForModClass(jar, loader);
                    }
                    if (cls == null) {
                        throw new IllegalArgumentException(
                                "jar 里没有找到实现 horizon.jmod.JavaMod 的类（可以在 MANIFEST.MF 里写 Horizon-JMod: 完整类名，或在 jar 根目录放 horizon-jmod.txt）");
                    }
                    if (!JavaMod.class.isAssignableFrom(cls)) {
                        throw new IllegalArgumentException(cls.getName() + " 没有实现 horizon.jmod.JavaMod 接口");
                    }
                    if (Modifier.isAbstract(cls.getModifiers()) || cls.isInterface()) {
                        throw new IllegalArgumentException(cls.getName() + " 是抽象类或接口，不能直接作为模组入口");
                    }
                    JavaMod mod = (JavaMod) cls.getDeclaredConstructor().newInstance();
                    MODS.add(mod);
                    try {
                        mod.onLoad(HOST);
                    } catch (Throwable t) {
                        MODS.remove(MODS.size() - 1);
                        throw t;
                    }
                    keepLoader = true;
                    return "OK\t" + name + "\t" + version;
                } finally {
                    if (!keepLoader) {
                        try {
                            loader.close();
                        } catch (Throwable ignored) {
                        }
                    }
                }
            } finally {
                try {
                    jar.close();
                } catch (Throwable ignored) {
                }
            }
        } catch (Throwable t) {
            return "ERR\t" + shortError(t);
        }
    }

    private static List<JavaMod> snapshot() {
        return new ArrayList<JavaMod>(MODS);
    }

    private static void report(String hook, JavaMod mod, Throwable t) {
        log(2, "Java 模组在 " + hook + " 里出错（已跳过这个模组的这次调用）：\n" + trace(t));
    }

    public static void dispatchServerStarted() {
        for (JavaMod mod : snapshot()) {
            try {
                mod.onServerStarted();
            } catch (Throwable t) {
                report("onServerStarted", mod, t);
            }
        }
    }

    public static void dispatchServerStopping() {
        for (JavaMod mod : snapshot()) {
            try {
                mod.onServerStopping();
            } catch (Throwable t) {
                report("onServerStopping", mod, t);
            }
        }
    }

    public static void dispatchTick(long tick) {
        for (JavaMod mod : snapshot()) {
            try {
                mod.onTick(tick);
            } catch (Throwable t) {
                report("onTick", mod, t);
            }
        }
    }

    public static void dispatchPlayerJoin(long playerHi, long playerLo, String name) {
        for (JavaMod mod : snapshot()) {
            try {
                mod.onPlayerJoin(playerHi, playerLo, name);
            } catch (Throwable t) {
                report("onPlayerJoin", mod, t);
            }
        }
    }

    public static void dispatchPlayerLeave(long playerHi, long playerLo, String name) {
        for (JavaMod mod : snapshot()) {
            try {
                mod.onPlayerLeave(playerHi, playerLo, name);
            } catch (Throwable t) {
                report("onPlayerLeave", mod, t);
            }
        }
    }

    public static void dispatchPlayerDied(long playerHi, long playerLo, String cause) {
        for (JavaMod mod : snapshot()) {
            try {
                mod.onPlayerDied(playerHi, playerLo, cause);
            } catch (Throwable t) {
                report("onPlayerDied", mod, t);
            }
        }
    }
}