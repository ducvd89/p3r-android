package dev.peanuts.guide;

import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.text.style.ReplacementSpan;

/**
 * The guide's look, after Persona 3 Reload's own menus (no art of the game's: colours and shapes only): a deep navy to royal blue ground with a pale diagonal
 * band, white bold italic condensed type, cyan accents, slanted blue tags and banners.
 */
final class P3Style {
    private P3Style() {}
    static final int NAVY = 0xFF040C33, ROYAL = 0xFF0B2A8F, BLUE = 0xFF1F4DFF, CYAN = 0xFF4FD8FF, ICE = 0xFFE6F0FF, DIM = 0xFF9FB3E0, GOLD = 0xFFFFD86B, RED = 0xFFFF4F6D;
    static final Typeface HEAD = Typeface.create("sans-serif-condensed", Typeface.BOLD_ITALIC), BODY = Typeface.create("sans-serif", Typeface.NORMAL);

    /** The page's ground; alpha 0..255 (the panel over the game) */
    static final class Ground extends Drawable {
        private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG), band = new Paint(Paint.ANTI_ALIAS_FLAG);
        private int alpha = 255;
        @Override public void draw(Canvas c) {
            Rect b = getBounds();
            p.setShader(new LinearGradient(0, b.top, b.width() * 0.35f, b.bottom, withAlpha(NAVY), withAlpha(ROYAL), Shader.TileMode.CLAMP));
            c.drawRect(b, p);
            band.setColor(android.graphics.Color.argb(Math.round(0x1A * alpha / 255f), 0x4F, 0xD8, 0xFF));   // a pale diagonal band across the page
            Path s = new Path(); float w = b.width(), h = b.height();
            s.moveTo(w * 0.55f, 0); s.lineTo(w * 0.80f, 0); s.lineTo(w * 0.45f, h); s.lineTo(w * 0.20f, h); s.close();
            c.drawPath(s, band);
        }
        private int withAlpha(int col) { return (col & 0x00FFFFFF) | (alpha << 24); }
        @Override public void setAlpha(int a) { alpha = a; invalidateSelf(); }
        @Override public void setColorFilter(ColorFilter cf) {}
        @Override public int getOpacity() { return alpha == 255 ? PixelFormat.OPAQUE : PixelFormat.TRANSLUCENT; }
    }

    /** A slanted solid band (the date banner, a button) */
    static final class Slant extends Drawable {
        private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        Slant(int color) { p.setColor(color); }
        @Override public void draw(Canvas c) {
            Rect b = getBounds(); float k = b.height() * 0.35f;
            Path s = new Path(); s.moveTo(b.left + k, b.top); s.lineTo(b.right, b.top); s.lineTo(b.right - k, b.bottom); s.lineTo(b.left, b.bottom); s.close();
            c.drawPath(s, p);
        }
        @Override public void setAlpha(int a) { p.setAlpha(a); }
        @Override public void setColorFilter(ColorFilter cf) {}
        @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
    }

    /** A time-of-day tag in the text (Early Morning, After School, Evening): white bold italic on a slanted blue chip with a cyan edge */
    static final class Tag extends ReplacementSpan {
        private final Paint chip = new Paint(Paint.ANTI_ALIAS_FLAG), edge = new Paint(Paint.ANTI_ALIAS_FLAG);
        Tag() { chip.setColor(BLUE); edge.setColor(CYAN); }
        @Override public int getSize(Paint p, CharSequence t, int s, int e, Paint.FontMetricsInt fm) {
            Paint q = text(p);
            if (fm != null) { Paint.FontMetricsInt m = q.getFontMetricsInt(); fm.ascent = fm.top = m.ascent - 8; fm.descent = fm.bottom = m.descent + 8; }
            return Math.round(q.measureText(t, s, e)) + 48;
        }
        @Override public void draw(Canvas c, CharSequence t, int s, int e, float x, int top, int y, int bottom, Paint p) {
            Paint q = text(p);
            float w = q.measureText(t, s, e) + 40, h = bottom - top - 4, k = h * 0.35f;
            Path pa = new Path(); pa.moveTo(x + k, top + 2); pa.lineTo(x + w + k, top + 2); pa.lineTo(x + w, top + 2 + h); pa.lineTo(x, top + 2 + h); pa.close();
            c.drawPath(pa, chip);
            c.drawRect(x, top + 2 + h - 4, x + w, top + 2 + h, edge);
            c.drawText(t, s, e, x + 20 + k / 2, y, q);
        }
        private static Paint text(Paint p) { Paint q = new Paint(p); q.setTypeface(HEAD); q.setColor(0xFFFFFFFF); q.setTextSize(p.getTextSize() * 1.05f); return q; }
    }
}
