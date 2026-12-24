package dev.p3r;

import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInstaller;
import android.net.Uri;
import android.provider.Settings;
import android.util.Log;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.List;

import javax.net.ssl.HttpsURLConnection;

/**
 * The app's update: check, download, install. Core reads the release list and checks the file; the state the two processes share is in the
 * preference file "peanuts_update".
 */
final class Updates {
    static final String PREFS = "peanuts_update", RESTART_AT = "restart_at";
    private static final String OFFER = "offer", ENDED = "ended";
    private static Updates one;

    private final Context context;
    private String phase = "idle", title = "", problem = "";
    private boolean again, upToDate;
    private long done, total;

    static synchronized Updates of(Context c) {
        if (one == null) one = new Updates(c.getApplicationContext());
        return one;
    }

    private Updates(Context c) {
        context = c;
        String[] offer = offer();
        if (offer != null && offer[1].equals("v" + AppInfo.VERSION)) {
            forget();
        } else if (offer != null) {
            phase = file(offer).isFile() ? "ready" : "found";
        }
    }

    @SuppressWarnings("deprecation")
    private SharedPreferences prefs() {
        return context.getSharedPreferences(PREFS, Context.MODE_MULTI_PROCESS);
    }

    private File dir() {
        return Folders.made(new File(context.getCacheDir(), "app-update"));
    }

    /** offer tag name url size sha256 */
    private String[] offer() {
        List<String[]> r = Wire.read(prefs().getString(OFFER, ""));
        return r.size() == 1 && r.get(0).length >= 6 ? r.get(0) : null;
    }

    private File file(String[] offer) {
        return new File(dir(), offer[2]);
    }

    private void forget() {
        prefs().edit().remove(OFFER).remove(ENDED).commit();
        File[] old = dir().listFiles();
        if (old != null) for (File f : old) Folders.delete(f);
    }

    static boolean available() {
        return !AppInfo.UPDATE_REPO.isEmpty();
    }

    boolean canInstall() {
        return context.getPackageManager().canRequestPackageInstalls();
    }

    synchronized boolean waiting() {
        return phase.equals("ready");
    }

    synchronized String tag() {
        String[] offer = offer();
        return offer == null ? "" : offer[1];
    }

    synchronized boolean busy() {
        return phase.equals("checking") || phase.equals("running") || phase.equals("installing");
    }

    synchronized void facts(Facts facts) {
        readEnd();
        facts.add("updater_available", available()).add("can_install", canInstall()).add("up_to_date", upToDate)
                .add("update", phase, tag(), done, total, title, problem, again);
    }

    private void set(String next, String heading, String why, boolean downloadAgain) {
        synchronized (this) {
            phase = next;
            title = heading;
            problem = why;
            again = downloadAgain;
        }
    }

    private void fail(String heading, String why) {
        set("failed", heading, why, false);
    }

    void check() {
        synchronized (this) {
            if (busy() || !available()) return;
            phase = "checking";
        }
        new Thread(() -> {
            try {
                List<String[]> r = Wire.read(Core.updateFind(list(Core.updateListUrl(AppInfo.UPDATE_REPO, "")), AppInfo.VERSION));
                if (r.isEmpty()) {
                    forget();
                    upToDate = true;
                    set("none", "", "", false);
                } else if (r.get(0)[0].equals("offer")) {
                    prefs().edit().putString(OFFER, Wire.record((Object[]) r.get(0))).commit();
                    upToDate = false;
                    set(file(r.get(0)).isFile() ? "ready" : "found", "", "", false);
                } else {
                    fail(field(r.get(0), 1), field(r.get(0), 2));
                }
            } catch (IOException e) {
                Log.w("p3r", "update check: " + e);
                fail("No answer", "Check the internet connection and try again.");
            }
        }, "p3r-update").start();
    }

    private static String field(String[] r, int i) {
        return i < r.length ? r[i] : "";
    }

