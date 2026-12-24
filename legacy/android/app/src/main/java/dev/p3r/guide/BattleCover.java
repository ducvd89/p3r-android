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
 * The way into a fight: a flash, the navy ground sweeping in behind a red edge, the word BATTLE and red
 * strokes while the game loads; then it splits along its slant onto the battle page under it.
 */
final class BattleCover extends View {
    private static final long FLASH = 110, IN = 360, OUT = 380;

    // One paint for everything, on purpose: the alpha left by the last thing drawn also dims the ground's
    // gradient, so the ground comes in with the word and the upper half fades as the split opens.
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private Shader ground;
    private final Path navy = new Path(), edge = new Path(), upper = new Path(), lower = new Path(), stroke = new Path();
    private long start = -1, open = -1;
    private Runnable opened;

    BattleCover(Context c) {
        super(c);
        setClickable(true);
        setVisibility(GONE);
    }

    boolean running() {
        return start >= 0;
    }

    void start() {
        start = SystemClock.uptimeMillis();
        open = -1;
        opened = null;
        setVisibility(VISIBLE);
        invalidate();
    }

    /** The enemies are there: split open once the sweep is in, then run done. */
    void open(Runnable done) {
        if (start < 0) {
            done.run();
            return;
        }
        if (open >= 0) return;
        opened = done;
        open = Math.max(SystemClock.uptimeMillis(), start + IN);
        invalidate();
    }

    void cancel() {
        start = -1;
        open = -1;
        opened = null;
        setVisibility(GONE);
    }

    @Override protected void onSizeChanged(int w, int h, int oldW, int oldH) {
        ground = new LinearGradient(0, 0, w * 0.5f, h, 0xFF02061C, Style.NAVY, Shader.TileMode.CLAMP);
    }

    @Override protected void onDraw(Canvas c) {
        if (start < 0) return;
        long now = SystemClock.uptimeMillis(), t = now - start;
        float w = getWidth(), h = getHeight(), k = h * 0.5f, red = w * 0.035f;
        float split = open >= 0 && now >= open ? (now - open) / (float) OUT : 0f;
        if (split >= 1f) {
            Runnable done = opened;
            cancel();
            if (done != null) done.run();
            return;
        }

        // the ground's left edge runs from the right to past the left, a red edge before it
        float in = 1 - Math.max(0f, Math.min(1f, t / (float) IN));
        float left = (w + k) - (1 - in * in * in) * (w + 2 * k + red);
        navy.reset();
        Style.slant(navy, left + red, w + 2 * k, k, h);
        edge.reset();
        Style.slant(edge, left, left + red, k, h);

        // the split's line; the upper left part goes up and left, the lower right part down and right
        float top = w * 0.62f + k * 0.2f, bottom = w * 0.38f - k * 0.2f, s = Style.ease(split), dx = s * w * 0.75f, dy = s * h * 0.55f;
        if (split > 0f) {
            half(upper, -2 * k, top, bottom, h);
            half(lower, w + 2 * k, top, bottom, h);
            c.save();
            c.translate(-dx, -dy);
            c.clipPath(upper);
            drawCover(c, t, w, h);
            c.restore();
            c.save();
            c.translate(dx, dy);
            c.clipPath(lower);
            drawCover(c, t, w, h);
            c.restore();
            paint.setStyle(Paint.Style.STROKE);
            paint.setStrokeWidth(Math.max(2f, h * 0.012f));
            paint.setColor(Math.round(255 * (1f - s)) << 24 | 0xFFFFFF);
            c.drawLine(top, -h, bottom, 2 * h, paint);
            paint.setStyle(Paint.Style.FILL);
        } else {
            drawCover(c, t, w, h);
        }

        if (t < FLASH) {
            float a = 1f - t / (float) FLASH;
            paint.setColor(Math.round(235 * a) << 24 | 0xF2F6FF);
            c.drawRect(0, 0, w, h, paint);
        }
        postInvalidateOnAnimation();
    }

    private static void half(Path path, float side, float top, float bottom, float h) {
        path.reset();
        path.moveTo(side, -h);
        path.lineTo(top, -h);
        path.lineTo(bottom, 2 * h);
        path.lineTo(side, 2 * h);
        path.close();
    }

    private void drawCover(Canvas c, long t, float w, float h) {
        paint.setShader(ground);
        c.drawPath(navy, paint);
        paint.setShader(null);
        paint.setColor(Style.RED);
        c.drawPath(edge, paint);
        c.save();
        c.clipPath(navy);
        float k = h * 0.5f;
        for (int i = 0; i < 7; i++) {   // thin red strokes running right to left, each on its own beat
            float phase = ((t + i * 173L) % 900L) / 900f, x = w + k - phase * (w + 3 * k), y = h * (0.08f + 0.13f * i), length = w * (0.18f + 0.05f * (i % 3));
            paint.setColor(Math.round(150 * (1f - phase)) << 24 | Style.RED & 0xFFFFFF);
            stroke.reset();
            stroke.moveTo(x, y);
            stroke.lineTo(x + length, y);
            stroke.lineTo(x + length - h * 0.02f, y + h * 0.018f);
            stroke.lineTo(x - h * 0.02f, y + h * 0.018f);
            stroke.close();
            c.drawPath(stroke, paint);
        }
        // the word slides in with the ground and shakes a little while it waits
        float in = Style.ease((t - 80) / (float) IN), shake = (t > IN ? (float) Math.sin(t * 0.09) : 0f) * h * 0.004f;
        paint.setTypeface(Style.HEAD);
        paint.setTextSize(h * 0.30f);
        paint.setTextSkewX(-0.12f);
        float x = (w - paint.measureText("BATTLE")) / 2 + (1f - in) * w * 0.4f + shake, y = h * 0.62f;
        int a = Math.round(255 * in) << 24;
        paint.setColor(a | Style.RED & 0xFFFFFF);
        c.drawText("BATTLE", x + h * 0.014f, y + h * 0.014f, paint);
        paint.setColor(a | 0xFFFFFF);
        c.drawText("BATTLE", x, y, paint);
        paint.setTextSkewX(0f);
        c.restore();
    }
}
