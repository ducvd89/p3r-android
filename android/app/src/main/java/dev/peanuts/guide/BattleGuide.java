package dev.peanuts.guide;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RectF;
import android.os.Handler;
import android.os.Looper;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * The battle guide on the bottom screen (GuideStage slides it in while a fight is on): the enemies of the fight on screen only, each once (×2 when there are
 * two), with their level, each unit's HP (current / max, a bar) and how they take every element: a symbol per element in that element's colour, the word under
 * it (WEAK, RESIST, NULL, REPEL, DRAIN; – neutral). The fight comes from the host (the snapshot's battle_ids and battle_hp lines, peanuts.c btl_poll), the names,
 * levels, max HP and affinities from the enemy table made from the player's game file (EnemyTable). The symbols are drawn here (simple shapes, no art of the
 * game's), in the colours the game gives its elements.
 */
public final class BattleGuide extends LinearLayout {
    private static final Handler UI = new Handler(Looper.getMainLooper());
    // display order: the physical three, the five magic elements, Light, Dark, then Almighty (the table's columns: Slash Strike Pierce Fire Ice Elec Wind Almighty Light Dark)
    static final int[] ORDER = {0, 1, 2, 3, 4, 5, 6, 8, 9, 7};
    static final String[] NAME = {"SLASH", "STRIKE", "PIERCE", "FIRE", "ICE", "ELEC", "WIND", "ALMIGHTY", "LIGHT", "DARK"};
    static final int[] COLOUR = {0xFFF2A33A, 0xFFF2A33A, 0xFFF2A33A, 0xFFFF5A36, 0xFF3FB6FF, 0xFFF2E33A, 0xFF3FD67A, 0xFFC9C9D9, 0xFFF4F1DC, 0xFFB24DFF};
    static final int WEAK = 0xFFFF4F6D, RESIST = 0xFF6FA8FF, NULL = 0xFFB0B8D0, REPEL = 0xFFC57BFF, DRAIN = 0xFF3FD69B;

    private final TextView count, status;
    private final LinearLayout cards;
    private Map<Integer, EnemyTable.Enemy> byId = new HashMap<>();
    private String fight = "", hps = "";
    private boolean loading, building, asked;
    private final Runnable tick = new Runnable() { @Override public void run() { poll(); UI.postDelayed(this, 100); } };

    public BattleGuide(Context c) {
        super(c);
        setOrientation(VERTICAL);
        setBackground(new P3Style.Ground());
        int pad = dp(12);
        setPadding(pad, pad, pad, pad);

        LinearLayout bar = new LinearLayout(c);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout banner = new LinearLayout(c);
        banner.setGravity(Gravity.BOTTOM);
        banner.setBackground(new P3Style.Slant(P3Style.BLUE));
        banner.setPadding(dp(18), dp(2), dp(20), dp(4));
        TextView title = text(c, 28, P3Style.HEAD, 0xFFFFFFFF); title.setText("ENEMIES");
        count = text(c, 15, P3Style.HEAD, P3Style.CYAN); count.setPadding(dp(8), 0, 0, dp(4));
        banner.addView(title); banner.addView(count);
        bar.addView(banner);
        addView(bar);
        status = text(c, 11.5f, P3Style.HEAD, P3Style.DIM);
        status.setPadding(dp(4), dp(6), 0, dp(6));
        addView(status);
        View rule = new View(c); rule.setBackgroundColor(P3Style.CYAN);
        addView(rule, new LayoutParams(LayoutParams.MATCH_PARENT, dp(2)));

        ScrollView scroll = new ScrollView(c);
        scroll.setVerticalScrollBarEnabled(false);
        scroll.setFocusable(false);   // a gamepad's D-pad stays the game's
        cards = new LinearLayout(c);
        cards.setOrientation(VERTICAL);
        cards.setPadding(0, dp(8), 0, dp(8));
        scroll.addView(cards);
        addView(scroll, new LayoutParams(LayoutParams.MATCH_PARENT, 0, 1));
    }

    /** The host names enemies of a fight on screen now */
    boolean inFight() { return !fight.isEmpty(); }

    @Override protected void onAttachedToWindow() { super.onAttachedToWindow(); load(); UI.post(tick); }
    @Override protected void onDetachedFromWindow() { UI.removeCallbacks(tick); super.onDetachedFromWindow(); }

    private void load() {
        if (loading || !byId.isEmpty()) return;
        loading = true;
        new Thread(() -> {
            List<EnemyTable.Enemy> t = EnemyTable.read();
            Map<Integer, EnemyTable.Enemy> m = new HashMap<>();
            for (EnemyTable.Enemy e : t) m.put(e.id, e);
            UI.post(() -> {
                loading = false; byId = m;
                if (!m.isEmpty()) { show(); return; }
                if (!EnemyTable.known() || asked) return;   // once per page: a failure says why, and the page asks again when it opens again
                asked = true; building = true;
                status.setText("MAKING THE ENEMY TABLE FROM YOUR GAME FILE (ONCE, ABOUT A MINUTE)");
                EnemyTable.build(getContext(), why -> {
                    building = false;
                    if (why == null) load();
                    else status.setText(("THE ENEMY TABLE WAS NOT MADE: " + why).toUpperCase(Locale.ROOT));
                });
            });
        }, "peanuts-enemies").start();
    }

    private void poll() {
        // the bottom screen is made before the game's start tells EnemyTable where the pack is: read the table once it is known
        if (byId.isEmpty() && !loading && !building && !asked && EnemyTable.known()) load();
        Map<String, String> v = dev.peanuts.Bridge.values();
        String f = v.get("battle_ids"), h = v.get("battle_hp");
        if (f == null) f = ""; if (h == null) h = "";
        if (f.equals(fight) && h.equals(hps)) return;
        fight = f; hps = h;
        show();
    }

    /** One card per enemy of the fight, in the order the host gives them; each unit's HP on its card */
    private void show() {
        String[] ids = fight.isEmpty() ? new String[0] : fight.split(","), hp = hps.isEmpty() ? new String[0] : hps.split(",");
        Map<Integer, List<Integer>> units = new LinkedHashMap<>();
        for (int i = 0; i < ids.length; i++) {
            try {
                int id = Integer.parseInt(ids[i].trim()), cur = i < hp.length ? Integer.parseInt(hp[i].trim()) : -1;
                units.computeIfAbsent(id, k -> new ArrayList<>()).add(cur);
            } catch (NumberFormatException ignored) { }
        }
        int n = 0; for (List<Integer> u : units.values()) n += u.size();
        count.setText(n == 0 ? "" : n == 1 ? "1 IN THIS FIGHT" : n + " IN THIS FIGHT");
        if (byId.isEmpty()) { if (!building) status.setText(loading ? "READING THE ENEMY TABLE" : "NO ENEMY TABLE YET"); }
        else status.setText(units.isEmpty() ? "NO FIGHT" : "HOW EACH ENEMY TAKES EVERY ELEMENT");
        // the cards stay when only HP moved: their bars change in place
        if (cards.getChildCount() == units.size()) {
            int i = 0; boolean same = true;
            for (Map.Entry<Integer, List<Integer>> e : units.entrySet()) { Card k = (Card) cards.getChildAt(i++); if (k.id != e.getKey()) { same = false; break; } }
            if (same) { i = 0; for (Map.Entry<Integer, List<Integer>> e : units.entrySet()) ((Card) cards.getChildAt(i++)).hp(e.getValue()); return; }
        }
        cards.removeAllViews();
        for (Map.Entry<Integer, List<Integer>> e : units.entrySet()) {
            Card k = new Card(getContext(), e.getKey(), byId.get(e.getKey()));
            k.hp(e.getValue());
            LayoutParams lp = new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT); lp.bottomMargin = dp(10);
            cards.addView(k, lp);
            k.setAlpha(0f); k.setTranslationX(dp(30)); k.animate().alpha(1f).translationX(0).setDuration(240).setStartDelay(60L * cards.getChildCount()).start();
        }
    }

    private TextView text(Context c, float sp, android.graphics.Typeface tf, int color) {
        TextView t = new TextView(c); t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp); t.setTypeface(tf); t.setTextColor(color); t.setIncludeFontPadding(false); return t;
    }
    private int dp(float v) { return Math.round(v * getResources().getDisplayMetrics().density); }

    static int colourOf(char a) { return a == 'W' ? WEAK : a == 'R' ? RESIST : a == 'N' ? NULL : a == 'P' ? REPEL : a == 'D' ? DRAIN : 0; }
    static String wordOf(char a) { return a == 'W' ? "WEAK" : a == 'R' ? "RESIST" : a == 'N' ? "NULL" : a == 'P' ? "REPEL" : a == 'D' ? "DRAIN" : "–"; }

    static Path slant(float l, float top, float r, float bot) {
        float k = (bot - top) * 0.3f; Path p = new Path();
        p.moveTo(l + k, top); p.lineTo(r, top); p.lineTo(r - k, bot); p.lineTo(l, bot); p.close(); return p;
    }

    /** One enemy: its name (and how many), level, each unit's HP bar, then the ten elements */
    private static final class Card extends View {
        final int id; private final EnemyTable.Enemy e;
        private List<Integer> hp = new ArrayList<>();
        private final Paint name = new Paint(Paint.ANTI_ALIAS_FLAG), sub = new Paint(Paint.ANTI_ALIAS_FLAG), bg = new Paint(Paint.ANTI_ALIAS_FLAG),
                barBack = new Paint(Paint.ANTI_ALIAS_FLAG), bar = new Paint(Paint.ANTI_ALIAS_FLAG), num = new Paint(Paint.ANTI_ALIAS_FLAG),
                disc = new Paint(Paint.ANTI_ALIAS_FLAG), glyph = new Paint(Paint.ANTI_ALIAS_FLAG), glyphFill = new Paint(Paint.ANTI_ALIAS_FLAG),
                word = new Paint(Paint.ANTI_ALIAS_FLAG), chip = new Paint(Paint.ANTI_ALIAS_FLAG), ring = new Paint(Paint.ANTI_ALIAS_FLAG);
        Card(Context c, int id, EnemyTable.Enemy e) {
            super(c);
            this.id = id; this.e = e;
            float d = c.getResources().getDisplayMetrics().density;
            name.setTypeface(P3Style.HEAD); name.setTextSize(19 * d); name.setColor(0xFFFFFFFF);
            sub.setTypeface(P3Style.HEAD); sub.setTextSize(12 * d); sub.setColor(P3Style.DIM);
            num.setTypeface(P3Style.HEAD); num.setTextSize(12 * d); num.setColor(0xFFFFFFFF); num.setTextAlign(Paint.Align.RIGHT);
            bg.setColor(0x33081A5C);
            barBack.setColor(0x55000000); bar.setColor(0xFF3FE07A);
            glyph.setStyle(Paint.Style.STROKE); glyph.setStrokeCap(Paint.Cap.ROUND); glyph.setStrokeJoin(Paint.Join.ROUND); glyph.setColor(0xFF10152E);
            glyphFill.setStyle(Paint.Style.FILL); glyphFill.setColor(0xFF10152E);
            word.setTypeface(P3Style.HEAD); word.setTextSize(11.5f * d); word.setTextAlign(Paint.Align.CENTER);
            ring.setStyle(Paint.Style.STROKE); ring.setStrokeWidth(2.5f * d);
        }
        void hp(List<Integer> v) { hp = v; requestLayout(); invalidate(); }
        @Override protected void onMeasure(int w, int h) {
            float d = getResources().getDisplayMetrics().density;
            int bars = Math.max(1, hp.size());
            setMeasuredDimension(MeasureSpec.getSize(w), Math.round((40 + 16 * bars + 92) * d));
        }
        @Override protected void onDraw(Canvas c) {
            float d = getResources().getDisplayMetrics().density, w = getWidth(), h = getHeight();
            c.drawRoundRect(new RectF(0, 0, w, h), 10 * d, 10 * d, bg);
            float x = 10 * d, y = 26 * d;
            String nm = e != null ? e.name : "Enemy " + id;
            if (hp.size() > 1) nm += "  ×" + hp.size();
            c.drawText(nm, x, y, name);
            if (e != null) { String lv = "LV " + e.level; c.drawText(lv, w - 10 * d - sub.measureText(lv), y, sub); }
            // each unit's HP: a bar against the table's max HP, the numbers at its right
            float by = 40 * d, bw = w - 20 * d - 92 * d;
            for (int i = 0; i < Math.max(1, hp.size()); i++) {
                int cur = i < hp.size() ? hp.get(i) : -1, max = e != null ? e.hp : 0;
                c.drawRoundRect(new RectF(x, by, x + bw, by + 8 * d), 4 * d, 4 * d, barBack);
                if (cur >= 0 && max > 0) {
                    float f = Math.max(0f, Math.min(1f, cur / (float) max));
                    bar.setColor(f > 0.5f ? 0xFF3FE07A : f > 0.2f ? 0xFFF2C53A : 0xFFFF4F6D);
                    if (f > 0) c.drawRoundRect(new RectF(x, by, x + bw * f, by + 8 * d), 4 * d, 4 * d, bar);
                }
                String t = (cur >= 0 ? String.valueOf(cur) : "?") + " / " + (max > 0 ? max : "?") + " HP";
                c.drawText(t, w - 10 * d, by + 8 * d, num);
                by += 16 * d;
            }
            // the ten elements: a disc in the element's colour with its symbol, the word under it (a coloured chip for anything but neutral)
            float top = by + 8 * d, cw = (w - 20 * d) / 10f, r = Math.min(cw * 0.36f, 19 * d);
            for (int k = 0; k < 10; k++) {
                int el = ORDER[k]; char a = e != null ? e.at(el) : '-';
                float cx = x + cw * k + cw / 2, cy = top + r;
                disc.setColor(COLOUR[el]); c.drawCircle(cx, cy, r, disc);
                int ac = colourOf(a);
                if (ac != 0) { ring.setColor(ac); c.drawCircle(cx, cy, r + 2.5f * d, ring); }
                symbol(c, el, cx, cy, r * 0.62f, d);
                float wy = cy + r + 18 * d; String wd = wordOf(a);
                if (ac != 0) {
                    float tw = word.measureText(wd) + 10 * d; chip.setColor(ac);
                    c.drawPath(slant(cx - tw / 2, wy - 13 * d, cx + tw / 2, wy + 4 * d), chip);
                    word.setColor(a == 'N' || a == 'D' ? 0xFF10152E : 0xFFFFFFFF);
                } else word.setColor(0x889FB3E0);
                c.drawText(wd, cx, wy, word);
            }
        }

        /** The element's symbol, centred, within radius s */
        private void symbol(Canvas c, int el, float x, float y, float s, float d) {
            glyph.setStrokeWidth(Math.max(2f * d, s * 0.22f));
            Path p = new Path();
            switch (el) {
                case 0:   // Slash: a blade stroke corner to corner
                    c.drawLine(x - s, y + s, x + s, y - s, glyph);
                    c.drawLine(x - s * 0.2f, y + s, x + s, y - s * 0.2f, glyph);
                    break;
                case 1:   // Strike: an impact burst
                    for (int i = 0; i < 8; i++) {
                        double t = Math.PI / 4 * i; float r0 = i % 2 == 0 ? s * 0.35f : s * 0.5f, r1 = i % 2 == 0 ? s : s * 0.75f;
                        c.drawLine(x + (float) Math.cos(t) * r0, y + (float) Math.sin(t) * r0, x + (float) Math.cos(t) * r1, y + (float) Math.sin(t) * r1, glyph);
                    }
                    break;
                case 2:   // Pierce: an arrow
                    c.drawLine(x - s, y + s, x + s * 0.7f, y - s * 0.7f, glyph);
                    p.moveTo(x + s, y - s); p.lineTo(x + s * 0.05f, y - s * 0.75f); p.lineTo(x + s * 0.75f, y - s * 0.05f); p.close(); c.drawPath(p, glyphFill);
                    break;
                case 3:   // Fire: a flame
                    p.moveTo(x, y - s);
                    p.cubicTo(x + s * 0.9f, y - s * 0.1f, x + s * 0.8f, y + s, x, y + s);
                    p.cubicTo(x - s * 0.8f, y + s, x - s * 0.9f, y + s * 0.1f, x - s * 0.25f, y - s * 0.35f);
                    p.cubicTo(x - s * 0.2f, y - s * 0.05f, x + s * 0.05f, y - s * 0.3f, x, y - s);
                    p.close(); c.drawPath(p, glyphFill);
                    break;
                case 4:   // Ice: a snowflake
                    for (int i = 0; i < 3; i++) {
                        double t = Math.PI / 3 * i; float dx = (float) Math.cos(t) * s, dy = (float) Math.sin(t) * s;
                        c.drawLine(x - dx, y - dy, x + dx, y + dy, glyph);
                    }
                    break;
                case 5:   // Elec: a lightning bolt
                    p.moveTo(x + s * 0.35f, y - s); p.lineTo(x - s * 0.55f, y + s * 0.1f); p.lineTo(x - s * 0.02f, y + s * 0.1f);
                    p.lineTo(x - s * 0.35f, y + s); p.lineTo(x + s * 0.6f, y - s * 0.2f); p.lineTo(x + s * 0.05f, y - s * 0.2f); p.close();
                    c.drawPath(p, glyphFill);
                    break;
                case 6:   // Wind: three gusts
                    for (int i = -1; i <= 1; i++) {
                        Path g = new Path(); float gy = y + i * s * 0.55f, len = i == 0 ? s : s * 0.75f;
                        g.moveTo(x - s, gy); g.lineTo(x + len * 0.5f, gy); g.quadTo(x + len, gy, x + len, gy - s * 0.25f);
                        c.drawPath(g, glyph);
                    }
                    break;
                case 7:   // Almighty: a four-pointed star
                    p.moveTo(x, y - s); p.lineTo(x + s * 0.25f, y - s * 0.25f); p.lineTo(x + s, y); p.lineTo(x + s * 0.25f, y + s * 0.25f);
                    p.lineTo(x, y + s); p.lineTo(x - s * 0.25f, y + s * 0.25f); p.lineTo(x - s, y); p.lineTo(x - s * 0.25f, y - s * 0.25f); p.close();
                    c.drawPath(p, glyphFill);
                    break;
                case 8:   // Light: a sun
                    c.drawCircle(x, y, s * 0.38f, glyphFill);
                    for (int i = 0; i < 8; i++) {
                        double t = Math.PI / 4 * i;
                        c.drawLine(x + (float) Math.cos(t) * s * 0.62f, y + (float) Math.sin(t) * s * 0.62f, x + (float) Math.cos(t) * s, y + (float) Math.sin(t) * s, glyph);
                    }
                    break;
                case 9:   // Dark: a crescent
                    p.addCircle(x, y, s * 0.9f, Path.Direction.CW);
                    Path cut = new Path(); cut.addCircle(x + s * 0.45f, y - s * 0.3f, s * 0.75f, Path.Direction.CW);
                    p.op(cut, Path.Op.DIFFERENCE); c.drawPath(p, glyphFill);
                    break;
            }
        }
    }
}
