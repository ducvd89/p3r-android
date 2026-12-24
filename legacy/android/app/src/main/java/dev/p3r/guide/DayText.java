package dev.p3r.guide;

import android.graphics.Typeface;
import android.text.SpannableStringBuilder;
import android.text.Spanned;
import android.text.style.ForegroundColorSpan;
import android.text.style.LeadingMarginSpan;
import android.text.style.RelativeSizeSpan;
import android.text.style.StyleSpan;
import android.text.style.TypefaceSpan;

import dev.p3r.Wire;

import java.util.List;

/** One day of the guide as Core.guideDay gives it: the days around it and the text with its styles. */
final class DayText {
    final String day, earlier, later, title;
    final CharSequence text;

    private DayText(String[] head, CharSequence text) {
        day = head[1];
        earlier = head[2];
        later = head[3];
        title = head[4];
        this.text = text;
    }

    /** null: nothing, the file cannot be read. */
    static DayText read(String styled) {
        if (styled == null) return null;
        List<String[]> lines = Wire.read(styled);
        if (lines.size() < 2 || lines.get(0).length < 5) return null;
        SpannableStringBuilder text = new SpannableStringBuilder(lines.get(1).length > 1 ? lines.get(1)[1] : "");
        for (String[] mark : lines.subList(2, lines.size())) {
            int from = Integer.parseInt(mark[1]), to = Integer.parseInt(mark[2]);
            text.setSpan(span(Integer.parseInt(mark[3])), from, to, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        }
        return new DayText(lines.get(0), text);
    }

    /** The style numbers of guide/day.rs, in its order. */
    private static Object span(int style) {
        return switch (style) {
            case 0 -> new TypefaceSpan(Style.HEAD);
            case 1 -> new RelativeSizeSpan(1.2f);
            case 2 -> new ForegroundColorSpan(Style.CYAN);
            case 3 -> new ForegroundColorSpan(Style.GOLD);
            case 4 -> new ForegroundColorSpan(Style.DIM);
            case 5 -> new ForegroundColorSpan(Style.RED);
            case 6 -> new Style.Tag();
            case 7 -> new StyleSpan(Typeface.ITALIC);
            case 8 -> new StyleSpan(Typeface.BOLD);
            case 9 -> new LeadingMarginSpan.Standard(24);
            default -> new LeadingMarginSpan.Standard(0, 40);
        };
    }
}
