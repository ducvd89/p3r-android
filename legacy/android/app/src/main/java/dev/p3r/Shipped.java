package dev.p3r;

import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.res.AssetManager;
import android.os.Process;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;

/**
 * The profile and the rewrite plans the APK carries, as files: the native tools read folders. Copied once per install into
 * files/p3r/&lt;stamp&gt;/.
 */
final class Shipped {
    private static final String ASSETS = "p3r", PROFILE = "profile", PLANS = "plans", TRANSLATIONS = "translations", DONE = "done", PARTIAL = ".partial-";
    private static final long STALE_PARTIAL_MS = 10 * 60_000L;

    final File profile, plans, translations;

    private Shipped(File dir) {
        profile = new File(dir, PROFILE);
        plans = new File(dir, PLANS);
        translations = new File(dir, TRANSLATIONS);
    }

    static synchronized Shipped of(Context c) throws IOException {
        File top = new File(c.getFilesDir(), ASSETS);
        File dir = new File(top, stamp(c));
        if (!new File(dir, DONE).isFile()) install(c.getAssets(), top, dir);
        clean(top, dir);
        return new Shipped(dir);
    }

    private static String stamp(Context c) throws IOException {
        try {
            PackageInfo i = c.getPackageManager().getPackageInfo(c.getPackageName(), 0);
            return i.getLongVersionCode() + "-" + i.lastUpdateTime;
        } catch (PackageManager.NameNotFoundException e) {
            throw new IOException(e);
        }
    }

    private static void install(AssetManager assets, File top, File dir) throws IOException {
        File tmp = new File(top, PARTIAL + Process.myPid());
        delete(tmp);
        copy(assets, PROFILE, new File(tmp, PROFILE));
        copy(assets, PLANS, new File(tmp, PLANS));
        copy(assets, TRANSLATIONS, new File(tmp, TRANSLATIONS));
        Files.write(new File(tmp, DONE).toPath(), new byte[0]);
        delete(dir);
        // the other process may have put it there meanwhile
        if (!tmp.renameTo(dir) && !new File(dir, DONE).isFile()) throw new IOException("Cannot write " + dir);
        delete(tmp);
    }

    private static void copy(AssetManager assets, String folder, File to) throws IOException {
        String[] names = assets.list(ASSETS + "/" + folder);
        if (names == null || names.length == 0) throw new IOException("The app has no " + folder + " files. Install the app again.");
        Files.createDirectories(to.toPath());
        for (String n : names) {
            try (InputStream in = assets.open(ASSETS + "/" + folder + "/" + n)) {
                Files.copy(in, new File(to, n).toPath(), StandardCopyOption.REPLACE_EXISTING);
            }
        }
    }

    private static void clean(File top, File keep) {
        File[] all = top.listFiles();
        if (all == null) return;
        for (File f : all) {
            boolean busy = f.getName().startsWith(PARTIAL) && System.currentTimeMillis() - f.lastModified() < STALE_PARTIAL_MS;
            if (!f.equals(keep) && !busy) delete(f);
        }
    }

    static void delete(File f) {
        File[] in = f.listFiles();
        if (in != null) for (File x : in) delete(x);
        f.delete();
    }
}
