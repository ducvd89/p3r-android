package dev.p3r.touch;

import android.content.Context;
import android.graphics.Canvas;
import android.view.DisplayCutout;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.RoundedCorner;
import android.view.View;
import android.view.WindowInsets;
import dev.p3r.Host;
import java.util.Arrays;

/**
 * The on-screen controller over the game. The host decides what each finger presses; this view lays the controls out, draws what the host says is
 * held, keeps the menu button to itself and lets the player change the layout. It takes no touches on its own: the game screen feeds it.
 */
public final class TouchPad extends View {
    private final Runnable changed;
    private final Saved saved;
    private final Painter painter;
    private final Editor editor;
    private Runnable onMenu = () -> {};

    private int mode, opacity, size;
    private final boolean haptics;
    private boolean onScreen = true, controllerUsed, visible;

    private final float[] screen = new float[8];
    private final float[] change = new float[Layouts.COUNT * Layouts.ROW];
    private final float[] placed = new float[Layouts.COUNT * Layouts.ROW];
    private String screenKind;

    // what the host has, and what it holds, by the host's own order
    private final float[] sent = new float[Layouts.HOST_FLOATS];
    private final float[] next = new float[Layouts.HOST_FLOATS];
    private int sentLength;
    private final int[] control = new int[Layouts.COUNT];
    private final long[] held = new long[24];
    private final long[] byControl = new long[Layouts.COUNT];
    private final float[] sticks = new float[4];
    private final float[] drawnSticks = new float[4];
    private int menuFinger = -1;

    public TouchPad(Context context, Runnable changed) {
        super(context);
        this.changed = changed;
        saved = new Saved(context);
        mode = saved.mode();
        opacity = saved.opacity();
        size = saved.size();
        haptics = saved.haptics();
        painter = new Painter(getResources().getDisplayMetrics().density);
        editor = new Editor(this, getResources().getDisplayMetrics().density);
        setHapticFeedbackEnabled(true);
    }

    public void onMenu(Runnable open) {
        onMenu = open;
    }

    /** The values the menu's rows show: mode 0 auto, 1 on, 2 off; opacity and size in percent. */
    public int mode() {
        return mode;
    }

    public int opacity() {
        return opacity;
    }

    public int size() {
        return size;
    }

    public void settings(int newMode, int newOpacity, int newSize) {
        mode = Math.max(Saved.AUTO, Math.min(Saved.OFF, newMode));
        opacity = Math.max(10, Math.min(100, newOpacity));
        size = Math.max(60, Math.min(150, newSize));
        saved.settings(mode, opacity, size);
        arrange();
    }

    /** Whether the game is what the screen shows. */
    public void show(boolean on) {
        onScreen = on;
        apply();
    }

    /** A controller's button or stick was used (true), or the last controller went away (false). Auto hides the controls while one is in use. */
    public void controller(boolean used) {
        if (controllerUsed == used) return;
        controllerUsed = used;
        apply();
    }

    public boolean editing() {
        return editor.active();
    }

    public void edit(boolean on, Runnable done) {
        if (on == editor.active()) return;
        if (on) {
            editor.start(done);
        } else {
            if (screenKind != null) saved.layout(screenKind, change);
            editor.stop();
        }
        menuFinger = -1;
        arrange();
    }

    public void reset() {
        if (screenKind == null) return;
        Layouts.decode("", change);
        saved.layout(screenKind, change);
        arrange();
    }

