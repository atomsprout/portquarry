package dev.portquarry.android;

import android.app.ActivityManager;
import android.content.Context;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileOutputStream;
import java.io.FileReader;
import java.io.IOException;
import java.io.OutputStream;
import java.io.PrintWriter;
import java.io.RandomAccessFile;
import java.io.StringWriter;
import java.nio.charset.StandardCharsets;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.Date;
import java.util.List;
import java.util.Locale;

/**
 * An opt-in log of each launch, kept in the app's files under Diagnostics/Logs so users can send
 * it when something goes wrong, as in the iOS app. It holds the runtime's messages and Rust
 * panics (standard output and error), what the guest apps print, what PortQuarry did (sessions,
 * failures, memory warnings, going to the background), uncaught Java exceptions, and every ten
 * seconds the state, frame rate, memory use and thermal status. A fatal signal leaves a last line
 * before the app ends.
 */
final class DiagnosticLog {
    static final String ENABLED_KEY = "diagnosticLog";
    private static final int KEPT_LOGS = 10;
    private static final int EXPORTED_LOGS = 3;
    private static final long SAMPLE_INTERVAL_MS = 10_000;
    private static final long EXPORTED_BYTES = 4L * 1024 * 1024;

    private static final Handler main = new Handler(Looper.getMainLooper());
    private static File current;
    private static Context application;
    private static Runnable sampler;
    private static long sampledAt;
    private static int frames;
    private static volatile String state = "idle";
    private static Thread.UncaughtExceptionHandler previousHandler;

    private DiagnosticLog() {}

    static File directory(Context context) {
        return new File(context.getFilesDir(), "Diagnostics/Logs");
    }

    static synchronized boolean isRunning() {
        return current != null;
    }

    /** Starts a new log for this launch. {@code details} describes the app and its settings. */
    static synchronized void start(Context context, String details) {
        if (current != null) return;
        application = context.getApplicationContext();
        File directory = directory(context);
        if (!directory.isDirectory() && !directory.mkdirs()) return;
        List<File> old = logs(context);
        for (File file : old.subList(Math.min(old.size(), KEPT_LOGS - 1), old.size())) {
            if (!file.delete()) break;
        }
        String stamp = new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(new Date());
        File file = new File(directory, "session-" + stamp + ".log");
        if (!NativeRuntime.nativeDiagnosticsStart(file.getAbsolutePath())) return;
        current = file;
        write("Diagnostic log started");
        write(header(context) + details);
        Thread.UncaughtExceptionHandler previous = Thread.getDefaultUncaughtExceptionHandler();
        if (previousHandler == null) previousHandler = previous;
        Thread.setDefaultUncaughtExceptionHandler((thread, error) -> {
            StringWriter trace = new StringWriter();
            error.printStackTrace(new PrintWriter(trace));
            write("Uncaught exception on " + thread.getName() + ": " + trace);
            if (previousHandler != null) previousHandler.uncaughtException(thread, error);
        });
        sampledAt = System.nanoTime();
        frames = 0;
        sampler = new Runnable() {
            @Override
            public void run() {
                sample();
                main.postDelayed(this, SAMPLE_INTERVAL_MS);
            }
        };
        main.postDelayed(sampler, SAMPLE_INTERVAL_MS);
    }

    /** Stops writing; standard output and error go back to the system. */
    static synchronized void stop() {
        if (current == null) return;
        write("Diagnostic log stopped");
        main.removeCallbacks(sampler);
        sampler = null;
        current = null;
        if (previousHandler != null) Thread.setDefaultUncaughtExceptionHandler(previousHandler);
        previousHandler = null;
        NativeRuntime.nativeDiagnosticsStop();
    }

    /** Adds a timestamped line. Does nothing while the log is off. */
    static synchronized void write(String message) {
        if (current == null) return;
        String stamp = new SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSSZ", Locale.US).format(new Date());
        // Appends, like the runtime's own output to the same file.
        try (OutputStream output = new FileOutputStream(current, true)) {
            output.write(("[PortQuarry " + stamp + "] " + message + "\n").getBytes(StandardCharsets.UTF_8));
        } catch (IOException ignored) {
            // A full disk shouldn't stop the guest.
        }
    }

