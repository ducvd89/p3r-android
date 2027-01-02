package dev.p3r.guide;

/** The second screen's decisions, in Rust (crates/p3r-app/src/second.rs). */
final class Logic {
    static {
        System.loadLibrary("p3rapp");
    }

    static final int STARTING = 0, MENU = 1, GAME = 2;
    static final int COVER_START = 1, COVER_FADE = 2;

    private Logic() {}

    /** The new state's line, then: mode, cover, battle page up, day change from, to. */
    static native String step(String state, String snapshot, long now, boolean framed, boolean starting, boolean coverRunning, boolean enemiesUp);

    /** The days a change turns over, one a line: "M/D", weekday, moon phase. */
    static native String days(String from, String to);

    /** A "MM-DD" as "M/D", weekday. */
    static native String banner(String day);

    static native String note(String shown, String today, boolean following, String title);

    /** The start card's small heading, its waiting line and the two lines of the name. */
    static native String cardWords(int mode, int hour);

    /** The folder of the enemies' names in the language the game runs in. */
    static native String nameLanguage();

    static native String titleId();

    /** What the map draws at a place (the host's map_ lines), from the map's folder in the pack: records, a line each. */
    static native String map(String folder, String place);

    /** The panels over the game in a view of this size: right, top, width, greatest height for the day, then right, bottom, width, greatest height. */
    static native String panels(int width, int height, float density);

    /** The value of a "key=value" line of the host's snapshot, null without it. */
    static String value(String snapshot, String key) {
        for (int from = 0; from < snapshot.length(); ) {
            int end = snapshot.indexOf('\n', from);
            if (end < 0) end = snapshot.length();
            if (snapshot.startsWith(key, from) && from + key.length() < end && snapshot.charAt(from + key.length()) == '=') {
                return snapshot.substring(from + key.length() + 1, end);
            }
            from = end + 1;
        }
        return null;
    }
}
