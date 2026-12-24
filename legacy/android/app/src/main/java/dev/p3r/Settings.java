package dev.p3r;

import android.content.Context;
import android.content.SharedPreferences;

import java.util.List;
import java.util.Map;

/** The player's stored choices, in the files and keys earlier versions used; the logic that reads them is in Core. */
final class Settings {
    static final String LAUNCHER = "launcher", APP = "peanuts", PANEL = "peanuts_panel", CONTROLLERS = "controllers";
    private static final String[] FILES = {LAUNCHER, APP, PANEL, CONTROLLERS};

    private final Context context;

    Settings(Context c) {
        context = c.getApplicationContext();
    }

    /** The game process and the launcher both write these files, so each read looks at the disk. */
    @SuppressWarnings("deprecation")
    SharedPreferences file(String name) {
        return context.getSharedPreferences(name, Context.MODE_MULTI_PROCESS);
    }

    static String titleKey(String key) {
        return key + "@" + AppInfo.TITLE_ID;
    }

    /** Old stored choices brought up to date; before anything reads them. */
    void upgrade() {
        apply(Wire.read(Core.upgrades(stored())), 0);
    }

    /** Every stored value, one record each: file, key, type, value. */
    String stored() {
        StringBuilder out = new StringBuilder();
        for (String name : FILES) {
            for (Map.Entry<String, ?> e : file(name).getAll().entrySet()) {
                Object v = e.getValue();
                String type = v instanceof Boolean ? "b" : v instanceof Integer ? "i" : v instanceof Long ? "l"
                        : v instanceof Float ? "f" : v instanceof String ? "s" : null;
                if (type != null) out.append(Wire.record(name, e.getKey(), type, v)).append('\n');
            }
        }
        return out.toString();
    }

    /** Writes change records; from is the index of the file name in each (1 after a "W" tag). */
    void apply(List<String[]> changes, int from) {
        for (String[] r : changes) change(r, from);
    }

    void change(String[] r, int from) {
        if (r.length < from + 2) return;
        SharedPreferences.Editor edit = file(r[from]).edit();
        String key = r[from + 1];
        if (r.length < from + 4) {
            edit.remove(key);
        } else {
            String type = r[from + 2], value = r[from + 3];
            try {
                switch (type) {
                    case "b": edit.putBoolean(key, value.equals("1") || value.equals("true")); break;
                    case "i": edit.putInt(key, Integer.parseInt(value)); break;
                    case "l": edit.putLong(key, Long.parseLong(value)); break;
                    case "f": edit.putFloat(key, Float.parseFloat(value)); break;
                    case "s": edit.putString(key, value); break;
                    default: return;
                }
            } catch (NumberFormatException e) {
                return;
            }
        }
        edit.commit();
    }
}
