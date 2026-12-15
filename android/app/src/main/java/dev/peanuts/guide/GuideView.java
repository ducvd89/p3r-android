package dev.peanuts.guide;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.DashPathEffect;
import android.graphics.Paint;
import android.os.Handler;
import android.os.Looper;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import java.time.LocalDate;
import java.util.Locale;
import java.util.Map;

/**
 * The guide's page (P3Style): the day the game is on (the host's guide_date, read once a second through dev.peanuts.Bridge.values) in a slanted banner, its
 * entries as text, and ◀ ▶ to read other days (TODAY goes back to following the game). On the bottom screen (dev.peanuts.ui.GameScreen, the Guide page) with a
 * one-line frame rate and frame-time chart ({@link #withStats}); over the game ({@link GuideFloat}) smaller ({@link #compact}). Runs in the game's process.
 */
public final class GuideView extends LinearLayout {
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private final String titleId;
    private final TextView date, weekday, sub, body;
    private final ScrollView scroll;
    private final P3Style.Ground ground = new P3Style.Ground();
    private FpsLine fpsLine;
    private Guide guide;
    private boolean loading, following = true;
    private String shown, live, liveShown;
    private String firstLive;   // the first date the host gave in this run (the game keeps a default 4/6 until a save is loaded)
    private boolean moved;      // the date changed since then: a save is loaded or a day went by
    /** GuideStage: told when the game's date moves (a day went by, a save was loaded) */
    interface Watcher { void day(String from, String to); }
    Watcher watcher;
    String liveDate() { return live; }
    boolean dateMoved() { return moved; }
    private final Runnable tick = new Runnable() { @Override public void run() { poll(); UI.postDelayed(this, 1000); } };

    public GuideView(Context c, String titleId) {
        super(c);
        this.titleId = titleId;
        setOrientation(VERTICAL);
        setBackground(ground);
        int pad = dp(12);
        setPadding(pad, pad, pad, pad);

        LinearLayout bar = new LinearLayout(c);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout banner = new LinearLayout(c);
        banner.setGravity(Gravity.BOTTOM);
        banner.setBackground(new P3Style.Slant(P3Style.BLUE));
        banner.setPadding(dp(18), dp(2), dp(20), dp(4));
        date = text(c, 30, P3Style.HEAD, 0xFFFFFFFF);
        weekday = text(c, 15, P3Style.HEAD, P3Style.CYAN);
        weekday.setPadding(dp(8), 0, 0, dp(4));
        banner.addView(date); banner.addView(weekday);
        bar.addView(banner);
        bar.addView(new View(c), new LayoutParams(0, 1, 1));
        TextView prev = key(c, "◀"), today = key(c, "TODAY"), next = key(c, "▶");
        bar.addView(prev); bar.addView(today); bar.addView(next);
        addView(bar);

        sub = text(c, 11.5f, P3Style.HEAD, P3Style.DIM);
        sub.setPadding(dp(4), dp(6), 0, dp(4));
        addView(sub);
        View rule = new View(c); rule.setBackgroundColor(P3Style.CYAN);
        addView(rule, new LayoutParams(LayoutParams.MATCH_PARENT, dp(2)));

        scroll = new ScrollView(c);
        scroll.setVerticalScrollBarEnabled(false);
        body = text(c, 15, P3Style.BODY, P3Style.ICE);
        body.setLineSpacing(0, 1.15f);
        body.setPadding(dp(4), dp(10), dp(4), dp(28));
        scroll.addView(body);
        addView(scroll, new LayoutParams(LayoutParams.MATCH_PARENT, 0, 1));

        prev.setOnClickListener(v -> { pop(v); browse(-1); });
        next.setOnClickListener(v -> { pop(v); browse(1); });
        today.setOnClickListener(v -> { pop(v); following = true; if (live != null && guide != null) show(guide.dayFor(live), live); });
        date.setText("GUIDE");
    }

