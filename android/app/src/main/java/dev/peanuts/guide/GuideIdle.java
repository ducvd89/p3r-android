package dev.peanuts.guide;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RadialGradient;
import android.graphics.Shader;
import android.os.SystemClock;
import android.view.View;

import java.util.Calendar;
import java.util.Locale;

/**
 * The bottom screen's card while the game starts ({@link #STARTING}) and while it is on its title screen or main menu ({@link #MENU}), in the guide's look
 * (P3Style, no art of the game's): slanted light bands drifting over the navy ground, a moon that turns through its phases and glows, the game's name, a line
 * of what it waits for, and the time (in the hour after midnight the ground turns green: the Dark Hour). In the game ({@link #GAME}) it fades away.
 */
final class GuideIdle extends View {
    static final int STARTING = 0, MENU = 1, GAME = 2;
    private static final int DARK = 0xFF06231A, DARK_BAND = 0x3349FF9E;
    private int mode = MENU;
    private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final long t0 = SystemClock.uptimeMillis();

    GuideIdle(Context c) { super(c); setClickable(true); }

    void mode(int m) {
        mode = m;
        if (m == GAME) { animate().alpha(0f).setDuration(450).withEndAction(() -> { if (mode == GAME) setVisibility(GONE); }).start(); return; }
        animate().cancel();
        setVisibility(VISIBLE);
        animate().alpha(1f).setDuration(300).start();
        invalidate();
    }

    @Override protected void onDraw(Canvas c) {
        float w = getWidth(), h = getHeight(), d = getResources().getDisplayMetrics().density;
        float t = (SystemClock.uptimeMillis() - t0) / 1000f;
        Calendar now = Calendar.getInstance();
        boolean darkHour = now.get(Calendar.HOUR_OF_DAY) == 0;

        // the ground and its drifting bands
        p.setShader(new LinearGradient(0, 0, w * 0.4f, h, darkHour ? 0xFF020F0B : P3Style.NAVY, darkHour ? DARK : P3Style.ROYAL, Shader.TileMode.CLAMP));
        c.drawRect(0, 0, w, h, p); p.setShader(null);
        float speed = mode == STARTING ? 0.18f : 0.05f;
        for (int i = 0; i < 3; i++) {
            float f = ((t * speed + i / 3f) % 1f), x = -w * 0.5f + f * w * 2f, bw = w * (0.10f + 0.06f * i);
            p.setColor(darkHour ? DARK_BAND : (i == 1 ? 0x224FD8FF : 0x161F4DFF));
            Path s = new Path(); s.moveTo(x, 0); s.lineTo(x + bw, 0); s.lineTo(x + bw - h * 0.6f, h); s.lineTo(x - h * 0.6f, h); s.close();
            c.drawPath(s, p);
        }

        // the moon: one phase every 1.5 s on the start card, slowly on the menu; its glow breathes
        float r = Math.min(w, h) * 0.13f, cx = w * 0.84f, cy = h * 0.30f;
        float glow = 0.55f + 0.25f * (float) Math.sin(t * 2.0);
        p.setShader(new RadialGradient(cx, cy, r * 2.2f, (Math.round(0x66 * glow) << 24) | (darkHour ? 0x7DFFB0 : 0x9FD8FF), 0x00000000, Shader.TileMode.CLAMP));
        c.drawCircle(cx, cy, r * 2.2f, p); p.setShader(null);
        DayChange.moon(c, p, cx, cy, r, (t * (mode == STARTING ? 0.12f : 0.02f)) % 1f, darkHour ? 0xFFCFFFE2 : 0xFFF2F6FF, darkHour ? 0xFF0B3325 : 0xFF0E1B4A);

        // the words
        float x = w * 0.07f;
        p.setTypeface(P3Style.HEAD);
        p.setColor(P3Style.CYAN); p.setTextSize(h * 0.055f);
        String head = mode == STARTING ? "STARTING THE GAME" : darkHour ? "THE DARK HOUR" : "";   // the title screen: no label (the owner's call)
        if (!head.isEmpty()) c.drawText(head, x, h * 0.20f, p);
        p.setColor(0xFFFFFFFF); p.setTextSize(h * 0.13f);
        c.drawText("PERSONA 3", x, h * 0.36f, p);
        p.setColor(P3Style.CYAN);
        c.drawText("RELOAD", x + h * 0.04f, h * 0.49f, p);
        p.setTypeface(P3Style.BODY); p.setColor(P3Style.ICE); p.setTextSize(h * 0.042f);
        String line = mode == STARTING ? "Getting the game ready" : "";   // the title screen: no line
        if (!line.isEmpty()) c.drawText(line, x, h * 0.60f, p);
        if (mode == STARTING) {   // three dots that light one after the other
            float dx = x + p.measureText(line) + 8 * d;
            for (int i = 0; i < 3; i++) { float a = 0.3f + 0.7f * Math.max(0f, (float) Math.sin(t * 4 - i * 0.9f)); p.setColor(((Math.round(255 * a)) << 24) | 0x4FD8FF); c.drawCircle(dx + i * 9 * d, h * 0.60f - 4 * d, 2.6f * d, p); }
        }

        // the clock
        p.setTypeface(P3Style.HEAD); p.setColor(0xFFFFFFFF); p.setTextSize(h * 0.15f);
        boolean colon = (now.get(Calendar.SECOND) & 1) == 0;
        String hm = String.format(Locale.ROOT, "%02d%s%02d", now.get(Calendar.HOUR_OF_DAY), colon ? ":" : " ", now.get(Calendar.MINUTE));
        c.drawText(hm, x, h * 0.86f, p);
        float hx = x + p.measureText("00:00") + 10 * d;
        p.setTextSize(h * 0.045f); p.setColor(P3Style.CYAN);
        c.drawText(now.getDisplayName(Calendar.DAY_OF_WEEK, Calendar.LONG, Locale.ENGLISH).toUpperCase(Locale.ROOT), hx, h * 0.80f, p);
        p.setColor(P3Style.DIM);
        c.drawText((now.get(Calendar.MONTH) + 1) + "/" + now.get(Calendar.DAY_OF_MONTH), hx, h * 0.86f, p);

        if (mode != GAME) postInvalidateDelayed(33);   // 30 frames a second: enough for slow bands and the moon
    }
}
