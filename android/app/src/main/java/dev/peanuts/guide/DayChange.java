package dev.peanuts.guide;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.Shader;
import android.os.SystemClock;
import android.view.View;

import java.time.LocalDate;
import java.time.temporal.ChronoUnit;
import java.util.ArrayList;
import java.util.List;

/**
 * The bottom screen's day change, after the game's own (no art of the game's: P3Style's colours and shapes): slanted bands sweep in from the right, a cyan
 * edge first, then blue, then the navy ground; the big date of the day it was turns over to the next, each day of a short jump in turn (up to a week, as the
 * game's calendar rolls), with its weekday and the moon's phase; the bands sweep on to the left and the new day's page is under them. A jump back or of more
 * than a week (a save loaded) shows the new date alone.
 */
final class DayChange extends View {
    private static final long IN = 380, STEP = 430, HOLD = 950, OUT = 400;
    private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final List<LocalDate> days = new ArrayList<>();
    private long t0, total;

    DayChange(Context c) { super(c); setClickable(true); }

    static LocalDate date(String mmdd) {
        int m = Integer.parseInt(mmdd.substring(0, 2)), d = Integer.parseInt(mmdd.substring(3, 5));
        return LocalDate.of(m >= 4 ? 2009 : 2010, m, d);
    }

    /** from, to: "MM-DD" of the game's year */
    void play(String from, String to) {
        LocalDate a, b;
        try { a = date(from); b = date(to); } catch (RuntimeException e) { return; }
        days.clear();
        long n = ChronoUnit.DAYS.between(a, b);
        if (n >= 1 && n <= 7) for (long i = 0; i <= n; i++) days.add(a.plusDays(i));
        else days.add(b);
        t0 = SystemClock.uptimeMillis();
        total = IN + STEP * (days.size() - 1) + HOLD + OUT;
        setVisibility(VISIBLE);
        invalidate();
    }

    private static float ease(float x) { x = Math.max(0f, Math.min(1f, x)); return x * x * (3 - 2 * x); }
    private static float back(float x) { x = Math.max(0f, Math.min(1f, x)); float s = 1.4f; x -= 1; return x * x * ((s + 1) * x + s) + 1; }

    @Override protected void onDraw(Canvas c) {
        long t = SystemClock.uptimeMillis() - t0;
        if (days.isEmpty() || t > total) { setVisibility(GONE); return; }
        float w = getWidth(), h = getHeight(), k = h * 0.5f, strip = w * 0.21f;
        long outAt = total - OUT;
        // the bands: coming in, the leading edge E runs from the right to past the left; going out, the trailing edge T does the same
        boolean out = t >= outAt;
        float e = out ? -k - strip : (w + k) - ease(t / (float) IN) * (w + 2 * k + strip);
        float tr = out ? (w + k) - ease((t - outAt) / (float) OUT) * (w + 2 * k + strip) : w + k;
        Path navy = new Path();
        if (!out) {
            band(c, e, e + w * 0.03f, k, h, P3Style.CYAN);
            band(c, e + w * 0.03f, e + strip, k, h, P3Style.BLUE);
            slant(navy, e + strip, w + 2 * k, k, h);
        } else {
            slant(navy, -2 * k, tr, k, h);
            band(c, tr, tr + strip - w * 0.03f, k, h, P3Style.BLUE);
            band(c, tr + strip - w * 0.03f, tr + strip, k, h, P3Style.CYAN);
        }
        p.setShader(new LinearGradient(0, 0, w * 0.4f, h, P3Style.NAVY, P3Style.ROYAL, Shader.TileMode.CLAMP));
        c.drawPath(navy, p); p.setShader(null);

        // the date, under the navy only
        c.save(); c.clipPath(navy);
        float u = Math.max(0, t - IN);
        int step = (int) Math.min(days.size() - 1, u / STEP);
        float q = days.size() == 1 ? 1f : step >= days.size() - 1 && u >= STEP * (days.size() - 1) ? 1f : Math.min(1f, (u - step * STEP) / (STEP * 0.6f));
        float cy = h * 0.58f, travel = h * 0.30f;
        if (days.size() > 1 && step > 0 && q < 1f) drawDay(c, days.get(step - 1), w, h, cy - ease(q) * travel, 1f - q);
        float enter = days.size() == 1 || step > 0 ? back(q) : 1f;
        drawDay(c, days.get(step), w, h, cy + (1f - enter) * travel, Math.min(1f, (step > 0 || days.size() == 1 ? q : ease(t / (float) IN)) * 1.6f));
        p.setTypeface(P3Style.HEAD); p.setTextSize(h * 0.06f); p.setColor(P3Style.CYAN);
        c.drawText(step == days.size() - 1 && q >= 1f ? "TODAY" : "", w * 0.08f, h * 0.18f, p);
        c.restore();
        postInvalidateOnAnimation();
    }

