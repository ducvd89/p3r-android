package dev.p3r;

import android.view.KeyEvent;

/**
 * Which pad buttons confirm and go back on the app's own screens: always those that press A and B in the game, so that no screen has a
 * rule of its own. While the game runs its engine says so ({@link Controllers#meaning}); before that, the saved settings.
 */
final class PadKeys {
    static final int NONE = 0, CONFIRM = 1, BACK = 2;
    static final int FIRST = KeyEvent.KEYCODE_BUTTON_A, LAST = KeyEvent.KEYCODE_BUTTON_SELECT;

    private PadKeys() {}

    /** One entry a pad button from FIRST to LAST, as the saved button layouts say. */
    static int[] saved(Controllers controllers, Settings settings) {
        Facts f = new Facts();
        controllers.facts(f);
        int[] table = new int[LAST - FIRST + 1];
        String[] keys = Core.confirmBack(settings.stored(), f.toString()).split("\t");
        table[Integer.parseInt(keys[0]) - FIRST] = CONFIRM;
        table[Integer.parseInt(keys[1]) - FIRST] = BACK;
        return table;
    }

    static int of(int[] table, int code) {
        return table != null && code >= FIRST && code <= LAST ? table[code - FIRST] : NONE;
    }

    /** Whether Android would give the button a meaning of its own (B is Back to it). */
    static boolean face(int code) {
        return code == KeyEvent.KEYCODE_BUTTON_A || code == KeyEvent.KEYCODE_BUTTON_B;
    }

    /** The same event as a press on what has the focus. */
    static KeyEvent press(KeyEvent e) {
        return new KeyEvent(e.getDownTime(), e.getEventTime(), e.getAction(), KeyEvent.KEYCODE_DPAD_CENTER, e.getRepeatCount());
    }
}
