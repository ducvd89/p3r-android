package dev.p3r.touch;

/** Where the controls go and how a changed layout is stored; the work is in libp3rapp.so (src/touch). */
final class Layouts {
    static {
        System.loadLibrary("p3rapp");
    }

    static final int COUNT = 16;
    /** x, y, radius or size, shown. */
    static final int ROW = 4;
    static final int ZL = 0, L = 1, ZR = 2, R = 3, MINUS = 4, PLUS = 5, STICK_LEFT = 6, DPAD = 7, STICK_RIGHT = 8, A = 9, L3 = 13, R3 = 14, MENU = 15;
    /** The host takes six floats for each control but the menu. */
    static final int HOST_FLOATS = (COUNT - 1) * 6;

    private Layouts() {}

    static native void arrange(float[] screen, int sizePercent, float[] change, float[] placed);

    static native int host(float[] placed, float width, float height, float[] controls);

    static native String encode(float[] change);

    static native void decode(String text, float[] change);

    static native boolean carry(String own, String all, float width, float height, float[] change);
}
