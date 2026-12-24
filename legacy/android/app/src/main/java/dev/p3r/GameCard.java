package dev.p3r;

import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.UriPermission;
import android.database.Cursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.Locale;

/**
 * The player's game: the game file and the pack folder. A file picked in Android's picker has no path the app may open, so it gets a
 * stand-in path, picked/&lt;key of its address&gt;/&lt;name&gt;, and is read through a descriptor.
 */
final class GameCard {
    private static final String LIST = "games", PICKED = "picked", EXTENSION = ".nup";

    final File game, pack;

    GameCard(File game, File pack) {
        this.game = game;
        this.pack = pack;
    }

    /** The game file, open. fd is -1 for a file read by its path. */
    static final class Opened implements AutoCloseable {
        /** What the Core natives take as the name: the path when fd is -1. */
        final String name;
        /** What the game is given: the path, or fd:&lt;n&gt;/&lt;name&gt;. */
        final String spec;
        final int fd;
        private final ParcelFileDescriptor descriptor;

        private Opened(String name, String spec, int fd, ParcelFileDescriptor descriptor) {
            this.name = name;
            this.spec = spec;
            this.fd = fd;
            this.descriptor = descriptor;
        }

        /** Keeps the descriptor for the life of the process (the game reads through it). */
        void detach() {
            if (descriptor != null) descriptor.detachFd();
        }

        @Override
        public void close() {
            try {
                if (descriptor != null) descriptor.close();
            } catch (IOException e) {
                Log.w("p3r", "close: " + e);
            }
        }
    }

    /** The stored game, or null when none was ever picked. */
    static GameCard load(Context c) {
        try {
            JSONArray list = new JSONArray(prefs(c, LIST).getString("list", "[]"));
            GameCard best = null;
            long used = -1;
            for (int i = 0; i < list.length(); i++) {
                JSONObject o = list.getJSONObject(i);
                if (!o.optString("title_id").equalsIgnoreCase(AppInfo.TITLE_ID) || o.optString("game").isEmpty()) continue;
                if (o.optLong("used") <= used) continue;
                used = o.optLong("used");
                String pack = o.optString("pack");
                best = new GameCard(new File(o.getString("game")), pack.isEmpty() ? Folders.defaultPack(c) : new File(pack));
            }
            if (best != null) return best.withUsablePack(c);
        } catch (JSONException e) {
            Log.w("p3r", "game list: " + e);
        }
        return fromGamesFolder(c);
    }

    /** A file an earlier version's setup left in the app's own games folder. */
    private static GameCard fromGamesFolder(Context c) {
        File[] in = new File(Folders.root(c), "games").listFiles((d, n) -> n.endsWith(EXTENSION));
        return in == null || in.length == 0 ? null : new GameCard(in[0], Folders.defaultPack(c));
    }

    private GameCard withUsablePack(Context c) {
        File at = pack;
        while (at != null && !at.exists()) at = at.getParentFile();
        return at != null && at.canWrite() ? this : new GameCard(game, Folders.defaultPack(c));
    }

    /** Stores the card, and gives back the permission of the file it replaces. */
    void save(Context c) {
        GameCard old = load(c);
        try {
            JSONObject o = new JSONObject().put("title_id", AppInfo.TITLE_ID).put("name", AppInfo.name(c)).put("game", game.getPath())
                    .put("pack", pack.getPath()).put("used", System.currentTimeMillis());
            prefs(c, LIST).edit().putString("list", new JSONArray().put(o).toString()).commit();
        } catch (JSONException e) {
            Log.w("p3r", "game list: " + e);
            return;
        }
        if (old != null && !old.game.equals(game)) forget(c, old.game, address(c, game));
    }

    private static String address(Context c, File file) {
        String key = keyOf(c, file);
        return key == null ? null : prefs(c, PICKED).getString(key, null);
    }

