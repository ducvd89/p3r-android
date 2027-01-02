package dev.p3r.guide;

import android.content.Context;
import android.view.Gravity;
import android.view.View;
import android.view.animation.AccelerateInterpolator;
import android.view.animation.DecelerateInterpolator;
import android.widget.FrameLayout;
import android.widget.LinearLayout;

import dev.p3r.Host;

import java.io.File;

/**
 * The second screen's pages on top of each other: the field's two tabs (guide and map), the battle page, the
 * start card, the day change and the fight's cover. Logic says at each look which of them shows.
 */
final class Board extends FrameLayout {
    private final LinearLayout field;
    private final GuidePage guide;
    private final MapPage map;
    private final TabButton guideTab, mapTab;
    private final GuideFiles files;
    private final BattlePage battle;
    private final IdleCard idle;
    private final DayTurn turn;
    private final BattleCover cover;
    private final float[] rates = new float[6];
    private String state = "";
    private boolean framed, enemiesUp, fading;
    private int mode = -1;

    Board(Context c, GuideFiles files, File pack, File game) {
        super(c);
        this.files = files;
        field = new LinearLayout(c);
        field.setOrientation(LinearLayout.VERTICAL);
        field.setBackground(new Style.Ground());
        int pad = Style.dp(c, 12);
        LinearLayout.LayoutParams line = new LinearLayout.LayoutParams(-1, Style.dp(c, 34));
        line.setMargins(pad, Style.dp(c, 4), pad, 0);
        field.addView(new FpsLine(c), line);
        FrameLayout pages = new FrameLayout(c);
        guide = new GuidePage(c, files);
        map = new MapPage(c, pack, game, files);
        pages.addView(guide, new LayoutParams(-1, -1));
        pages.addView(map, new LayoutParams(-1, -1));
        guideTab = tab(c, "GUIDE", false);
        mapTab = tab(c, "MAP", true);
        LinearLayout tabs = new LinearLayout(c);
        int wide = Style.dp(c, 62), high = Style.dp(c, MapPage.TABS_DP - 10);
        tabs.addView(guideTab, new LinearLayout.LayoutParams(wide, high));
        LinearLayout.LayoutParams second = new LinearLayout.LayoutParams(wide, high);
        second.leftMargin = -Style.dp(c, 8);   // the slanted ends lie side by side
        tabs.addView(mapTab, second);
        LayoutParams corner = new LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.RIGHT);
        corner.setMargins(0, 0, Style.dp(c, 8), Style.dp(c, 8));
        pages.addView(tabs, corner);
        field.addView(pages, new LinearLayout.LayoutParams(-1, 0, 1));
        addView(field, new LayoutParams(-1, -1));
        showTab(files.mapTab());
        battle = new BattlePage(c, pack, game);
        battle.setVisibility(GONE);
        addView(battle, new LayoutParams(-1, -1));
        idle = new IdleCard(c);
        addView(idle, new LayoutParams(-1, -1));
        turn = new DayTurn(c);
        turn.setVisibility(GONE);
        addView(turn, new LayoutParams(-1, -1));
        cover = new BattleCover(c);
        addView(cover, new LayoutParams(-1, -1));
    }

    private TabButton tab(Context c, String label, boolean isMap) {
        TabButton t = new TabButton(c, label, isMap);
        t.setOnClickListener(v -> {
            if (isMap == (map.getVisibility() == VISIBLE)) return;
            files.mapTab(isMap);
            showTab(isMap);
            View page = isMap ? map : guide;
            page.setAlpha(0f);
            page.setTranslationX(Style.dp(c, isMap ? 24 : -24));
            page.animate().alpha(1f).translationX(0).setDuration(220).setInterpolator(new DecelerateInterpolator()).start();
        });
        return t;
    }

    private void showTab(boolean isMap) {
        map.setVisibility(isMap ? VISIBLE : GONE);
        guide.setVisibility(isMap ? GONE : VISIBLE);
        guideTab.on(!isMap);
        mapTab.on(isMap);
    }

    /** The guide page's look for a new date or another guide, once a second. */
    void second(String date) {
        guide.tick(date);
    }

    void tick(String snapshot, long now, boolean starting) {
        try {
            if (!framed) framed = Host.fps(rates) && rates[0] > 0;
        } catch (UnsatisfiedLinkError e) {
            framed = false;
        }
        battle.update(snapshot);
        if (!enemiesUp) map.update(snapshot);
        String[] lines = Logic.step(state, snapshot, now, framed, starting, cover.running(), enemiesUp).split("\n", 2);
        state = lines[0];
        String[] step = lines[1].split("\t", -1);
        int next = Integer.parseInt(step[0]), coverStep = Integer.parseInt(step[1]);
        if (!step[3].isEmpty()) turn.play(step[3], step[4]);
        if (coverStep == Logic.COVER_START) {
            stopFade();
            cover.start();
        } else if (coverStep == Logic.COVER_FADE && !fading) {
            fading = true;
            cover.animate().alpha(0f).setDuration(220).withEndAction(() -> {
                cover.cancel();
                stopFade();
            }).start();
        }
        enemies(step[2].equals("1"));
        if (next != mode) {
            mode = next;
            idle.mode(next);
        }
    }

    private void stopFade() {
        cover.animate().cancel();
        cover.setAlpha(1f);
        fading = false;
    }

    /** The battle page over the field's tabs and back: under the cover when it runs, else sliding in from the right. */
    private void enemies(boolean up) {
        if (up == enemiesUp) return;
        enemiesUp = up;
        int w = getWidth() > 0 ? getWidth() : getResources().getDisplayMetrics().widthPixels;
        battle.animate().cancel();
        field.animate().cancel();
        DecelerateInterpolator in = new DecelerateInterpolator(2f);
        if (up && cover.running()) {
            stopFade();
            battle.setVisibility(VISIBLE);
            battle.setTranslationX(0);
            battle.setAlpha(1f);
            cover.open(() -> {
                field.setVisibility(View.INVISIBLE);
                field.setAlpha(0f);
                field.setTranslationX(-w * 0.15f);
            });
        } else if (up) {
            battle.setVisibility(VISIBLE);
            battle.setTranslationX(w);
            battle.setAlpha(0.6f);
            battle.animate().translationX(0).alpha(1f).setDuration(320).setInterpolator(in).start();
            field.animate().alpha(0f).translationX(-w * 0.15f).setDuration(320).setInterpolator(in).withEndAction(() -> field.setVisibility(INVISIBLE)).start();
        } else {
            field.setVisibility(VISIBLE);
            field.setTranslationX(-w * 0.15f);
            field.setAlpha(0f);
            field.animate().translationX(0).alpha(1f).setDuration(300).setInterpolator(in).start();
            battle.animate().translationX(w).alpha(0.6f).setDuration(260).setInterpolator(new AccelerateInterpolator(1.6f))
                    .withEndAction(() -> battle.setVisibility(GONE)).start();
        }
    }
}
