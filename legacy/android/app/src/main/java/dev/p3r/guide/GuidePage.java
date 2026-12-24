package dev.p3r.guide;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.view.Gravity;
import android.view.View;
import android.view.animation.DecelerateInterpolator;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import dev.p3r.Core;

import java.io.File;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * The guide's page: the day the game is on in a slanted banner, its text, and ◀ ▶ to read other days
 * (TODAY goes back to following the game).
 */
final class GuidePage extends LinearLayout {
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final ExecutorService READER = Executors.newSingleThreadExecutor();

    private final GuideFiles files;
    private final TextView date, weekday, sub, body;
    private final ScrollView scroll;
    private final TextView prepare;
    private final Style.Ground ground = new Style.Ground();
    private DayText shown;
    private String live = "", browsing = "", shownFile = "", asked = "";
    private boolean following = true;

    GuidePage(Context c, GuideFiles files) {
        super(c);
        this.files = files;
        setOrientation(VERTICAL);
        setBackground(ground);
        int pad = Style.dp(c, 12);
        setPadding(pad, pad, pad, pad);

        LinearLayout bar = new LinearLayout(c);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout banner = new LinearLayout(c);
        banner.setGravity(Gravity.BOTTOM);
        banner.setBackground(new Style.Slant(Style.BLUE));
        banner.setPadding(Style.dp(c, 18), Style.dp(c, 2), Style.dp(c, 20), Style.dp(c, 4));
        date = Style.text(c, 30, Style.HEAD, 0xFFFFFFFF);
        weekday = Style.text(c, 15, Style.HEAD, Style.CYAN);
        weekday.setPadding(Style.dp(c, 8), 0, 0, Style.dp(c, 4));
        banner.addView(date);
        banner.addView(weekday);
        bar.addView(banner);
        bar.addView(new View(c), new LayoutParams(0, 1, 1));
        bar.addView(key(c, "◀", () -> browse(false)));
        bar.addView(key(c, "TODAY", () -> {
            following = true;
            refresh();
        }));
        bar.addView(key(c, "▶", () -> browse(true)));
        addView(bar);

        sub = Style.text(c, 11.5f, Style.HEAD, Style.DIM);
        sub.setPadding(Style.dp(c, 4), Style.dp(c, 6), 0, Style.dp(c, 4));
        addView(sub);
        View rule = new View(c);
        rule.setBackgroundColor(Style.CYAN);
        addView(rule, new LayoutParams(LayoutParams.MATCH_PARENT, Style.dp(c, 2)));

        scroll = new ScrollView(c);
        scroll.setVerticalScrollBarEnabled(false);
        body = Style.text(c, 15, Style.BODY, Style.ICE);
        body.setLineSpacing(0, 1.15f);
        body.setPadding(Style.dp(c, 4), Style.dp(c, 10), Style.dp(c, 4), Style.dp(c, 28));
        LinearLayout page = new LinearLayout(c);
        page.setOrientation(VERTICAL);
        page.addView(body);
        prepare = key(c, "PREPARE THE GUIDE", () -> {
            Prepare.start(c, said -> { });
            refresh();
        });
        prepare.setVisibility(GONE);
        page.addView(prepare);
        scroll.addView(page);
        addView(scroll, new LayoutParams(LayoutParams.MATCH_PARENT, 0, 1));
        date.setText("GUIDE");
    }

    private TextView key(Context c, String label, Runnable pressed) {
        TextView key = Style.text(c, 15, Style.HEAD, 0xFFFFFFFF);
        key.setText(label);
        key.setGravity(Gravity.CENTER);
        key.setBackground(new Style.Slant(0x554FD8FF));
        key.setPadding(Style.dp(c, 14), Style.dp(c, 8), Style.dp(c, 14), Style.dp(c, 8));
        LayoutParams at = new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        at.leftMargin = Style.dp(c, 4);
        key.setLayoutParams(at);
        key.setOnClickListener(v -> {
            v.animate().scaleX(0.88f).scaleY(0.88f).setDuration(70).withEndAction(() -> v.animate().scaleX(1f).scaleY(1f).setDuration(140).start()).start();
            pressed.run();
        });
        key.setFocusable(false);   // a gamepad's D-pad stays the game's
        return key;
    }

    /** The frame rate line under the banner. */
    void addStats() {
        addView(new FpsLine(getContext()), 1, new LayoutParams(LayoutParams.MATCH_PARENT, Style.dp(getContext(), 34)));
    }

    void backdrop(int alpha) {
        ground.setAlpha(alpha);
    }

    /** Once a second: the game's date ("MM-DD", null not known yet), and a look for another guide. */
    void tick(String gameDate) {
        if (gameDate != null) live = gameDate;
        refresh();
    }

    private void browse(boolean forward) {
        if (shown == null) return;
        following = false;
        browsing = forward ? shown.later : shown.earlier;
        refresh();
    }

    /** Reads the wanted day off the UI thread when the file, the day or the game's date changed. */
    private void refresh() {
        File file = files.current();
        if (file == null) {
            shown = null;
            shownFile = asked = "";
            date.setText("GUIDE");
            weekday.setText("");
            sub.setText("");
            String work = Prepare.work(), said = Prepare.said();
            body.setText(work != null ? work : (said == null ? "" : said + "\n\n") + "There is no day-by-day guide yet. The app can get PowerPyx's "
                    + "walkthrough from powerpyx.com and turn it into one.\n\nThe enemies of a fight show here without it.");
            prepare.setVisibility(work != null ? GONE : VISIBLE);
            return;
        }
        prepare.setVisibility(GONE);
        String stamp = file.getPath() + ' ' + file.lastModified();
        if (!stamp.equals(shownFile) && shown != null) shown = null;
        String want = !following ? browsing : !live.isEmpty() ? live : shown != null ? shown.day : "";
        String request = stamp + ' ' + want + ' ' + live + ' ' + following;
        if (request.equals(asked)) return;
        asked = request;
        if (shown == null) sub.setText("LOADING");
        int number = want.length() == 5 ? Integer.parseInt(want.substring(0, 2)) * 100 + Integer.parseInt(want.substring(3)) : 0;
        String path = file.getPath();
        READER.execute(() -> {
            DayText day = DayText.read(Core.guideDay(path, number));
            UI.post(() -> {
                if (!request.equals(asked)) return;
                shownFile = stamp;
                if (day == null) body.setText("The guide file cannot be read: import it again.");
                else show(day);
            });
        });
    }

    private void show(DayText day) {
        boolean changed = shown == null || !day.day.equals(shown.day);
        shown = day;
        GuideFiles.followDate();
        String[] banner = Logic.banner(day.day).split("\t", -1);
        date.setText(banner[0]);
        weekday.setText(banner[1]);
        sub.setText(Logic.note(day.day, live, following, day.title));
        body.setText(day.text);
        if (!changed) return;
        // the text comes in from a little below, the banner from the left
        scroll.scrollTo(0, 0);
        body.setAlpha(0f);
        body.setTranslationY(Style.dp(getContext(), 14));
        body.animate().alpha(1f).translationY(0).setDuration(260).setInterpolator(new DecelerateInterpolator()).start();
        View top = (View) date.getParent();
        top.setTranslationX(-Style.dp(getContext(), 24));
        top.setAlpha(0.4f);
        top.animate().translationX(0).alpha(1f).setDuration(220).setInterpolator(new DecelerateInterpolator()).start();
    }
}
