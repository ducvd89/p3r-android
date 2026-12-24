package dev.p3r;

import android.app.ActivityManager;
import android.app.ApplicationExitInfo;
import android.content.Context;
import android.util.Log;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.HashMap;
import java.util.Map;

/** How the last run ended, in a file the game process writes, the host adds to after a crash, and the next start reads. */
final class ExitRecord {
    private ExitRecord() {}

    static void started(Context c, int pid) {
        write(c, false, "v=1\ntitle=" + AppInfo.TITLE_ID + "\npid=" + pid + "\nstart=" + System.currentTimeMillis() + "\nstate=running\n");
    }

    static void log(Context c, File log) {
        write(c, true, "log=" + log.getName() + "\n");
    }

    static void stopped(Context c) {
        write(c, true, "state=stopped\n");
    }

    /** Records an uncaught Java exception of the game process before Android ends it. */
    static void watch(Context c) {
        Thread.UncaughtExceptionHandler before = Thread.getDefaultUncaughtExceptionHandler();
        Context app = c.getApplicationContext();
        Thread.setDefaultUncaughtExceptionHandler((thread, error) -> {
            write(app, true, "state=java\nexception=" + error.getClass().getName() + "\n");
            Log.e("p3r", "uncaught on " + thread.getName(), error);
            try {
                Host.note("[RED] crash: " + Log.getStackTraceString(error));
            } catch (Throwable ignored) {
                // the host may not be loaded
            }
            if (before != null) before.uncaughtException(thread, error);
        });
    }

    /** One sentence about a run that ended badly, told once; null when there is nothing to tell. */
    static String takeNotice(Context c) {
        Map<String, String> r = read(c);
        String state = r.get("state");
        if (state == null || state.equals("stopped") || "1".equals(r.get("shown"))) return null;
        if (state.equals("host_exit")) {
            write(c, true, "shown=1\n");
            return "0".equals(r.get("rc")) ? null : "The game ended with an error.";
        }
        ApplicationExitInfo info = exit(c, r.get("pid"));
        // still running, or Android has not filed the exit yet
        if (info == null && state.equals("running")) return null;
        write(c, true, "shown=1\n");
        if (state.equals("java")) return "The app ran into an error and had to close the game.";
        if (state.equals("native")) return "The game ran into an error and crashed.";
        switch (info == null ? ApplicationExitInfo.REASON_UNKNOWN : info.getReason()) {
            case ApplicationExitInfo.REASON_LOW_MEMORY:
                return "Android closed the game: the phone ran out of memory. Closing other apps before playing can help.";
            case ApplicationExitInfo.REASON_ANR:
                return "Android closed the game because it stopped responding.";
            case ApplicationExitInfo.REASON_CRASH:
            case ApplicationExitInfo.REASON_CRASH_NATIVE:
                return "The game ran into an error and crashed.";
            case ApplicationExitInfo.REASON_EXCESSIVE_RESOURCE_USAGE:
                return "Android closed the game for using too much of the phone's resources.";
            case ApplicationExitInfo.REASON_SIGNALED:
                return info.getStatus() == 9 ? "Android closed the game without saying why. This is often for memory." : null;
            // the player, an update or the game itself ended it
            default:
                return null;
        }
    }

    /** The log of the last run, or null. */
    static File lastLog(Context c) {
        String name = read(c).get("log");
        File f = name == null ? null : new File(Folders.logs(c), name);
        return f != null && f.isFile() ? f : null;
    }

    private static ApplicationExitInfo exit(Context c, String pid) {
        try {
            int id = Integer.parseInt(pid == null ? "" : pid);
            ActivityManager am = c.getSystemService(ActivityManager.class);
            for (ApplicationExitInfo e : am.getHistoricalProcessExitReasons(c.getPackageName(), id, 1)) return e;
        } catch (NumberFormatException e) {
            Log.w("p3r", "exit record: " + e);
        }
        return null;
    }

    private static Map<String, String> read(Context c) {
        Map<String, String> out = new HashMap<>();
        try {
            for (String line : Files.readAllLines(Folders.exitRecord(c).toPath(), StandardCharsets.UTF_8)) {
                int at = line.indexOf('=');
                if (at > 0) out.put(line.substring(0, at), line.substring(at + 1));
            }
        } catch (IOException e) {
            // no run yet
        }
        return out;
    }

    private static void write(Context c, boolean append, String text) {
        try (FileOutputStream out = new FileOutputStream(Folders.exitRecord(c), append)) {
            out.write(text.getBytes(StandardCharsets.UTF_8));
        } catch (IOException e) {
            Log.w("p3r", "exit record: " + e);
        }
    }

}
