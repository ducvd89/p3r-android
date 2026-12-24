package dev.p3r;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

import java.io.File;

/**
 * The shaders a game meets while it runs, built on the phone. The game saves each shader its library lacks into {@link #captureDir}
 * (DM_NVN_SHDUMP) and skips its draws; new ones are built into the pack's shaders/live/, which the running game takes by itself.
 */
public final class LiveShaders {
    private static final String TAG = "nxlive";
    private static final long LOOK_MS = 5_000;

    private final Context app;
    private final File pack, captures;
    private final Handler main = new Handler(Looper.getMainLooper());
    private boolean asking, stopped;
    /** The newest capture time the last finished ask covered. */
    private long covered;

    private LiveShaders(Context c, File pack) {
        app = c.getApplicationContext();
        this.pack = pack;
        captures = captureDir(c);
    }

    public static File captureDir(Context c) {
        File f = c.getExternalFilesDir(null);
        return new File(f != null ? f : c.getFilesDir(), "shdump");
    }

    public static LiveShaders start(Context c, File pack) {
        LiveShaders l = new LiveShaders(c, pack);
        l.main.postDelayed(l::look, LOOK_MS);
        return l;
    }

    public void stop() {
        stopped = true;
        main.removeCallbacksAndMessages(null);
    }

    private long newestCapture() {
        File[] all = captures.listFiles((d, n) -> n.endsWith(".ctl"));
        long newest = 0;
        if (all != null) for (File f : all) newest = Math.max(newest, f.lastModified());
        return newest;
    }

    private void look() {
        if (stopped) return;
        main.postDelayed(this::look, LOOK_MS);
        long newest = newestCapture();
        if (asking || newest <= covered) return;
        asking = true;
        Ask.live(app, pack, captures, (code, line) -> {
            Log.i(TAG, line + " (code " + code + ")");
            asking = false;
            // a busy builder is asked again; a failed build is not, until something new is captured
            if (code != Ask.BUSY) covered = newest;
        });
    }
}
