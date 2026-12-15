package dev.peanuts.solo;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.text.Layout;
import android.text.StaticLayout;
import android.text.TextPaint;
import android.view.View;

/**
 * A one-game app (-PnxSolo=true, BuildConfig.SOLO): Persona 3 Reload's app shows none of Peanuts' own screens. The icon goes to the game, or to the full-screen
 * prepare screen ({@link Screen}, dev.nxnative.android.SoloPrepareActivity) when the game's build or its shaders are missing; in the game, Back opens the side
 * menu (dev.nxnative.android.SoloMenu); the bottom screen shows the guide or nothing. The look is the FFR port's (its installer screen and side menu): a dark
 * blue-grey ground, white text, a light blue accent.
 */
public final class Solo {
    private Solo() {}

    public static boolean on() { return dev.nxnative.android.BuildConfig.SOLO; }

    public static final int BG = 0xFF0E111A, PANEL = 0xE60E111A, TEXT = 0xFFF0F3FA, SOFT = 0xFFDCE2EE, DIM = 0xFF828CA0, ACCENT = 0xFF6EA8FF,
            SEL = 0x664678E6, GREEN = 0xFF78DC96, RED = 0xFFFF5A5A, TRACK = 0xFF282E3E, GOLD = 0xFFFFD682;
    public static final String CREDIT = "Port by ducvd89@gmail.com";

    static Paint text(float size, boolean bold, int color) {
        Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        p.setTextSize(size); p.setColor(color); p.setTypeface(bold ? Typeface.DEFAULT_BOLD : Typeface.DEFAULT);
        return p;
    }

    /** Text wrapped to width w at (x, y: the first line's top); returns the y under it */
    static float wrap(Canvas c, String s, float x, float y, float w, float size, boolean bold, int color) {
        if (s == null || s.isEmpty()) return y;
        TextPaint p = new TextPaint(text(size, bold, color));
        StaticLayout l = StaticLayout.Builder.obtain(s, 0, s.length(), p, Math.max(1, (int) w)).setAlignment(Layout.Alignment.ALIGN_NORMAL).setLineSpacing(0, 1.15f).build();
        c.save(); c.translate(x, y); l.draw(c); c.restore();
        return y + l.getHeight();
    }

    /**
     * The installer screen of the FFR port, full screen: the game's name in the accent colour, a big first line, a progress bar (frac 0..1; below 0: none), a
     * second and a third line, an error in red, a hint at the bottom. Text set from any thread with {@link #set}, drawn on the UI thread.
     */
    public static final class Screen extends View {
        private final String title;
        private String l1 = "", l2 = "", l3 = "", err = "", hint = "";
        private float frac = -1;

        public Screen(Context c, String title) { super(c); this.title = title; setBackgroundColor(BG); setKeepScreenOn(true); }

        public void set(String l1, String l2, String l3, float frac, String err, String hint) {
            this.l1 = l1 == null ? "" : l1; this.l2 = l2 == null ? "" : l2; this.l3 = l3 == null ? "" : l3; this.frac = frac;
            this.err = err == null ? "" : err; this.hint = hint == null ? "" : hint;
            postInvalidate();
        }

        @Override protected void onDraw(Canvas c) {
            float h = getHeight(), w = getWidth(), S = h / 1080f, X = w * 0.08f, W = w * 0.84f;
            c.drawText(title, X, 120 * S, text(40 * S, true, ACCENT));
            float y = 300 * S - 56 * S;
            y = wrap(c, l1, X, y, W, 56 * S, true, err.isEmpty() ? TEXT : RED) + 14 * S;
            if (frac >= 0) {
                Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
                p.setColor(TRACK); c.drawRoundRect(new RectF(X, y, X + W, y + 28 * S), 14 * S, 14 * S, p);
                if (frac > 0) { p.setColor(ACCENT); c.drawRoundRect(new RectF(X, y, X + W * Math.min(1f, frac), y + 28 * S), 14 * S, 14 * S, p); }
                y += 28 * S + 52 * S;
            }
            y = wrap(c, l2, X, y, W, 34 * S, false, SOFT) + 8 * S;
            y = wrap(c, l3, X, y, W, 28 * S, false, DIM) + 8 * S;
            if (!err.isEmpty()) wrap(c, err, X, y + 10 * S, W, 30 * S, false, RED);
            if (!hint.isEmpty()) wrap(c, hint, X, h - 150 * S, W, 28 * S, false, DIM);
            c.drawText(CREDIT, X, h - 24 * S, text(18 * S, false, DIM));
        }
    }
}