    private TextView text(Context c, float sp, android.graphics.Typeface tf, int color) {
        TextView t = new TextView(c); t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp); t.setTypeface(tf); t.setTextColor(color); t.setIncludeFontPadding(false); return t;
    }
    private TextView key(Context c, String label) {
        TextView k = text(c, 15, P3Style.HEAD, 0xFFFFFFFF);
        k.setText(label); k.setGravity(Gravity.CENTER);
        k.setBackground(new P3Style.Slant(0x554FD8FF));
        k.setPadding(dp(14), dp(8), dp(14), dp(8));
        LayoutParams lp = new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT); lp.leftMargin = dp(4);
        k.setLayoutParams(lp);
        k.setFocusable(false);   // a gamepad's D-pad stays the game's
        return k;
    }
    private static void pop(View v) { v.animate().scaleX(0.88f).scaleY(0.88f).setDuration(70).withEndAction(() -> v.animate().scaleX(1f).scaleY(1f).setDuration(140).start()).start(); }
    private int dp(float v) { return Math.round(v * getResources().getDisplayMetrics().density); }

    /** The bottom screen's line: frame rate, frame time and the last frames as bars */
    public void withStats() {
        if (fpsLine != null) return;
        fpsLine = new FpsLine(getContext());
        addView(fpsLine, 1, new LayoutParams(LayoutParams.MATCH_PARENT, dp(34)));
    }
    /** Smaller, for the panel over the game */
    public void compact() {
        body.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f); date.setTextSize(TypedValue.COMPLEX_UNIT_SP, 22); weekday.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        sub.setTextSize(TypedValue.COMPLEX_UNIT_SP, 10); int p = dp(8); setPadding(p, p, p, p);
    }
    /** The ground's opacity, for the panel over the game (0..255) */
    public void backdrop(int alpha) { ground.setAlpha(alpha); }

    @Override protected void onAttachedToWindow() { super.onAttachedToWindow(); load(); UI.post(tick); }
    @Override protected void onDetachedFromWindow() { UI.removeCallbacks(tick); super.onDetachedFromWindow(); }

    private int generation = -1;   // Guide.generation the page was loaded at: another guide put in use loads again

    private void load() {
        if (guide != null || loading) return;
        generation = Guide.generation;
        if (!Guide.installed(getContext(), titleId)) { date.setText("GUIDE"); weekday.setText(""); sub.setText(""); body.setText("Install a day-by-day guide in the game menu › Peanuts › Guide."); return; }
        loading = true;
        sub.setText("LOADING");
        Context c = getContext().getApplicationContext();
        new Thread(() -> { Guide g = Guide.get(c, titleId); UI.post(() -> { loading = false; guide = g; if (g != null) { Guide.enable(); poll(); } else body.setText("The guide file cannot be read: import it again."); }); }, "peanuts-guide").start();
    }

    private void poll() {
        if (guide != null && generation != Guide.generation) { guide = null; shown = null; liveShown = null; load(); return; }
        if (guide == null) { if (!loading && Guide.installed(getContext(), titleId)) load(); return; }
        Map<String, String> v = dev.peanuts.Bridge.values();
        String d = v.get("guide_date");
        if (d != null && Guide.order(d) >= 0) {
            if (firstLive == null) firstLive = d;
            if (live != null && !live.equals(d)) { moved = true; if (watcher != null) watcher.day(live, d); }
            else if (!d.equals(firstLive)) moved = true;
            live = d;
        }
        if (!following) return;
        if (live == null) { if (shown == null) { show(guide.first(), null); sub.setText("WAITING FOR THE IN-GAME DATE  |  " + guide.title.toUpperCase(Locale.ROOT)); } return; }
        String day = guide.dayFor(live);
        if (day == null) day = guide.first();
        if (!day.equals(shown) || !live.equals(liveShown)) show(day, live);
    }

    private void browse(int dir) {
        if (guide == null) return;
        following = false;
        show(guide.step(shown != null ? shown : guide.first(), dir), live);
    }

    private void show(String day, String forDate) {
        if (day == null || guide == null) return;
        boolean changed = !day.equals(shown);
        shown = day; liveShown = forDate;
        date.setText(Guide.label(day));
        weekday.setText(weekdayOf(day));
        String note = forDate == null ? "" : !following ? "BROWSING  |  GAME " + Guide.label(forDate) + "  |  " : forDate.equals(day) ? "TODAY  |  " : "GAME " + Guide.label(forDate) + "  |  NOTHING NEW SINCE " + Guide.label(day) + "  |  ";
        sub.setText(note + guide.title.toUpperCase(Locale.ROOT));
        body.setText(guide.text(day));
        if (changed) {   // the day's text comes in from a little below, the banner from the left
            scroll.scrollTo(0, 0);
            body.setAlpha(0f); body.setTranslationY(dp(14)); body.animate().alpha(1f).translationY(0).setDuration(260).setInterpolator(new android.view.animation.DecelerateInterpolator()).start();
            View banner = (View) date.getParent();
            banner.setTranslationX(-dp(24)); banner.setAlpha(0.4f); banner.animate().translationX(0).alpha(1f).setDuration(220).setInterpolator(new android.view.animation.DecelerateInterpolator()).start();
        }
    }
    /** The weekday of a day in the game's year (April 2009 to March 2010) */
    static String weekdayOf(String mmdd) {
        try { int m = Integer.parseInt(mmdd.substring(0, 2)), d = Integer.parseInt(mmdd.substring(3, 5)); return LocalDate.of(m >= 4 ? 2009 : 2010, m, d).getDayOfWeek().toString(); }
        catch (Exception e) { return ""; }
    }

    /** FPS, the game's frame time and its last 30 s as bars against 33.3 ms, four times a second: the host's own numbers for the game's frames (InGamePanel.gameFps: Native.fps, as
     *  the overlay on the game reads them), not the frames the display shows */
    private static final class FpsLine extends View {
        private static final int N = 120;
        private final float[] hist = new float[N], r = new float[6];
        private int n, at;
        private float fps, ms;
        private final Paint txt = new Paint(Paint.ANTI_ALIAS_FLAG), num = new Paint(Paint.ANTI_ALIAS_FLAG), bar = new Paint(), over = new Paint(), target = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Runnable tick = new Runnable() { @Override public void run() { read(); invalidate(); postDelayed(this, 250); } };
        FpsLine(Context c) {
            super(c);
            float d = c.getResources().getDisplayMetrics().density;
            txt.setTypeface(P3Style.HEAD); txt.setColor(P3Style.CYAN); txt.setTextSize(12 * d);
            num.setTypeface(P3Style.HEAD); num.setColor(0xFFFFFFFF); num.setTextSize(20 * d);
            bar.setColor(P3Style.CYAN); over.setColor(P3Style.GOLD);
            target.setColor(0x88FFFFFF); target.setStrokeWidth(d); target.setStyle(Paint.Style.STROKE); target.setPathEffect(new DashPathEffect(new float[]{4 * d, 4 * d}, 0));
        }
        @Override protected void onAttachedToWindow() { super.onAttachedToWindow(); post(tick); }
        @Override protected void onDetachedFromWindow() { removeCallbacks(tick); super.onDetachedFromWindow(); }
        private void read() {
            if (!dev.nxnative.android.InGamePanel.gameFps(r) || !(r[0] > 0)) { fps = 0; ms = 0; return; }
            fps = r[0]; ms = r[2] > 0 ? r[2] : 1000f / r[0];
            hist[at] = ms; at = (at + 1) % N; if (n < N) n++;
        }
        @Override protected void onDraw(Canvas c) {
            float d = getResources().getDisplayMetrics().density, h = getHeight(), w = getWidth(), base = h * 0.72f;
            float x = 4 * d;
            c.drawText("FPS", x, base, txt); x += txt.measureText("FPS ") + 2 * d;
            String f = fps > 0 ? String.format(Locale.ROOT, "%.0f", fps) : "--"; c.drawText(f, x, base, num); x += num.measureText(f + " ") + 6 * d;
            String m = ms > 0 ? String.format(Locale.ROOT, "%.1f", ms) : "--"; c.drawText(m, x, base, num); x += num.measureText(m);
            c.drawText(" MS", x, base, txt); x += txt.measureText(" MS ") + 10 * d;
            // the chart: newest at the right, 0 to 66.7 ms over the line's height, the 30 fps target dashed
            float left = x, right = w - 4 * d, top = 2 * d, bot = h - 2 * d, scale = (bot - top) / 66.7f, bw = (right - left) / N;
            for (int i = 0; i < n; i++) {
                float v = Math.min(hist[((at - 1 - i) % N + N) % N], 66.7f), bx = right - (i + 1) * bw;
                c.drawRect(bx, bot - v * scale, bx + bw * 0.7f, bot, v > 34.5f ? over : bar);
            }
            float ty = bot - 33.3f * scale; c.drawLine(left, ty, right, ty, target);
        }
    }
}
