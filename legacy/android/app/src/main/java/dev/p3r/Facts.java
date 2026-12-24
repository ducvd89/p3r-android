package dev.p3r;

import android.content.Context;
import android.hardware.display.DisplayManager;
import android.view.Display;
import android.view.DisplayCutout;
import android.util.Log;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Locale;

/** What Core is told about this run and this phone: one record a name (crates/p3r-app facts.rs). */
final class Facts {
    private final StringBuilder text = new StringBuilder();

    Facts add(String name, Object... values) {
        Object[] all = new Object[values.length + 1];
        all[0] = name;
        System.arraycopy(values, 0, all, 1, values.length);
        text.append(Wire.record(all)).append('\n');
        return this;
    }

    @Override
    public String toString() {
        return text.toString();
    }

    /** The screen the game shows on; the first one when the page is on none. */
    Facts screen(Context c, Display d) {
        if (d == null) d = c.getSystemService(DisplayManager.class).getDisplay(Display.DEFAULT_DISPLAY);
        if (d == null) return this;
        Display.Mode m = d.getMode();
        DisplayCutout cut = d.getCutout();
        // a camera is at one end of the screen; which side that is now depends on how the phone is held
        if (cut != null) add("cutout", Math.max(Math.max(cut.getSafeInsetLeft(), cut.getSafeInsetRight()),
                Math.max(cut.getSafeInsetTop(), cut.getSafeInsetBottom())));
        return add("screen", m.getPhysicalWidth(), m.getPhysicalHeight());
    }

    /** What the launch plan and the menu both use. */
    Facts phone(Context c, GameCard card) {
        add("phone_language", Locale.getDefault().toLanguageTag());
        add("game_languages", 0);
        add("build_tag", "p3r " + AppInfo.VERSION + " (" + AppInfo.COMMIT + ")");
        add("build_commit", AppInfo.COMMIT);
        add("version", AppInfo.VERSION);
        add("lsfg_build", AppInfo.FRAME_GEN);
        String dll = FrameGenFiles.dll(c);
        if (dll != null) add("lsfg_dll", dll);
        String model = FrameGenFiles.model(c);
        if (model != null) add("bf_model", model);
        for (String[] d : Drivers.list(c)) add("driver", (Object[]) d);
        if (card != null) add("fixups", fixupsHeader(new File(card.pack, "main.fixups.tsv")));
        String[] guides = Core.guideList(Folders.guides(c).getPath());
        add("guide_installed", guides != null && guides.length > 0);
        if (guides != null) {
            for (String row : guides) {
                for (String[] g : Wire.read(row)) {
                    add("guide", g[0], g.length > 1 ? g[1] : g[0]);
                    if (g.length > 2 && g[2].equals("1")) add("guide_newest", g[0]);
                }
            }
        }
        return this;
    }

    private static String fixupsHeader(File f) {
        StringBuilder out = new StringBuilder();
        try (BufferedReader in = Files.newBufferedReader(f.toPath(), StandardCharsets.UTF_8)) {
            for (String line; (line = in.readLine()) != null && line.startsWith("#"); ) out.append(line).append('\n');
        } catch (IOException e) {
            Log.i("p3r", "no fixups: " + e.getMessage());
        }
        return out.toString();
    }

    static String text(File f) {
        try {
            return f.isFile() && f.length() < 1 << 20 ? new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8) : "";
        } catch (IOException e) {
            Log.w("p3r", f + ": " + e);
            return "";
        }
    }
}
