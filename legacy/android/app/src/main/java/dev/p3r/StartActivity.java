package dev.p3r;

import android.Manifest;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Bundle;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.widget.Toast;
import android.view.KeyEvent;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;

import java.util.Locale;
import java.text.DateFormat;
import java.io.File;
import java.io.IOException;
import java.util.List;

/**
 * What a tap on the icon opens: the game file, Prepare and every problem, one full page at a time; then the game. Everything is worked
 * out again from the disk whenever the screen comes back, so a process Android ended loses nothing.
 */
public final class StartActivity extends Activity {
    private static final int PICK = 1, NOTIFICATIONS = 2;
    private static final String ASKED = "asked_notifications";

    private final Handler main = new Handler(Looper.getMainLooper());
    private Settings settings;
    private StatusView page;
    private Prepare prepare;
    private GameCard card;
    private Runnable pending;
    private boolean front, busy, picking, askedPicker, told, updateOffered, frontend, mapAsked;

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (Session.gameRunning(this)) {
            play(null);
            return;
        }
        SteamActivity.forget(this);
        settings = new Settings(this);
        settings.upgrade();
        page = new StatusView(this);
        setContentView(page);
        page.message("Starting", "", false);
        frontend = saved == null && fromFrontend(getIntent());
        picking = saved != null && saved.getBoolean("picking");
        askedPicker = saved != null && saved.getBoolean("asked_picker");
        card = GameCard.load(this);
        if (saved == null) takeIntent(getIntent());
        new Thread(() -> Drivers.installBundled(getApplicationContext(), settings), "p3r-driver").start();
    }

    @Override
    protected void onSaveInstanceState(Bundle out) {
        super.onSaveInstanceState(out);
        out.putBoolean("picking", picking);
        out.putBoolean("asked_picker", askedPicker);
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        if (Session.gameRunning(this)) {
            play(null);
            return;
        }
        frontend = fromFrontend(intent);
        takeIntent(intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        front = true;
        if (page == null) return;
        Runnable waiting = pending;
        pending = null;
        if (waiting != null) waiting.run();
        else if (!busy && !picking) look();
    }

    @Override
    protected void onPause() {
        front = false;
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        if (prepare != null) prepare.detach();
        prepare = null;
        main.removeCallbacksAndMessages(null);
        super.onDestroy();
    }

    @Override
    public void onWindowFocusChanged(boolean focus) {
        super.onWindowFocusChanged(focus);
        WindowInsetsController bars = getWindow().getInsetsController();
        if (!focus || bars == null) return;
        bars.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        bars.hide(WindowInsets.Type.systemBars());
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent e) {
        int code = e.getKeyCode();
        if (KeyEvent.isGamepadButton(code) && settings != null) {
            int meaning = PadKeys.of(PadKeys.saved(new Controllers(this, settings, () -> {}), settings), code);
            if (meaning == PadKeys.CONFIRM) return super.dispatchKeyEvent(PadKeys.press(e));
            if (meaning == PadKeys.BACK) {
                if (e.getAction() == KeyEvent.ACTION_UP) finish();
                return true;
            }
            if (PadKeys.face(code)) return true;
        }
        return super.dispatchKeyEvent(e);
    }

    // ---- where things stand

    private void look() {
        if (card == null) card = GameCard.load(this);
        if (Prepare.running(this) && card != null) {
            prepare();
        } else if (card == null) {
            if (askLanguage()) return;
            noFile("Pick your game file",
                    "The game plays from your own game file (a .nup made from your copy of the game). Pick it to prepare the game.");
        } else if (!card.present(this)) {
            noFile("The game file cannot be found", "It may have been moved, renamed or deleted. Pick the game file again to go on.");
        } else {
            check();
        }
    }

    /** Once, before the game is prepared for the first time; the side menu has the same choice. False when it was made. */
    private boolean askLanguage() {
        String key = Settings.titleKey("lang");
        if (settings.file(Settings.LAUNCHER).contains(key)) return false;
        page.message("Choose the game's language", "You can change it later in the side menu.", false);
        page.languages(Wire.read(Core.languages(settings.stored(), new Facts().phone(this, card).toString())), code -> {
            settings.file(Settings.LAUNCHER).edit().putString(key, code).commit();
            look();
        });
        return true;
    }

    private void noFile(String heading, String message) {
        page.message(heading, message, false);
        page.buttons("Pick game file", (Runnable) this::pick, "Close", (Runnable) this::finish);
        if (!askedPicker) {
            askedPicker = true;
            pick();
        }
    }

    private void problem(String heading, String message) {
        page.message(heading, message, true);
        page.buttons("Try again", (Runnable) this::look, "Pick game file", (Runnable) this::pick, "Close", (Runnable) this::finish);
    }

    /** The save folder and the pack, off the screen's thread. */
    private void check() {
        busy = true;
        page.message("Starting", "Checking the game.", false);
        page.buttons();
        GameCard now = card;
        work(() -> {
            SaveKeeper saves = new SaveKeeper(this, settings, now);
            String save = saves.problem();
            PackState state = save == null ? PackState.of(this, now) : null;
            boolean map = state != null && state.ready() && !mapAsked && !Core.mapMade(now.pack.getPath());
            String[] folder = state != null && state.ready() && !map ? saves.folderStart() : null;
            return () -> {
                busy = false;
                if (save != null) {
                    saveProblem(save);
                } else if (map) {
                    makeMap();
                } else if (folder != null) {
                    folder(folder);
                } else if (state.prepares()) {
                    if (!askLanguage()) askNotifications();
                } else {
                    problem("Cannot use this file", state.reason);
                }
            };
        });
    }

    /** What the player's folder for the saves brought. The game starts without it too: its saves are in the app. */
    private void folder(String[] r) {
        if (r[0].equals("ask")) {
            whichSaves(Long.parseLong(r[1]), Long.parseLong(r[2]));
            return;
        }
        if (r[0].equals("taken")) say("The game uses the newer saves from your folder.");
        // an error is told by the running game, which tries the folder again at once
        ready();
    }

    private void say(String text) {
        Toast.makeText(this, text, Toast.LENGTH_LONG).show();
    }

    private void whichSaves(long here, long there) {
        busy = true;
        DateFormat when = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT, Locale.ENGLISH);
        boolean imports = Core.pcWaiting(Folders.root(this).getPath()) != null || Core.importWaits(Folders.root(this).getPath());
        page.message("Which saves do you want to use?", "The saves in your folder are not the same as the ones in the app.\n\nIn the app: last saved " + when.format(here)
                + "\nIn the folder: last saved " + when.format(there) + "\n\nThe others are kept as a backup in the app."
                + (imports ? " Your imported save is put in after this." : ""), false);
        page.buttons("Use the ones in the app", (Runnable) () -> answer(true), "Use the ones in the folder", (Runnable) () -> answer(false), "Close", (Runnable) this::finish);
    }

    private void answer(boolean mine) {
        page.message("Starting", "Your saves are made ready.", false);
        page.buttons();
        GameCard now = card;
        work(() -> {
            String why = new SaveKeeper(this, settings, now).folderAnswer(mine);
            return () -> {
                busy = false;
                if (why == null) ready();
                else problem("The saves could not be made ready", why + ".");
            };
        });
    }

    private interface Work {
        Runnable run();
    }

    /** Runs the work on a thread and its answer on the screen, once the screen is in front. */
    private void work(Work work) {
        new Thread(() -> {
            Runnable answer;
            try {
                answer = work.run();
            } catch (RuntimeException e) {
                Log.e("p3r", "start", e);
                answer = () -> {
                    busy = false;
                    problem("Cannot start the game", e.getMessage() == null ? e.toString() : e.getMessage());
                };
            }
            Runnable done = answer;
            main.post(() -> deliver(done));
        }, "p3r-check").start();
    }

    private void deliver(Runnable answer) {
        if (isDestroyed() || isFinishing()) return;
        if (front) answer.run();
        else pending = answer;
    }

    private void saveProblem(String why) {
        page.message("The save folder cannot be used", why, true);
        if (Environment.isExternalStorageManager()) {
            page.buttons("Try again", (Runnable) this::look, "Close", (Runnable) this::finish);
        } else {
            page.buttons("Allow file access", (Runnable) this::allowFiles, "Try again", (Runnable) this::look, "Close", (Runnable) this::finish);
        }
    }

    private void allowFiles() {
        try {
            startActivity(new Intent(android.provider.Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                    Uri.parse("package:" + getPackageName())));
        } catch (ActivityNotFoundException e) {
            Log.w("p3r", "settings: " + e);
        }
    }

    /** The pack is ready: the two things worth a word first, then the game. */
    private void ready() {
        String notice = told ? null : ExitRecord.takeNotice(this);
        told = true;
        if (notice != null) {
            busy = true;   // the page waits for the player, also when the screen comes back
            File log = ExitRecord.lastLog(this);
            page.message("The last run did not end well", notice, false);
            if (log == null) page.buttons("Play", (Runnable) this::go);
            else page.buttons("Play", (Runnable) this::go, "Share log", (Runnable) () -> startActivity(LogProvider.share(this, log)));
        } else if (!updateOffered && Updates.of(this).waiting()) {
            updateOffered = true;
            busy = true;
            page.message("An update is ready", "Version " + Updates.of(this).tag() + " is downloaded. Android asks before it installs it.",
                    false);
            page.buttons("Install", (Runnable) this::install, "Play", (Runnable) this::go);
        } else {
            play(card);
        }
    }

    private void go() {
        busy = false;
        ready();
    }

    private void install() {
        Updates updates = Updates.of(this);
        if (!updates.canInstall()) {
            startActivity(updates.allowInstalls());
            updateOffered = busy = false;
            return;
        }
        updates.install(true);
        page.message("Installing", "The app closes and opens again once the update is in.", false);
        page.buttons("Play now", (Runnable) this::go);
    }

    // ---- prepare

    private void askNotifications() {
        boolean ask = android.os.Build.VERSION.SDK_INT >= 33
                && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
                && !settings.file(Settings.LAUNCHER).getBoolean(ASKED, false);
        if (!ask) {
            prepare();
            return;
        }
        settings.file(Settings.LAUNCHER).edit().putBoolean(ASKED, true).commit();
        busy = true;
        requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, NOTIFICATIONS);
    }

    @Override
    public void onRequestPermissionsResult(int request, String[] permissions, int[] results) {
        if (request != NOTIFICATIONS) return;
        busy = false;
        deliver(this::prepare);
    }

    private static final String HINT = "Keep the screen on. This happens once: the game's code and its shaders are made from your game file."
            + " The game starts by itself when it is done.";

    private void prepare() {
        busy = true;
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        page.show("Preparing the game", "Starting.", 0, false, HINT);
        page.buttons();
        if (prepare != null) prepare.detach();
        prepare = new Prepare(this, new Prepare.Listener() {
            @Override
            public void progress(String step, float fraction) {
                page.show("Preparing the game", step, fraction, false, HINT);
            }

            @Override
            public void done(boolean ok, String reason, boolean fileMissing) {
                deliver(() -> prepared(ok, reason, fileMissing));
            }
        });
        prepare.start(card.game, card.pack);
    }

    /** The second screen's map, once: after Prepare, or after an update that has it anew. The game starts without it too; the map's page asks again. */
    private void makeMap() {
        busy = mapAsked = true;
        page.show("Preparing the game", "Making the map.", -1, false, "This happens once. The game starts by itself when it is done.");
        page.buttons();
        Ask.map(this, card.pack, card.game, (code, line) -> {
            Log.i("p3r", "map: " + line + " (code " + code + ")");
            deliver(() -> {
                busy = false;
                check();
            });
        });
    }

    private void prepared(boolean ok, String reason, boolean fileMissing) {
        prepare = null;
        busy = false;
        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        if (ok) {
            page.show("Done: starting the game", "", 1, false, "");
            check();
        } else if (fileMissing) {
            noFile("The game file cannot be found", reason);
        } else {
            page.show("Preparing stopped", reason, -1, true, "Retry starts from the beginning.");
            page.buttons("Retry", (Runnable) this::prepare, "Pick game file", (Runnable) this::pick, "Close", (Runnable) this::finish);
        }
    }

    // ---- the game file

    private void pick() {
        try {
            picking = true;
            startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), PICK);
        } catch (ActivityNotFoundException e) {
            picking = false;
            page.message("Cannot pick a file", "This phone has no file picker.", true);
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request != PICK) return;
        picking = false;
        if (result == RESULT_OK && data != null && data.getData() != null) take(data.getData());
    }

    /** Checks a file and makes it the game, or says why not and keeps the old one. */
    private void take(Uri uri) {
        busy = true;
        page.message("Checking the file", "", false);
        page.buttons();
        work(() -> {
            GameCard picked = null;
            String why = null;
            try {
                picked = GameCard.picked(this, uri);
                why = refusal(picked);
            } catch (IOException e) {
                why = e.getMessage();
            }
            GameCard good = why == null ? picked : null;
            String reason = why;
            return () -> {
                busy = false;
                if (good == null) {
                    problem("Cannot use this file", reason);
                    return;
                }
                good.save(this);
                card = good;
                look();
            };
        });
    }

    /** Why the file is not this game, or null. */
    private String refusal(GameCard game) {
        try (GameCard.Opened file = game.open(this)) {
            List<String[]> r = Wire.read(Core.gameFile(file.name, file.fd));
            if (!r.isEmpty() && r.get(0)[0].equals("ok")) return null;
            return !r.isEmpty() && r.get(0).length > 1 ? r.get(0)[1] : "The file cannot be read.";
        } catch (IOException e) {
            return e.getMessage();
        }
    }

    // ---- what another app asked for

    private static boolean fromFrontend(Intent i) {
        String name = i.getComponent() == null ? "" : i.getComponent().getClassName();
        return name.endsWith(".Launch") || name.endsWith(".LaunchActivity") || i.getBooleanExtra(PlayActivity.EXTRA_FRONTEND, false);
    }

    /** A .nup opened with this app, or named by a frontend as data or as the extra "game". The stored file is kept when it is that one. */
    private void takeIntent(Intent i) {
        Uri data = i.getData();
        String path = i.getStringExtra("game");
        if (path == null && data != null && "file".equals(data.getScheme())) path = data.getPath();
        String name = path != null ? new File(path).getName() : data != null ? data.getLastPathSegment() : null;
        if (name == null || card != null && card.game.getName().equals(new File(name).getName()) && card.present(this)) return;
        if (path != null && path.endsWith(".nup") && new File(path).canRead()) {
            GameCard named = new GameCard(new File(path), card != null ? card.pack : Folders.defaultPack(this));
            busy = true;
            work(() -> {
                String why = refusal(named);
                return () -> {
                    busy = false;
                    if (why != null) {
                        problem("Cannot use this file", why);
                        return;
                    }
                    named.save(this);
                    card = named;
                    look();
                };
            });
        } else if (data != null && "content".equals(data.getScheme())) {
            take(data);
        }
    }

    private void play(GameCard game) {
        Intent i = new Intent(this, PlayActivity.class);
        // without a card the game is running already: the intent only brings it back
        if (game != null) {
            i.putExtra(PlayActivity.EXTRA_GAME, game.game.getPath()).putExtra(PlayActivity.EXTRA_PACK, game.pack.getPath())
                    .putExtra(PlayActivity.EXTRA_FRONTEND, frontend);
            String parameter = getIntent().getStringExtra(PlayActivity.EXTRA_PARAMETER);
            if (parameter != null) {
                i.putExtra(PlayActivity.EXTRA_PARAMETER, parameter)
                        .putExtra(PlayActivity.EXTRA_PREVIOUS, getIntent().getIntExtra(PlayActivity.EXTRA_PREVIOUS, -1));
                getIntent().removeExtra(PlayActivity.EXTRA_PARAMETER);
            }
        }
        startActivity(i);
        finish();
    }
}
