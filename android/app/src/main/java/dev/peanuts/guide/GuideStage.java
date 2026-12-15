package dev.peanuts.guide;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.widget.FrameLayout;

/**
 * The guide on the bottom screen (dev.peanuts.ui.GameScreen): the guide's page ({@link GuideView}), and over it a card while the game starts and while it is
 * on its title screen or main menu ({@link GuideIdle}), and the day-change animation when the game's date moves on ({@link DayChange}). The game keeps a
 * default date (4/6) from its start until a save is loaded, so the menu card stays until the date first moves; going back to the title from a loaded save
 * keeps the guide (nothing tells the two apart yet).
 */
public final class GuideStage extends FrameLayout {
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final String DEFAULT_DATE = "04-06";
    private final GuideView page;
    private final GuideIdle idle;
    private final DayChange change;
    private int state = -1;
    private boolean framed;
    private final float[] fps = new float[6];
    private final Runnable tick = new Runnable() { @Override public void run() { decide(); UI.postDelayed(this, 500); } };

    public GuideStage(Context c, String titleId) {
        super(c);
        page = new GuideView(c, titleId);
        addView(page, new LayoutParams(-1, -1));
        idle = new GuideIdle(c);
        addView(idle, new LayoutParams(-1, -1));
        change = new DayChange(c);
        addView(change, new LayoutParams(-1, -1));
        change.setVisibility(GONE);
        page.watcher = (from, to) -> { if (state == GuideIdle.GAME || state == GuideIdle.MENU) change.play(from, to); };
    }

    public void backdrop(int alpha) { page.backdrop(alpha); }
    public void withStats() { page.withStats(); }

    @Override protected void onAttachedToWindow() { super.onAttachedToWindow(); UI.post(tick); }
    @Override protected void onDetachedFromWindow() { UI.removeCallbacks(tick); super.onDetachedFromWindow(); }

    private void decide() {
        String d = page.liveDate();
        if (!framed && dev.nxnative.android.InGamePanel.gameFps(fps) && fps[0] > 0) framed = true;   // the game's first frames: it started
        int s = dev.peanuts.ui.GameScreen.starting() || !framed ? GuideIdle.STARTING : d == null || !page.dateMoved() && DEFAULT_DATE.equals(d) ? GuideIdle.MENU : GuideIdle.GAME;
        if (s == state) return;
        state = s;
        idle.mode(s);
    }
}
