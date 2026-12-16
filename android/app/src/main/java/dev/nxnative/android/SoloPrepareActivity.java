package dev.nxnative.android;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.graphics.drawable.GradientDrawable;
import android.os.Bundle;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;

import java.io.File;
import java.util.Locale;

import dev.peanuts.build.BuildListener;
import dev.peanuts.build.BuildPipeline;
import dev.peanuts.build.BuildRequest;
import dev.peanuts.solo.Solo;

/**
 * A one-game app's prepare screen (dev.peanuts.solo.Solo), full screen in place of Home: the game's build (its code, then its shaders from the player's own game
 * file) runs in the build service as Home's Prepare would run it (BuildPipeline), this screen shows its progress, and when it ends the game starts. A build that
 * runs already (the app reopened) is followed, not started again. A failure says why, with Retry and Close. Back leaves the screen; the build goes on in the
 * service, and the icon comes back here.
 */
public final class SoloPrepareActivity extends Activity {
    private Solo.Screen screen;
    private LinearLayout buttons;
    private Game game;
    private int id;
    private boolean ended;

    static void open(Activity from) { from.startActivity(new Intent(from, SoloPrepareActivity.class)); }

    // A message in this screen's look in place of Home (a one-game app shows no Home): a title, why, and its buttons: Pick game file (the file is gone or
    // was refused or never picked), Prepare again (a build that cannot start the game), Close (leaves the app)
    static final String X_TITLE = "msg_title", X_MSG = "msg", X_PICK = "pick", X_RETRY = "retry";
    static void message(Activity from, String title, String msg, boolean pick, boolean retry) {
        from.startActivity(new Intent(from, SoloPrepareActivity.class).putExtra(X_TITLE, title).putExtra(X_MSG, msg == null ? "" : msg).putExtra(X_PICK, pick).putExtra(X_RETRY, retry));
    }

