package dev.p3r;

import android.view.Surface;

/**
 * The host, libnxhost.so (crates/p3r-host/src/java). Loaded only in the game's process: {@link #load} before any other call.
 * It calls back {@code Applets} (keyboard, user picker, controller screen) and {@code PlayActivity.runProgram}.
 */
public final class Host {
    private static boolean loaded;

    private Host() {}

    /** Loads the host. Throws IllegalStateException with a sentence for the player when it cannot run the game. */
    public static synchronized void load() {
        if (loaded) return;
        try {
            System.loadLibrary("nxhost");
        } catch (UnsatisfiedLinkError e) {
            throw new IllegalStateException("The game cannot be loaded: " + e.getMessage());
        }
        loaded = true;
    }

    /** Sends the output to logPath, sets env (KEY=VALUE) and runs the host with args on a thread of its own. 0 = started. */
    public static native int start(String[] args, String[] env, String logPath, String cwd);

    /** A launcher line in the host's log. */
    public static native void note(String line);

    /** The game screen's surface, null when it goes. */
    public static native void setSurface(Surface surface);

    /** A gamepad connected: its player 0..7, -1 when every player is taken. */
    public static native int deviceAdded(int device, String name, boolean labelled);

    public static native void deviceRemoved(int device);

    /** One controller's own setup: its button map (as DM_PAD_MAP, "" for the default), each stick's dead zone (< 0: the default) and range (<= 0: 1). */
    public static native void deviceSetup(int device, String map, float deadzoneLeft, float deadzoneRight, float rangeLeft, float rangeRight);

    /** A gamepad / D-pad key; true when it is a pad button (the event is consumed). */
    public static native boolean key(int device, int keyCode, boolean down);

    /** One joystick MotionEvent: the axes the device has (MotionEvent.AXIS_*) and their values. True when any is used. */
    public static native boolean axes(int device, int[] axes, float[] values);

    /** One pointer: MotionEvent.getActionMasked(), the pointer ID, the position and the contact's size (getTouchMajor, 0: none) divided by the view's size. */
    public static native void touch2(int action, int pointer, float x, float y, float size);

    /** How the on-screen buttons and D-pad feel: two at once and D-pad diagonals in % (0-100), D-pad slide, the method (0 finger point, 1 contact area, 2 both),
     *  the contact size in % (50-300). */
    public static native void touchTune(int pair, int diagonal, boolean dpadSlide, int method, int contact);

    /** The view's size in pixels and the game picture's rectangle in it, normalized. */
    public static native void touchLayout(float viewW, float viewH, float picX, float picY, float picW, float picH);

    public static native void touchControlsEnable(boolean on);

    /** The on-screen controls' layout, six floats per control: kind (0 button, 1 stick, 2 D-pad), buttons (DM_BTN_* bits), stick (0 left, 1 right), x, y
     *  (normalized to the view), r (in units of the view's height). Returns the number the host kept. */
    public static native int touchControlsSet(float[] controls);

    /** What each control holds now (DM_BTN_* bits) and the sticks (lx, ly, rx, ry; -1..1, y up). */
    public static native void touchControlsState(long[] pressed, float[] stick);

    /** One sample of a gamepad's own accelerometer (m/s², specific force) and gyroscope (rad/s). */
    public static native boolean padMotion(int device, float ax, float ay, float az, float gx, float gy, float gz);

    public static native boolean motionStart();

    public static native void motionStop();

    /** Display.getRotation(). */
    public static native void motionRotation(int rotation);

    /** 0 onPause, 1 onStop, 2 onStart, 3 onResume, 4 pause (the game suspended while its screen shows), 5 continue. */
    public static native void lifecycle(int event);

    /** Whether the game is paused (4 until 5): 1 or 0. */
    public static native int paused();

    public static native void audioInterrupt(boolean on);

    public static native void audioRouteChanged();

