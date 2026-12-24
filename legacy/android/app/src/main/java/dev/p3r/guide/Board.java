package dev.p3r.guide;

import android.content.Context;
import android.view.View;
import android.view.animation.AccelerateInterpolator;
import android.view.animation.DecelerateInterpolator;
import android.widget.FrameLayout;

import dev.p3r.Host;

import java.io.File;

/**
 * The second screen's pages on top of each other: the guide, the battle page, the start card, the day
 * change and the fight's cover. Logic says at each look which of them shows.
 */
final class Board extends FrameLayout {
    private final GuidePage guide;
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
        guide = new GuidePage(c, files);
        guide.backdrop(255);
        guide.addStats();
        addView(guide, new LayoutParams(-1, -1));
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

    /** The battle page over the guide and back: under the cover when it runs, else sliding in from the right. */
    private void enemies(boolean up) {
        if (up == enemiesUp) return;
        enemiesUp = up;
        int w = getWidth() > 0 ? getWidth() : getResources().getDisplayMetrics().widthPixels;
        battle.animate().cancel();
        guide.animate().cancel();
        DecelerateInterpolator in = new DecelerateInterpolator(2f);
        if (up && cover.running()) {
            stopFade();
            battle.setVisibility(VISIBLE);
            battle.setTranslationX(0);
            battle.setAlpha(1f);
            cover.open(() -> {
                guide.setVisibility(View.INVISIBLE);
                guide.setAlpha(0f);
                guide.setTranslationX(-w * 0.15f);
            });
        } else if (up) {
            battle.setVisibility(VISIBLE);
            battle.setTranslationX(w);
            battle.setAlpha(0.6f);
            battle.animate().translationX(0).alpha(1f).setDuration(320).setInterpolator(in).start();
            guide.animate().alpha(0f).translationX(-w * 0.15f).setDuration(320).setInterpolator(in).withEndAction(() -> guide.setVisibility(INVISIBLE)).start();
        } else {
            guide.setVisibility(VISIBLE);
            guide.setTranslationX(-w * 0.15f);
            guide.setAlpha(0f);
            guide.animate().translationX(0).alpha(1f).setDuration(300).setInterpolator(in).start();
            battle.animate().translationX(w).alpha(0.6f).setDuration(260).setInterpolator(new AccelerateInterpolator(1.6f))
                    .withEndAction(() -> battle.setVisibility(GONE)).start();
        }
    }
}
