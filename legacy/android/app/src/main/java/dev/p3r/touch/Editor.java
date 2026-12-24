package dev.p3r.touch;

import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.os.SystemClock;
import android.view.MotionEvent;

/** Changing the layout by touch: drag a control, pinch or use the buttons to size it, hide or show it. Edits the pad's change table in place. */
final class Editor {
    private static final int SMALLER = 0, BIGGER = 1, HIDE = 2, RESET = 3, DONE = 4;
    private static final String HINT = "Drag to move. Pinch to resize.";
    private static final float[] WIDTHS = {56, 56, 80, 112, 80};

    private final TouchPad pad;
    private final float dp;
    private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint line = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint text = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF panel = new RectF();
    private final RectF[] buttons = {new RectF(), new RectF(), new RectF(), new RectF(), new RectF()};
    private final float[] still = new float[4];

    private Runnable done;
    private boolean active;
    private int selected = -1, finger = -1, second = -1;
    private float grabX, grabY, pinchStart, sizeStart;
    private long resetArmed;
    // the panel can be dragged out of the way of a control under it
    private float panelAt = 0.38f, panelGrab;
    private boolean panelHeld;

    Editor(TouchPad pad, float density) {
        this.pad = pad;
        dp = density;
        line.setStyle(Paint.Style.STROKE);
        line.setStrokeWidth(2 * dp);
        text.setTextAlign(Paint.Align.CENTER);
    }

    boolean active() {
        return active;
    }

    void start(Runnable onDone) {
        done = onDone;
        active = true;
        selected = finger = second = -1;
        resetArmed = 0;
    }

    void stop() {
        active = false;
        finger = second = -1;
        panelHeld = false;
    }

    private void place(int width, int height) {
        float total = 8;
        for (float w : WIDTHS) total += w + 8;
        // a narrow screen squeezes the panel to fit
        float unit = Math.min(dp, width / (total + 8));
        float x = (width - total * unit) / 2 + 8 * unit, y = height * panelAt;
        panel.set((width - total * unit) / 2, y - 52 * dp, (width + total * unit) / 2, y + 32 * dp);
        for (int i = 0; i < buttons.length; i++) {
            buttons[i].set(x, y - 24 * dp, x + WIDTHS[i] * unit, y + 24 * dp);
            x += (WIDTHS[i] + 8) * unit;
        }
    }

    void draw(Canvas c, Painter painter, float[] placed, int width, int height) {
        c.drawColor(0x66000000);
        for (int i = 0; i < Layouts.COUNT; i++) {
            int at = i * Layouts.ROW;
            float x = placed[at], y = placed[at + 1], r = placed[at + 2];
            painter.opacity(placed[at + 3] != 0 ? 0.9f : 0.3f);
            painter.control(c, i, x, y, r, 0, still);
            if (i == selected) {
                line.setColor(0xFF6EA8FF);
                c.drawCircle(x, y, r + 4 * dp, line);
            }
        }
        place(width, height);
        fill.setColor(0xF01A2030);
        c.drawRoundRect(panel, 14 * dp, 14 * dp, fill);
        text.setColor(0xFF828CA0);
        text.setTextSize(13 * dp);
        c.drawText(HINT, panel.centerX(), panel.top + 19 * dp, text);
        for (int i = 0; i < buttons.length; i++) {
            RectF b = buttons[i];
            boolean off = selected < 0 && i <= HIDE || selected == Layouts.MENU && i == HIDE;
            fill.setColor(i == DONE ? 0xFF6EA8FF : 0xFF0E111A);
            c.drawRoundRect(b, 8 * dp, 8 * dp, fill);
            text.setColor(off ? 0xFF828CA0 : i == DONE ? 0xFF0E111A : 0xFFF0F3FA);
            text.setTextSize(i <= BIGGER ? 24 * dp : 15 * dp);
            c.drawText(name(i, placed), b.centerX(), b.centerY() + text.getTextSize() * 0.35f, text);
        }
    }

    private String name(int button, float[] placed) {
        return switch (button) {
            case SMALLER -> "−";
            case BIGGER -> "+";
            case HIDE -> selected >= 0 && placed[selected * Layouts.ROW + 3] == 0 ? "Show" : "Hide";
            case RESET -> SystemClock.uptimeMillis() < resetArmed ? "Tap again" : "Reset all";
            default -> "Done";
        };
    }

