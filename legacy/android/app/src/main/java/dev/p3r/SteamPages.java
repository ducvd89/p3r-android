package dev.p3r;

import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.res.ColorStateList;
import android.graphics.Bitmap;
import android.graphics.drawable.BitmapDrawable;
import android.net.Uri;
import android.os.Bundle;
import android.util.Log;
import android.view.Gravity;
import android.view.WindowManager;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.io.File;
import java.util.Arrays;
import java.util.List;
import java.util.function.Consumer;
import java.util.function.Function;

/**
 * What the import from Steam and the upload share: the sign-in by scanning Steam's QR code, so no password is typed here, the reading of
 * the cloud's saves, and the sign-out. Unless the player chose to stay signed in, Steam is told to end the sign-in when they leave.
 */
abstract class SteamPages extends PageActivity {
    /** Whether the player stays signed in: in the intent as it is set, in the result as the player left it. */
    static final String STAY = "stay";
    static final String NOT_VALVES = "This is not made or approved by Valve.";

    /** The cloud's saves while this is open. */
    File cloud;
    SteamLogin login;
    private boolean stay;
    private SteamNet net;
    /** What Back does on the page shown. */
    private Runnable back = this::leave;
    private TextView working;
    private ProgressBar wheel, bar;
    /** Steam's code as shown: its link and lines. */
    private String code;
    /** Counts what was begun or left, so that what was left says nothing. */
    private int round;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        cloud = folder(this);
        Folders.delete(cloud);
        stay = getIntent().getBooleanExtra(STAY, false);
        login = SteamLogin.read(this);
        result();
    }

    @Override
    protected void onDestroy() {
        round++;
        if (net != null) net.stop();
        if (isFinishing()) Folders.delete(cloud);
        super.onDestroy();
    }

    private static File folder(Context c) {
        return new File(c.getCacheDir(), "steam-cloud");
    }

    /** At a start: what a visit left that was killed. */
    static void clear(Context c) {
        Folders.delete(folder(c));
    }

    @Override
    public void onBackPressed() {
        back.run();
    }

    abstract void first();

    /** RESULT_OK: the game has to restart. */
    int outcome() {
        return RESULT_CANCELED;
    }

    private void result() {
        setResult(outcome(), new Intent().putExtra(STAY, stay));
    }

    void page(Runnable back, String heading, String text, List<Object> buttons) {
        this.back = back;
        working = null;
        code = null;
        list(heading, text, buttons);
    }

    // ---- work beside the screen

    /** Runs a call of the library and gives its lines: ok, then what it found; or error and why. */
    void work(String doing, Function<SteamNet, String> call, Consumer<String[]> then) {
        int mine = ++round;
        SteamNet n = new SteamNet((kind, text) -> runOnUiThread(() -> {
            if (round != mine) return;
            switch (kind) {
                case "qr" -> code(text);
                case "part" -> part(text);
                default -> working(text);
            }
        }));
        net = n;
        back = this::stop;
        working(doing);
        new Thread(() -> {
            List<String[]> lines = Wire.read(call.apply(n));
            String[] r = lines.isEmpty() || lines.get(0).length < 2 ? new String[] {"error", "The app failed"} : lines.get(0);
            runOnUiThread(() -> {
                if (isDestroyed() || round != mine) return;
                net = null;
                if (!r[0].equals("signin")) then.accept(r);
                else {
                    // Steam ended the kept sign-in: it is of no more use
                    Log.w("p3r", "steam: " + r[1]);
                    SteamLogin.forget(this);
                    login = null;
                    failed("Sign in again", r[1]);
                }
            });
        }, "p3r-steam").start();
    }

    private void stop() {
        round++;
        if (net != null) net.stop();
        net = null;
        first();
    }

    void failed(String heading, String why) {
        page(this::first, heading, why + ".", List.of("Try again", (Runnable) this::first, "Back to the game", (Runnable) this::leave));
    }

    private void working(String text) {
        code = null;
        if (working != null) {
            working.setText(text);
            return;
        }
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setGravity(Gravity.CENTER);
        box.setBackgroundColor(Look.BG);
        wheel = new ProgressBar(this);
        wheel.setIndeterminateTintList(ColorStateList.valueOf(Look.ACCENT));
        box.addView(wheel, new LinearLayout.LayoutParams(Look.dp(this, 64), Look.dp(this, 64)));
        working = label(text, 20, Look.TEXT);
        working.setGravity(Gravity.CENTER);
        working.setPadding(0, Look.dp(this, 16), 0, 0);
        box.addView(working);
        bar = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        bar.setProgressTintList(ColorStateList.valueOf(Look.ACCENT));
        bar.setVisibility(ProgressBar.INVISIBLE);
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(Look.dp(this, 420), Look.dp(this, 24));
        p.topMargin = Look.dp(this, 16);
        box.addView(bar, p);
        setContentView(box);
    }

    /** text: how many of how many. */
    private void part(String text) {
        String[] f = text.split(" ");
        if (working == null) return;
        bar.setMax(Integer.parseInt(f[1]));
        bar.setProgress(Integer.parseInt(f[0]), true);
        bar.setVisibility(ProgressBar.VISIBLE);
    }

    // ---- the sign-in

    /** Signs in, if that is still to do, and reads the cloud's saves; then goes on. */
    void connect(Runnable then) {
        if (login != null) {
            fetch(then);
            return;
        }
        work("Asking Steam for a code…", Core::steamSignIn, r -> {
            if (!r[0].equals("ok") || r.length < 3) {
                failed("Not signed in", r[1]);
                return;
            }
            login = new SteamLogin(r[1], r[2]);
            boolean kept = stay && login.keep(this);
            Log.i("p3r", "steam: signed in, " + (kept ? "kept" : stay ? "not kept" : "for this visit"));
            fetch(then);
        });
    }

    private void fetch(Runnable then) {
        SteamLogin me = login;
        work("Connecting to Steam…", n -> Core.steamFetch(n, me.account, me.token, cloud.getPath()), r -> {
            if (r[0].equals("ok")) then.run();
            else failed("No saves from Steam", r[1]);
        });
    }

    /** The folder with the cloud's saves after {@link #connect}. */
    File saves() {
        return new File(cloud, "saves");
    }

    /** text: the link, then the code's lines. */
    private void code(String text) {
        code = text;
        working = null;
        String[] lines = text.split("\n");
        int n = lines.length - 1, edge = 4, whole = n + 2 * edge;
        int[] dots = new int[whole * whole];
        Arrays.fill(dots, 0xFFFFFFFF);
        for (int y = 0; y < n; y++) {
            for (int x = 0; x < n; x++) if (lines[y + 1].charAt(x) == '1') dots[(y + edge) * whole + x + edge] = 0xFF000000;
        }
        BitmapDrawable d = new BitmapDrawable(getResources(), Bitmap.createBitmap(dots, whole, whole, Bitmap.Config.ARGB_8888));
        d.setFilterBitmap(false);
        ImageView picture = new ImageView(this);
        picture.setImageDrawable(d);
        int size = Look.dp(this, 230);
        picture.setLayoutParams(new LinearLayout.LayoutParams(size, size));
        list("Sign in to Steam", "Open the Steam app on your phone, tap the shield (Steam Guard) and scan this code. Steam asks you to approve a sign-in of "
                + "\"P3R-Android\". It can use your account like the Steam app on a PC; this app uses it for this game's cloud saves alone. " + NOT_VALVES + "\n\n"
                + (stay ? "You stay signed in: the sign-in is kept encrypted on this device." : "You are signed out again when you leave."), picture,
                List.of("Stay signed in: " + (stay ? "On" : "Off"), (Runnable) this::toggle, "The Steam app is on this device", (Runnable) () -> openSteam(lines[0]),
                        "Cancel", (Runnable) this::stop));
    }

    /** The same choice as in the side menu, which hears of it when this closes. */
    private void toggle() {
        stay = !stay;
        result();
        if (code != null) code(code);
    }

    private void openSteam(String link) {
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(link)));
        } catch (ActivityNotFoundException e) {
            Log.w("p3r", "steam: no app opens the link");
        }
    }

    // ---- the end

    void leave() {
        result();
        if (login == null || stay) finish();
        else signOut();
    }

    /** Ends the sign-in at Steam too, not only here. */
    void signOut() {
        SteamLogin me = login;
        login = null;
        SteamLogin.forget(this);
        if (me == null) {
            finish();
            return;
        }
        work("Signing out of Steam…", n -> {
            String why = Core.steamSignOut(n, me.account, me.token);
            Log.i("p3r", "steam: signed out" + (why == null ? "" : ", not confirmed: " + why));
            return why == null ? "ok\t" : "error\tnot confirmed";
        }, r -> {
            if (r[0].equals("ok")) finish();
            else page(this::finish, "Check your Steam devices", "This device no longer has your sign-in, but Steam did not confirm the sign-out. In the Steam app, open Steam Guard, "
                    + "then the authorized devices, and remove \"P3R-Android\" if it is there.", List.of("Back to the game", (Runnable) this::finish));
        });
        back = this::finish;
    }
}
