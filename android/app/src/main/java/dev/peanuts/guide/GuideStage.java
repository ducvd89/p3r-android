package dev.peanuts.guide;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.widget.FrameLayout;

/**
 * The guide on the bottom screen (dev.peanuts.ui.GameScreen): the guide's page ({@link GuideView}), and over it a card while the game starts and while it is
 * on its title screen or main menu ({@link GuideIdle}), and the day-change animation when the game's date moves on ({@link DayChange}). The game keeps a
 * default date (4/6) from its start until a save is loaded, so the menu card stays until the date first moves; going back to the title from a loaded save
 * keeps the guide (nothing tells the two apart yet). A fight: the bottom screen is covered ({@link BattleEnter}) when the host's battle_core (a fight is on)
 * turns on, about 0.6 s into the game's encounter transition, until the fight's units are there; then the cover opens onto them ({@link BattleGuide}). The
 * scene step before it (battle_enter, seq) is not waited for: it also moves for a social link rank, the Velvet Room and fusion, which set no fight, and an
 * ambush sets the fight with no step at all (the owner's run on the Thor, 2026-12-21: core on in all four fights, in none of the four other steps). Without the
 * signals (another build) the enemies slide in when their units are found. A cover whose units do not come in 9 s, or whose fight ends first, fades away.
 */
public final class GuideStage extends FrameLayout {
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final String DEFAULT_DATE = "04-06";
    private final GuideView page;
    private final GuideIdle idle;
    private final DayChange change;
    private final BattleGuide enemies;
    private boolean onEnemies;   // the battle guide is up: a fight is on (BattleGuide.inFight)
    private final BattleEnter cover;
    private int fight = -1;   // the host's battle_core last seen: 1 a fight is on, 0 not, -1 not read yet (a fight already on at the first read starts no cover)
    private long coverAt;
    private int state = -1;
    private boolean framed;
    private final float[] fps = new float[6];
    private final Runnable tick = new Runnable() { @Override public void run() { decide(); UI.postDelayed(this, 50); } };

    public GuideStage(Context c, String titleId) {
        super(c);
        page = new GuideView(c, titleId);
        addView(page, new LayoutParams(-1, -1));
        idle = new GuideIdle(c);
        addView(idle, new LayoutParams(-1, -1));
        change = new DayChange(c);
        addView(change, new LayoutParams(-1, -1));
        change.setVisibility(GONE);
        enemies = new BattleGuide(c);
        enemies.setVisibility(GONE);
        addView(enemies, 1, new LayoutParams(-1, -1));   // over the days, under the start card and the day change
        cover = new BattleEnter(c);
        addView(cover, new LayoutParams(-1, -1));   // over everything
        page.watcher = (from, to) -> { if (state == GuideIdle.GAME || state == GuideIdle.MENU) change.play(from, to); };
    }

    /** The fight's enemies over the days (a slide in from the right, the days page dimmed behind), and back when the fight ends */
    private void show(boolean up) {
        if (up == onEnemies) return;
        onEnemies = up;
        int w = getWidth() > 0 ? getWidth() : getResources().getDisplayMetrics().widthPixels;
        android.view.animation.Interpolator in = new android.view.animation.DecelerateInterpolator(2f), out = new android.view.animation.AccelerateInterpolator(1.6f);
        enemies.animate().cancel(); page.animate().cancel();
        if (up && cover.running()) {   // the game's transition covered the screen: the enemies are put in place under it and it opens onto them
            enemies.setVisibility(VISIBLE); enemies.setTranslationX(0); enemies.setAlpha(1f);
            cover.open(() -> { page.setVisibility(INVISIBLE); page.setAlpha(0f); page.setTranslationX(-w * 0.15f); });
        } else if (up) {
            enemies.setVisibility(VISIBLE); enemies.setTranslationX(w); enemies.setAlpha(0.6f);
            enemies.animate().translationX(0).alpha(1f).setDuration(320).setInterpolator(in).start();
            page.animate().alpha(0f).translationX(-w * 0.15f).setDuration(320).setInterpolator(in).withEndAction(() -> page.setVisibility(INVISIBLE)).start();   // (it keeps following the date)
        } else {
            page.setVisibility(VISIBLE); page.setTranslationX(-w * 0.15f); page.setAlpha(0f);
            page.animate().translationX(0).alpha(1f).setDuration(300).setInterpolator(in).start();
            enemies.animate().translationX(w).alpha(0.6f).setDuration(260).setInterpolator(out).withEndAction(() -> enemies.setVisibility(GONE)).start();
        }
    }

    public void backdrop(int alpha) { page.backdrop(alpha); }
    public void withStats() { page.withStats(); }

    @Override protected void onAttachedToWindow() { super.onAttachedToWindow(); UI.post(tick); }
    @Override protected void onDetachedFromWindow() { UI.removeCallbacks(tick); super.onDetachedFromWindow(); }

    private static int number(String s) { try { return s == null ? -1 : Integer.parseInt(s.trim()); } catch (NumberFormatException e) { return -1; } }

    private void decide() {
        String d = page.liveDate();
        if (!framed && dev.nxnative.android.InGamePanel.gameFps(fps) && fps[0] > 0) framed = true;   // the game's first frames: it started
        int s = dev.peanuts.ui.GameScreen.starting() || !framed ? GuideIdle.STARTING : d == null || !page.dateMoved() && DEFAULT_DATE.equals(d) ? GuideIdle.MENU : GuideIdle.GAME;
        java.util.Map<String, String> v = dev.peanuts.Bridge.values();
        String c = v.get("battle_core");
        boolean core = "1".equals(c);
        long now = android.os.SystemClock.uptimeMillis();
        if (c != null) {
            if (core && fight == 0 && s == GuideIdle.GAME && !onEnemies && !cover.running()) { cover.animate().cancel(); cover.setAlpha(1f); cover.start(); coverAt = now; }   // a fight starts
            fight = core ? 1 : 0;
        }
        if (cover.running() && !onEnemies) {
            long age = now - coverAt;
            if (s != GuideIdle.GAME || !core || age > 9000)
                cover.animate().alpha(0f).setDuration(220).withEndAction(() -> { cover.cancel(); cover.setAlpha(1f); }).start();
        }
        show(s == GuideIdle.GAME && enemies.inFight());   // a fight: its enemies; the days again when it ends
        if (s == state) return;
        state = s;
        idle.mode(s);
    }
}
