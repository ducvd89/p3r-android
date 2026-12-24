package dev.p3r.guide;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.Shader;
import android.os.SystemClock;
import android.view.View;

/**
 * The day change: slanted bands sweep in from the right, the big date turns over day by day with its
 * weekday and moon, and the bands sweep on to the left over the new day's page.
 */
final class DayTurn extends View {
    private static final long IN = 380, STEP = 430, HOLD = 950, OUT = 400;

    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG), ground = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path navy = new Path(), shape = new Path();
    private final Moon moon = new Moon();
    private String[] date = new String[0], weekday;
    private float[] phase;
    private long start, total;

    DayTurn(Context c) {
        super(c);
        setClickable(true);
    }

    /** from, to: "MM-DD" of the game's year. */
    void play(String from, String to) {
        String days = Logic.days(from, to);
        if (days.isEmpty()) return;
        play(days.split("\n"));
    }

    /** One line a day: "M/D", weekday, moon phase. */
    void play(String[] days) {
        date = new String[days.length];
        weekday = new String[days.length];
        phase = new float[days.length];
        for (int i = 0; i < days.length; i++) {
            String[] field = days[i].split("\t");
            date[i] = field[0];
            weekday[i] = field[1];
            phase[i] = Float.parseFloat(field[2]);
        }
        start = SystemClock.uptimeMillis();
        total = IN + STEP * (days.length - 1) + HOLD + OUT;
        setVisibility(VISIBLE);
        invalidate();
    }

    @Override protected void onSizeChanged(int w, int h, int oldW, int oldH) {
        ground.setShader(new LinearGradient(0, 0, w * 0.4f, h, Style.NAVY, Style.ROYAL, Shader.TileMode.CLAMP));
    }

    private static float overshoot(float x) {
        x = Math.max(0f, Math.min(1f, x)) - 1;
        float s = 1.4f;
        return x * x * ((s + 1) * x + s) + 1;
    }

    @Override protected void onDraw(Canvas c) {
        long t = SystemClock.uptimeMillis() - start;
        int count = date.length;
        if (count == 0 || t > total) {
            setVisibility(GONE);
            return;
        }
        float w = getWidth(), h = getHeight(), k = h * 0.5f, strip = w * 0.21f;
        long outAt = total - OUT;
        navy.reset();
        if (t < outAt) {   // coming in: the leading edge runs from the right to past the left
            float edge = (w + k) - Style.ease(t / (float) IN) * (w + 2 * k + strip);
            band(c, edge, edge + w * 0.03f, k, h, Style.CYAN);
            band(c, edge + w * 0.03f, edge + strip, k, h, Style.BLUE);
            Style.slant(navy, edge + strip, w + 2 * k, k, h);
        } else {   // going out: the trailing edge does the same
            float edge = (w + k) - Style.ease((t - outAt) / (float) OUT) * (w + 2 * k + strip);
            Style.slant(navy, -2 * k, edge, k, h);
            band(c, edge, edge + strip - w * 0.03f, k, h, Style.BLUE);
            band(c, edge + strip - w * 0.03f, edge + strip, k, h, Style.CYAN);
        }
        c.drawPath(navy, ground);

        c.save();   // the date shows on the navy only
        c.clipPath(navy);
        float u = Math.max(0, t - IN);
        int step = (int) Math.min(count - 1, u / STEP);
        float q = count == 1 || step >= count - 1 && u >= STEP * (count - 1) ? 1f : Math.min(1f, (u - step * STEP) / (STEP * 0.6f));
        float cy = h * 0.58f, travel = h * 0.30f;
        if (count > 1 && step > 0 && q < 1f) drawDay(c, step - 1, w, h, cy - Style.ease(q) * travel, 1f - q);
        float enter = count == 1 || step > 0 ? overshoot(q) : 1f;
        drawDay(c, step, w, h, cy + (1f - enter) * travel, Math.min(1f, (step > 0 || count == 1 ? q : Style.ease(t / (float) IN)) * 1.6f));
        paint.setTypeface(Style.HEAD);
        paint.setTextSize(h * 0.06f);
        paint.setColor(Style.CYAN);
        if (step == count - 1 && q >= 1f) c.drawText("TODAY", w * 0.08f, h * 0.18f, paint);
        c.restore();
        postInvalidateOnAnimation();
    }

    private void drawDay(Canvas c, int i, float w, float h, float y, float alpha) {
        int a = Math.round(255 * Math.max(0f, Math.min(1f, alpha))) << 24;
        paint.setTypeface(Style.HEAD);
        paint.setTextSize(h * 0.36f);
        float x = w * 0.08f;
        paint.setColor(a | 0x1F4DFF);   // a blue shadow under the white
        c.drawText(date[i], x + h * 0.012f, y + h * 0.012f, paint);
        paint.setColor(a | 0xFFFFFF);
        c.drawText(date[i], x, y, paint);
        float beside = x + paint.measureText(date[i]) + h * 0.05f;
        paint.setTextSize(h * 0.10f);
        paint.setColor(a | 0x4FD8FF);
        c.drawText(weekday[i], beside, y, paint);
        float r = h * 0.11f;
        moon.draw(c, w - r * 2.2f, h * 0.24f, r, phase[i], a | 0xF2F6FF, a | 0x0E1B4A);
    }

    private void band(Canvas c, float left, float right, float k, float h, int color) {
        shape.reset();
        Style.slant(shape, left, right, k, h);
        paint.setColor(color);
        c.drawPath(shape, paint);
    }
}
