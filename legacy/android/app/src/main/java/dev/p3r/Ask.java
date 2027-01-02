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

import java.io.File;
import java.util.function.BiConsumer;

/** One short command for PrepareService; the answer is told on the main thread. */
public final class Ask {
    /** The answer's codes (PrepareService). */
    public static final int OK = PrepareService.ANSWER_OK, FAILED = PrepareService.ANSWER_FAILED, BUSY = PrepareService.ANSWER_BUSY;

    private Ask() {}

    public static void live(Context c, File pack, File captures, BiConsumer<Integer, String> answer) {
        Bundle d = new Bundle();
        d.putString(PrepareService.KEY_PACK, pack.getPath());
        d.putString(PrepareService.KEY_CAPS, captures.getPath());
        send(c, PrepareService.MSG_LIVE, d, answer);
    }

    public static void enemies(Context c, File pack, File game, String lang, BiConsumer<Integer, String> answer) {
        Bundle d = new Bundle();
        d.putString(PrepareService.KEY_PACK, pack.getPath());
        d.putString(PrepareService.KEY_GAME, game.getPath());
        d.putString(PrepareService.KEY_LANG, lang);
        send(c, PrepareService.MSG_ENEMIES, d, answer);
    }

    public static void map(Context c, File pack, File game, BiConsumer<Integer, String> answer) {
        Bundle d = new Bundle();
        d.putString(PrepareService.KEY_PACK, pack.getPath());
        d.putString(PrepareService.KEY_GAME, game.getPath());
        send(c, PrepareService.MSG_MAP, d, answer);
    }

    private static void send(Context c, int what, Bundle request, BiConsumer<Integer, String> answer) {
        Context app = c.getApplicationContext();
        ServiceConnection[] connection = new ServiceConnection[1];
        boolean[] answered = {false};
        BiConsumer<Integer, String> once = (code, line) -> {
            if (answered[0]) return;
            answered[0] = true;
            app.unbindService(connection[0]);
            answer.accept(code, line);
        };
        Messenger replies = new Messenger(new Handler(Looper.getMainLooper(), m -> {
            if (m.what != PrepareService.MSG_ANSWER) return false;
            once.accept(m.getData().getInt(PrepareService.KEY_CODE, FAILED), m.getData().getString(PrepareService.KEY_LINE, ""));
            return true;
        }));
        connection[0] = new ServiceConnection() {
            @Override public void onServiceConnected(ComponentName n, IBinder b) {
                Message m = Message.obtain(null, what);
                m.setData(request);
                m.replyTo = replies;
                try {
                    new Messenger(b).send(m);
                } catch (RemoteException e) {
                    once.accept(FAILED, "The builder is gone.");
                }
            }
            @Override public void onServiceDisconnected(ComponentName n) { once.accept(FAILED, "The builder stopped."); }
        };
        if (!app.bindService(new Intent(app, PrepareService.class), connection[0], Context.BIND_AUTO_CREATE)) answer.accept(FAILED, "The builder cannot be reached.");
    }
}
