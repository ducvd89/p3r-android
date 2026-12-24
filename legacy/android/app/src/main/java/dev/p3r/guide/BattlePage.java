package dev.p3r.guide;

import android.content.Context;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import dev.p3r.Ask;
import dev.p3r.Core;

import java.io.File;
import java.util.Locale;

/** The enemies of the fight on screen, one card each. Makes the enemy table once when the pack has none. */
final class BattlePage extends LinearLayout {
    private final TextView count, status;
    private final LinearLayout cards, bar;
    private final View rule;
    private final Style.Ground ground = new Style.Ground();
    private final File pack, game;
    private final String table;
    private String page = "";
    private boolean building, asked, compact;
    private int highest;

    /** game: the player's game file, null when not known. */
    BattlePage(Context c, File pack, File game) {
        super(c);
        this.pack = pack;
        this.game = game;
        table = new File(pack, "enemies.tsv").getPath();
        setOrientation(VERTICAL);
        setBackground(ground);
        int pad = Style.dp(c, 12);
        setPadding(pad, pad, pad, pad);

        bar = new LinearLayout(c);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout banner = new LinearLayout(c);
        banner.setGravity(Gravity.BOTTOM);
        banner.setBackground(new Style.Slant(Style.BLUE));
        banner.setPadding(Style.dp(c, 18), Style.dp(c, 2), Style.dp(c, 20), Style.dp(c, 4));
        TextView title = Style.text(c, 28, Style.HEAD, 0xFFFFFFFF);
        title.setText("ENEMIES");
        count = Style.text(c, 15, Style.HEAD, Style.CYAN);
        count.setPadding(Style.dp(c, 8), 0, 0, Style.dp(c, 4));
        banner.addView(title);
        banner.addView(count);
        bar.addView(banner);
        addView(bar);
        status = Style.text(c, 11.5f, Style.HEAD, Style.DIM);
        status.setPadding(Style.dp(c, 4), Style.dp(c, 6), 0, Style.dp(c, 6));
        addView(status);
        rule = new View(c);
        rule.setBackgroundColor(Style.CYAN);
        addView(rule, new LayoutParams(LayoutParams.MATCH_PARENT, Style.dp(c, 2)));

        ScrollView scroll = new ScrollView(c);
        scroll.setVerticalScrollBarEnabled(false);
        scroll.setFocusable(false);   // a gamepad's D-pad stays the game's
        cards = new LinearLayout(c);
        cards.setOrientation(VERTICAL);
        cards.setPadding(0, Style.dp(c, 8), 0, Style.dp(c, 8));
        scroll.addView(cards);
        addView(scroll, new LayoutParams(LayoutParams.MATCH_PARENT, 0, 1));
    }

    void highest(int pixels) {
        highest = pixels;
    }

    /** Only the cards, smaller, for the panel over the game: as high as they are, at most `highest`. */
    void compact() {
        compact = true;
        bar.setVisibility(GONE);
        rule.setVisibility(GONE);
        cards.setPadding(0, 0, 0, 0);
        int pad = Style.dp(getContext(), 6);
        setPadding(pad, pad, pad, pad);
    }

    void backdrop(int alpha) {
        ground.setAlpha(alpha);
    }

    @Override protected void onMeasure(int w, int h) {
        super.onMeasure(w, compact ? MeasureSpec.makeMeasureSpec(highest, MeasureSpec.AT_MOST) : h);
    }

    void update(String snapshot) {
        String next = Core.battle(table, snapshot, page);
        if (next == null || next.equals(page)) return;
        page = next;
        show(next.split("\n"));
    }

    private void show(String[] lines) {
        String[] head = lines[0].split("\t", -1);
        count.setText(head[1]);
        boolean read = head[2].equals("1");
        if (!read) {
            if (!building) status.setText("NO ENEMY TABLE YET");
            make();
        } else {
            status.setText(lines.length == 1 ? "NO FIGHT" : "HOW EACH ENEMY TAKES EVERY ELEMENT");
            if (head[3].equals("1")) make();   // the game speaks another language now; the old names stay until then
        }
        if (compact) status.setVisibility(read ? GONE : VISIBLE);
        String[][] fields = new String[lines.length - 1][];
        boolean same = cards.getChildCount() == fields.length;
        for (int i = 0; i < fields.length; i++) {
            fields[i] = lines[i + 1].split("\t", -1);
            same = same && ((EnemyCard) cards.getChildAt(i)).id.equals(fields[i][1]);
        }
        if (same) {   // only HP moved: the bars change in place
            for (int i = 0; i < fields.length; i++) ((EnemyCard) cards.getChildAt(i)).set(fields[i]);
            return;
        }
        cards.removeAllViews();
        for (String[] field : fields) {
            EnemyCard card = new EnemyCard(getContext(), field[1], compact);
            card.set(field);
            LayoutParams at = new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT);
            at.bottomMargin = Style.dp(getContext(), compact ? 5 : 10);
            cards.addView(card, at);
            card.setAlpha(0f);
            card.setTranslationX(Style.dp(getContext(), 30));
            card.animate().alpha(1f).translationX(0).setDuration(240).setStartDelay(60L * cards.getChildCount()).start();
        }
    }

    /** Has the table made from the game file, asked once; a failure says why on the page. */
    private void make() {
        if (asked || game == null) return;
        asked = true;
        building = true;
        status.setText("MAKING THE ENEMY TABLE FROM YOUR GAME FILE (ONCE, ABOUT A MINUTE)");
        Ask.enemies(getContext(), pack, game, Logic.nameLanguage(), (code, line) -> {
            building = false;
            Log.i("p3rguide", "enemy table: " + line + " (code " + code + ")");
            if (code == Ask.OK) return;   // the next look reads the new file
            String why = code == Ask.BUSY ? "Another task is running. Try again in a moment." : line;
            status.setText(("THE ENEMY TABLE WAS NOT MADE: " + why).toUpperCase(Locale.ROOT));
        });
    }
}