    private void drawDay(Canvas c, LocalDate day, float w, float h, float y, float alpha) {
        int a = Math.round(255 * Math.max(0f, Math.min(1f, alpha)));
        String md = day.getMonthValue() + "/" + day.getDayOfMonth();
        p.setTypeface(P3Style.HEAD); p.setTextSize(h * 0.36f);
        float x = w * 0.08f;
        p.setColor((a << 24) | 0x1F4DFF); c.drawText(md, x + h * 0.012f, y + h * 0.012f, p);   // a blue shadow under the white
        p.setColor((a << 24) | 0xFFFFFF); c.drawText(md, x, y, p);
        float mx = x + p.measureText(md) + h * 0.05f;
        p.setTextSize(h * 0.10f); p.setColor((a << 24) | 0x4FD8FF);
        c.drawText(day.getDayOfWeek().toString().substring(0, 3), mx, y, p);
        float r = h * 0.11f;
        moon(c, p, w - r * 2.2f, h * 0.24f, r, phase(day), (a << 24) | 0xF2F6FF, (a << 24) | 0x0E1B4A);
    }

    /** The moon's phase on a day of the game's year: 0 full (the game's full moons, 4/9, 5/9, 6/8, ..., about every 29.5 days), 0.5 new */
    static float phase(LocalDate day) {
        double since = ChronoUnit.DAYS.between(LocalDate.of(2009, 4, 9), day) / 29.53;
        return (float) (since - Math.floor(since));
    }

    /** A moon of phase ph (0 full, 0.5 new) at (cx, cy): the lit disc with the shadow's disc over it, slid by the phase */
    static void moon(Canvas c, Paint p, float cx, float cy, float r, float ph, int lit, int dark) {
        Path disc = new Path(); disc.addCircle(cx, cy, r, Path.Direction.CW);
        c.save(); c.clipPath(disc);
        p.setShader(null);
        p.setColor(lit); c.drawCircle(cx, cy, r, p);
        float dx = 2 * r * Math.abs(1 - 2 * ph) * (ph < 0.5f ? -1 : 1);
        p.setColor(dark); c.drawCircle(cx + dx, cy, r * 1.02f, p);
        c.restore();
        p.setStyle(Paint.Style.STROKE); p.setStrokeWidth(Math.max(1f, r * 0.04f)); p.setColor((lit & 0x00FFFFFF) | 0x66000000);
        c.drawCircle(cx, cy, r, p); p.setStyle(Paint.Style.FILL);
    }

    private static void slant(Path s, float l, float r, float k, float h) { s.moveTo(l, 0); s.lineTo(r, 0); s.lineTo(r - k, h); s.lineTo(l - k, h); s.close(); }
    private void band(Canvas c, float l, float r, float k, float h, int color) { Path s = new Path(); slant(s, l, r, k, h); p.setShader(null); p.setColor(color); c.drawPath(s, p); }
}
