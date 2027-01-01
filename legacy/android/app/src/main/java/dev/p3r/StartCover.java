package dev.p3r;

import android.app.Activity;
import android.os.Handler;
import android.os.SystemClock;
import android.view.ViewGroup;

import java.io.File;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

/**
 * The page over the game until its first frame, with the progress of the shader preparing of a new GPU driver, and what to do when the
 * game stops before it. With the warnings left out it stays until the title shows, in place of the game's black loading. It is removed
 * then: views over the game's surface cost frames.
 */
final class StartCover {
    interface Done {
        /** The game shows its picture. */
        void firstFrame();
    }

    private static final long TICK_MS = 150, FADE_MS = 400, TITLE_MOST_MS = 60_000;
    private static final String[] FRAME_LINES = {"[nvn] frame ", "[longframe]", "window frame rate", "[vk] fps: "};

    private final Activity activity;
    private final Handler main;
    private final Runnable tick = this::tick;
    private final Runnable close;
    private StatusView view;
    private Done done;
    private File log;
    private long read;
    private String carried = "";
    private boolean preparing, failed;
    /** When the game drew its first picture, 0 before. */
    private long drawn;
    private final float[] fps = new float[6];

    StartCover(Activity a, Handler main, Runnable close) {
        activity = a;
        this.main = main;
        this.close = close;
    }

    void add(ViewGroup root) {
        view = new StatusView(activity);
        starting();
        root.addView(view, new ViewGroup.LayoutParams(-1, -1));
    }

    boolean shown() {
        return view != null;
    }

    /** Whether the pad moves over the page's buttons instead of reaching the game. */
    boolean takesPad() {
        return view != null && (failed || preparing);
    }

    void watch(File log, Done done) {
        this.log = log;
        this.done = done;
        main.postDelayed(tick, TICK_MS);
    }

    void stop() {
        main.removeCallbacks(tick);
    }

    private void tick() {
        if (view == null) return;
        String news = news();
        if (news.contains("CRASH sig=") || news.contains("FATAL ") && news.matches("(?s).*(?<!\\[game\\] [^\\n]{0,80})FATAL .*")) {
            fail("The game stopped while starting");
            return;
        }
        long warm = Host.prewarmProgress();
        int total = (int) (warm >>> 32), count = (int) warm;
        if (total > 0 && count < total) {
            preparing = true;
            view.show("Preparing the game", String.format(Locale.US, "Preparing shaders: %,d of %,d%n%d %%", count, total, count * 100L / total),
                    (float) count / total, false, "This happens once for each GPU driver. The game starts by itself when it is done.");
        } else if (preparing) {
            preparing = false;
            starting();
        }
        long now = SystemClock.uptimeMillis();
        if (!preparing && drawn == 0 && (presented(news) || Host.fps(fps))) drawn = now;
        // a title that never shows must not hide the game for good
        if (drawn != 0 && (Host.title() != 0 || now - drawn > TITLE_MOST_MS)) {
            reveal();
            return;
        }
        main.postDelayed(tick, TICK_MS);
    }

    private void starting() {
        view.show("Starting the game", "", StatusView.BUSY, false, "");
    }

    private static boolean presented(String news) {
        for (String s : FRAME_LINES) if (news.contains(s)) return true;
        return false;
    }

    /** What the log gained since the last look, with the end of the earlier part so that a line cut in two is found. */
    private String news() {
        try (RandomAccessFile f = new RandomAccessFile(log, "r")) {
            long length = f.length();
            if (length <= read) return "";
            byte[] b = new byte[(int) Math.min(length - read, 1 << 20)];
            f.seek(read);
            f.readFully(b);
            read += b.length;
            String text = carried + new String(b, StandardCharsets.UTF_8);
            carried = text.substring(Math.max(0, text.length() - 120));
            return text;
        } catch (IOException e) {
            return "";
        }
    }

    private void reveal() {
        StatusView v = view;
        view = null;
        v.animate().alpha(0).setDuration(FADE_MS).withEndAction(() -> ((ViewGroup) v.getParent()).removeView(v)).start();
        done.firstFrame();
    }

    private void fail(String heading) {
        failed = true;
        view.message(heading, "Share log sends what happened, so it can be looked into.", true);
        view.buttons("Share log", (Runnable) () -> activity.startActivity(LogProvider.share(activity, log)), "Close", close);
    }

    /** The host failed before it ran: the same page. */
    void fail(String heading, String why, File log) {
        if (view == null) return;
        failed = true;
        main.removeCallbacks(tick);
        view.message(heading, why, true);
        if (log != null && log.isFile()) {
            view.buttons("Share log", (Runnable) () -> activity.startActivity(LogProvider.share(activity, log)), "Close", close);
        } else {
            view.buttons("Close", close);
        }
    }
}
