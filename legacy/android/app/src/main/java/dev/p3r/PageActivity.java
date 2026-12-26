package dev.p3r;

import android.app.Activity;
import android.os.Bundle;
import android.view.KeyEvent;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import java.text.DateFormatSymbols;
import java.util.List;
import java.util.Locale;

/** A screen of the app's own beside the game: pages of text and buttons that the pad works like the side menu. */
abstract class PageActivity extends Activity {
    static final String SAVE = "save", KEYS = "keys";
    /** Of the PC version, and here too. */
    static final int SLOTS = 15;

    /** The folder with the game's saves. */
    String save;
    /** What the pad's buttons mean, as the running game said. */
    private int[] keys;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        save = getIntent().getStringExtra(SAVE);
        keys = getIntent().getIntArrayExtra(KEYS);
    }

    /** The side menu's buttons: the one that confirms there confirms here. Left to Android, B is always back. */
    @Override
    public boolean dispatchKeyEvent(KeyEvent e) {
        int code = e.getKeyCode();
        int meaning = PadKeys.of(keys, code);
        if (meaning == PadKeys.CONFIRM) return super.dispatchKeyEvent(PadKeys.press(e));
        if (meaning == PadKeys.NONE) return PadKeys.face(code) || super.dispatchKeyEvent(e);
        if (e.getAction() == KeyEvent.ACTION_DOWN && e.getRepeatCount() == 0) onBackPressed();
        return true;
    }

    /** Label, action, label, action… */
    void list(String heading, String text, List<Object> buttons) {
        list(heading, text, null, buttons);
    }

    /** picture: between the text and the buttons, or null. */
    void list(String heading, String text, View picture, List<Object> buttons) {
        LinearLayout page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        int side = Look.dp(this, 48);
        page.setPadding(side, Look.dp(this, 28), side, Look.dp(this, 28));
        page.addView(label(heading, 28, Look.TEXT));
        page.addView(label(text, 17, Look.SOFT));
        if (picture != null) page.addView(picture);
        View first = null;
        for (int i = 0; i + 1 < buttons.size(); i += 2) {
            LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(-1, -2);
            p.topMargin = Look.dp(this, 10);
            View b = Look.button(this, (String) buttons.get(i), (Runnable) buttons.get(i + 1));
            if (first == null) first = b;
            page.addView(b, p);
        }
        TextView hint = label("A: choose   B: back", 14, Look.DIM);
        hint.setPadding(0, Look.dp(this, 14), 0, 0);
        page.addView(hint);
        ScrollView scroll = new ScrollView(this);
        scroll.setBackgroundColor(Look.BG);
        scroll.addView(page);
        setContentView(scroll);
        if (first != null) first.requestFocus();
    }

    TextView label(String text, int size, int colour) {
        TextView t = new TextView(this);
        t.setText(text);
        t.setTextSize(size);
        t.setTextColor(colour);
        t.setPadding(0, 0, 0, Look.dp(this, 12));
        return t;
    }

    /** A line of Core.pcList: name ok slot month day level. */
    static String describe(String[] r) {
        int month = Integer.parseInt(r[3]);
        String[] months = new DateFormatSymbols(Locale.ENGLISH).getMonths();
        return (month >= 1 && month <= 12 ? months[month - 1] : "?") + " " + r[4] + ", level " + r[5];
    }

    /** What each slot of a folder holds, by its number; null: empty. ending: of the files' names. */
    static String[] slots(String dir, String ending) {
        String[] out = new String[SLOTS + 1];
        for (String[] r : Wire.read(Core.pcList(dir))) {
            for (int i = 1; i <= SLOTS; i++) {
                if (r[0].equals(slotName(i) + ending)) out[i] = r.length >= 6 && r[1].equals("ok") ? describe(r) : "a save that cannot be read";
            }
        }
        return out;
    }

    static String slotName(int slot) {
        return String.format(Locale.ROOT, "SaveData%03d", slot);
    }

    String root() {
        return Folders.root(this).getPath();
    }
}
