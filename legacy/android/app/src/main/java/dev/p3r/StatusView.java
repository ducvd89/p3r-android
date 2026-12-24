package dev.p3r;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.text.Layout;
import android.text.StaticLayout;
import android.text.TextPaint;
import android.view.Gravity;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.LinearLayout;

/** The full page of the start, the preparing step and every problem: title, message, progress bar, buttons. */
final class StatusView extends FrameLayout {
    private final Page page;
    private final LinearLayout buttons;

    StatusView(Context c) {
        super(c);
        setBackgroundColor(Look.BG);
        page = new Page(c);
        addView(page, new LayoutParams(-1, -1));
        buttons = new LinearLayout(c);
        buttons.setOrientation(LinearLayout.HORIZONTAL);
        LayoutParams p = new LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.START);
        p.leftMargin = Math.round(c.getResources().getDisplayMetrics().widthPixels * 0.08f);
        p.bottomMargin = Look.dp(c, 110);
        addView(buttons, p);
    }

    /** fraction below 0: no bar. */
    void show(String heading, String message, float fraction, boolean error, String hint) {
        page.title = AppInfo.name(getContext());
        page.heading = heading;
        page.message = message;
        page.fraction = fraction;
        page.error = error;
        page.hint = hint;
        page.invalidate();
    }

    void message(String heading, String message, boolean error) {
        show(heading, message, -1, error, "");
    }

    /** Label, action, label, action...; the first one has the focus. */
    void buttons(Object... pairs) {
        buttons.removeAllViews();
        for (int i = 0; i + 1 < pairs.length; i += 2) {
            View b = Look.button(getContext(), (String) pairs[i], (Runnable) pairs[i + 1]);
            LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(-2, -2);
            p.rightMargin = Look.dp(getContext(), 14);
            buttons.addView(b, p);
        }
        if (buttons.getChildCount() > 0) buttons.getChildAt(0).requestFocus();
    }

    private static final class Page extends View {
        String title = "", heading = "", message = "", hint = "";
        float fraction = -1;
        boolean error;
        private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final TextPaint text = new TextPaint(Paint.ANTI_ALIAS_FLAG);

        Page(Context c) {
            super(c);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            float s = getHeight() / 1080f, x = getWidth() * 0.08f, width = getWidth() * 0.84f;
            line(canvas, title, x, 120 * s, 40 * s, Look.ACCENT, true, width);
            float y = block(canvas, heading, x, 196 * s, 56 * s, error ? Look.RED : Look.TEXT, true, width) + 36 * s;
            if (fraction >= 0) {
                float h = 28 * s;
                fill.setColor(Look.TRACK);
                canvas.drawRoundRect(x, y, x + width, y + h, h / 2, h / 2, fill);
                fill.setColor(Look.ACCENT);
                canvas.drawRoundRect(x, y, x + Math.max(h, width * Math.min(1, fraction)), y + h, h / 2, h / 2, fill);
                y += h + 24 * s;
            }
            if (!message.isEmpty()) block(canvas, message, x, y, 34 * s, Look.SOFT, false, width);
            if (!hint.isEmpty()) block(canvas, hint, x, getHeight() - 250 * s, 28 * s, Look.DIM, false, width);
            line(canvas, Look.CREDIT, x, getHeight() - 24 * s, 18 * s, Look.DIM, false, width);
        }

        private void line(Canvas canvas, String s, float x, float baseline, float size, int colour, boolean bold, float width) {
            style(size, colour, bold);
            canvas.drawText(s, x, baseline, text);
        }

        /** Wrapped text from top; returns where it ends. */
        private float block(Canvas canvas, String s, float x, float top, float size, int colour, boolean bold, float width) {
            if (s.isEmpty()) return top;
            style(size, colour, bold);
            StaticLayout l = StaticLayout.Builder.obtain(s, 0, s.length(), text, Math.max(1, (int) width))
                    .setAlignment(Layout.Alignment.ALIGN_NORMAL).setLineSpacing(0, 1.15f).build();
            canvas.save();
            canvas.translate(x, top);
            l.draw(canvas);
            canvas.restore();
            return top + l.getHeight();
        }

        private void style(float size, int colour, boolean bold) {
            text.setTextSize(size);
            text.setColor(colour);
            text.setTypeface(bold ? Look.BOLD : android.graphics.Typeface.DEFAULT);
        }
    }
}
