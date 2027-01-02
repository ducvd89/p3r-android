package dev.p3r.guide;

import android.content.Context;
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
import android.util.TypedValue;
import android.widget.TextView;

/** The look of the second screen and the side menu: navy to royal blue, white bold italic condensed type, cyan accents, slanted blue tags. */
public final class Style {
    public static final int NAVY = 0xFF040C33, ROYAL = 0xFF0B2A8F, BLUE = 0xFF1F4DFF, CYAN = 0xFF4FD8FF, ICE = 0xFFE6F0FF, DIM = 0xFF9FB3E0,
            GOLD = 0xFFFFD86B, RED = 0xFFFF4F6D;
    public static final Typeface HEAD = Typeface.create("sans-serif-condensed", Typeface.BOLD_ITALIC), BODY = Typeface.create("sans-serif", Typeface.NORMAL);

    private Style() {}

    static int dp(Context c, float v) {
        return Math.round(v * c.getResources().getDisplayMetrics().density);
    }

    static TextView text(Context c, float sp, Typeface face, int color) {
        TextView t = new TextView(c);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        t.setTypeface(face);
        t.setTextColor(color);
        t.setIncludeFontPadding(false);
        return t;
    }

    /** 0 to 1, slow at both ends. */
    static float ease(float x) {
        x = Math.max(0f, Math.min(1f, x));
        return x * x * (3 - 2 * x);
    }

    /** A band from left to right at the top, leaning k to the left at height h. */
    public static void slant(Path path, float left, float right, float k, float h) {
        path.moveTo(left, 0);
        path.lineTo(right, 0);
        path.lineTo(right - k, h);
        path.lineTo(left - k, h);
        path.close();
    }

    /** A box whose top is pushed k to the right. */
    public static void chip(Path path, float left, float top, float right, float bottom, float k) {
        path.moveTo(left + k, top);
        path.lineTo(right, top);
        path.lineTo(right - k, bottom);
        path.lineTo(left, bottom);
        path.close();
    }

    /** A page's ground, with a pale diagonal band; its alpha makes the panel over the game see-through. */
    public static final class Ground extends Drawable {
        private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG), band = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Path path = new Path();
        private int alpha = 255;

        @Override protected void onBoundsChange(Rect b) {
            shade(b);
            float w = b.width(), h = b.height();
            path.reset();
            path.moveTo(w * 0.55f, 0);
            path.lineTo(w * 0.80f, 0);
            path.lineTo(w * 0.45f, h);
            path.lineTo(w * 0.20f, h);
            path.close();
        }

        private void shade(Rect b) {
            int a = alpha << 24;
            fill.setShader(new LinearGradient(0, b.top, b.width() * 0.35f, b.bottom, NAVY & 0xFFFFFF | a, ROYAL & 0xFFFFFF | a, Shader.TileMode.CLAMP));
            band.setColor(Math.round(0x1A * alpha / 255f) << 24 | 0x4FD8FF);
        }

        @Override public void draw(Canvas c) {
            c.drawRect(getBounds(), fill);
            c.drawPath(path, band);
        }

        @Override public void setAlpha(int a) {
            if (a == alpha) return;
            alpha = a;
            shade(getBounds());
            invalidateSelf();
        }

        @Override public void setColorFilter(ColorFilter filter) {}

        @Override public int getOpacity() {
            return alpha == 255 ? PixelFormat.OPAQUE : PixelFormat.TRANSLUCENT;
        }
    }

    /** A slanted solid band behind a banner or a button. */
    static final class Slant extends Drawable {
        private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Path path = new Path();

        Slant(int color) {
            fill.setColor(color);
        }

        @Override protected void onBoundsChange(Rect b) {
            path.reset();
            chip(path, b.left, b.top, b.right, b.bottom, b.height() * 0.35f);
        }

        @Override public void draw(Canvas c) {
            c.drawPath(path, fill);
        }

        @Override public void setAlpha(int a) {
            fill.setAlpha(a);
        }

        @Override public void setColorFilter(ColorFilter filter) {}

        @Override public int getOpacity() {
            return PixelFormat.TRANSLUCENT;
        }
    }

    /** A time of day in the guide's text: white on a slanted blue chip with a cyan edge. */
    static final class Tag extends ReplacementSpan {
        private final Paint chip = new Paint(Paint.ANTI_ALIAS_FLAG), edge = new Paint(Paint.ANTI_ALIAS_FLAG), type = new Paint();
        private final Path path = new Path();

        Tag() {
            chip.setColor(BLUE);
            edge.setColor(CYAN);
        }

        private Paint type(Paint base) {
            type.set(base);
            type.setTypeface(HEAD);
            type.setColor(0xFFFFFFFF);
            type.setTextSize(base.getTextSize() * 1.05f);
            return type;
        }

        @Override public int getSize(Paint p, CharSequence text, int start, int end, Paint.FontMetricsInt fm) {
            Paint q = type(p);
            if (fm != null) {
                Paint.FontMetricsInt m = q.getFontMetricsInt();
                fm.ascent = fm.top = m.ascent - 8;
                fm.descent = fm.bottom = m.descent + 8;
            }
            return Math.round(q.measureText(text, start, end)) + 48;
        }

        @Override public void draw(Canvas c, CharSequence text, int start, int end, float x, int top, int y, int bottom, Paint p) {
            Paint q = type(p);
            float w = q.measureText(text, start, end) + 40, h = bottom - top - 4, k = h * 0.35f;
            path.reset();
            path.moveTo(x + k, top + 2);
            path.lineTo(x + w + k, top + 2);
            path.lineTo(x + w, top + 2 + h);
            path.lineTo(x, top + 2 + h);
            path.close();
            c.drawPath(path, chip);
            c.drawRect(x, top + 2 + h - 4, x + w, top + 2 + h, edge);
            c.drawText(text, start, end, x + 20 + k / 2, y, q);
        }
    }
}
