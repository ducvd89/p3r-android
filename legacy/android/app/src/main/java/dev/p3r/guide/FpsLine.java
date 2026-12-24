package dev.p3r.guide;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.DashPathEffect;
import android.graphics.Paint;
import android.view.View;

import dev.p3r.Host;

import java.util.Locale;

/**
 * Frames a second, the game's frame time and the last frames as bars against 33.3 ms, four times a
 * second. With frame generation on, the images shown a second follow in small print.
 */
final class FpsLine extends View {
    private static final int N = 120;

    private final float[] history = new float[N], rates = new float[6];
    private final Paint label = new Paint(Paint.ANTI_ALIAS_FLAG), number = new Paint(Paint.ANTI_ALIAS_FLAG), bar = new Paint(), slow = new Paint(),
            target = new Paint(Paint.ANTI_ALIAS_FLAG);
    private int size, next;
    private String frames = "--", shown, time = "--";
    private final Runnable tick = new Runnable() {
        @Override public void run() {
            read();
            if (getWindowVisibility() == VISIBLE && isShown()) invalidate();
            postDelayed(this, 250);
        }
    };

    FpsLine(Context c) {
        super(c);
        float d = c.getResources().getDisplayMetrics().density;
        label.setTypeface(Style.HEAD);
        label.setColor(Style.CYAN);
        label.setTextSize(12 * d);
        number.setTypeface(Style.HEAD);
        number.setColor(0xFFFFFFFF);
        number.setTextSize(20 * d);
        bar.setColor(Style.CYAN);
        slow.setColor(Style.GOLD);
        target.setColor(0x88FFFFFF);
        target.setStrokeWidth(d);
        target.setStyle(Paint.Style.STROKE);
        target.setPathEffect(new DashPathEffect(new float[] {4 * d, 4 * d}, 0));
    }

    @Override protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        post(tick);
    }

    @Override protected void onDetachedFromWindow() {
        removeCallbacks(tick);
        super.onDetachedFromWindow();
    }

    /** out: game frames a second, images shown a second, frame time in ms, frame generation on from 1. */
    private void read() {
        boolean fresh;
        try {
            fresh = Host.fps(rates);
        } catch (UnsatisfiedLinkError e) {
            fresh = false;
        }
        if (!fresh || !(rates[0] > 0)) {
            frames = "--";
            time = "--";
            shown = null;
            return;
        }
        float ms = rates[2] > 0 ? rates[2] : 1000f / rates[0];
        frames = String.format(Locale.ROOT, "%.0f", rates[0]);
        time = String.format(Locale.ROOT, "%.1f", ms);
        shown = rates[3] >= 1 && rates[1] > 0 ? String.format(Locale.ROOT, "→ %.0f", rates[1]) : null;
        history[next] = ms;
        next = (next + 1) % N;
        if (size < N) size++;
    }

    @Override protected void onDraw(Canvas c) {
        float d = getResources().getDisplayMetrics().density, h = getHeight(), w = getWidth(), base = h * 0.72f, space = number.measureText(" ");
        float x = 4 * d;
        c.drawText("FPS", x, base, label);
        x += label.measureText("FPS ") + 2 * d;
        c.drawText(frames, x, base, number);
        x += number.measureText(frames) + space;
        if (shown != null) {
            c.drawText(shown, x, base, label);
            x += label.measureText(shown) + label.measureText(" ");
        }
        x += 6 * d;
        c.drawText(time, x, base, number);
        x += number.measureText(time);
        c.drawText(" MS", x, base, label);
        x += label.measureText(" MS ") + 10 * d;
        // the newest at the right, 0 to 66.7 ms over the line's height, the 30 fps mark dashed
        float left = x, right = w - 4 * d, bottom = h - 2 * d, scale = (bottom - 2 * d) / 66.7f, step = (right - left) / N;
        for (int i = 0; i < size; i++) {
            float v = Math.min(history[(next - 1 - i + N) % N], 66.7f), at = right - (i + 1) * step;
            c.drawRect(at, bottom - v * scale, at + step * 0.7f, bottom, v > 34.5f ? slow : bar);
        }
        float mark = bottom - 33.3f * scale;
        c.drawLine(left, mark, right, mark, target);
    }
}
