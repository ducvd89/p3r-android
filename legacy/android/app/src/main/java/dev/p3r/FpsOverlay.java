package dev.p3r;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.os.Handler;
import android.view.Gravity;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.widget.TextView;

import java.nio.ByteBuffer;
import java.util.Locale;

/**
 * The frame rate in the top right corner. The host draws it into the game's picture, so that no view sits over the surface; a small view
 * shows it only when the host cannot.
 */
final class FpsOverlay {
    private static final long TICK_MS = 500;
    private static final int SLOT = 1;

    private final Activity activity;
    private final Handler main;
    private final Settings settings;
    private final Runnable tick = this::tick;
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final float[] fps = new float[6];
    private ViewGroup root;
    private TextView view;
    private String drawn;
    private boolean running;

    FpsOverlay(Activity a, Settings settings, Handler main) {
        activity = a;
        this.settings = settings;
        this.main = main;
        paint.setTextSize(Look.dp(a, 8));
        paint.setColor(0xFFFFFFFF);
    }

    void start(ViewGroup parent) {
        root = parent;
        running = true;
        main.removeCallbacks(tick);
        main.post(tick);
    }

    void stop() {
        running = false;
        main.removeCallbacks(tick);
    }

    private void tick() {
        if (!running) return;
        String text = null;
        if (settings.file(Settings.LAUNCHER).getBoolean("overlay", true)) {
            text = Host.fps(fps) ? String.format(Locale.ROOT, "%.0f fps  %.1f ms", fps[0], fps[2]) : "-- fps";
        }
        show(text);
        main.postDelayed(tick, TICK_MS);
    }

    private void show(String text) {
        boolean host = Host.overlayState() >= 0;
        if (!java.util.Objects.equals(text, drawn)) {
            drawn = text;
            draw(text);
        }
        boolean inView = text != null && !host;
        if (!inView) {
            if (view != null) root.removeView(view);
            view = null;
            return;
        }
        if (view == null) {
            view = new TextView(activity);
            view.setTextSize(8);
            view.setTextColor(0xFFFFFFFF);
            view.setBackgroundColor(0x80000000);
            root.addView(view, new FrameLayout.LayoutParams(-2, -2, Gravity.TOP | Gravity.END));
        }
        view.setText(text);
    }

    private void draw(String text) {
        if (text == null) {
            Host.overlaySet(SLOT, null, 0, 0, 0);
            return;
        }
        int pad = Look.dp(activity, 4);
        int w = (int) Math.ceil(paint.measureText(text)) + 2 * pad, h = (int) Math.ceil(paint.getFontSpacing()) + pad;
        Bitmap b = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
        Canvas c = new Canvas(b);
        c.drawColor(0x80000000);
        c.drawText(text, pad, pad / 2f - paint.ascent(), paint);
        ByteBuffer pixels = ByteBuffer.allocateDirect(b.getByteCount());
        b.copyPixelsToBuffer(pixels);
        Host.overlaySet(SLOT, pixels, w, h, b.getRowBytes());
        b.recycle();
    }
}