    /** What the app is doing, for the samples; also logged when it changes. */
    static void setState(String value) {
        if (value.equals(state)) return;
        state = value;
        write("state: " + value);
    }

    /** Counts a presented frame for the frame rate in the samples. */
    static synchronized void frame() {
        frames++;
    }

    /** Newest first. */
    static List<File> logs(Context context) {
        File[] found = directory(context).listFiles(file ->
            file.getName().startsWith("session-") && file.getName().endsWith(".log"));
        List<File> items = found == null ? new ArrayList<>() : new ArrayList<>(Arrays.asList(found));
        Collections.sort(items, (a, b) -> b.getName().compareTo(a.getName()));
        return items;
    }

    /** Writes the newest logs to {@code output} as one text file. Returns false if there are none. */
    static boolean export(Context context, OutputStream output) throws IOException {
        List<File> newest = logs(context);
        newest = new ArrayList<>(newest.subList(0, Math.min(newest.size(), EXPORTED_LOGS)));
        if (newest.isEmpty()) return false;
        Collections.reverse(newest);
        output.write(header(context).getBytes(StandardCharsets.UTF_8));
        byte[] buffer = new byte[64 * 1024];
        for (File file : newest) {
            output.write(("\n===== " + file.getName() + " =====\n").getBytes(StandardCharsets.UTF_8));
            try (RandomAccessFile input = new RandomAccessFile(file, "r")) {
                input.seek(Math.max(0, input.length() - EXPORTED_BYTES));
                int read;
                while ((read = input.read(buffer)) > 0) output.write(buffer, 0, read);
            }
        }
        return true;
    }

    private static synchronized void sample() {
        if (current == null) return;
        long now = System.nanoTime();
        double seconds = Math.max(0.001, (now - sampledAt) / 1e9);
        int rate = (int) Math.round(frames / seconds);
        frames = 0;
        sampledAt = now;
        write("sample: " + state + ", " + rate + " fps, memory " + residentMegabytes() + " MB, thermal "
            + thermalStatus());
    }

    private static String header(Context context) {
        String version;
        try {
            version = context.getPackageManager().getPackageInfo(context.getPackageName(), 0).versionName;
        } catch (android.content.pm.PackageManager.NameNotFoundException error) {
            version = "?";
        }
        ActivityManager.MemoryInfo memory = new ActivityManager.MemoryInfo();
        ActivityManager manager = context.getSystemService(ActivityManager.class);
        if (manager != null) manager.getMemoryInfo(memory);
        return "PortQuarry " + version + ", Android " + Build.VERSION.RELEASE + " (API " + Build.VERSION.SDK_INT
            + "), " + Build.MANUFACTURER + " " + Build.MODEL + ", " + Build.SUPPORTED_ABIS[0]
            + "\nMemory " + String.format(Locale.US, "%.1f", memory.totalMem / 1073741824.0) + " GB, thermal "
            + thermalStatus() + "\n";
    }

    /** The process's resident memory, from /proc, which is cheap enough to read every sample. */
    private static long residentMegabytes() {
        try (BufferedReader reader = new BufferedReader(new FileReader("/proc/self/status"))) {
            String line;
            while ((line = reader.readLine()) != null) {
                if (line.startsWith("VmRSS:")) {
                    return Long.parseLong(line.replaceAll("[^0-9]", "")) / 1024;
                }
            }
        } catch (IOException | NumberFormatException ignored) {
            // Reported as 0 below.
        }
        return 0;
    }

    private static String thermalStatus() {
        if (Build.VERSION.SDK_INT < 29 || application == null) return "unknown";
        PowerManager power = application.getSystemService(PowerManager.class);
        if (power == null) return "unknown";
        switch (power.getCurrentThermalStatus()) {
            case PowerManager.THERMAL_STATUS_NONE: return "none";
            case PowerManager.THERMAL_STATUS_LIGHT: return "light";
            case PowerManager.THERMAL_STATUS_MODERATE: return "moderate";
            case PowerManager.THERMAL_STATUS_SEVERE: return "severe";
            case PowerManager.THERMAL_STATUS_CRITICAL: return "critical";
            case PowerManager.THERMAL_STATUS_EMERGENCY: return "emergency";
            case PowerManager.THERMAL_STATUS_SHUTDOWN: return "shutdown";
            default: return "unknown";
        }
    }
}
