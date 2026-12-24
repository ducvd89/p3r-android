package dev.p3r;

import android.content.Context;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.StateListDrawable;
import android.widget.Button;

/** The app's colours and shapes. */
final class Look {
    private Look() {}

    static final int BG = 0xFF0E111A, PANEL = 0xE60E111A, TEXT = 0xFFF0F3FA, SOFT = 0xFFDCE2EE, DIM = 0xFF828CA0,
            ACCENT = 0xFF6EA8FF, SELECTED = 0x664678E6, GREEN = 0xFF78DC96, RED = 0xFFFF5A5A, TRACK = 0xFF282E3E,
            GOLD = 0xFFFFD682;
    static final String CREDIT = "Port by ducvd89@gmail.com";
    static final Typeface BOLD = Typeface.create(Typeface.DEFAULT, Typeface.BOLD);

    static int dp(Context c, int v) {
        return Math.round(v * c.getResources().getDisplayMetrics().density);
    }

    static Button button(Context c, String label, Runnable run) {
        Button b = new Button(c);
        b.setText(label);
        b.setAllCaps(false);
        b.setTextColor(TEXT);
        b.setTextSize(18);
        b.setStateListAnimator(null);
        StateListDrawable background = new StateListDrawable();
        background.addState(new int[] {android.R.attr.state_focused}, shape(c, SELECTED | 0xFF000000));
        background.addState(new int[] {android.R.attr.state_pressed}, shape(c, SELECTED | 0xFF000000));
        background.addState(new int[0], shape(c, TRACK));
        b.setBackground(background);
        b.setPadding(dp(c, 28), dp(c, 14), dp(c, 28), dp(c, 14));
        b.setOnClickListener(v -> run.run());
        return b;
    }

    private static GradientDrawable shape(Context c, int colour) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(colour);
        d.setCornerRadius(dp(c, 14));
        d.setStroke(dp(c, 2), ACCENT);
        return d;
    }
}
