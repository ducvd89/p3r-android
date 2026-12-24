package dev.p3r;

import android.content.Context;

import java.io.File;

/** Where the app keeps things; the names are the ones earlier versions used, so nothing a player has moves. */
final class Folders {
    private Folders() {}

    /** The external files folder, where the player and adb can reach. */
    static File root(Context c) {
        File f = c.getExternalFilesDir(null);
        return f != null ? f : c.getFilesDir();
    }

    static File defaultPack(Context c) {
        return new File(root(c), "packs/" + AppInfo.TITLE_ID);
    }

    static File logs(Context c) {
        return made(new File(root(c), "logs"));
    }

    static File ctlFile(Context c) {
        return new File(root(c), "ctl.txt");
    }

    static File exitRecord(Context c) {
        return new File(c.getFilesDir(), "last-exit.txt");
    }

    static File guides(Context c) {
        return new File(c.getFilesDir(), "guides/" + AppInfo.TITLE_ID);
    }

    static File drivers(Context c) {
        return new File(c.getFilesDir(), "gpu_drivers");
    }

    static File made(File dir) {
        dir.mkdirs();
        return dir;
    }

    static void delete(File f) {
        File[] in = f.listFiles();
        if (in != null) for (File x : in) delete(x);
        f.delete();
    }
}
