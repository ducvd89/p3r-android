package dev.p3r.guide;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RectF;
import android.view.View;

/** One enemy: name and level, a HP bar for each unit, then how it takes each of the ten elements. */
final class EnemyCard extends View {
    private static final int INK = 0xFF10152E;
    private static final int[] BAR = {0xFF3FE07A, 0xFFF2C53A, 0xFFFF4F6D};

    final String id;
    private final Paint name = paint(), level = paint(), back = paint(), trough = paint(), bar = paint(), number = paint(), disc = paint(),
            stroke = paint(), fill = paint(), word = paint(), chip = paint(), ring = paint();
    private final float d;
    private final RectF box = new RectF();
    private final Path tag = new Path();
    private final Element[] symbols = new Element[10];
    private float radius = -1;
    private String title = "", levelText = "", letters = "----------";
    private float[] share = new float[0];
    private int[] tone = new int[0];
    private String[] hp = new String[0];

    EnemyCard(Context c, String id) {
        super(c);
        this.id = id;
        d = c.getResources().getDisplayMetrics().density;
        name.setTypeface(Style.HEAD);
        name.setTextSize(19 * d);
        name.setColor(0xFFFFFFFF);
        level.setTypeface(Style.HEAD);
        level.setTextSize(12 * d);
        level.setColor(Style.DIM);
        number.setTypeface(Style.HEAD);
        number.setTextSize(12 * d);
        number.setColor(0xFFFFFFFF);
        number.setTextAlign(Paint.Align.RIGHT);
        back.setColor(0x33081A5C);
        trough.setColor(0x55000000);
        stroke.setStyle(Paint.Style.STROKE);
        stroke.setStrokeCap(Paint.Cap.ROUND);
        stroke.setStrokeJoin(Paint.Join.ROUND);
        stroke.setColor(INK);
        fill.setColor(INK);
        word.setTypeface(Style.HEAD);
        word.setTextSize(11.5f * d);
        word.setTextAlign(Paint.Align.CENTER);
        ring.setStyle(Paint.Style.STROKE);
        ring.setStrokeWidth(2.5f * d);
    }

    private static Paint paint() {
        return new Paint(Paint.ANTI_ALIAS_FLAG);
    }

    /** The fields of a "card" line (battle.rs): name, level, letters, then "share|tone|numbers" for each unit. */
    void set(String[] field) {
        title = field[2];
        levelText = field[3];
        letters = field[4];
        int units = field.length - 5;
        if (units != hp.length) {
            share = new float[units];
            tone = new int[units];
            hp = new String[units];
            requestLayout();
        }
        for (int i = 0; i < units; i++) {
            String[] part = field[5 + i].split("\\|", 3);
            share[i] = Float.parseFloat(part[0]);
            tone[i] = Integer.parseInt(part[1]);
            hp[i] = part[2];
        }
        invalidate();
    }

    @Override protected void onMeasure(int w, int h) {
        setMeasuredDimension(MeasureSpec.getSize(w), Math.round((40 + 16 * Math.max(1, hp.length) + 92) * d));
    }

    private static int colour(char a) {
        return switch (a) {
            case 'W' -> 0xFFFF4F6D;
            case 'R' -> 0xFF6FA8FF;
            case 'N' -> 0xFFB0B8D0;
            case 'P' -> 0xFFC57BFF;
            case 'D' -> 0xFF3FD69B;
            default -> 0;
        };
    }

    private static String word(char a) {
        return switch (a) {
            case 'W' -> "WEAK";
            case 'R' -> "RESIST";
            case 'N' -> "NULL";
            case 'P' -> "REPEL";
            case 'D' -> "DRAIN";
            default -> "–";
        };
    }

    @Override protected void onDraw(Canvas c) {
        float w = getWidth(), h = getHeight(), x = 10 * d, y = 26 * d;
        box.set(0, 0, w, h);
        c.drawRoundRect(box, 10 * d, 10 * d, back);
        c.drawText(title, x, y, name);
        if (!levelText.isEmpty()) c.drawText(levelText, w - 10 * d - level.measureText(levelText), y, level);
        float by = 40 * d, width = w - 20 * d - 92 * d;
        for (int i = 0; i < hp.length; i++) {
            box.set(x, by, x + width, by + 8 * d);
            c.drawRoundRect(box, 4 * d, 4 * d, trough);
            if (share[i] > 0) {
                bar.setColor(BAR[tone[i]]);
                box.set(x, by, x + width * share[i], by + 8 * d);
                c.drawRoundRect(box, 4 * d, 4 * d, bar);
            }
            c.drawText(hp[i], w - 10 * d, by + 8 * d, number);
            by += 16 * d;
        }
        float top = by + 8 * d, column = (w - 20 * d) / 10f, r = Math.min(column * 0.36f, 19 * d), size = r * 0.62f;
        if (r != radius) {
            radius = r;
            for (int i = 0; i < 10; i++) symbols[i] = new Element(i, size);
        }
        stroke.setStrokeWidth(Math.max(2f * d, size * 0.22f));
        for (int i = 0; i < 10; i++) {
            char a = i < letters.length() ? letters.charAt(i) : '-';
            float cx = x + column * i + column / 2, cy = top + r;
            disc.setColor(Element.COLOUR[i]);
            c.drawCircle(cx, cy, r, disc);
            int marked = colour(a);
            if (marked != 0) {
                ring.setColor(marked);
                c.drawCircle(cx, cy, r + 2.5f * d, ring);
            }
            symbols[i].draw(c, cx, cy, stroke, fill);
            float wy = cy + r + 18 * d;
            String said = word(a);
            if (marked != 0) {
                float half = (word.measureText(said) + 10 * d) / 2;
                chip.setColor(marked);
                tag.reset();
                Style.chip(tag, cx - half, wy - 13 * d, cx + half, wy + 4 * d, 17 * d * 0.3f);
                c.drawPath(tag, chip);
                word.setColor(a == 'N' || a == 'D' ? INK : 0xFFFFFFFF);
            } else {
                word.setColor(0x889FB3E0);
            }
            c.drawText(said, cx, wy, word);
        }
    }
}
