package dev.p3r.guide;

import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;

/**
 * The ten elements in the battle page's order: each one's colour and a simple symbol drawn here.
 * A symbol is made once for a radius, centred on 0, 0.
 */
final class Element {
    static final int[] COLOUR = {0xFFF2A33A, 0xFFF2A33A, 0xFFF2A33A, 0xFFFF5A36, 0xFF3FB6FF, 0xFFF2E33A, 0xFF3FD67A, 0xFFF4F1DC, 0xFFB24DFF, 0xFFC9C9D9};

    private final Path lines = new Path(), solid = new Path();

    Element(int index, float s) {
        switch (index) {
            case 0 -> {   // slash: a blade stroke corner to corner
                line(-s, s, s, -s);
                line(-s * 0.2f, s, s, -s * 0.2f);
            }
            case 1 -> {   // strike: an impact burst
                for (int i = 0; i < 8; i++) ray(Math.PI / 4 * i, i % 2 == 0 ? s * 0.35f : s * 0.5f, i % 2 == 0 ? s : s * 0.75f);
            }
            case 2 -> {   // pierce: an arrow
                line(-s, s, s * 0.7f, -s * 0.7f);
                polygon(s, -s, s * 0.05f, -s * 0.75f, s * 0.75f, -s * 0.05f);
            }
            case 3 -> {   // fire: a flame
                solid.moveTo(0, -s);
                solid.cubicTo(s * 0.9f, -s * 0.1f, s * 0.8f, s, 0, s);
                solid.cubicTo(-s * 0.8f, s, -s * 0.9f, s * 0.1f, -s * 0.25f, -s * 0.35f);
                solid.cubicTo(-s * 0.2f, -s * 0.05f, s * 0.05f, -s * 0.3f, 0, -s);
                solid.close();
            }
            case 4 -> {   // ice: a snowflake
                for (int i = 0; i < 3; i++) {
                    float x = (float) Math.cos(Math.PI / 3 * i) * s, y = (float) Math.sin(Math.PI / 3 * i) * s;
                    line(-x, -y, x, y);
                }
            }
            case 5 -> polygon(s * 0.35f, -s, -s * 0.55f, s * 0.1f, -s * 0.02f, s * 0.1f, -s * 0.35f, s, s * 0.6f, -s * 0.2f, s * 0.05f, -s * 0.2f);   // elec
            case 6 -> {   // wind: three gusts
                for (int i = -1; i <= 1; i++) {
                    float y = i * s * 0.55f, length = i == 0 ? s : s * 0.75f;
                    lines.moveTo(-s, y);
                    lines.lineTo(length * 0.5f, y);
                    lines.quadTo(length, y, length, y - s * 0.25f);
                }
            }
            case 7 -> {   // light: a sun
                solid.addCircle(0, 0, s * 0.38f, Path.Direction.CW);
                for (int i = 0; i < 8; i++) ray(Math.PI / 4 * i, s * 0.62f, s);
            }
            case 8 -> {   // dark: a crescent
                solid.addCircle(0, 0, s * 0.9f, Path.Direction.CW);
                Path cut = new Path();
                cut.addCircle(s * 0.45f, -s * 0.3f, s * 0.75f, Path.Direction.CW);
                solid.op(cut, Path.Op.DIFFERENCE);
            }
            default -> polygon(0, -s, s * 0.25f, -s * 0.25f, s, 0, s * 0.25f, s * 0.25f, 0, s, -s * 0.25f, s * 0.25f, -s, 0, -s * 0.25f, -s * 0.25f);   // almighty
        }
    }

    private void line(float x0, float y0, float x1, float y1) {
        lines.moveTo(x0, y0);
        lines.lineTo(x1, y1);
    }

    private void ray(double angle, float from, float to) {
        float x = (float) Math.cos(angle), y = (float) Math.sin(angle);
        line(x * from, y * from, x * to, y * to);
    }

    private void polygon(float... point) {
        solid.moveTo(point[0], point[1]);
        for (int i = 2; i < point.length; i += 2) solid.lineTo(point[i], point[i + 1]);
        solid.close();
    }

    void draw(Canvas c, float x, float y, Paint stroke, Paint fill) {
        c.save();
        c.translate(x, y);
        c.drawPath(lines, stroke);
        c.drawPath(solid, fill);
        c.restore();
    }
}