    private static String list(String url) throws IOException {
        URL u = new URL(url);
        if (!u.getProtocol().equals("https")) throw new IOException("not https");
        HttpsURLConnection h = (HttpsURLConnection) u.openConnection();
        h.setRequestProperty("User-Agent", "p3r-updater");
        h.setRequestProperty("Accept", "application/vnd.github+json");
        h.setConnectTimeout(15000);
        h.setReadTimeout(20000);
        try (BufferedReader in = new BufferedReader(new InputStreamReader(h.getInputStream(), StandardCharsets.UTF_8))) {
            StringBuilder body = new StringBuilder();
            char[] b = new char[8192];
            for (int n; (n = in.read(b)) > 0; ) body.append(b, 0, n);
            return body.toString();
        } finally {
            h.disconnect();
        }
    }

    void download() {
        String[] offer;
        synchronized (this) {
            offer = offer();
            if (busy() || offer == null) return;
            phase = "running";
            done = total = 0;
        }
        new Thread(() -> {
            HttpNet net = new HttpNet(context, dir(), (d, t) -> {
                synchronized (Updates.this) {
                    done = d;
                    total = t;
                }
            });
            try {
                outcome(Core.updateRun(dir().getPath(), Wire.record((Object[]) offer), net));
            } finally {
                net.close();
            }
        }, "p3r-update").start();
    }

    /** ok path, or error title text next detail */
    private boolean outcome(String answer) {
        List<String[]> r = Wire.read(answer);
        if (!r.isEmpty() && r.get(0)[0].equals("ok")) {
            set("ready", "", "", false);
            return true;
        }
        String[] e = r.isEmpty() ? new String[0] : r.get(0);
        set("failed", field(e, 1), field(e, 2), field(e, 3).equals("again"));
        return false;
    }

    /** Verifies the file once more and hands it to Android's installer, which asks the player. */
    void install(boolean reopen) {
        String[] offer;
        synchronized (this) {
            offer = offer();
            if (offer == null || phase.equals("running") || phase.equals("checking")) return;
            phase = "installing";
        }
        prefs().edit().remove(ENDED).commit();
        new Thread(() -> {
            if (!outcome(Core.updateVerify(dir().getPath(), Wire.record((Object[]) offer)))) return;
            set("installing", "", "", false);
            if (reopen) prefs().edit().putLong(RESTART_AT, System.currentTimeMillis()).commit();
            try {
                commit(file(offer));
            } catch (IOException | RuntimeException e) {
                Log.w("p3r", "install: " + e);
                fail("Not installed", "Android could not take the download. Try again.");
            }
        }, "p3r-update").start();
    }

    private void commit(File apk) throws IOException {
        PackageInstaller installer = context.getPackageManager().getPackageInstaller();
        PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        params.setAppPackageName(context.getPackageName());
        params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_REQUIRED);
        int id = installer.createSession(params);
        try (PackageInstaller.Session session = installer.openSession(id)) {
            try (OutputStream out = session.openWrite("base.apk", 0, apk.length()); InputStream in = Files.newInputStream(apk.toPath())) {
                byte[] b = new byte[1 << 16];
                for (int n; (n = in.read(b)) > 0; ) out.write(b, 0, n);
                session.fsync(out);
            }
            Intent told = new Intent(context, UpdateReceiver.class);
            session.commit(PendingIntent.getBroadcast(context, id, told, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_MUTABLE).getIntentSender());
        } catch (IOException | RuntimeException e) {
            installer.abandonSession(id);
            throw e;
        }
    }

    /** What the receiver was told about an install that did not happen: "" closed by the player, else why. */
    static void ended(Context c, String why) {
        c.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(ENDED, why).remove(RESTART_AT).commit();
    }

    private void readEnd() {
        if (!phase.equals("installing")) return;
        String why = prefs().getString(ENDED, null);
        if (why == null) return;
        if (why.isEmpty()) set("ready", "", "", false);
        else fail("Not installed", why);
    }

    /** Android's page where the player allows installs from this app. */
    Intent allowInstalls() {
        return new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + context.getPackageName()));
    }
}
