package dev.p3r;

import android.content.Context;

import java.io.File;
import java.io.FileWriter;
import java.io.IOException;
import java.io.Writer;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashMap;
import java.util.Map;

/** The game this process runs. The host starts once a process, so a screen that Android makes again takes this over. */
final class Session {
    /** The one of this process; null before a start. */
    static Session current;

    final GameCard card;
    final File log;
    /** The environment the game started with. */
    final Map<String, String> env = new LinkedHashMap<>();
    final SaveKeeper saves;
    boolean rumble, pinThreads;
    /** The stored driver choice the game loads. */
    String driver;

    Session(GameCard card, File log, SaveKeeper saves) {
        this.card = card;
        this.log = log;
        this.saves = saves;
    }

    /** The file the running game reads control lines from; null when an env line turned it off. */
    File ctl() {
        String path = env.get("DM_CTL");
        return path == null || path.isEmpty() ? null : new File(path);
    }

    boolean send(String line) {
        File f = ctl();
        if (f == null) return false;
        try (Writer out = new FileWriter(f, StandardCharsets.UTF_8, true)) {
            out.write(line + "\n");
            return true;
        } catch (IOException e) {
            Host.note("[RED] ctl: " + e.getMessage());
            return false;
        }
    }

    static boolean gameRunning(Context c) {
        android.app.ActivityManager am = c.getSystemService(android.app.ActivityManager.class);
        for (android.app.ActivityManager.RunningAppProcessInfo p : am.getRunningAppProcesses()) {
            if (p.processName.equals(c.getPackageName() + ":game")) return true;
        }
        return false;
    }
}
