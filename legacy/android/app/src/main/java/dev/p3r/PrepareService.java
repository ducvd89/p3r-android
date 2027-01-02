package dev.p3r;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.PowerManager;
import android.os.RemoteException;
import android.os.SystemClock;
import android.util.Log;

import java.io.File;
import java.io.FileWriter;
import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Runs the native tools in the :pack process, one command at a time, so that a crash in one never takes the game or the launcher.
 * A Prepare runs in the foreground (started with {@link Prepare#start}); the live shader, enemy table and map builds answer a bound client.
 */
public final class PrepareService extends Service {
    static final int MSG_WATCH = 1, MSG_UNWATCH = 2, MSG_LIVE = 3, MSG_ENEMIES = 4, MSG_STATE = 5, MSG_ANSWER = 6, MSG_MAP = 7;
    static final String ACTION_PREPARE = "dev.p3r.PREPARE", ACTION_CANCEL = "dev.p3r.CANCEL";
    static final String KEY_GAME = "game", KEY_PACK = "pack", KEY_ID = "id", KEY_CAPS = "caps", KEY_LANG = "lang", KEY_CODE = "code", KEY_LINE = "line",
            KEY_STATE = "state", KEY_STEP = "step", KEY_FRACTION = "fraction", KEY_OK = "ok", KEY_REASON = "reason", KEY_FILE_MISSING = "file_missing";
    static final int IDLE = 0, RUNNING = 1, DONE = 2;
    static final int ANSWER_OK = 0, ANSWER_FAILED = 1, ANSWER_BUSY = 2;

    private static final String TAG = "p3rprepare", CHANNEL = "p3r-prepare";
    private static final int NOTE = 31;
    private static final long NOTE_EVERY_MS = 500, WAKE_MS = 30 * 60_000L;

    /** One Prepare; all but the progress is touched on the main thread. */
    private static final class Job {
        final File game, pack;
        final StepProgress progress = new StepProgress();
        long id;
        volatile boolean cancelled;
        int state = RUNNING;
        String step = progress.step, reason = "";
        float fraction;
        boolean ok, fileMissing;

        Job(File game, File pack, long id) {
            this.game = game;
            this.pack = pack;
            this.id = id;
        }
    }

    private final Handler main = new Handler(Looper.getMainLooper());
    private final ExecutorService worker = Executors.newSingleThreadExecutor(r -> new Thread(r, "p3r-tools"));
    private final List<Messenger> watchers = new ArrayList<>();
    private final Messenger messenger = new Messenger(new Handler(Looper.getMainLooper(), this::receive));
    private Job current;
    /** The job whose tool runs now, for cancel. */
    private volatile Job running;
    private int prepares, shortTools;
    private long notedAt;
    private PowerManager.WakeLock wake;
    private RunningLock lock;

    @Override public IBinder onBind(Intent i) { return messenger.getBinder(); }

    @Override public void onCreate() {
        super.onCreate();
        getSystemService(NotificationManager.class).createNotificationChannel(new NotificationChannel(CHANNEL, "Preparing the game", NotificationManager.IMPORTANCE_LOW));
        wake = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "p3r:prepare");
        wake.setReferenceCounted(false);
    }

    @Override public void onDestroy() {
        worker.shutdown();
        super.onDestroy();
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_CANCEL.equals(intent.getAction())) {
            cancel();
            if (prepares == 0) stopSelf(startId);
            return START_NOT_STICKY;
        }
        // a foreground start must be answered even when there is nothing to do
        startForeground(NOTE, note(current), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
        String game = intent == null ? null : intent.getStringExtra(KEY_GAME), pack = intent == null ? null : intent.getStringExtra(KEY_PACK);
        if (game == null || pack == null) {
            if (prepares == 0) end(startId);
            return START_NOT_STICKY;
        }
        prepare(new File(game), new File(pack), intent.getLongExtra(KEY_ID, 0));
        return START_NOT_STICKY;
    }

    @Override public void onTimeout(int startId, int type) { cancel(); }

    private void end(int startId) {
        stopForeground(STOP_FOREGROUND_REMOVE);
        stopSelf(startId);
    }

    private void prepare(File game, File pack, long id) {
        if (current != null && current.state == RUNNING && current.game.equals(game) && current.pack.equals(pack) && !current.cancelled) {
            current.id = id;
            tellWatchers();
            return;
        }
        // another file was picked: the running one is of no use any more
        cancel();
        Job j = new Job(game, pack, id);
        current = j;
        prepares++;
        tellWatchers();
        hold();
        worker.execute(() -> run(j));
    }

    private void hold() {
        wake.acquire(WAKE_MS);
        if (lock != null) return;
        try {
            lock = RunningLock.take(this);
        } catch (IOException e) {
            Log.w(TAG, "lock: " + e);
        }
    }

    private void release() {
        wake.release();
        if (lock == null) return;
        lock.close();
        lock = null;
    }

    private void cancel() {
        if (current == null || current.state != RUNNING) return;
        current.cancelled = true;
        if (running == current) Tools.cancel();
    }

    private void run(Job j) {
        boolean ok = false, fileMissing = false;
        String reason = "";
        running = j;
        try {
            if (j.cancelled) throw new IOException("Stopped.");
            fileMissing = !present(j.game, j.pack);
            if (fileMissing) throw new IOException("The game file cannot be found. It may have been moved or deleted, or the app lost access to it.");
            int code = prepareTool(j);
            ok = code == 0;
            if (!ok) {
                fileMissing = !present(j.game, j.pack);
                reason = why(code, j.progress.reason);
            }
        } catch (IOException | RuntimeException e) {
            Log.w(TAG, "prepare: " + e);
            reason = e.getMessage() == null ? "Preparing failed." : e.getMessage();
        } finally {
            running = null;
            boolean done = ok, missing = fileMissing;
            String why = reason;
            main.post(() -> finished(j, done, why, missing));
        }
    }

    private int prepareTool(Job j) throws IOException {
        Shipped shipped = Shipped.of(this);
        File work = new File(getFilesDir(), "prepare"), log = new File(getFilesDir(), "prepare.log");
        Shipped.delete(work);
        if (!work.mkdirs()) throw new IOException("Cannot write " + work);
        if (!j.pack.isDirectory() && !j.pack.mkdirs()) throw new IOException("Cannot write " + j.pack);
        try (GameCard.Opened file = new GameCard(j.game, j.pack).open(this); PrintWriter out = new PrintWriter(new FileWriter(log, StandardCharsets.UTF_8), true)) {
            List<String> args = Commands.prepare(j.game, shipped.profile, shipped.plans, j.pack, work, AppInfo.VERSION, AppInfo.COMMIT, file.fd);
            int code = Tools.run(args, line -> {
                out.println(line);
                // a cancel that came before the tool started is lost by it
                if (j.cancelled) Tools.cancel();
                if (j.progress.take(line)) tellProgress(j, j.progress.step, j.progress.fraction);
            });
            if (code == 0) {
                Shipped.delete(work);
                // a build kit's record of an older app would mark the new shaders as stale
                Shipped.delete(new File(j.pack, "kit"));
            }
            return code;
        }
    }

    private boolean present(File game, File pack) {
        return new GameCard(game, pack).present(this);
    }

    private static String why(int code, String red) {
        if (code == Tools.INTERRUPTED) return "Stopped.";
        if (code == Tools.BUSY) return "Another task is running. Try again.";
        return red == null || red.isEmpty() ? "Preparing failed." : red;
    }

    private void tellProgress(Job j, String step, float fraction) {
        main.post(() -> {
            j.step = step;
            j.fraction = fraction;
            if (j != current || j.state != RUNNING) return;
            tellWatchers();
            long now = SystemClock.elapsedRealtime();
            if (now - notedAt < NOTE_EVERY_MS) return;
            notedAt = now;
            getSystemService(NotificationManager.class).notify(NOTE, note(j));
        });
    }

    private void finished(Job j, boolean ok, String reason, boolean fileMissing) {
        prepares--;
        j.state = DONE;
        j.ok = ok;
        j.reason = reason;
        j.fileMissing = fileMissing;
        // let go before the screens hear of it: they ask Prepare.running to start the game
        if (prepares == 0) release();
        if (j == current) tellWatchers();
        if (prepares > 0) return;
        stopForeground(STOP_FOREGROUND_REMOVE);
        stopSelf();
    }

    private Notification note(Job j) {
        PendingIntent open = PendingIntent.getActivity(this, 0, getPackageManager().getLaunchIntentForPackage(getPackageName()), PendingIntent.FLAG_IMMUTABLE);
        PendingIntent stop = PendingIntent.getService(this, 0, Prepare.cancelIntent(this), PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(this, CHANNEL)
                .setSmallIcon(AppInfo.notificationIcon(this))
                .setContentTitle("Preparing the game")
                .setContentText(j == null ? "Starting." : j.step)
                .setProgress(100, j == null ? 0 : (int) (j.fraction * 100), false)
                .setContentIntent(open)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .addAction(new Notification.Action.Builder(null, "Cancel", stop).build())
                .build();
    }

    private boolean receive(Message m) {
        switch (m.what) {
            case MSG_WATCH:
                if (m.replyTo == null) return true;
                watchers.add(m.replyTo);
                send(m.replyTo, state());
                return true;
            case MSG_UNWATCH:
                watchers.remove(m.replyTo);
                return true;
            case MSG_LIVE:
                shortTool(m.replyTo, this::live, m.getData());
                return true;
            case MSG_ENEMIES:
                shortTool(m.replyTo, this::enemies, m.getData());
                return true;
            case MSG_MAP:
                shortTool(m.replyTo, this::map, m.getData());
                return true;
            default:
                return false;
        }
    }

    private Message state() {
        Message m = Message.obtain(null, MSG_STATE);
        Bundle d = new Bundle();
        Job j = current;
        d.putInt(KEY_STATE, j == null ? IDLE : j.state);
        if (j != null) {
            d.putLong(KEY_ID, j.id);
            d.putString(KEY_STEP, j.step);
            d.putFloat(KEY_FRACTION, j.fraction);
            d.putBoolean(KEY_OK, j.ok);
            d.putString(KEY_REASON, j.reason);
            d.putBoolean(KEY_FILE_MISSING, j.fileMissing);
        }
        m.setData(d);
        return m;
    }

    private void tellWatchers() {
        watchers.removeIf(w -> !send(w, state()));
    }

    private static boolean send(Messenger to, Message m) {
        try {
            to.send(m);
            return true;
        } catch (RemoteException e) {
            return false;
        }
    }

    /** A short command: its answer is a code (ANSWER_*) and a line. */
    private interface ShortTool {
        Bundle run(Bundle request) throws IOException;
    }

    private void shortTool(Messenger to, ShortTool tool, Bundle request) {
        if (to == null) return;
        if (prepares > 0 || shortTools > 0) {
            answer(to, result(ANSWER_BUSY, "Another task is running."));
            return;
        }
        shortTools++;
        worker.execute(() -> {
            Bundle out = result(ANSWER_FAILED, "The tool failed.");
            try {
                out = tool.run(request);
            } catch (IOException | RuntimeException e) {
                Log.w(TAG, "tool: " + e);
                out = result(ANSWER_FAILED, String.valueOf(e.getMessage()));
            } finally {
                Bundle answer = out;
                main.post(() -> {
                    shortTools--;
                    answer(to, answer);
                });
            }
        });
    }

    private static Bundle result(int code, String line) {
        Bundle d = new Bundle();
        d.putInt(KEY_CODE, code);
        d.putString(KEY_LINE, line);
        return d;
    }

    private static void answer(Messenger to, Bundle d) {
        Message m = Message.obtain(null, MSG_ANSWER);
        m.setData(d);
        send(to, m);
    }

    private Bundle live(Bundle request) throws IOException {
        Shipped shipped = Shipped.of(this);
        File work = new File(getCacheDir(), "live_shaders/" + AppInfo.TITLE_ID);
        File pack = new File(request.getString(KEY_PACK, "")), captures = new File(request.getString(KEY_CAPS, ""));
        return logged(Commands.live(pack, captures, work, shipped.profile), "live_shaders", "live shaders");
    }

    private Bundle enemies(Bundle request) throws IOException {
        File pack = new File(request.getString(KEY_PACK, "")), game = new File(request.getString(KEY_GAME, ""));
        try (GameCard.Opened file = new GameCard(game, pack).open(this)) {
            List<String> args = Commands.enemies(pack, game, request.getString(KEY_LANG, "en"), file.fd);
            return logged(args, "enemy_table", "enemy table:");
        }
    }

    private Bundle map(Bundle request) throws IOException {
        File pack = new File(request.getString(KEY_PACK, "")), game = new File(request.getString(KEY_GAME, ""));
        try (GameCard.Opened file = new GameCard(game, pack).open(this)) {
            return logged(Commands.map(pack, game, Shipped.of(this).translations, file.fd), "map", "map:");
        }
    }

    /** Runs a short command, appending its lines to files/&lt;folder&gt;/&lt;title&gt;.log; the answer's line is the last that starts with {@code about}. */
    private Bundle logged(List<String> args, String folder, String about) throws IOException {
        File log = new File(getFilesDir(), folder + "/" + AppInfo.TITLE_ID + ".log");
        File dir = log.getParentFile();
        if (dir != null) dir.mkdirs();
        String[] said = {"", ""};
        try (PrintWriter out = new PrintWriter(new FileWriter(log, StandardCharsets.UTF_8, true), true)) {
            out.println("--- " + new java.util.Date());
            int code = Tools.run(args, line -> {
                out.println(line);
                if (line.startsWith(about)) said[0] = line;
                if (line.startsWith("[RED] ")) said[1] = line.substring(6);
            });
            if (code == 0) return result(ANSWER_OK, said[0].isEmpty() ? "Done." : said[0]);
            if (code == Tools.BUSY) return result(ANSWER_BUSY, "Another task is running.");
            return result(ANSWER_FAILED, said[1].isEmpty() ? "The tool ended with code " + code + "." : said[1]);
        }
    }
}