    void touch(MotionEvent e, float[] placed, float[] change) {
        int action = e.getActionMasked(), i = e.getActionIndex();
        float x = e.getX(i), y = e.getY(i);
        if (action == MotionEvent.ACTION_DOWN) {
            place(pad.getWidth(), pad.getHeight());
            if (panel.contains(x, y)) {
                for (int b = 0; b < buttons.length; b++) {
                    if (buttons[b].contains(x, y)) {
                        press(b, placed, change);
                        return;
                    }
                }
                panelHeld = true;
                panelGrab = pad.getHeight() * panelAt - y;
                return;
            }
            selected = hit(placed, x, y);
            if (selected >= 0) {
                finger = e.getPointerId(i);
                grabX = placed[selected * Layouts.ROW] - x;
                grabY = placed[selected * Layouts.ROW + 1] - y;
            }
        } else if (action == MotionEvent.ACTION_MOVE && panelHeld) {
            panelAt = Math.max(0.15f, Math.min(0.9f, (e.getY(0) + panelGrab) / pad.getHeight()));
        } else if (action == MotionEvent.ACTION_POINTER_DOWN && finger >= 0 && second < 0) {
            int first = e.findPointerIndex(finger);
            if (first < 0) return;
            second = e.getPointerId(i);
            pinchStart = (float) Math.hypot(x - e.getX(first), y - e.getY(first));
            sizeStart = change[selected * Layouts.ROW + 2];
        } else if (action == MotionEvent.ACTION_MOVE && finger >= 0) {
            int first = e.findPointerIndex(finger), other = second < 0 ? -1 : e.findPointerIndex(second);
            if (first < 0) return;
            if (other >= 0 && pinchStart > 0) {
                float now = (float) Math.hypot(e.getX(other) - e.getX(first), e.getY(other) - e.getY(first));
                size(change, sizeStart * now / pinchStart);
            } else if (second < 0) {
                move(change, e.getX(first) + grabX, e.getY(first) + grabY);
            }
        } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
            finger = second = -1;
            panelHeld = false;
        } else if (action == MotionEvent.ACTION_POINTER_UP) {
            // after a pinch the finger left behind does not drag: lift it and start again
            if (e.getPointerId(i) == finger || e.getPointerId(i) == second) finger = second = -1;
        }
        pad.arrange();
    }

    private int hit(float[] placed, float x, float y) {
        int best = -1;
        float nearest = Float.MAX_VALUE;
        for (int k = 0; k < Layouts.COUNT; k++) {
            int at = k * Layouts.ROW;
            float d = (float) Math.hypot(x - placed[at], y - placed[at + 1]);
            if (d <= Math.max(placed[at + 2], 24 * dp) && d < nearest) {
                best = k;
                nearest = d;
            }
        }
        return best;
    }

    private void move(float[] change, float x, float y) {
        float grid = 8 * dp;
        change[selected * Layouts.ROW] = Math.max(0, Math.min(1, Math.round(x / grid) * grid / pad.getWidth()));
        change[selected * Layouts.ROW + 1] = Math.max(0, Math.min(1, Math.round(y / grid) * grid / pad.getHeight()));
    }

    private void size(float[] change, float value) {
        change[selected * Layouts.ROW + 2] = Math.max(0.6f, Math.min(2f, value));
    }

    private void press(int button, float[] placed, float[] change) {
        if (button == DONE) {
            Runnable after = done;
            pad.edit(false, null);
            if (after != null) after.run();
            return;
        }
        if (button == RESET) {
            if (SystemClock.uptimeMillis() < resetArmed) {
                resetArmed = 0;
                pad.reset();
            } else {
                resetArmed = SystemClock.uptimeMillis() + 3000;
                pad.postDelayed(pad::invalidate, 3100);
            }
        } else if (selected >= 0) {
            if (button == HIDE) {
                if (selected != Layouts.MENU) change[selected * Layouts.ROW + 3] = placed[selected * Layouts.ROW + 3] != 0 ? 0 : 1;
            } else {
                size(change, change[selected * Layouts.ROW + 2] + (button == BIGGER ? 0.1f : -0.1f));
            }
        }
        pad.arrange();
    }
}
