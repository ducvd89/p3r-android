package dev.peanuts.guide;

import android.content.ComponentName;
import android.content.Context;
import android.content.ServiceConnection;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.RemoteException;
import android.util.Log;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.function.Consumer;

/**
 * The enemy table of the battle guide ({@link BattleGuide}): the pack's enemies.tsv, made on the phone from the player's own game file by the game's profile
 * tool (dm/games/&lt;title ID&gt;/enemy_table.py, run by the packer: PackService MSG_ENEMY_TABLE). Nothing of the game is in the app. Rows: id, level, max HP,
 * name, ten affinity letters (Slash, Strike, Pierce, Fire, Ice, Elec, Wind, Almighty, Light, Dark; - neutral, W weak, R resist, N null, P repel, D drain).
 * Runs in the game's process: GameActivity tells it the pack and the game file ({@link #where}).
 */
public final class EnemyTable {
    private EnemyTable() {}
    static final String TAG = "nxenemy";
    public static final String KEY_TITLE = "title", KEY_PACK = "pack", KEY_GAME = "game", KEY_LANG = "lang", KEY_CODE = "code", KEY_LINE = "line";
    public static final int MSG_ENEMY_TABLE = 11, MSG_ENEMY_TABLE_DONE = 12;   // PackService's numbers
    /** The languages the game's name tables come in (enemy_table.py LANGS); others read English */
    private static final String[] LANGS = {"en", "de", "es", "fr", "it", "pl", "pt", "ru", "tr", "ko"};
    public static final String[] ELEMENTS = {"Slash", "Strike", "Pierce", "Fire", "Ice", "Elec", "Wind", "Almighty", "Light", "Dark"};

    public static final class Enemy {
        public final int id, level, hp; public final String name, affinity;
        Enemy(int id, int level, int hp, String name, String affinity) { this.id = id; this.level = level; this.hp = hp; this.name = name; this.affinity = affinity; }
        public char at(int element) { return element < affinity.length() ? affinity.charAt(element) : '-'; }
    }

    private static volatile File pack; private static volatile String game, title;

    /** GameActivity at the game's start: its pack folder, its game file and title ID */
    public static void where(File packDir, String gameFile, String titleId) { pack = packDir; game = gameFile; title = titleId; }

    static File file() { File p = pack; return p == null ? null : new File(p, "enemies.tsv"); }
    static boolean known() { return pack != null && title != null; }

    /** The table, sorted by level then name; empty when there is none yet */
    static List<Enemy> read() {
        File f = file(); List<Enemy> out = new ArrayList<>();
        if (f == null || !f.isFile()) return out;
        try (BufferedReader r = new BufferedReader(new InputStreamReader(new FileInputStream(f), StandardCharsets.UTF_8))) {
            for (String line; (line = r.readLine()) != null; ) {
                if (line.isEmpty() || line.charAt(0) == '#') continue;
                String[] c = line.split("\t", -1);
                if (c.length < 5) continue;
                try { out.add(new Enemy(Integer.parseInt(c[0]), Integer.parseInt(c[1]), Integer.parseInt(c[2]), c[3], c[4])); } catch (NumberFormatException ignored) { }
            }
        } catch (IOException e) { Log.w(TAG, "read " + f + ": " + e); }
        Collections.sort(out, (a, b) -> a.level != b.level ? Integer.compare(a.level, b.level) : a.name.compareToIgnoreCase(b.name));
        return out;
    }

    static String lang() {
        String l = Locale.getDefault().getLanguage();
        for (String s : LANGS) if (s.equals(l)) return s;
        return "en";
    }

    /** Asks the packer to make the table (once per ask); done gets null when it was made, else why not. Called on the main thread */
    static void build(Context c, Consumer<String> done) {
        File p = pack; String g = game, t = title;
        if (p == null || t == null || g == null || g.isEmpty()) { done.accept("The game file is not known in this run."); return; }
        Context app = c.getApplicationContext();
        Handler main = new Handler(Looper.getMainLooper());
        ServiceConnection[] conn = new ServiceConnection[1];
        conn[0] = new ServiceConnection() {
            @Override public void onServiceConnected(ComponentName n, IBinder b) {
                Messenger reply = new Messenger(new Handler(Looper.getMainLooper(), m -> {
                    if (m.what != MSG_ENEMY_TABLE_DONE) return false;
                    int code = m.getData().getInt(KEY_CODE, -1); String line = m.getData().getString(KEY_LINE, "");
                    Log.i(TAG, t + ": " + line + " (code " + code + ")");
                    try { app.unbindService(conn[0]); } catch (RuntimeException ignored) { }
                    done.accept(code == 0 ? null : code == 2 ? "The packer is busy: " + line + ". Try again in a moment." : line.isEmpty() ? "The table was not made (code " + code + ")." : line);
                    return true;
                }));
                Message m = Message.obtain(null, MSG_ENEMY_TABLE);
                Bundle d = new Bundle();
                d.putString(KEY_TITLE, t); d.putString(KEY_PACK, p.getPath()); d.putString(KEY_GAME, g); d.putString(KEY_LANG, lang());
                m.setData(d); m.replyTo = reply;
                try { new Messenger(b).send(m); } catch (RemoteException e) { main.post(() -> done.accept("The packer is gone: " + e.getMessage())); }
            }
            @Override public void onServiceDisconnected(ComponentName n) { }
        };
        boolean bound = false;
        try { bound = app.bindService(dev.peanuts.build.LiveShaders.packBindIntent(app), conn[0], Context.BIND_AUTO_CREATE); } catch (ClassNotFoundException | RuntimeException e) { Log.w(TAG, "bind: " + e); }
        if (!bound) done.accept("The packer cannot be reached.");
    }
}
