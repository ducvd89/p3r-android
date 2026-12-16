package dev.peanuts.build;

import android.content.ComponentName;
import android.content.Context;
import android.content.ServiceConnection;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.RemoteException;
import android.util.Log;

import java.io.File;

/**
 * PEANUTS: the shaders a game meets while it runs, built on the phone and kept for later runs. The game saves each shader its library lacks into {@link #captureDir}
 * (DM_NVN_SHDUMP, set by GameActivity) and skips its draws; while the game plays, this asks the packer (PackService MSG_LIVE_SHADERS, in the :pack process) every
 * {@link #PERIOD_MS} to build the ones captured since its last ask (dm/peanuts/live_shaders.py: a library of just those into the pack's shaders/live/). The game
 * takes a new file there by itself within about two seconds (vka_shader.c vka_shader_live_poll), with no restart, and loads them all at its next start.
 * One ask at a time; the packer answers BUSY while a game build or another tool runs (the next period asks again). Not with the simulated packer.
 */
public final class LiveShaders {
    static final String TAG = "nxlive";
    public static final String TOOL = "dm/peanuts/live_shaders.py", KEY_TITLE = "title", KEY_PACK = "pack", KEY_CAPS = "caps", KEY_GAME = "game", KEY_CODE = "code", KEY_LINE = "line";
    public static final int MSG_LIVE_SHADERS = 9, MSG_LIVE_SHADERS_DONE = 10;   // PackService's numbers
    static final long PERIOD_MS = 30_000;

    /** The packer's service (the :pack process), for the other short tools a running game asks for (dev.peanuts.guide.EnemyTable) */
    public static android.content.Intent packBindIntent(Context c) throws ClassNotFoundException { return Upstream.packBind(c); }

    /** The folder the game saves the shaders its library lacks into (DM_NVN_SHDUMP) */
    public static File captureDir(Context c) { File f = c.getExternalFilesDir(null); return new File(f != null ? f : c.getFilesDir(), "shdump"); }
    public static File logFile(File filesDir, String titleId) { return new File(filesDir, "live_shaders/" + titleId + ".log"); }

    private final Context app; private final String title, game; private final File pack, caps;
    private final Handler main = new Handler(Looper.getMainLooper());
    private Messenger service; private ServiceConnection conn; private boolean asking, stopped;
    private long askedAt;   // the newest capture time the last finished ask covered

    private LiveShaders(Context c, String title, File pack, String game) { app = c.getApplicationContext(); this.title = title; this.pack = pack; this.game = game == null ? "" : game; caps = captureDir(c); }

    /** Starts the periodic asks for a game's run; null when the packer cannot build here (simulated) or the arguments are not a game's */
    public static LiveShaders start(Context c, String title, String pack, String game, boolean nativePacker) {
        if (!nativePacker || title == null || !title.matches("[0-9A-Fa-f]{16}") || pack == null || pack.isEmpty()) return null;
        LiveShaders l = new LiveShaders(c, title.toUpperCase(java.util.Locale.ROOT), new File(pack), game);
        l.main.postDelayed(l::tick, PERIOD_MS);
        return l;
    }

    public void stop() {
        stopped = true; main.removeCallbacksAndMessages(null);
        if (conn != null) try { app.unbindService(conn); } catch (RuntimeException e) { /* not bound */ }
        conn = null; service = null;
    }

    private long newestCapture() {
        File[] fs = caps.listFiles((d, n) -> n.endsWith(".ctl")); long t = 0;
        if (fs != null) for (File f : fs) t = Math.max(t, f.lastModified());
        return t;
    }

    private void tick() {
        if (stopped) return;
        main.postDelayed(this::tick, PERIOD_MS);
        long newest = newestCapture();
        if (asking || newest <= askedAt) return;
        asking = true;
        if (service != null) { send(newest); return; }
        conn = new ServiceConnection() {
            @Override public void onServiceConnected(ComponentName n, IBinder b) { service = new Messenger(b); send(newest); }
            @Override public void onServiceDisconnected(ComponentName n) { service = null; asking = false; }
        };
        boolean bound = false;
        try { bound = app.bindService(Upstream.packBind(app), conn, Context.BIND_AUTO_CREATE); } catch (ClassNotFoundException | RuntimeException e) { Log.w(TAG, "bind: " + e); }
        if (!bound) { asking = false; conn = null; }
    }

    private void send(long newest) {
        Messenger reply = new Messenger(new Handler(Looper.getMainLooper(), m -> {
            if (m.what != MSG_LIVE_SHADERS_DONE) return false;
            int code = m.getData().getInt(KEY_CODE, -1);
            Log.i(TAG, title + ": " + m.getData().getString(KEY_LINE, "") + " (code " + code + ")");
            if (code == 0) askedAt = newest;   // (busy or failed: asked again next period)
            asking = false;
            return true;
        }));
        Message m = Message.obtain(null, MSG_LIVE_SHADERS);
        Bundle d = new Bundle();
        d.putString(KEY_TITLE, title); d.putString(KEY_PACK, pack.getPath()); d.putString(KEY_CAPS, caps.getPath()); d.putString(KEY_GAME, game);
        m.setData(d); m.replyTo = reply;
        try { service.send(m); } catch (RemoteException e) { asking = false; service = null; }
    }
}
