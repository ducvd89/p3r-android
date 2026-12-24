package dev.p3r.guide;

import android.content.Context;
import android.graphics.drawable.GradientDrawable;
import android.os.Handler;
import android.os.Looper;
import android.text.SpannableStringBuilder;
import android.text.Spanned;
import android.text.style.RelativeSizeSpan;
import android.widget.ScrollView;
import android.widget.TextView;

import java.io.File;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

import dev.p3r.Core;

/** The on-screen guide: what today's page of the guide says and nothing else, as high as it needs to be. */
final class DayPanel extends ScrollView {
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final ExecutorService READER = Executors.newSingleThreadExecutor();

    private final GuideFiles files;
    private final TextView body;
    private int highest;
    private final GradientDrawable ground = new GradientDrawable();
    private String asked = "";
    private boolean today;

    DayPanel(Context c, GuideFiles files) {
        super(c);
        this.files = files;
        setVerticalScrollBarEnabled(false);
        setFocusable(false);   // a gamepad's D-pad stays the game's
        ground.setColor(Style.NAVY);
        ground.setCornerRadius(Style.dp(c, 6));
        setBackground(ground);
        body = Style.text(c, 11.5f, Style.BODY, Style.ICE);
        int side = Style.dp(c, 8), top = Style.dp(c, 6);
        body.setPadding(side, top, side, top);
        addView(body);
    }

    void highest(int pixels) {
        highest = pixels;
    }

    void backdrop(int alpha) {
        ground.setAlpha(alpha);
    }

    /** The guide has a page for the game's date; without one the panel stays away. */
    boolean today() {
        return today;
    }

    /** The game's date ("MM-DD", null not known yet), once a second. */
    void tick(String date) {
        File file = files.current();
        if (file == null || date == null) {
            asked = "";
            today = false;
            return;
        }
        String path = file.getPath(), request = path + ' ' + file.lastModified() + ' ' + date;
        if (request.equals(asked)) return;
        asked = request;
        int number = Integer.parseInt(date.substring(0, 2)) * 100 + Integer.parseInt(date.substring(3));
        READER.execute(() -> {
            DayText day = DayText.read(Core.guideDay(path, number));
            UI.post(() -> {
                if (!request.equals(asked)) return;
                today = day != null && day.day.equals(date) && day.text.length() > 0;
                if (!today) return;
                body.setText(tight(day.text));
                scrollTo(0, 0);
            });
        });
    }

    /** The page's text with half a line between the times of day and none under their names. */
    private static CharSequence tight(CharSequence text) {
        SpannableStringBuilder t = new SpannableStringBuilder(text);
        while (t.length() > 0 && t.charAt(t.length() - 1) == '\n') t.delete(t.length() - 1, t.length());
        for (int i = t.length() - 1; i > 0; i--) {
            if (t.charAt(i) != '\n' || t.charAt(i - 1) != '\n') continue;
            int from = i - 1;
            while (from > 0 && t.charAt(from - 1) != '\n') from--;
            if (t.charAt(from) == '◆') t.setSpan(new RelativeSizeSpan(0.5f), i, i + 1, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            else t.delete(i, i + 1);
            i = from;
        }
        return t;
    }

    @Override protected void onMeasure(int w, int h) {
        super.onMeasure(w, MeasureSpec.makeMeasureSpec(highest, MeasureSpec.AT_MOST));
    }
}
