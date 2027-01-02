package dev.p3r.guide;

import android.content.Context;
import android.content.SharedPreferences;
import android.system.ErrnoException;
import android.system.Os;

import dev.p3r.Core;
import dev.p3r.Wire;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.List;

/** The guides the player imported (files/guides/&lt;title ID&gt;/name.json with name.title) and what the panel keeps of them. */
final class GuideFiles {
    private final Context context;
    private final String titleId;
    private final File folder;

    GuideFiles(Context c, String titleId) {
        context = c.getApplicationContext();
        this.titleId = titleId;
        folder = new File(context.getFilesDir(), "guides/" + titleId);
    }

    SharedPreferences prefs() {
        return context.getSharedPreferences("peanuts_panel", Context.MODE_PRIVATE);
    }

    /** The second screen's tab: the map, else the guide. */
    boolean mapTab() {
        return "map".equals(prefs().getString("tab_" + titleId, null));
    }

    void mapTab(boolean map) {
        prefs().edit().putString("tab_" + titleId, map ? "map" : "guide").apply();
    }

    float mapZoom() {
        return Math.max(0.1f, prefs().getFloat("map_zoom_" + titleId, 1f));
    }

    void mapZoom(float zoom) {
        prefs().edit().putFloat("map_zoom_" + titleId, zoom).apply();
    }

    /** The guide in use: the chosen one, else the newest; null without one. */
    File current() {
        String chosen = prefs().getString("guide_use_" + titleId, null);
        if (chosen != null) {
            File f = new File(folder, chosen + ".json");
            if (f.isFile()) return f;
        }
        File[] all = folder.listFiles((dir, name) -> name.endsWith(".json"));
        File newest = null;
        for (File f : all == null ? new File[0] : all) {
            if (newest == null || f.lastModified() > newest.lastModified()) newest = f;
        }
        return newest;
    }

    /** Keeps a picked guide and puts it in use; null, or why it cannot be used. */
    String add(byte[] json, String fileName) throws IOException {
        List<String[]> answer = Wire.read(Core.guideImport(new String(json, StandardCharsets.UTF_8), fileName));
        String[] r = answer.get(0);
        if (!r[0].equals("ok")) return r[1];
        String name = r[1].endsWith(".json") ? r[1].substring(0, r[1].length() - 5) : r[1];
        folder.mkdirs();
        File target = new File(folder, name + ".json"), part = new File(folder, name + ".json.tmp");
        try (FileOutputStream out = new FileOutputStream(part)) {
            out.write(json);
        }
        if (!part.renameTo(target)) throw new IOException("it cannot be saved");
        Files.write(new File(folder, name + ".title").toPath(), r[2].getBytes(StandardCharsets.UTF_8));
        prefs().edit().putString("guide_use_" + titleId, name).apply();
        return null;
    }

    /** A guide from before several were kept lay beside the folders: moves it in. */
    void adoptOld() {
        File old = new File(context.getFilesDir(), "guides/" + titleId + ".json");
        if (!old.isFile()) return;
        try {
            if (add(Files.readAllBytes(old.toPath()), old.getName()) == null) old.delete();
        } catch (IOException e) {
            android.util.Log.w("p3rguide", "old guide not moved: " + e);
        }
    }

    /** Turns the host's date finder on; it reads the switch again while it is off. */
    static void followDate() {
        try {
            Os.setenv("DM_PN_GUIDE", "1", true);
        } catch (ErrnoException e) {
            android.util.Log.w("p3rguide", "date finder not turned on: " + e);
        }
    }
}
