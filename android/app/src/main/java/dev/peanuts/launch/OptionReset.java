package dev.peanuts.launch;

import android.content.SharedPreferences;

/**
 * Once per release that changes what a game's profile recommends: the player's saved values of the profile options (the launcher's {@code opt_<switch>@<title>}
 * keys) are dropped, so every option reads its recommendation again ({@code Prefs.gameOption}: the saved value, else the profile's {@code recommend} row). A
 * group choice saves every member of the group (on for the picked one, off for the rest), so without this a player who once opened a group would never get a
 * new recommended choice. {@link #EPOCH} is raised for such a release; a fresh install has nothing saved and only stores it. One hook in {@code Prefs.of},
 * run once per process (the launcher's and the game's: whichever starts first after the update does it).
 * <p>
 * Epoch 1 (P3R-Android 0.2.0): the Thor's measured Graphics choices became the defaults (Shadows Low, Textures Lowest, Post effects Reduced, View distance
 * Shortest, Scene resolution 67%), and the Render scale (GSR 2) choices were removed.
 */
public final class OptionReset {
    private OptionReset() {}

    public static final int EPOCH = 2;   // 2: 1.0.0 (TAA upscaling recommended)
    static final String KEY = "option_reset_epoch";
    private static volatile boolean checked;

    public static void once(SharedPreferences p) {
        if (checked) return;
        checked = true;
        if (p.getInt(KEY, 0) >= EPOCH) return;
        SharedPreferences.Editor e = p.edit();
        for (String k : p.getAll().keySet()) if (k.startsWith("opt_")) e.remove(k);
        e.putInt(KEY, EPOCH).commit();
    }
}
