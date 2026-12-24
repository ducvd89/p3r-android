package dev.p3r.guide;

import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;

/** A moon: the lit disc with a shadow's disc over it, slid by the phase (0 full, 0.5 new). */
final class Moon {
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path disc = new Path();

    void draw(Canvas c, float x, float y, float r, float phase, int lit, int dark) {
        disc.reset();
        disc.addCircle(x, y, r, Path.Direction.CW);
        c.save();
        c.clipPath(disc);
        paint.setStyle(Paint.Style.FILL);
        paint.setColor(lit);
        c.drawCircle(x, y, r, paint);
        float slid = 2 * r * Math.abs(1 - 2 * phase) * (phase < 0.5f ? -1 : 1);
        paint.setColor(dark);
        c.drawCircle(x + slid, y, r * 1.02f, paint);
        c.restore();
        paint.setStyle(Paint.Style.STROKE);
        paint.setStrokeWidth(Math.max(1f, r * 0.04f));
        paint.setColor(lit & 0x00FFFFFF | 0x66000000);
        c.drawCircle(x, y, r, paint);
    }
}