    /**
     * The card for a picked document; the read permission is kept. IOException carries a sentence for the player.
     * The card is not stored yet.
     */
    static GameCard picked(Context c, Uri uri) throws IOException {
        ContentResolver resolver = c.getContentResolver();
        String name = displayName(resolver, uri);
        if (name == null || name.contains("/") || name.startsWith(".")) throw new IOException("That file has no usable name. Pick it from the phone's storage.");
        if (!name.endsWith(EXTENSION)) {
            throw new IOException(name.toLowerCase(Locale.ROOT).endsWith(EXTENSION)
                    ? name + ": rename it so that its name ends in \".nup\" (lower case), then pick it again." : name + " is not a .nup file.");
        }
        if (name.contains(EXTENSION + ":")) throw new IOException("Rename " + name + ": it has \".nup:\" inside its name.");
        try {
            resolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
        } catch (SecurityException e) {
            throw new IOException("The app cannot keep reading " + name + " from there after a restart. Put it on the phone's storage or an SD card and pick it there.");
        }
        String key = key(uri.toString());
        File stand = new File(Folders.root(c), PICKED + "/" + key + "/" + name);
        Folders.made(stand.getParentFile());
        GameCard old = load(c);
        prefs(c, PICKED).edit().putString(key, uri.toString()).commit();
        GameCard card = new GameCard(stand, old != null ? old.pack : Folders.defaultPack(c));
        try (Opened ignored = card.open(c)) {
            return card;
        }
    }

    private static void forget(Context c, File file, String kept) {
        String key = keyOf(c, file);
        if (key == null) return;
        String old = prefs(c, PICKED).getString(key, null);
        if (old == null || old.equals(kept)) return;
        prefs(c, PICKED).edit().remove(key).commit();
        try {
            c.getContentResolver().releasePersistableUriPermission(Uri.parse(old), Intent.FLAG_GRANT_READ_URI_PERMISSION);
        } catch (SecurityException e) {
            Log.w("p3r", "permission: " + e);
        }
    }

    Opened open(Context c) throws IOException {
        String key = keyOf(c, game);
        String address = key == null ? null : prefs(c, PICKED).getString(key, null);
        if (address == null) {
            if (!game.isFile() || !game.canRead()) throw new FileNotFoundException(gone());
            return new Opened(game.getPath(), game.getPath(), -1, null);
        }
        ParcelFileDescriptor p;
        try {
            p = c.getContentResolver().openFileDescriptor(Uri.parse(address), "r");
        } catch (FileNotFoundException | SecurityException e) {
            throw new FileNotFoundException(gone());
        }
        if (p == null) throw new FileNotFoundException(gone());
        try {
            if (!OsConstants.S_ISREG(Os.fstat(p.getFileDescriptor()).st_mode)) {
                p.close();
                throw new IOException(game.getName() + " is streamed by the app it is in. Put it on the phone's storage or an SD card and pick it there.");
            }
        } catch (ErrnoException e) {
            p.close();
            throw new IOException(gone());
        }
        return new Opened(game.getName(), "fd:" + p.getFd() + "/" + game.getName(), p.getFd(), p);
    }

    private String gone() {
        return "The app can no longer open " + game.getName() + ". It may have been moved, renamed or deleted. Pick it again.";
    }

    /** Whether the game file can be opened now. */
    boolean present(Context c) {
        try (Opened ignored = open(c)) {
            return true;
        } catch (IOException e) {
            return false;
        }
    }

    /** Whether the player's permission for a picked file is still held. */
    boolean granted(Context c) {
        String key = keyOf(c, game);
        String address = key == null ? null : prefs(c, PICKED).getString(key, null);
        if (address == null) return true;
        for (UriPermission p : c.getContentResolver().getPersistedUriPermissions()) {
            if (p.isReadPermission() && p.getUri().toString().equals(address)) return true;
        }
        return false;
    }

    private static String keyOf(Context c, File file) {
        File dir = file.getParentFile();
        boolean picked = dir != null && new File(Folders.root(c), PICKED).equals(dir.getParentFile()) && dir.getName().matches("[0-9a-f]{16}");
        return picked ? dir.getName() : null;
    }

    /** The first 16 hex digits of the address's SHA-256, as earlier versions named the stand-in folders. */
    static String key(String address) {
        try {
            byte[] h = MessageDigest.getInstance("SHA-256").digest(address.getBytes(StandardCharsets.UTF_8));
            StringBuilder s = new StringBuilder();
            for (int i = 0; i < 8; i++) s.append(String.format(Locale.ROOT, "%02x", h[i] & 0xff));
            return s.toString();
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    private static String displayName(ContentResolver resolver, Uri uri) {
        if ("file".equals(uri.getScheme())) return new File(uri.getPath()).getName();
        try (Cursor c = resolver.query(uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            return c != null && c.moveToFirst() ? c.getString(0) : null;
        } catch (RuntimeException e) {
            return null;
        }
    }

    /** As the Settings class: the game process and the launcher share these files. */
    @SuppressWarnings("deprecation")
    private static SharedPreferences prefs(Context c, String name) {
        return c.getSharedPreferences(name, Context.MODE_MULTI_PROCESS);
    }
}
