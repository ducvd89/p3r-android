package dev.peanuts.guide;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.Shader;
import android.os.SystemClock;
import android.view.View;

/**
 * The bottom screen's way into a fight, started when the game's own encounter transition starts (GuideStage, from the host's battle_enter) and opened onto
 * the fight's enemies ({@link BattleGuide}) when the battle's units are there. Drawn here, no art of the game's: a flash, the navy ground sweeping in from
 * the right behind a red edge (the day change's bands, in the fight's colour), the word BATTLE, red strokes running over it while the game loads the fight;
 * then the ground splits along its slant, the upper part going up and left and the lower part down and right, and the enemies are under it.
 */
final class BattleEnter extends View {
    static final long FLASH = 110, IN = 360, OUT = 380;
    private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
    private long t0 = -1, open = -1;   // started; the split began (-1: not yet)
    private Runnable opened;

    BattleEnter(Context c) { super(c); setClickable(true); setVisibility(GONE); }

    boolean running() { return t0 >= 0; }
    /** The game's transition started: cover the bottom screen */
    void start() { t0 = SystemClock.uptimeMillis(); open = -1; opened = null; setVisibility(VISIBLE); invalidate(); }
    /** The fight is there: split open (after the sweep-in has finished), then done runs (the cover is gone by then) */
    void open(Runnable done) {
        if (t0 < 0) { if (done != null) done.run(); return; }
        if (open >= 0) return;
        opened = done;
        open = Math.max(SystemClock.uptimeMillis(), t0 + IN);
        invalidate();
    }
    /** No fight came (the transition was not one): the cover goes the way it came */
    void cancel() { if (t0 < 0) return; t0 = -1; open = -1; opened = null; setVisibility(GONE); }

    private static float ease(float x) { x = Math.max(0f, Math.min(1f, x)); return x * x * (3 - 2 * x); }
    private static float out3(float x) { x = Math.max(0f, Math.min(1f, x)); x = 1 - x; return 1 - x * x * x; }

    @Override protected void onDraw(Canvas c) {
        if (t0 < 0) return;
        long now = SystemClock.uptimeMillis(), t = now - t0;
        float w = getWidth(), h = getHeight(), k = h * 0.5f, edge = w * 0.035f;
        float split = open >= 0 && now >= open ? (now - open) / (float) OUT : 0f;
        if (split >= 1f) {
            Runnable r = opened; t0 = -1; open = -1; opened = null; setVisibility(GONE);
            if (r != null) r.run();
            return;
        }

        // the ground: its left edge runs from the right to past the left, a red edge before it
        float e = (w + k) - out3(t / (float) IN) * (w + 2 * k + edge);
        Path ground = new Path(); slant(ground, e + edge, w + 2 * k, k, h);
        Path redEdge = new Path(); slant(redEdge, e, e + edge, k, h);

        // the split: along the line from (w*0.62, 0) to (w*0.38, h), the upper-left half moves up-left, the lower-right half down-right
        float s = ease(split), dx = s * w * 0.75f, dy = s * h * 0.55f;
        Path upper = new Path(); upper.moveTo(-2 * k, -h); upper.lineTo(w * 0.62f + k * 0.2f, -h); upper.lineTo(w * 0.38f - k * 0.2f, 2 * h); upper.lineTo(-2 * k, 2 * h); upper.close();
        Path lower = new Path(); lower.moveTo(w * 0.62f + k * 0.2f, -h); lower.lineTo(w + 2 * k, -h); lower.lineTo(w + 2 * k, 2 * h); lower.lineTo(w * 0.38f - k * 0.2f, 2 * h); lower.close();
        for (int half = 0; half < 2; half++) {
            c.save();
            if (split > 0f) { c.translate(half == 0 ? -dx : dx, half == 0 ? -dy : dy); c.clipPath(half == 0 ? upper : lower); }
            else if (half == 1) { c.restore(); break; }
            drawCover(c, ground, redEdge, t, w, h);
            c.restore();
        }
        if (split > 0f) {   // the cut itself: a white line along the split, fading as it opens
            p.setShader(null); p.setStyle(Paint.Style.STROKE); p.setStrokeWidth(Math.max(2f, h * 0.012f));
            p.setColor((Math.round(255 * (1f - s)) << 24) | 0xFFFFFF);
            c.drawLine(w * 0.62f + k * 0.2f, -h, w * 0.38f - k * 0.2f, 2 * h, p); p.setStyle(Paint.Style.FILL);
        }

        if (t < FLASH) {   // the flash over everything
            float a = 1f - t / (float) FLASH;
            p.setShader(null); p.setColor((Math.round(235 * a) << 24) | 0xF2F6FF); c.drawRect(0, 0, w, h, p);
        }
        postInvalidateOnAnimation();
    }

    private void drawCover(Canvas c, Path ground, Path redEdge, long t, float w, float h) {
        p.setShader(new LinearGradient(0, 0, w * 0.5f, h, 0xFF02061C, P3Style.NAVY, Shader.TileMode.CLAMP));
        c.drawPath(ground, p); p.setShader(null);
        p.setColor(P3Style.RED); c.drawPath(redEdge, p);
        c.save(); c.clipPath(ground);
        // strokes: thin red slants running right to left, each on its own beat, while the fight loads
        float k = h * 0.5f;
        for (int i = 0; i < 7; i++) {
            float ph = ((t + i * 173L) % 900L) / 900f, x = w + k - ph * (w + 3 * k), y0 = h * (0.08f + 0.13f * i), len = w * (0.18f + 0.05f * (i % 3));
            p.setColor(((Math.round(150 * (1f - ph)) & 0xFF) << 24) | (P3Style.RED & 0xFFFFFF));
            Path s = new Path(); s.moveTo(x, y0); s.lineTo(x + len, y0); s.lineTo(x + len - h * 0.02f, y0 + h * 0.018f); s.lineTo(x - h * 0.02f, y0 + h * 0.018f); s.close();
            c.drawPath(s, p);
        }
        // the word, sliding in with the ground and shaking a little while it waits
        float in = ease((t - 80) / (float) IN), jx = (t > IN ? (float) Math.sin(t * 0.09) : 0f) * h * 0.004f;
        p.setTypeface(P3Style.HEAD); p.setTextSize(h * 0.30f); p.setTextSkewX(-0.12f);
        String word = "BATTLE";
        float tw = p.measureText(word), x = (w - tw) / 2 + (1f - in) * w * 0.4f + jx, y = h * 0.62f;
        int a = Math.round(255 * in);
        p.setColor((a << 24) | (P3Style.RED & 0xFFFFFF)); c.drawText(word, x + h * 0.014f, y + h * 0.014f, p);
        p.setColor((a << 24) | 0xFFFFFF); c.drawText(word, x, y, p);
        p.setTextSkewX(0f);
        c.restore();
    }

    private static void slant(Path s, float l, float r, float k, float h) { s.moveTo(l, 0); s.lineTo(r, 0); s.lineTo(r - k, h); s.lineTo(l - k, h); s.close(); }
}
