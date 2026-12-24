package dev.p3r.touch;

import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;

/** The look: thin white lines on a soft dark fill, each line with a dark edge so it reads over a bright picture. Draws without allocating. */
final class Painter {
    private static final String[] TEXT = {"ZL", "L", "ZR", "R", null, null, "L", null, "R", "A", "B", "X", "Y", "L3", "R3", null};
    private static final long LEFT = 1 << 12, UP = 1 << 13, RIGHT = 1 << 14, DOWN = 1 << 15;

    private final float dp;
    private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint edge = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint line = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint text = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path path = new Path();
    private float opacity = 1;

    Painter(float density) {
        dp = density;
        edge.setStyle(Paint.Style.STROKE);
        edge.setStrokeWidth(3.5f * dp);
        line.setStyle(Paint.Style.STROKE);
        line.setStrokeWidth(1.5f * dp);
        line.setStrokeCap(Paint.Cap.ROUND);
        text.setTextAlign(Paint.Align.CENTER);
        text.setFakeBoldText(true);
    }

    void opacity(float value) {
        opacity = value;
    }

    private int color(int rgb, float alpha) {
        return Math.round(255 * alpha * opacity) << 24 | rgb;
    }

    private void colours(boolean down) {
        fill.setColor(down ? color(0xFFFFFF, 0.75f) : color(0x0E111A, 0.62f));
        edge.setColor(color(0x000000, 0.65f));
        line.setColor(color(0xFFFFFF, 0.95f));
        text.setColor(down ? color(0x0E111A, 1f) : color(0xFFFFFF, 1f));
        if (down) text.clearShadowLayer(); else text.setShadowLayer(3 * dp, 0, 0, color(0x000000, 0.8f));
    }

    private void disc(Canvas c, float x, float y, float r) {
        c.drawCircle(x, y, r, fill);
        c.drawCircle(x, y, r, edge);
        c.drawCircle(x, y, r, line);
    }

    private void label(Canvas c, String s, float x, float y, float size) {
        text.setTextSize(size);
        c.drawText(s, x, y + size * 0.35f, text);
    }

    private void stroke(Canvas c, float x0, float y0, float x1, float y1) {
        c.drawLine(x0, y0, x1, y1, edge);
        c.drawLine(x0, y0, x1, y1, line);
    }

    /** One control of the fixed order at (x, y) with radius r; {@code down} are the bits the host holds on it. */
    void control(Canvas c, int i, float x, float y, float r, long down, float[] sticks) {
        colours(down != 0 && i != Layouts.DPAD);
        switch (i) {
            case Layouts.STICK_LEFT, Layouts.STICK_RIGHT -> {
                int s = i == Layouts.STICK_LEFT ? 0 : 2;
                disc(c, x, y, r);
                float kx = x + sticks[s] * r * 0.5f, ky = y - sticks[s + 1] * r * 0.5f;
                colours(sticks[s] != 0 || sticks[s + 1] != 0);
                disc(c, kx, ky, r * 0.48f);
                label(c, TEXT[i], kx, ky, r * 0.36f);
            }
            case Layouts.DPAD -> dpad(c, x, y, r, down);
            case Layouts.ZL, Layouts.L, Layouts.ZR, Layouts.R -> {
                // stays inside the circle the host tests
                float w = r * 0.95f, h = r * 0.72f, round = r * 0.45f;
                c.drawRoundRect(x - w, y - h, x + w, y + h, round, round, fill);
                c.drawRoundRect(x - w, y - h, x + w, y + h, round, round, edge);
                c.drawRoundRect(x - w, y - h, x + w, y + h, round, round, line);
                label(c, TEXT[i], x, y, r * 0.64f);
            }
            case Layouts.MINUS, Layouts.PLUS -> {
                disc(c, x, y, r);
                line.setColor(text.getColor());
                stroke(c, x - r * 0.4f, y, x + r * 0.4f, y);
                if (i == Layouts.PLUS) stroke(c, x, y - r * 0.4f, x, y + r * 0.4f);
            }
            case Layouts.MENU -> {
                disc(c, x, y, r);
                line.setColor(text.getColor());
                for (int k = -1; k <= 1; k++) stroke(c, x - r * 0.4f, y + k * r * 0.3f, x + r * 0.4f, y + k * r * 0.3f);
            }
            default -> {
                disc(c, x, y, r);
                label(c, TEXT[i], x, y, r * (i >= Layouts.L3 ? 0.62f : 0.82f));
            }
        }
    }

    private void dpad(Canvas c, float x, float y, float r, long down) {
        float a = r * 0.32f, e = r * 0.96f;
        path.rewind();
        path.moveTo(x - a, y - e);
        path.lineTo(x + a, y - e);
        path.lineTo(x + a, y - a);
        path.lineTo(x + e, y - a);
        path.lineTo(x + e, y + a);
        path.lineTo(x + a, y + a);
        path.lineTo(x + a, y + e);
        path.lineTo(x - a, y + e);
        path.lineTo(x - a, y + a);
        path.lineTo(x - e, y + a);
        path.lineTo(x - e, y - a);
        path.lineTo(x - a, y - a);
        path.close();
        c.drawPath(path, fill);
        fill.setColor(color(0xFFFFFF, 0.75f));
        if ((down & LEFT) != 0) c.drawRect(x - e, y - a, x - a, y + a, fill);
        if ((down & RIGHT) != 0) c.drawRect(x + a, y - a, x + e, y + a, fill);
        if ((down & UP) != 0) c.drawRect(x - a, y - e, x + a, y - a, fill);
        if ((down & DOWN) != 0) c.drawRect(x - a, y + a, x + a, y + e, fill);
        c.drawPath(path, edge);
        c.drawPath(path, line);
        float tip = r * 0.82f, base = r * 0.64f, half = r * 0.13f;
        arrow(c, x - tip, y, x - base, y - half, x - base, y + half, (down & LEFT) != 0);
        arrow(c, x + tip, y, x + base, y - half, x + base, y + half, (down & RIGHT) != 0);
        arrow(c, x, y - tip, x - half, y - base, x + half, y - base, (down & UP) != 0);
        arrow(c, x, y + tip, x - half, y + base, x + half, y + base, (down & DOWN) != 0);
    }

    private void arrow(Canvas c, float x0, float y0, float x1, float y1, float x2, float y2, boolean down) {
        path.rewind();
        path.moveTo(x0, y0);
        path.lineTo(x1, y1);
        path.lineTo(x2, y2);
        path.close();
        fill.setColor(down ? color(0x0E111A, 1f) : color(0xFFFFFF, 0.9f));
        c.drawPath(path, fill);
    }
}
