package dev.p3r.touch;

import android.content.Context;
import android.content.SharedPreferences;
import java.util.Map;

/** The player's choices. What the earlier app stored in "touch_controls" counts until something here replaces it. */
final class Saved {
    static final int AUTO = 0, ON = 1, OFF = 2;

    private final SharedPreferences own;
    private final Map<String, ?> old;

    Saved(Context context) {
        own = context.getSharedPreferences("touch", Context.MODE_PRIVATE);
        old = context.getSharedPreferences("touch_controls", Context.MODE_PRIVATE).getAll();
    }

    /** The earlier app kept a game's own value under "key@titleId", which wins over the plain key. */
    private Object before(String key) {
        for (Map.Entry<String, ?> e : old.entrySet()) {
            if (e.getKey().startsWith(key + "@")) return e.getValue();
        }
        return old.get(key);
    }

    int mode() {
        if (own.contains("mode")) return own.getInt("mode", AUTO);
        // the earlier app also had a button that hid the controls for good
        if (Boolean.FALSE.equals(before("shown"))) return OFF;
        return before("mode") instanceof Integer m && m >= AUTO && m <= OFF ? m : AUTO;
    }

    int opacity() {
        if (own.contains("opacity")) return own.getInt("opacity", 70);
        return before("opacity") instanceof Float f ? Math.round(f * 100) : 70;
    }

    int size() {
        if (own.contains("size")) return own.getInt("size", 100);
        return before("scale") instanceof Float f ? Math.round(f * 100) : 100;
    }

    boolean haptics() {
        if (own.contains("haptics")) return own.getBoolean("haptics", true);
        return !Boolean.FALSE.equals(before("haptics"));
    }

    void settings(int mode, int opacity, int size) {
        own.edit().putInt("mode", mode).putInt("opacity", opacity).putInt("size", size).apply();
    }

    /** Fills {@code change} for a screen of this kind ("wide", "square" or "tall"). */
    void layout(String kind, float width, float height, float[] change) {
        String text = own.getString("layout." + kind, null);
        if (text == null) {
            String game = before("layout") instanceof String s ? s : "";
            String all = old.get("layout") instanceof String s ? s : "";
            if (Layouts.carry(game, all, width, height, change)) return;
            text = "";
        }
        Layouts.decode(text, change);
    }

    void layout(String kind, float[] change) {
        own.edit().putString("layout." + kind, Layouts.encode(change)).apply();
    }
}
