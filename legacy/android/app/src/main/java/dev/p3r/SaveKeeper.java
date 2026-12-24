package dev.p3r;

import android.content.Context;
import android.content.SharedPreferences;
import android.os.Environment;
import android.os.FileObserver;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.util.Log;

import java.io.File;
import java.io.IOException;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Date;
import java.util.List;
import java.util.Locale;

/** Where the save is, its export and import, and the backup after each save. The rules and the lock are Core's. */
final class SaveKeeper {
    private final Context context;
    private final Settings settings;
    private final GameCard card;

    private FileObserver observer;
    private HandlerThread thread;
    private Handler worker;
    private long lastBackup = -1;

    SaveKeeper(Context c, Settings settings, GameCard card) {
        context = c.getApplicationContext();
        this.settings = settings;
        this.card = card;
    }

    static String stamp() {
        return new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.ROOT).format(new Date());
    }

    String places() {
        SharedPreferences launcher = settings.file(Settings.LAUNCHER);
        String id = AppInfo.TITLE_ID;
        return String.join("\n",
                Wire.record("root", Folders.root(context)),
                Wire.record("game", card == null ? "" : card.game.getPath()),
                Wire.record("folder_save", launcher.getString("folder_save_" + id, "")),
                Wire.record("save_dir", settings.file(Settings.APP).getString("save_dir", "")),
                Wire.record("migrated", launcher.getString("save_migrated@" + id, "")),
                Wire.record("all_files", Environment.isExternalStorageManager()));
    }

    /** What a start found. */
    static final class Start {
        final String save, how, note, problem;
        final List<String> tell = new ArrayList<>();

        private Start(String save, String how, String note, String problem) {
            this.save = save;
            this.how = how;
            this.note = note;
            this.problem = problem;
        }
    }

    /** Takes the save for this process (the lock lasts until release or the process ends). */
    Start start(String testSave) {
        String[] r = first(Core.saveStart(places(), testSave == null ? "" : testSave, AppInfo.name(context), stamp()));
        if (!r[0].equals("ok")) return new Start(null, "", "", at(r, 1));
        Start out = new Start(at(r, 1), at(r, 2), at(r, 3), null);
        if (!at(r, 4).isEmpty()) settings.file(Settings.LAUNCHER).edit().putString("save_migrated@" + AppInfo.TITLE_ID, at(r, 4)).commit();
        for (int i = 5; i < r.length; i++) if (!r[i].isEmpty()) out.tell.add(r[i]);
        return out;
    }

    void release() {
        stopGuard();
        Core.saveRelease();
    }

    /** Why the save folder cannot be used, or null. */
    String problem() {
        String text = Core.saveProblem(places(), AppInfo.name(context));
        if (text == null || text.isEmpty()) return null;
        String[] r = first(text);
        return r.length > 1 ? r[1] : r[0];
    }

    boolean hasSave() {
        return Core.hasSave(places());
    }

    private File exports() {
        File download = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS);
        if (Environment.isExternalStorageManager() && download != null) return download;
        return Folders.made(new File(Folders.root(context), "exports"));
    }

    /** Off the UI thread. A sentence for the player. */
    String export() {
        String[] r = first(Core.saveExport(places(), exports().getPath(), stamp()));
        return r[0].equals("ok") ? "Save exported to " + at(r, 1) : "Not exported: " + at(r, 1);
    }

    String newestExport() {
        File download = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS);
        File own = new File(Folders.root(context), "exports");
        String newest = Core.newestExport(new String[] {download == null ? "" : download.getPath(), own.getPath()});
        return newest == null || newest.isEmpty() ? null : newest;
    }

    /** Off the UI thread. Takes a zip in, to be put in place at the next start. */
    String stageImport(String zipName) {
        File zip = null;
        String newest = newestExport();
        if (newest != null && new File(newest).getName().equals(zipName)) zip = new File(newest);
        if (zip == null) return "That zip is gone.";
        try (ParcelFileDescriptor p = ParcelFileDescriptor.open(zip, ParcelFileDescriptor.MODE_READ_ONLY)) {
            String why = Core.stageImport(Folders.root(context).getPath(), p.getFd(), stamp());
            return why == null || why.isEmpty() ? "The save is loaded at the game's next start." : "Not imported: " + why;
        } catch (IOException e) {
            return "Not imported: " + e.getMessage();
        }
    }

    boolean importWaits() {
        return Core.importWaits(Folders.root(context).getPath());
    }

    void cancelImport() {
        Core.cancelImport(Folders.root(context).getPath());
    }

    /** Why the last import failed, once; null when it did not. */
    String takeImportFailed() {
        String why = Core.takeImportFailed(Folders.root(context).getPath());
        return why == null || why.isEmpty() ? null : why;
    }

    /** A backup after each save of the game, for players who turned it on in an earlier version. */
    void startGuard(String save) {
        if (save == null || observer != null || !settings.file(Settings.PANEL).getBoolean("guard_" + AppInfo.TITLE_ID, false)) return;
        File parent = new File(save).getParentFile();
        if (parent == null) return;
        thread = new HandlerThread("p3r-guard");
        thread.start();
        worker = new Handler(thread.getLooper());
        Runnable backup = () -> {
            lastBackup = SystemClock.elapsedRealtime();
            Log.i("p3r", "save guard: " + Core.guardRun(places(), stamp()));
        };
        observer = new FileObserver(parent, FileObserver.CLOSE_WRITE | FileObserver.MOVED_TO) {
            @Override
            public void onEvent(int event, String name) {
                if (name == null || !Core.guardIsSave(name)) return;
                Handler h = worker;
                if (h == null) return;
                h.removeCallbacks(backup);
                long since = lastBackup < 0 ? -1 : SystemClock.elapsedRealtime() - lastBackup;
                h.postDelayed(backup, Core.guardWaitMs(since));
            }
        };
        observer.startWatching();
    }

    private void stopGuard() {
        if (observer != null) observer.stopWatching();
        if (thread != null) thread.quitSafely();
        observer = null;
        worker = null;
    }

    private static String[] first(String text) {
        List<String[]> r = Wire.read(text);
        return r.isEmpty() ? new String[] {"error", "no answer"} : r.get(0);
    }

    private static String at(String[] r, int i) {
        return i < r.length ? r[i] : "";
    }

}