    /** All fingers of the game screen, in this view's coordinates. True when they are the controls' (or the editor's). */
    public boolean feed(MotionEvent e) {
        if (editor.active()) {
            editor.touch(e, placed, change);
            return true;
        }
        int action = e.getActionMasked();
        boolean down = action == MotionEvent.ACTION_DOWN || action == MotionEvent.ACTION_POINTER_DOWN;
        // A handheld's own controller never disconnects, so a finger brings the controls back, and that touch counts.
        if (down && mode == Saved.AUTO && controllerUsed && onScreen) {
            controllerUsed = false;
            apply();
        }
        if (!visible) return false;
        int i = e.getActionIndex();
        if (down) {
            if (menuFinger < 0 && onMenuButton(e.getX(i), e.getY(i))) {
                menuFinger = e.getPointerId(i);
                tick();
                invalidate();
            } else {
                send(action, e, i);
            }
        } else if (action == MotionEvent.ACTION_MOVE) {
            for (int k = 0; k < e.getPointerCount(); k++) {
                if (e.getPointerId(k) != menuFinger) send(action, e, k);
            }
        } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_POINTER_UP) {
            if (e.getPointerId(i) == menuFinger) {
                menuFinger = -1;
                invalidate();
                if (onMenuButton(e.getX(i), e.getY(i))) onMenu.run();
            } else {
                send(action, e, i);
            }
        } else if (action == MotionEvent.ACTION_CANCEL) {
            menuFinger = -1;
            Host.touch2(action, 0, 0, 0, 0);
            invalidate();
        }
        poll();
        return true;
    }

    private void send(int action, MotionEvent e, int i) {
        float w = getWidth(), h = getHeight();
        Host.touch2(action, e.getPointerId(i), e.getX(i) / w, e.getY(i) / h, e.getTouchMajor(i) / h);
    }

    private boolean onMenuButton(float x, float y) {
        int at = Layouts.MENU * Layouts.ROW;
        float dx = x - placed[at], dy = y - placed[at + 1], reach = placed[at + 2] * 1.2f;
        return dx * dx + dy * dy <= reach * reach;
    }

    /** Reads what the host holds: a tick for each new press, a redraw when something changed. */
    private void poll() {
        Host.touchControlsState(held, sticks);
        boolean redraw = false, pressed = false;
        for (int k = 0; k < sentLength / 6; k++) {
            int i = control[k];
            if ((held[k] & ~byControl[i]) != 0) pressed = true;
            if (held[k] != byControl[i]) redraw = true;
            byControl[i] = held[k];
        }
        for (int k = 0; k < sticks.length; k++) {
            if (sticks[k] != drawnSticks[k]) redraw = true;
            drawnSticks[k] = sticks[k];
        }
        if (pressed) tick();
        if (redraw) invalidate();
    }

    private void tick() {
        if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
    }

    private void release() {
        menuFinger = -1;
        Arrays.fill(byControl, 0);
        Arrays.fill(drawnSticks, 0);
    }

    private void apply() {
        boolean now = onScreen && (mode == Saved.ON || mode == Saved.AUTO && !controllerUsed);
        // with nothing to send the host would fall back to its own layout
        Host.touchControlsEnable(now && !editor.active() && sentLength > 0);
        if (!now || editor.active()) release();
        boolean was = visible;
        visible = now;
        invalidate();
        if (was != now && changed != null) changed.run();
    }

    /** Places the controls for the screen as it is and hands them to the host. */
    void arrange() {
        int w = getWidth(), h = getHeight();
        if (w <= 0 || h <= 0) return;
        String kind = w < h ? "tall" : w * 2 < h * 3 ? "square" : "wide";
        if (!kind.equals(screenKind)) {
            if (editor.active() && screenKind != null) saved.layout(screenKind, change);
            screenKind = kind;
            saved.layout(kind, w, h, change);
        }
        readScreen(w, h);
        Layouts.arrange(screen, size, change, placed);
        if (!editor.active()) {
            hand(w, h);
        }
        apply();
    }

    private void readScreen(int w, int h) {
        Arrays.fill(screen, 0);
        screen[0] = w;
        screen[1] = h;
        screen[2] = getResources().getDisplayMetrics().density;
        WindowInsets insets = getRootWindowInsets();
        if (insets == null) return;
        DisplayCutout cutout = insets.getDisplayCutout();
        if (cutout != null) {
            screen[3] = cutout.getSafeInsetLeft();
            screen[4] = cutout.getSafeInsetTop();
            screen[5] = cutout.getSafeInsetRight();
            screen[6] = cutout.getSafeInsetBottom();
        }
        for (int position = RoundedCorner.POSITION_TOP_LEFT; position <= RoundedCorner.POSITION_BOTTOM_LEFT; position++) {
            RoundedCorner corner = insets.getRoundedCorner(position);
            if (corner != null) screen[7] = Math.max(screen[7], corner.getRadius());
        }
    }

    private void hand(int w, int h) {
        Host.touchLayout(w, h, 0, 0, w, h);
        Arrays.fill(next, 0);
        int length = Layouts.host(placed, w, h, next);
        int k = 0;
        for (int i = 0; i < Layouts.MENU; i++) {
            if (placed[i * Layouts.ROW + 3] != 0) control[k++] = i;
        }
        // the host lets go of every finger on a new layout, so an unchanged one is not sent again
        if (length == sentLength && Arrays.equals(next, sent)) return;
        System.arraycopy(next, 0, sent, 0, sent.length);
        sentLength = length;
        if (length > 0) Host.touchControlsSet(Arrays.copyOf(next, length));
        release();
    }

    @Override protected void onSizeChanged(int w, int h, int oldWidth, int oldHeight) {
        arrange();
    }

    @Override public WindowInsets onApplyWindowInsets(WindowInsets insets) {
        post(this::arrange);
        return super.onApplyWindowInsets(insets);
    }

    @Override protected void onDraw(Canvas canvas) {
        if (editor.active()) {
            editor.draw(canvas, painter, placed, getWidth(), getHeight());
            return;
        }
        if (!visible) return;
        painter.opacity(opacity / 100f);
        for (int i = 0; i < Layouts.COUNT; i++) {
            int at = i * Layouts.ROW;
            if (placed[at + 3] == 0) continue;
            long down = i == Layouts.MENU ? (menuFinger >= 0 ? 1 : 0) : byControl[i];
            painter.control(canvas, i, placed[at], placed[at + 1], placed[at + 2], down, drawnSticks);
        }
    }
}
