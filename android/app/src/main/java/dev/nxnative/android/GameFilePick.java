package dev.nxnative.android;

import android.app.Activity;
import android.app.ActivityManager;
import android.app.AlertDialog;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;

import java.io.File;
import java.io.IOException;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;

/**
 * PEANUTS: Game file (.nup): the game's .nup picked with the system file picker and used where it is (PickedNup: the read permission kept, nothing copied).
 * <ul>
 * <li>The first run of a one-game build (MainActivity: the icon's open finds no game ready, FrontendLaunch.autoPlay): the picker opens at once, and the picked
 *     file, once it holds this build's game and its pack fits (FrontendLaunch.ready, which keeps it as the game's card), starts.</li>
 * <li>The game menu's Game file row (InGamePanel, {@link #EXTRA_FROM_GAME}): the picked file becomes the game's card in the place of the old one, then the player
 *     restarts the game with it now (the game stopped as its own Stop does: GameLive.STOP, then the new start) or at its next start.</li>
 * </ul>
 * Runs in the launcher's process, which owns the game list (Game: its preferences are cached per process).
 */
public final class GameFilePick extends Activity {
    public static final String EXTRA_FROM_GAME = "from_game", EXTRA_TITLE = "title_id";
    private static final int PICK = 1;
    private final Handler ui = new Handler(Looper.getMainLooper());

    /** Opens the picker; from the game's menu when fromGame (the running game's title ID: a file of another game is refused) */
    public static void open(Context c, boolean fromGame, String titleId) {
        Intent i = new Intent(c, GameFilePick.class).putExtra(EXTRA_FROM_GAME, fromGame).putExtra(EXTRA_TITLE, titleId);
        if (!(c instanceof Activity)) i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        c.startActivity(i);
    }

    /** A one-game build with nothing it can start: no card, no .nup or .nsp in the app's games folder (MainActivity asks for the file then) */
    static boolean firstRun(Context c) {
        if (BuildConfig.NX_GAMES.isEmpty() || BuildConfig.NX_GAMES.contains(",") || !Game.load(c).isEmpty()) return false;
        File[] l = CopyPlan.games(AppStorage.root(c)).listFiles();
        if (l != null) for (File f : l) { String n = f.getName().toLowerCase(Locale.ROOT); if (f.isFile() && (n.endsWith(".nup") || n.endsWith(".nsp"))) return false; }
        return true;
    }

