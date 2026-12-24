package dev.p3r.guide;

import android.app.Activity;
import android.app.Presentation;
import android.graphics.drawable.ColorDrawable;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.Display;
import android.view.Gravity;
import android.view.View;
import android.view.WindowManager;
import android.widget.FrameLayout;

import dev.p3r.Host;

import java.io.File;

/**
 * The guide beside the running game: on the second screen (the pages of {@link Board}), and, when the
 * player wants it, as a panel over the game. All calls on the main thread.
 */
public final class Stage {
    private static final long LOOK_MS = 50, IDLE_MS = 1000;
    private static final int GROUND = 0xFF0E111A;

    private final Activity game;
    private final String titleId;
    private final GuideFiles files;
    private final File pack, gameFile;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private final Runnable tick = this::tick;
    private Display display;
    private Screen screen;
    private GuidePage panel;
    private boolean starting, away, menuOpen, closed, refused;
    private long applied, dated;
    private String date;

    /** The activity's extras "pack" (the pack's folder) and "game" (the game file) name what the enemy table is made from. */
    public Stage(Activity game) {
        this.game = game;
        titleId = Logic.titleId();
        files = new GuideFiles(game, titleId);
        files.adoptOld();
        String dir = game.getIntent().getStringExtra("pack"), file = game.getIntent().getStringExtra("game");
        pack = dir != null ? new File(dir) : new File(game.getExternalFilesDir(null), "packs/" + titleId);
        gameFile = file == null || file.isEmpty() ? null : new File(file);
        ui.post(tick);
    }

    /** The second screen, null when there is none. */
    public void display(Display d) {
        if (screen != null && (d == null || d.getDisplayId() != screen.getDisplay().getDisplayId())) dismiss();
        display = d;
        refused = false;
        again();
    }

    /** The player's choice of the second screen: the guide, or nothing of the app's. Kept. */
    public void on(boolean on) {
        files.prefs().edit().putString("page_" + titleId, on ? "guide" : "off").apply();
        refused = false;
        again();
    }

    /** starting, first_frame, pause, resume, end; menu_open and menu_closed hide the panel over the game. */
    public void event(String what) {
        switch (what) {
            case "starting" -> starting = true;
            case "first_frame" -> starting = false;
            case "pause" -> {
                away = true;
                ui.removeCallbacks(tick);
                if (screen != null) screen.hide();
            }
            case "resume" -> {
                away = false;
                if (screen != null) screen.show();
                again();
            }
            case "menu_open" -> {
                menuOpen = true;
                again();
            }
            case "menu_closed" -> {
                menuOpen = false;
                again();
            }
            case "end" -> close();
            default -> { }
        }
    }

    public void close() {
        closed = true;
        ui.removeCallbacks(tick);
        dismiss();
        removePanel();
    }

    private void again() {
        applied = 0;
        ui.removeCallbacks(tick);
        if (!closed && !away) ui.post(tick);
    }

    private void tick() {
        if (closed || away || game.isFinishing() || game.isDestroyed()) return;
        long now = SystemClock.uptimeMillis();
        if (now - applied >= 250) {
            applied = now;
            apply();
        }
        boolean looking = screen != null || panel != null && panel.getVisibility() == View.VISIBLE;
        if (looking) {
            String snapshot = snapshot();
            if (now - dated >= IDLE_MS) {
                dated = now;
                String d = Logic.value(snapshot, "guide_date");
                if (d != null && d.matches("\\d\\d-\\d\\d")) date = d;
                if (screen != null) screen.board.second(date);
                if (panel != null) panel.tick(date);
            }
            if (screen != null) screen.board.tick(snapshot, now, starting);
        }
        ui.postDelayed(tick, screen != null ? LOOK_MS : 250);
    }

    private static String snapshot() {
        try {
            String s = Host.snapshot();
            return s == null ? "" : s;
        } catch (UnsatisfiedLinkError e) {
            return "";
        }
    }

    /** Opens and closes the second screen and the panel to match what is chosen and installed. */
    private void apply() {
        // the system closes a presentation whose display went, and a new content view drops the panel
        if (screen != null && !screen.isShowing()) screen = null;
        if (panel != null && panel.getParent() == null) panel = null;
        boolean installed = files.current() != null;
        boolean wanted = installed && !"off".equals(files.prefs().getString("page_" + titleId, null));
        if (!wanted || display == null) {
            dismiss();
        } else if (screen == null && !refused) {
            try {
                Screen s = new Screen(display);
                s.show();
                screen = s;
                dated = 0;
            } catch (RuntimeException e) {
                Log.w("p3rguide", "second screen not shown on display " + display.getDisplayId() + ": " + e);
                refused = true;
            }
        }
        boolean over = installed && files.prefs().getBoolean("guide_float_" + titleId, false) && !menuOpen;
        if (over && panel == null) addPanel();
        if (panel == null) return;
        int visible = over ? View.VISIBLE : View.GONE;
        if (panel.getVisibility() != visible) panel.setVisibility(visible);
        int percent = files.prefs().getInt("guide_alpha_" + titleId, 80);
        panel.backdrop(Math.round(percent * 2.55f));
    }

    /** A third of the long side wide, 60 % of the short side high, top right, clear of the right edge. */
    private void addPanel() {
        panel = new GuidePage(game, files);
        panel.compact();
        DisplayMetrics m = game.getResources().getDisplayMetrics();
        int longer = Math.max(m.widthPixels, m.heightPixels), shorter = Math.min(m.widthPixels, m.heightPixels);
        FrameLayout.LayoutParams at = new FrameLayout.LayoutParams(Math.round(longer * 0.33f), Math.round(shorter * 0.6f), Gravity.END | Gravity.TOP);
        at.rightMargin = Math.round(32 * m.density);
        at.topMargin = Math.round(shorter * 0.12f);
        game.addContentView(panel, at);
        dated = 0;
    }

    private void removePanel() {
        if (panel == null) return;
        if (panel.getParent() instanceof android.view.ViewGroup parent) parent.removeView(panel);
        panel = null;
    }

    private void dismiss() {
        if (screen == null) return;
        Screen s = screen;
        screen = null;
        try {
            s.dismiss();
        } catch (RuntimeException e) {
            Log.w("p3rguide", "second screen not closed: " + e);
        }
    }

    private final class Screen extends Presentation {
        private final Board board;

        Screen(Display d) {
            super(game, d);
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE);   // the game keeps the controller
            getWindow().setDecorFitsSystemWindows(false);
            board = new Board(getContext(), files, pack, gameFile);
            board.setBackgroundColor(GROUND);
        }

        @Override protected void onCreate(Bundle saved) {
            super.onCreate(saved);
            getWindow().setBackgroundDrawable(new ColorDrawable(GROUND));
            setContentView(board);
        }
    }
}
