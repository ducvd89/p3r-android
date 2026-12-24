package dev.p3r.guide;

import android.app.Activity;
import android.app.Presentation;
import android.graphics.drawable.ColorDrawable;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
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
    private DayPanel panel;
    private BattlePage fight;
    private boolean starting, away, menuOpen, closed, refused, fighting, playing, following;
    private long applied, dated;
    private String date, seen = "", placed = "";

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
        boolean over = over();
        String snapshot = screen != null || over ? snapshot() : "";
        if (now - applied >= 250) {
            applied = now;
            if (over) {   // the second screen's own rule for when the enemies show
                String[] step = Logic.step(seen, snapshot, now, true, starting, false, fighting).split("\n", 2);
                seen = step[0];
                String[] what = step[1].split("\t", -1);
                playing = Integer.parseInt(what[0]) == Logic.GAME;   // not on the title screen
                fighting = what[2].equals("1");
            }
            apply(over);
        }
        if (over && fight != null) fight.update(snapshot);   // hidden too: it has the enemy table made, without which no fight is seen
        boolean looking = screen != null || over && panel != null;
        if (looking) {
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

    /** The panels over the game are wanted: the day's page, in a fight the enemies. */
    private boolean over() {
        return files.prefs().getBoolean("guide_float_" + titleId, false) && !menuOpen;
    }

    /** Opens and closes the second screen and the panels to match what is chosen and installed. */
    private void apply(boolean over) {
        // the system closes a presentation whose display went, and a new content view drops the panel
        if (screen != null && !screen.isShowing()) screen = null;
        if (panel != null && panel.getParent() == null) panel = null;
        if (fight != null && fight.getParent() == null) fight = null;
        boolean installed = files.current() != null;
        String chosen = files.prefs().getString("page_" + titleId, null);
        boolean wanted = "guide".equals(chosen) || installed && !"off".equals(chosen);   // as bottom_guide of settings/table.rs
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
        if (!following && (screen != null || over)) {   // the battle page waits for the date, with or without a guide
            following = true;
            GuideFiles.followDate();
        }
        boolean day = over && installed && playing && !fighting, enemies = over && fighting;
        if (day && panel == null) addPanel();
        if (over && fight == null) addFight();
        place();
        int alpha = Math.round(files.prefs().getInt("guide_alpha_" + titleId, 80) * 2.55f);
        if (panel != null) {
            show(panel, day && panel.today());
            panel.backdrop(alpha);
        }
        if (fight != null) {
            show(fight, enemies);
            fight.backdrop(alpha);
        }
    }

    private static void show(View v, boolean on) {
        if (on == (v.getVisibility() == View.VISIBLE)) return;
        v.animate().cancel();
        v.setVisibility(on ? View.VISIBLE : View.GONE);
        if (!on) return;
        v.setAlpha(0f);
        v.setTranslationX(v.getResources().getDisplayMetrics().widthPixels * 0.08f);
        v.animate().alpha(1f).translationX(0).setDuration(300).setInterpolator(new android.view.animation.DecelerateInterpolator(2f)).start();
    }

    private void addFight() {
        fight = new BattlePage(game, pack, gameFile);
        fight.compact();
        add(fight, Gravity.END | Gravity.BOTTOM);
    }

    private void addPanel() {
        panel = new DayPanel(game, files);
        add(panel, Gravity.END | Gravity.TOP);
        dated = 0;
    }

    private void add(View v, int corner) {
        v.setVisibility(View.GONE);
        game.addContentView(v, new FrameLayout.LayoutParams(0, FrameLayout.LayoutParams.WRAP_CONTENT, corner));
        placed = "";
    }

    /** Puts the panels where the game's picture leaves room (onscreen.rs), again when the screen changes. */
    private void place() {
        View all = game.findViewById(android.R.id.content);
        if (all == null || all.getWidth() == 0 || panel == null && fight == null) return;
        String next = Logic.panels(all.getWidth(), all.getHeight(), game.getResources().getDisplayMetrics().density);
        if (next.equals(placed)) return;
        placed = next;
        int[] n = java.util.Arrays.stream(next.split("\t")).mapToInt(Integer::parseInt).toArray();
        if (panel != null) {
            panel.highest(n[3]);
            FrameLayout.LayoutParams at = (FrameLayout.LayoutParams) panel.getLayoutParams();
            at.setMargins(0, n[1], n[0], 0);
            at.width = n[2];
            panel.setLayoutParams(at);
        }
        if (fight != null) {
            fight.highest(n[7]);
            FrameLayout.LayoutParams at = (FrameLayout.LayoutParams) fight.getLayoutParams();
            at.setMargins(0, 0, n[4], n[5]);
            at.width = n[6];
            fight.setLayoutParams(at);
        }
    }

    private void removePanel() {
        for (View v : new View[] {panel, fight}) {
            if (v != null && v.getParent() instanceof android.view.ViewGroup parent) parent.removeView(v);
        }
        panel = null;
        fight = null;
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
