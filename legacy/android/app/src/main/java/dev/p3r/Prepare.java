package dev.p3r;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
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

/** The screens' side of Prepare (PrepareService). Used on the main thread. */
public final class Prepare {
    public interface Listener {
        void progress(String step, float fraction);
        void done(boolean ok, String reason, boolean fileMissing);
    }

    private static final String TAG = "p3rprepare";

    private final Context app;
    private final Listener listener;
    private final Messenger replies = new Messenger(new Handler(Looper.getMainLooper(), this::receive));
    private ServiceConnection connection;
    private Messenger service;
    private long id;

    public Prepare(Context c, Listener listener) {
        app = c.getApplicationContext();
        this.listener = listener;
    }

    public static boolean running(Context c) { return RunningLock.held(c); }

    static Intent cancelIntent(Context c) { return new Intent(c, PrepareService.class).setAction(PrepareService.ACTION_CANCEL); }

    public static void cancel(Context c) {
        if (running(c)) c.startService(cancelIntent(c));
    }

    /** Makes the pack folder from the game file and reports on it. A Prepare of the same files that runs is followed; one of other files is stopped. */
    public void start(File game, File pack) {
        id = System.nanoTime();
        app.startForegroundService(new Intent(app, PrepareService.class).setAction(PrepareService.ACTION_PREPARE)
                .putExtra(PrepareService.KEY_GAME, game.getPath()).putExtra(PrepareService.KEY_PACK, pack.getPath()).putExtra(PrepareService.KEY_ID, id));
        bind();
    }

    public void detach() {
        if (connection == null) return;
        tell(PrepareService.MSG_UNWATCH);
        app.unbindService(connection);
        connection = null;
        service = null;
    }

    private void bind() {
        detach();
        connection = new ServiceConnection() {
            @Override public void onServiceConnected(ComponentName n, IBinder b) {
                service = new Messenger(b);
                tell(PrepareService.MSG_WATCH);
            }
            @Override public void onServiceDisconnected(ComponentName n) { lost(); }
        };
        if (app.bindService(new Intent(app, PrepareService.class), connection, Context.BIND_AUTO_CREATE)) return;
        connection = null;
        listener.done(false, "Preparing cannot start. Try again.", false);
    }

    private void lost() {
        detach();
        listener.done(false, "Preparing stopped unexpectedly. Try again.", false);
    }

    private void tell(int what) {
        if (service == null) return;
        Message m = Message.obtain(null, what);
        m.replyTo = replies;
        try {
            service.send(m);
        } catch (RemoteException e) {
            Log.w(TAG, "service: " + e);
        }
    }

    private boolean receive(Message m) {
        if (m.what != PrepareService.MSG_STATE || connection == null) return false;
        Bundle d = m.getData();
        int state = d.getInt(PrepareService.KEY_STATE);
        if (state == PrepareService.IDLE || d.getLong(PrepareService.KEY_ID) != id) return true;
        if (state == PrepareService.RUNNING) {
            listener.progress(d.getString(PrepareService.KEY_STEP, ""), d.getFloat(PrepareService.KEY_FRACTION));
            return true;
        }
        detach();
        listener.done(d.getBoolean(PrepareService.KEY_OK), d.getString(PrepareService.KEY_REASON, ""), d.getBoolean(PrepareService.KEY_FILE_MISSING));
        return true;
    }
}
