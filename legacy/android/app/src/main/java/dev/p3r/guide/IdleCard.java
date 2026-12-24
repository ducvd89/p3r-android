package dev.p3r.guide;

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
 * The card while the game starts and on its title screen: drifting light bands, a moon going through its
 * phases, the game's name and the time (green in the hour after midnight). In the game it fades away.
 */
final class IdleCard extends View {
    private static final int DARK_TOP = 0xFF020F0B, DARK = 0xFF06231A, DARK_BAND = 0x3349FF9E;

    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG), ground = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path band = new Path();
    private final Moon moon = new Moon();
    private final long born = SystemClock.uptimeMillis();
    private Calendar now = Calendar.getInstance();
    private int mode = Logic.MENU;
    private Shader day, night, dayGlow, nightGlow;
    private long second = -1;
    private int wordsMode = -1, wordsHour = -1;
    private String[] words;
    private String clock = "", weekday = "", date = "";

    IdleCard(Context c) {
        super(c);
        setClickable(true);
    }

    void mode(int m) {
        mode = m;
        if (m == Logic.GAME) {
            animate().alpha(0f).setDuration(450).withEndAction(() -> {
                if (mode == Logic.GAME) setVisibility(GONE);
            }).start();
            return;
        }
        animate().cancel();
        setVisibility(VISIBLE);
        animate().alpha(1f).setDuration(300).start();
        invalidate();
    }

    @Override protected void onSizeChanged(int w, int h, int oldW, int oldH) {
        day = new LinearGradient(0, 0, w * 0.4f, h, Style.NAVY, Style.ROYAL, Shader.TileMode.CLAMP);
        night = new LinearGradient(0, 0, w * 0.4f, h, DARK_TOP, DARK, Shader.TileMode.CLAMP);
        float r = Math.min(w, h) * 0.13f, x = w * 0.84f, y = h * 0.30f;
        dayGlow = new RadialGradient(x, y, r * 2.2f, 0xFF9FD8FF, 0x00000000, Shader.TileMode.CLAMP);
        nightGlow = new RadialGradient(x, y, r * 2.2f, 0xFF7DFFB0, 0x00000000, Shader.TileMode.CLAMP);
    }

    /** The clock's texts, made again only when the second turns. */
    private void readClock() {
        long ms = System.currentTimeMillis();
        if (ms / 1000 == second) return;
        if (second / 60 != ms / 60000) now = Calendar.getInstance();   // the phone may change its time zone
        second = ms / 1000;
        now.setTimeInMillis(ms);
        int hour = now.get(Calendar.HOUR_OF_DAY), minute = now.get(Calendar.MINUTE);
        String colon = (now.get(Calendar.SECOND) & 1) == 0 ? ":" : " ";
        clock = String.format(Locale.ROOT, "%02d%s%02d", hour, colon, minute);
        weekday = now.getDisplayName(Calendar.DAY_OF_WEEK, Calendar.LONG, Locale.ENGLISH).toUpperCase(Locale.ROOT);
        date = (now.get(Calendar.MONTH) + 1) + "/" + now.get(Calendar.DAY_OF_MONTH);
    }

    @Override protected void onDraw(Canvas c) {
        float w = getWidth(), h = getHeight(), d = getResources().getDisplayMetrics().density;
        float t = (SystemClock.uptimeMillis() - born) / 1000f;
        readClock();
        int hour = now.get(Calendar.HOUR_OF_DAY);
        boolean darkHour = hour == 0, starting = mode == Logic.STARTING;
        if (wordsMode != mode || wordsHour != hour) {
            wordsMode = mode;
            wordsHour = hour;
            words = words(mode, hour);
        }

        ground.setShader(darkHour ? night : day);
        c.drawRect(0, 0, w, h, ground);
        float speed = starting ? 0.18f : 0.05f;
        for (int i = 0; i < 3; i++) {
            float f = (t * speed + i / 3f) % 1f, x = -w * 0.5f + f * w * 2f, width = w * (0.10f + 0.06f * i);
            paint.setColor(darkHour ? DARK_BAND : i == 1 ? 0x224FD8FF : 0x161F4DFF);
            band.reset();
            Style.slant(band, x, x + width, h * 0.6f, h);
            c.drawPath(band, paint);
        }

        float r = Math.min(w, h) * 0.13f, cx = w * 0.84f, cy = h * 0.30f;
        float breath = 0.55f + 0.25f * (float) Math.sin(t * 2.0);
        // the glow is faint: it is dimmed by the last band's alpha as well as by its own breathing
        int last = paint.getColor() >>> 24;
        paint.setShader(darkHour ? nightGlow : dayGlow);
        paint.setAlpha(Math.round(Math.round(0x66 * breath) * last / 255f));
        c.drawCircle(cx, cy, r * 2.2f, paint);
        paint.setShader(null);
        moon.draw(c, cx, cy, r, (t * (starting ? 0.12f : 0.02f)) % 1f, darkHour ? 0xFFCFFFE2 : 0xFFF2F6FF, darkHour ? 0xFF0B3325 : 0xFF0E1B4A);

        float x = w * 0.07f;
        String head = words[0], line = words[1];
        paint.setTypeface(Style.HEAD);
        paint.setColor(Style.CYAN);
        paint.setTextSize(h * 0.055f);
        if (!head.isEmpty()) c.drawText(head, x, h * 0.20f, paint);
        paint.setColor(0xFFFFFFFF);
        paint.setTextSize(h * 0.13f);
        c.drawText(words[2], x, h * 0.36f, paint);
        paint.setColor(Style.CYAN);
        c.drawText(words[3], x + h * 0.04f, h * 0.49f, paint);
        paint.setTypeface(Style.BODY);
        paint.setColor(Style.ICE);
        paint.setTextSize(h * 0.042f);
        if (!line.isEmpty()) c.drawText(line, x, h * 0.60f, paint);
        if (starting) {   // three dots that light one after the other
            float dots = x + paint.measureText(line) + 8 * d;
            for (int i = 0; i < 3; i++) {
                float a = 0.3f + 0.7f * Math.max(0f, (float) Math.sin(t * 4 - i * 0.9f));
                paint.setColor(Math.round(255 * a) << 24 | 0x4FD8FF);
                c.drawCircle(dots + i * 9 * d, h * 0.60f - 4 * d, 2.6f * d, paint);
            }
        }

        paint.setTypeface(Style.HEAD);
        paint.setColor(0xFFFFFFFF);
        paint.setTextSize(h * 0.15f);
        c.drawText(clock, x, h * 0.86f, paint);
        float beside = x + paint.measureText("00:00") + 10 * d;
        paint.setTextSize(h * 0.045f);
        paint.setColor(Style.CYAN);
        c.drawText(weekday, beside, h * 0.80f, paint);
        paint.setColor(Style.DIM);
        c.drawText(date, beside, h * 0.86f, paint);

        if (mode != Logic.GAME) postInvalidateDelayed(33);   // 30 frames a second are enough for slow bands
    }

    private static String[] words(int mode, int hour) {
        return Logic.cardWords(mode, hour).split("\t", -1);
    }
}
