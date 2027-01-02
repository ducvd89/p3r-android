package dev.p3r.guide;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;
import android.view.View;

/** One of the field's pages, as a small slanted button: its picture over its name. */
final class TabButton extends View {
    private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG), pen = new Paint(Paint.ANTI_ALIAS_FLAG), type = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path box = new Path(), icon = new Path();
    private final String name;
    private final float dp = getResources().getDisplayMetrics().density;
    private boolean on;

    TabButton(Context c, String name, boolean map) {
        super(c);
        this.name = name;
        pen.setStyle(Paint.Style.STROKE);
        pen.setStrokeJoin(Paint.Join.ROUND);
        pen.setStrokeCap(Paint.Cap.ROUND);
        pen.setStrokeWidth(1.7f);
        type.setTypeface(Style.HEAD);
        type.setTextAlign(Paint.Align.CENTER);
        type.setTextSize(10.5f * dp);
        if (map) map();
        else book();
        setFocusable(false);   // a gamepad's D-pad stays the game's
        setContentDescription(name);
    }

    /** An open book, 20 by 16 around 0. */
    private void book() {
        for (int side = -1; side <= 1; side += 2) {
            icon.moveTo(0, -5.5f);
            icon.quadTo(side * 4, -8.5f, side * 10, -7.5f);
            icon.lineTo(side * 10, 5.5f);
            icon.quadTo(side * 4, 4.5f, 0, 7.5f);
        }
        icon.moveTo(0, -5.5f);
        icon.lineTo(0, 7.5f);
    }

    /** A map folded in three. */
    private void map() {
        icon.moveTo(-10, -5);
        icon.lineTo(-3.3f, -8);
        icon.lineTo(3.3f, -5);
        icon.lineTo(10, -8);
        icon.lineTo(10, 5);
        icon.lineTo(3.3f, 8);
        icon.lineTo(-3.3f, 5);
        icon.lineTo(-10, 8);
        icon.close();
        icon.moveTo(-3.3f, -8);
        icon.lineTo(-3.3f, 5);
        icon.moveTo(3.3f, -5);
        icon.lineTo(3.3f, 8);
    }

    void on(boolean is) {
        on = is;
        invalidate();
    }

    @Override protected void onSizeChanged(int w, int h, int oldW, int oldH) {
        box.rewind();
        Style.chip(box, 0, 0, w, h, h * 0.25f);
    }

    @Override protected void onDraw(Canvas c) {
        float w = getWidth(), h = getHeight();
        int ink = on ? 0xFFFFFFFF : Style.DIM;
        fill.setColor(on ? Style.BLUE : 0xFF0B1B5E);   // solid: the guide's text goes by behind it
        c.drawPath(box, fill);
        c.save();
        c.clipPath(box);
        fill.setColor(on ? Style.CYAN : 0x664FD8FF);
        c.drawRect(0, h - 2.5f * dp, w, h, fill);
        c.restore();
        pen.setColor(ink);
        c.save();
        c.translate(w / 2 + h * 0.04f, h * 0.36f);
        c.scale(dp, dp);
        c.drawPath(icon, pen);
        c.restore();
        type.setColor(ink);
        c.drawText(name, w / 2 - h * 0.05f, h * 0.84f, type);
    }
}
