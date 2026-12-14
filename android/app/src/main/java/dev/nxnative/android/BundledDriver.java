package dev.nxnative.android;

import android.content.Context;
import android.util.Log;

import java.io.IOException;
import java.io.InputStream;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * The GPU driver this APK carries with it (the StevenMXZ Adreno-Tools-Drivers v27-r4 release's unified build — one
 * package for A6xx, A7xx and A8xx, so it covers the AYN Thor's Adreno 740): assets/drivers/Turnip_v27.0.0-R4.zip,
 * unpacked once into the app's gpu_drivers/ on the first start after the build and picked, so the game runs on
 * Turnip out of the box instead of waiting for a download. GpuDriver's own install path (a checked copy, the old
 * folder kept as .replaced-<name> until the new one checks); off the UI thread, and a failure is a log line, never
 * a crash. A marker pref keeps it from running again; a driver already installed by hand (Download…, the picker,
 * adb) is picked rather than unpacked a second time.
 */
final class BundledDriver {
    private BundledDriver() {}

    static final String ASSET = "drivers/Turnip_v27.0.0-R4.zip";
    /** The zip's meta.json name; DriverZip.safe() makes the folder Turnip_v27.0.0-R4 */
    static final String META_NAME = "Turnip v27.0.0-R4";
    private static final String PREF = "bundled_driver";
    private static final AtomicBoolean RUNNING = new AtomicBoolean();

    /** Call once from the Application's onCreate. Every process calls it; the marker and the installed list keep it a no-op after the first. */
    static void ensureAsync(Context c) {
        if (!RUNNING.compareAndSet(false, true)) return;
        final Context app = c.getApplicationContext();
        new Thread(() -> {
            try {
                if (META_NAME.equals(Prefs.of(app).getString(PREF, ""))) return;
                GpuDriver.Info d = null;
                for (GpuDriver.Info i : GpuDriver.installed(app)) {
                    if (META_NAME.equals(i.name)) { d = i; break; }
                }
                if (d == null) d = install(app);
                if (d != null) {
                    GpuDriver.select(app, d);   // commit: the :game process reads the pick at its start
                    Prefs.of(app).edit().putString(PREF, META_NAME).commit();
                }
            } catch (Throwable t) {
                Log.w("BundledDriver", "the bundled driver did not install", t);
            }
        }, "bundled-driver").start();
    }

    private static GpuDriver.Info install(Context app) throws IOException {
        try (InputStream in = app.getAssets().open(ASSET)) {
            return GpuDriver.install(app, in, "Turnip_v27.0.0-R4");
        }
    }
}