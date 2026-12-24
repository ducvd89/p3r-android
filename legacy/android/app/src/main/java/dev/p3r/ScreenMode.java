package dev.p3r;

import android.app.Activity;
import android.content.pm.ActivityInfo;
import android.hardware.display.DisplayManager;
import android.os.Handler;
import android.view.Display;
import android.view.InputDevice;
import android.view.SurfaceHolder;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;

import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.List;

import dev.p3r.guide.Stage;

/** The game window: immersive, its orientation, the display it is on, and the handheld's other screen for the guide. */
final class ScreenMode implements DisplayManager.DisplayListener {
    private static final long SETTLE_MS = 700;
    private static final int TV_LINES = 1080, TYPE_INTERNAL = 1, TYPE_EXTERNAL = 2;
    private static final double LARGEST_CLIP_ON_INCHES = 9;

    private final Activity game;
    private final Settings settings;
    private final Handler main;
    private final DisplayManager displays;
    private final Stage stage;
    private int stageDisplay = Display.INVALID_DISPLAY;
    private boolean away, hidden, started;

    ScreenMode(Activity game, Settings settings, Handler main) {
        this.game = game;
        this.settings = settings;
        this.main = main;
        displays = game.getSystemService(DisplayManager.class);
        stage = new Stage(game);
    }

    void window() {
        Window w = game.getWindow();
        w.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        w.setDecorFitsSystemWindows(false);
        WindowManager.LayoutParams p = w.getAttributes();
        p.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
        p.preferMinimalPostProcessing = true;
        w.setAttributes(p);
        orientation();
    }

    /** The system bars hide again each time the window has the focus. */
    void focused() {
        Window w = game.getWindow();
        WindowInsetsController c = w.getInsetsController();
        if (c != null) {
            c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            c.hide(WindowInsets.Type.systemBars());
        }
        w.getDecorView().requestUnbufferedDispatch(InputDevice.SOURCE_CLASS_JOYSTICK);
    }

    /** Landscape on a phone-sized screen; a large screen would only get black bars from a forced turn. */
    private void orientation() {
        int choice = settings.file(Settings.LAUNCHER).getInt("rotation", 0);
        boolean large = game.getResources().getConfiguration().smallestScreenWidthDp >= 600 || displayId() != Display.DEFAULT_DISPLAY;
        int want = large || choice == 3 ? ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
                : choice == 1 ? ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
                : choice == 2 ? ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE : ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE;
        game.setRequestedOrientation(want);
    }

    /** A TV gets a picture of at most 1080 lines, which its hardware scales up. */
    void surface(SurfaceHolder holder) {
        Display d = game.getDisplay();
        if (d == null || role(d) != Role.TV) return;
        Display.Mode mode = d.getMode();
        int w = mode.getPhysicalWidth(), h = mode.getPhysicalHeight();
        if (h > TV_LINES) holder.setFixedSize(w * TV_LINES / h, TV_LINES);
    }

    /** Once the host runs. */
    void start() {
        started = true;
        displays.registerDisplayListener(this, main);
        turned();
        deadline();
        second();
    }

    void close() {
        main.removeCallbacksAndMessages(this);
        if (started) displays.unregisterDisplayListener(this);
        stage.close();
    }

    void event(String what) {
        stage.event(what);
    }

    /** The game is not in front: the other screen goes back to Android, and returns with the game. */
    void away(boolean gone) {
        away = gone;
        second();
    }

    /** A four-finger tap; true when there is another screen to hide or show, with shown telling which it did. */
    Boolean toggleSecond() {
        if (away || find() == null || "off".equals(page())) return null;
        hidden = !hidden;
        second();
        return !hidden;
    }

    /** The menu's choice between the guide and nothing. */
    void choose(boolean guide) {
        hidden = false;
        stage.on(guide);
        second();
    }

    private String page() {
        return settings.file(Settings.PANEL).getString("page_" + AppInfo.TITLE_ID, null);
    }

    private void second() {
        if (!started) return;
        Display d = away || hidden ? null : find();
        int id = d == null ? Display.INVALID_DISPLAY : d.getDisplayId();
        if (id == stageDisplay) return;
        stageDisplay = id;
        stage.display(d);
    }

    private int displayId() {
        Display d = game.getDisplay();
        return d == null ? Display.DEFAULT_DISPLAY : d.getDisplayId();
    }

    /** The handheld's other screen, never a TV, a cast or a private display. */
    private Display find() {
        List<Display> all = new ArrayList<>();
        // the Thor lists its second screen only among the presentation displays
        for (Display d : displays.getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION)) all.add(d);
        for (Display d : displays.getDisplays()) all.add(d);
        for (Display d : all) {
            int id = d.getDisplayId();
            if (id != Display.DEFAULT_DISPLAY && id != displayId() && d.isValid() && role(d) == Role.HANDHELD) return d;
        }
        return null;
    }

    private enum Role { HANDHELD, TV, NONE }

    @SuppressWarnings("deprecation")
    private Role role(Display d) {
        if (d.getDisplayId() == Display.DEFAULT_DISPLAY) return Role.HANDHELD;
        if ((d.getFlags() & Display.FLAG_PRIVATE) != 0) return Role.NONE;
        android.util.DisplayMetrics m = new android.util.DisplayMetrics(), first = new android.util.DisplayMetrics();
        d.getRealMetrics(m);
        int type = type(d);
        Display main = displays.getDisplay(Display.DEFAULT_DISPLAY);
        // some firmware lists a second built-in screen that copies the first and that nobody sees (AYN Odin 2)
        if (main != null && type == TYPE_INTERNAL && d.getName().equals(main.getName())) {
            main.getRealMetrics(first);
            if (Math.max(m.widthPixels, m.heightPixels) == Math.max(first.widthPixels, first.heightPixels)
                    && Math.min(m.widthPixels, m.heightPixels) == Math.min(first.widthPixels, first.heightPixels)) return Role.NONE;
        }
        if (type == TYPE_INTERNAL) return Role.HANDHELD;
        boolean small = m.xdpi >= 20 && m.ydpi >= 20 && Math.hypot(m.widthPixels / m.xdpi, m.heightPixels / m.ydpi) <= LARGEST_CLIP_ON_INCHES;
        if (type == TYPE_EXTERNAL && small) return Role.HANDHELD;
        return d.getDeviceProductInfo() != null ? Role.TV : Role.NONE;
    }

    /** Display.getType is not public API but has been there since Android 4.2; 0 when it cannot be read. */
    private static int type(Display d) {
        try {
            Method m = Display.class.getMethod("getType");
            return (Integer) m.invoke(d);
        } catch (ReflectiveOperationException | RuntimeException e) {
            return 0;
        }
    }

    private void turned() {
        Display d = game.getDisplay();
        if (d != null) Host.motionRotation(d.getRotation());
    }

    private void deadline() {
        Display d = game.getDisplay();
        Host.presentationDeadlineSet(d == null ? 0 : d.getPresentationDeadlineNanos());
    }

    @Override
    public void onDisplayAdded(int id) {
        later();
    }

    @Override
    public void onDisplayRemoved(int id) {
        if (id == stageDisplay) {
            stageDisplay = Display.INVALID_DISPLAY;
            stage.display(null);
        }
        later();
    }

    @Override
    public void onDisplayChanged(int id) {
        turned();
        deadline();
    }

    private void later() {
        main.removeCallbacksAndMessages(this);
        main.postAtTime(this::second, this, android.os.SystemClock.uptimeMillis() + SETTLE_MS);
    }
}