    private boolean fromGame() { return getIntent().getBooleanExtra(EXTRA_FROM_GAME, false); }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (saved != null) return;   // the picker's result comes to this activity again
        dev.peanuts.ui.Toasts.makeText(this, "Pick your game's .nup file", android.widget.Toast.LENGTH_LONG).show();
        startActivityForResult(PickedNup.pickIntent(), PICK);
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != PICK) return;
        if (result != RESULT_OK || data == null || data.getData() == null) { cancelled(); return; }
        Uri u = data.getData();
        new Thread(() -> {
            String err = null; Game g = null;
            try {
                File f = PickedNup.picked(this, u);
                String id = Pack.playableIdOf(f);
                String want = getIntent().getStringExtra(EXTRA_TITLE);
                if (want == null || want.isEmpty()) want = BuildConfig.NX_GAMES.contains(",") ? null : BuildConfig.NX_GAMES;
                if (id == null) err = f.getName() + " holds no game this app can play.";
                else if (want != null && !want.isEmpty() && !id.equalsIgnoreCase(want)) err = f.getName() + " holds another game (" + id.toUpperCase(Locale.ROOT) + ") than this one (" + want.toUpperCase(Locale.ROOT) + ").";
                else if ((g = FrontendLaunch.ready(this, f, id)) == null && dev.peanuts.solo.Solo.on() && !fromGame()) {
                    // PEANUTS: a one-game app (dev.peanuts.solo.Solo): the game's card as Home makes it (MainActivity.cardFor: its pack folder the app's packs/<id>), then the
                    // prepare screen makes the pack from this file and starts the game
                    // The card is this file's, and the title's other cards go: a card of a moved or deleted file stayed first in the list, and the prepare screen
                    // (SoloPrepareActivity.soloGame, the title's first card) made the missing file again, then asked for the file again
                    List<Game> list = Game.load(this);
                    List<Integer> same = GameList.matches(list, id, f.getPath(), Game.key(f.getPath(), id), Game::key);
                    Profile p = Profile.of(id);
                    String packDir = same.isEmpty() ? AppStorage.pack(this, id).getPath() : list.get(same.get(0)).packDir;
                    Game.put(this, new Game(id, p == null ? id : p.name, f.getPath(), packDir), otherFiles(list, id, f.getPath()));
                    soloPrepare = true;
                }
                else if (g != null && dev.peanuts.solo.Solo.on()) g = Game.put(this, g, otherFiles(Game.load(this), id, g.gameDir));   // a one-game app: one card, the picked one
                else if (g == null) err = "This game's pack does not fit " + f.getName() + " (another version of the game, or the pack is missing). Pick the .nup the pack was made from.";
            } catch (IOException e) { err = e.getMessage(); }
            Game fg = g; String fe = err;
            ui.post(() -> { if (!isFinishing()) done(fg, fe); });
        }, "nx-game-file").start();
    }

    /** The title's cards of other files than path (a one-game app keeps the card of the file picked last only) */
    static List<String> otherFiles(List<Game> list, String id, String path) {
        List<String> out = new java.util.ArrayList<>();
        String c = GameList.canon(path);
        for (Game x : list) if (x.titleId.equalsIgnoreCase(id) && !GameList.canon(x.gameDir).equals(c)) out.add(x.gameDir);
        return out;
    }

    private volatile boolean soloPrepare;   // PEANUTS: the picked file needs its pack made (a one-game app): the prepare screen next

    private void done(Game g, String err) {
        if (soloPrepare && err == null) { startActivity(new Intent(this, SoloPrepareActivity.class)); finish(); return; }
        if (g == null && dev.peanuts.solo.Solo.on() && !fromGame()) {   // a one-game app: why, on its own screen (no Peanuts dialog)
            SoloPrepareActivity.message(this, "Cannot use this file", err, true, false); finish(); return;
        }
        if (g == null) {
            new AlertDialog.Builder(this).setTitle("Cannot use this file").setMessage(err)
                    .setPositiveButton("Pick another", (d, w) -> startActivityForResult(PickedNup.pickIntent(), PICK))
                    .setNegativeButton("Cancel", (d, w) -> cancelled()).setCancelable(false).show();
            return;
        }
        if (!fromGame()) { FrontendLaunch.play(this, g); finish(); return; }
        new AlertDialog.Builder(this).setTitle("Game file changed")
                .setMessage("The game will use " + new File(g.gameDir).getName() + " from its next start. Restart the game with it now? Unsaved progress is lost.")
                .setPositiveButton("Restart now", (d, w) -> restart(g))
                .setNegativeButton("Later", (d, w) -> finish()).setCancelable(false).show();
    }

    /** The first run's picker closed with nothing: Home, which offers Add game (no second ask in this open) */
    private void cancelled() {
        if (!fromGame() && dev.peanuts.solo.Solo.on()) SoloPrepareActivity.message(this, "Pick your game file",   // a one-game app: its own screen, not Home
                "The game plays from your own game file (a .nup made from your copy of the game). Pick it to prepare the game.", true, false);
        else if (!fromGame()) startActivity(new Intent(this, MainActivity.class).putExtra("no_pick", true));
        finish();
    }

    /** The running game stopped as its own Stop does (GameLink: play time written, its screen finished, its process ended), then the new start */
    private void restart(Game g) {
        boolean[] over = {false};
        Runnable go = () -> { if (over[0]) return; over[0] = true; endGameProcess(); ui.postDelayed(() -> { FrontendLaunch.play(this, g); finish(); }, 500); };
        Intent i = new Intent(dev.peanuts.ctl.GameLive.ACTION).setPackage(getPackageName()).addFlags(Intent.FLAG_RECEIVER_FOREGROUND).putExtra("do", dev.peanuts.ctl.GameLive.STOP);
        sendOrderedBroadcast(i, null, new BroadcastReceiver() { @Override public void onReceive(Context c, Intent x) { ui.postDelayed(go, 1000); } }, ui, Activity.RESULT_CANCELED, null, null);
        ui.postDelayed(go, dev.peanuts.ctl.GameLive.ANSWER_MS + 1000);   // (no answer: the game's process is ended from here)
    }

    /** The game's process, when it still runs (the app's own processes only) */
    private void endGameProcess() {
        ActivityManager am = (ActivityManager) getSystemService(ACTIVITY_SERVICE);
        if (am == null || am.getRunningAppProcesses() == null) return;
        for (ActivityManager.RunningAppProcessInfo p : am.getRunningAppProcesses())
            if (p.processName != null && p.processName.equals(getPackageName() + ":game")) android.os.Process.killProcess(p.pid);
    }
}