    /** out[0] game frames a second, out[1] images presented a second, out[2] the game's frame time in ms, out[3] frame generation (0 off, 1 generating,
     *  2 on and not generating, -1 unavailable), out[4] images per game frame, out[5] GPU ms a game frame (-1: none). False when nothing was presented for 2.5 s. */
    public static native boolean fps(float[] out);

    /** The overlay's block drawn into the game's images: slot 0 top left, 1 top right; px a direct buffer with an ARGB_8888 bitmap's pixels (stride bytes a row),
     *  null to empty the slot. False: the present does not draw it, the app's views show it. */
    public static native boolean overlaySet(int slot, java.nio.ByteBuffer px, int w, int h, int stride);

    /** 1 = the present has drawn the overlay, 0 = not yet, -1 = it does not draw it. */
    public static native int overlayState();

    /** The active display's buffer-queue lead in nanoseconds; 0 = unavailable. */
    public static native void presentationDeadlineSet(long deadlineNanos);

    /** Frame generation's settings: on, images per game frame 2..4, target rate (0 = fixed), flow scale % (0 = auto). */
    public static native void frameGenSet(boolean on, int multiplier, int targetRate, int flowPct);

    /** "<state> <reason>": state 0 off, 1 generating, 2 on and not generating, -1 unavailable. */
    public static native String frameGenStatus();

    /** Whether frame generation is asked for, also while it warms up: 0 or 1. */
    public static native int frameGenEnabled();

    /** Where the letterboxed picture sits in the window's free space: 0 = left / top, 0.5 = centred, 1 = right / bottom. */
    public static native void picturePlace(float x, float y);

    /** The frame rate cap while the game runs: 0 = the game's own. */
    public static native void fpsCapSet(int fps);

    /** "<cap> <rates> <game fps> <limit held> 0": the cap in effect, a bit per cap this game can hold (15, 20, 30, 40, 45, 60), the game's frame rate now and
     *  the rate the frame limit holds (0 = none). */
    public static native String fpsCapStatus();

    /** The Vulkan facts ("key=value" lines) of the driver that env selects. Sets env as {@link #start} will, so call it before start. */
    public static native String readiness(String[] env);

    /** The player a gamepad drives (0..7), -1 when it has none. */
    public static native int devicePlayer(int device);

    /** What a gamepad's key means on the app's own screens, a {@link PadKeys} value: it confirms when it presses A in the game. */
    public static native int keyMeaning(int device, int code);

    /** The gamepad becomes player 1. Returns 0, or -1 when every player is taken. */
    public static native int deviceFirst(int device, String name);

    /** The controller screen's state as UTF-8: "closed", or "open" and a line per player. */
    public static native byte[] ctrlState();

    /** The controller screen's buttons: 0 cancel, 1 OK, 2 the on-screen controls join as player 1. */
    public static native void ctrlButton(int what);

    /** The listener's onRumble(player, intensity, sharpness) gets every change of a player's vibration; set once. */
    public static native boolean setRumbleListener(Object listener);

    /** Whether a player has a vibrator: that player's vibration is sent only while it has one. */
    public static native void rumbleRoute(int player, boolean on);

    /** Places the replay thread on the fastest cores and the game's threads off the small ones; the number placed, -1 when the phone reports no clocks. */
    public static native int pinThreads(boolean separateMain);

    /** Gives the threads of {@link #pinThreads} every core again. */
    public static native int unpinThreads();

    /** The frame limit while the game runs; 0 = none. */
    public static native void fpsLimitSet(int fps);

    /** "<percent> <causes>" once many of the game's draws were skipped for causes of the GPU driver, else "". */
    public static native String skipStatus();

    /** Startup shader progress: the total in the high half, what is done in the low one. */
    public static native long prewarmProgress();

    /** With the start's warnings and logos left out: 0 until the title or its movie shows, then 1. -1: they are shown. */
    public static native int title();

    public static native void prewarmSkip();

    /** Pipelines still being made while draws are skipped for them; 0 = none. */
    public static native int warmStatus();

    /** What the second screen reads, as "key=value" lines. */
    public static native String snapshot();
}