    /** The one game of this app (BuildConfig.NX_GAMES), as Home lists it; null before its file was picked */
    static Game soloGame(Context c) {
        for (Game g : Game.load(c)) if (g.titleId.equalsIgnoreCase(BuildConfig.NX_GAMES)) return g;
        return null;
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        game = soloGame(this);
        String msgTitle = getIntent().getStringExtra(X_TITLE);
        if (game == null && msgTitle == null) { GameFilePick.open(this, false, BuildConfig.NX_GAMES); finish(); return; }
        FrameLayout root = new FrameLayout(this);
        screen = new Solo.Screen(this, game != null ? game.name : String.valueOf(getApplicationInfo().loadLabel(getPackageManager())));
        root.addView(screen, new FrameLayout.LayoutParams(-1, -1));
        buttons = new LinearLayout(this);
        buttons.setOrientation(LinearLayout.HORIZONTAL);
        buttons.setVisibility(View.GONE);
        float d = getResources().getDisplayMetrics().density;
        FrameLayout.LayoutParams bp = new FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.START);
        bp.leftMargin = (int) (getResources().getDisplayMetrics().widthPixels * 0.08f); bp.bottomMargin = (int) (110 * d);
        if (msgTitle != null) {   // a message (message()): its buttons, no build
            if (getIntent().getBooleanExtra(X_PICK, false)) buttons.addView(button("Pick game file", v -> { GameFilePick.open(this, false, BuildConfig.NX_GAMES); finish(); }));
            if (getIntent().getBooleanExtra(X_RETRY, false) && game != null) buttons.addView(button("Prepare again", v -> {
                buttons.removeAllViews(); buttons.setVisibility(View.GONE);
                buttons.addView(button("Retry", w -> { buttons.setVisibility(View.GONE); start(); }));
                buttons.addView(button("Close", w -> finish()));
                start();
            }));
            buttons.addView(button("Close", v -> finishAndRemoveTask()));
            root.addView(buttons, bp);
            setContentView(root);
            screen.set(msgTitle, "", "", -1, getIntent().getStringExtra(X_MSG), "");
            buttons.setVisibility(View.VISIBLE);
            buttons.getChildAt(0).requestFocus();
            return;
        }
        buttons.addView(button("Retry", v -> { buttons.setVisibility(View.GONE); start(); }));
        buttons.addView(button("Close", v -> finish()));
        root.addView(buttons, bp);
        setContentView(root);
        screen.set("Preparing the game", "Starting.", "", 0, null, "Keep the screen on. This happens once: the game's code and its shaders are made from your game file. The game starts by itself when it is done.");
        start();
    }

    private Button button(String text, View.OnClickListener l) {
        Button b = new Button(this);
        b.setText(text); b.setAllCaps(false); b.setTextColor(Solo.TEXT); b.setTextSize(18);
        GradientDrawable bg = new GradientDrawable(); bg.setColor(Solo.TRACK); bg.setCornerRadius(14 * getResources().getDisplayMetrics().density); bg.setStroke(2, Solo.ACCENT);
        b.setBackground(bg); b.setFocusable(true);
        b.setOnFocusChangeListener((v, f) -> bg.setColor(f ? Solo.SEL | 0xFF000000 : Solo.TRACK));
        b.setOnClickListener(l);
        int p = (int) (14 * getResources().getDisplayMetrics().density);
        b.setPadding(p * 2, p, p * 2, p);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2, -2); lp.rightMargin = p;
        b.setLayoutParams(lp);
        return b;
    }

    /** The build: the one running (this game's), else a new one, as Home's Prepare queues it (Library.queuePrepare) */
    private void start() {
        ended = false;
        int r = BuildPipeline.running();
        if (r != 0) { id = r; BuildPipeline.attach(r, listener()); return; }
        File dump = new File(game.gameDir);
        BuildRequest q = new BuildRequest(game.titleId.toUpperCase(Locale.ROOT), game.name, dump, null, null, null, null);
        q.gameDir = dev.peanuts.PeanutsPrefs.homeFor(this, dump);
        q.buildDestination = dev.peanuts.PeanutsPrefs.chosenBuildDir(this, q.titleId);
        id = BuildPipeline.start(this, q, false, listener());
        if (BuildPipeline.queued(q.titleId) != null && BuildPipeline.running() == 0) BuildPipeline.resume(this);   // waiting (heat, battery): this screen asked for it now
    }

    private BuildListener listener() {
        return new BuildListener() {
            @Override public void progress(String step, int percent, String detail) {
                if (ended) return;
                long left = BuildPipeline.leftMs();
                String eta = left > 0 ? "About " + Math.max(1, Math.round(left / 60000.0)) + " min left." : "";
                screen.set("Preparing the game", detail == null || detail.isEmpty() ? stepText(step) : detail, percent + " %" + (eta.isEmpty() ? "" : ".  " + eta), percent / 100f, null,
                        "Keep the screen on. This happens once: the game's code and its shaders are made from your game file. The game starts by itself when it is done.");
            }
            @Override public void done(boolean ok, String message, String code) {
                if (ended) return;
                ended = true;
                if (ok) play();
                else if (BuildListener.FILE_MISSING.equals(code)) {   // the game file is gone (moved, deleted, or its access was lost): this app has no game page, so pick it here
                    buttons.removeAllViews();
                    buttons.addView(button("Pick game file", v -> { GameFilePick.open(SoloPrepareActivity.this, false, BuildConfig.NX_GAMES); finish(); }));
                    buttons.addView(button("Close", v -> finish()));
                    screen.set("Preparing stopped", "", "", -1, "The game file cannot be found. It may have been moved or deleted, or the app lost access to it.", "Pick the game file again to go on.");
                    buttons.setVisibility(View.VISIBLE); buttons.getChildAt(0).requestFocus();
                }
                else { screen.set("Preparing stopped", "", "", -1, message, "Retry goes on where it stopped."); buttons.setVisibility(View.VISIBLE); buttons.getChildAt(0).requestFocus(); }
            }
        };
    }

    private static String stepText(String step) {
        switch (step == null ? "" : step) {
            case "import": return "Reading the game file.";
            case "prepare": return "Making the game's code and shaders.";
            case "done": return "Done: starting the game.";
            default: return "Working.";
        }
    }

    /** The game, as a plain icon open starts a ready one (FrontendLaunch.autoPlay); Home when it still cannot start (Home says why) */
    private void play() {
        screen.set("Done: starting the game", "", "", 1f, null, "");
        Game g = soloGame(this);
        Game r = g == null ? null : FrontendLaunch.ready(this, new File(g.gameDir), g.titleId);
        if (r != null) FrontendLaunch.play(this, r);
        else message(this, "The game cannot start", "It was prepared, but the app still cannot start it from this game file. Prepare again, or pick the game file again.", true, true);   // not Home: a one-game app shows none
        finish();
    }

    @Override public boolean dispatchKeyEvent(KeyEvent e) {
        if (e.getKeyCode() == KeyEvent.KEYCODE_BUTTON_B && e.getAction() == KeyEvent.ACTION_UP) { finish(); return true; }
        return super.dispatchKeyEvent(e);
    }

    @Override protected void onDestroy() { if (id != 0) BuildPipeline.detach(id); super.onDestroy(); }
}
