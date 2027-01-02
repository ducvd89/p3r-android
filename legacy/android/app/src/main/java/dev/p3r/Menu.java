package dev.p3r;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RectF;
import android.os.SystemClock;
import android.text.StaticLayout;
import android.text.TextPaint;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.animation.DecelerateInterpolator;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

import dev.p3r.guide.Style;

/**
 * The side menu in the game's look, in pixels of a 1080-high screen. It draws Core's rows; left and right change a value, confirm only
 * presses.
 */
final class Menu extends View {
    static final int CHOICE = 0, TOGGLE = 1, ACTION = 2, CATEGORY = 3, BACK = 4, CLOSE = 5;
    private static final long REDRAW_MS = 500, ARM_MS = 3000, NOTE_MS = 4000, REPEAT_FIRST_MS = 380, REPEAT_MS = 140;
    private static final float STICK = 0.6f;
    /** A value's flat tag, and a disabled row's text on the chosen row's bar. */
    private static final int TAG = 0x551F4DFF, DIM_INK = 0xFF50629A;

    private static final class Row {
        String id, label, value, help;
        int kind;
        boolean on, dim;

        boolean changes() {
            return kind == CHOICE || kind == TOGGLE;
        }
    }

    private final PlayActivity game;
    private final MenuActions actions;
    private final List<Row> rows = new ArrayList<>();
    private final List<RectF> places = new ArrayList<>();
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path shape = new Path();
    private final Style.Ground ground = new Style.Ground();
    private final RectF yes = new RectF(), no = new RectF();
    private String page = "main", heading = "";
    private String[] status = {"", ""};
    private String note, armedRow, armedText, question, questionLine, questionRow;
    private long noteUntil, armedUntil;
    private int selected, choice = 1, stickX, stickY;
    private float scroll, maxScroll, downX, downY, lastY;
    private boolean open, dragging;

    private final Runnable redraw = new Runnable() {
        @Override
        public void run() {
            reload();
            postDelayed(this, REDRAW_MS);
        }
    };
    private final Runnable repeat = new Runnable() {
        @Override
        public void run() {
            step();
            postDelayed(this, REPEAT_MS);
        }
    };

    Menu(PlayActivity game, MenuActions actions) {
        super(game);
        this.game = game;
        this.actions = actions;
        ground.setAlpha(0xF0);
        setVisibility(GONE);
    }

    boolean open() {
        return open;
    }

    void show() {
        open = true;
        page = "main";
        selected = 0;
        scroll = 0;
        armedRow = question = null;
        stickX = stickY = 0;
        actions.opened(this);
        setVisibility(VISIBLE);
        setTranslationX(-1.25f * panelWidth(game.getResources().getDisplayMetrics().widthPixels));
        animate().translationX(0).setDuration(180).setInterpolator(new DecelerateInterpolator(2));
        reload();
        postDelayed(redraw, REDRAW_MS);
    }

    void hide() {
        open = false;
        removeCallbacks(redraw);
        removeCallbacks(repeat);
        setVisibility(GONE);
    }

    private static float panelWidth(float width) {
        return 0.42f * width;
    }

    void note(String text, long ms) {
        note = text;
        noteUntil = SystemClock.uptimeMillis() + ms;
        invalidate();
    }

    void note(String text) {
        note(text, NOTE_MS);
    }

    void page(String name) {
        page = name;
        selected = 0;
        scroll = 0;
        armedRow = null;
    }

    void arm(String row, String text) {
        armedRow = row;
        armedText = text;
        armedUntil = SystemClock.uptimeMillis() + ARM_MS;
    }

    void ask(String text, String line, String row) {
        question = text;
        questionLine = line;
        questionRow = row;
        choice = 1;
    }

    /** Reads the rows of the page again; the selection stays with its row. */
    void reload() {
        if (!open) return;
        String was = selected < rows.size() ? rows.get(selected).id : "";
        rows.clear();
        status = actions.status();
        for (String[] f : Wire.read(actions.rows(page))) {
            if (f.length < 7) continue;
            Row r = new Row();
            r.id = f[0];
            r.kind = f[1].isEmpty() ? ACTION : f[1].charAt(0) - '0';
            r.label = actions.say(f[2]);
            r.value = actions.say(f[3]);
            r.help = f[4];
            r.on = f[5].equals("1");
            r.dim = f[6].equals("1");
            rows.add(r);
        }
        for (int i = 0; i < rows.size(); i++) {
            if (rows.get(i).id.equals(was)) {
                selected = i;
                break;
            }
        }
        selected = Math.max(0, Math.min(selected, rows.size() - 1));
        heading = actions.heading(page);
        String news = actions.news();
        if (news != null) note(news);
        invalidate();
    }

    // ---- actions

    private void move(int by) {
        if (rows.isEmpty()) return;
        selected = Math.floorMod(selected + by, rows.size());
        armedRow = null;
        dragging = false;
        invalidate();
    }

    private void change(int by) {
        if (selected >= rows.size() || !rows.get(selected).changes()) return;
        actions.change(rows.get(selected).id, by);
        reload();
    }

    private void press() {
        if (selected >= rows.size()) return;
        Row r = rows.get(selected);
        if (r.changes()) return;
        if (r.kind == BACK) {
            back();
            return;
        }
        boolean armed = r.id.equals(armedRow) && SystemClock.uptimeMillis() < armedUntil;
        armedRow = null;
        actions.activate(r.id, armed);
        reload();
    }

    void back() {
        if (question != null) {
            question = null;
            invalidate();
            return;
        }
        String parent = actions.parent(page);
        if (parent == null) {
            game.closeMenu();
            return;
        }
        page(parent);
        reload();
    }

    private void answer(boolean agreed) {
        String row = questionRow;
        question = null;
        if (agreed) actions.activate(row, false);
        reload();
    }

    // ---- controller

    boolean key(KeyEvent e) {
        int code = e.getKeyCode();
        boolean down = e.getAction() == KeyEvent.ACTION_DOWN, first = down && e.getRepeatCount() == 0;
        int meaning = KeyEvent.isGamepadButton(code) ? game.controllers.meaning(e) : PadKeys.NONE;
        if (meaning != PadKeys.NONE) {
            if (first && meaning == PadKeys.CONFIRM) confirm();
            else if (first) back();
            return true;
        }
        switch (code) {
            case KeyEvent.KEYCODE_BACK -> {
                if (!down && !e.isCanceled()) back();
            }
            case KeyEvent.KEYCODE_BUTTON_MODE -> {
                if (!down) game.closeMenu();
            }
            case KeyEvent.KEYCODE_DPAD_UP -> {
                if (down && question == null) move(-1);
            }
            case KeyEvent.KEYCODE_DPAD_DOWN -> {
                if (down && question == null) move(1);
            }
            case KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_DPAD_RIGHT -> {
                if (down) sideways(code == KeyEvent.KEYCODE_DPAD_LEFT ? -1 : 1);
            }
            case KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_ENTER -> {
                if (first) confirm();
            }
            default -> {
                // the other pad buttons must not reach the game or Android while the menu is up
                return KeyEvent.isGamepadButton(code);
            }
        }
        return true;
    }

    private void confirm() {
        if (question != null) answer(choice == 0);
        else press();
    }

    private void sideways(int by) {
        if (question != null) {
            choice = by < 0 ? 0 : 1;
            invalidate();
        } else {
            change(by);
        }
    }

    boolean motion(MotionEvent e) {
        if ((e.getSource() & InputDevice.SOURCE_JOYSTICK) != InputDevice.SOURCE_JOYSTICK) return false;
        int x = direction(e, MotionEvent.AXIS_X, MotionEvent.AXIS_HAT_X), y = direction(e, MotionEvent.AXIS_Y, MotionEvent.AXIS_HAT_Y);
        if (x == stickX && y == stickY) return true;
        stickX = x;
        stickY = y;
        removeCallbacks(repeat);
        if (x != 0 || y != 0) {
            step();
            postDelayed(repeat, REPEAT_FIRST_MS);
        }
        return true;
    }

    private static int direction(MotionEvent e, int stick, int hat) {
        float v = Math.abs(e.getAxisValue(hat)) > STICK ? e.getAxisValue(hat) : e.getAxisValue(stick);
        return v > STICK ? 1 : v < -STICK ? -1 : 0;
    }

    private void step() {
        if (stickY != 0) {
            if (question == null) move(stickY);
        } else if (stickX != 0) {
            sideways(stickX);
        }
    }

    // ---- touch

    @Override
    public boolean onTouchEvent(MotionEvent e) {
        float x = e.getX(), y = e.getY();
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_DOWN -> {
                downX = x;
                downY = lastY = y;
                dragging = false;
            }
            case MotionEvent.ACTION_MOVE -> {
                if (!dragging && Math.abs(y - downY) > ViewConfiguration.get(getContext()).getScaledTouchSlop()) dragging = question == null;
                if (dragging) {
                    scroll = Math.max(0, Math.min(maxScroll, scroll + lastY - y));
                    invalidate();
                }
                lastY = y;
            }
            case MotionEvent.ACTION_UP -> {
                if (!dragging) tap(downX, downY);
            }
            default -> { }
        }
        return true;
    }

    private void tap(float x, float y) {
        if (question != null) {
            if (yes.contains(x, y)) answer(true);
            else if (no.contains(x, y)) answer(false);
            return;
        }
        float panel = panelWidth(getWidth());
        if (x > panel) {
            game.closeMenu();
            return;
        }
        float scale = getHeight() / 1080f, value = panel - 24 * scale - 0.46f * panel;
        for (int i = 0; i < rows.size() && i < places.size(); i++) {
            if (!places.get(i).contains(x, y)) continue;
            selected = i;
            if (!rows.get(i).changes()) press();
            else if (x >= value) change(x < (value + panel - 24 * scale) / 2 ? -1 : 1);
            invalidate();
            return;
        }
    }

    // ---- drawing

    @Override
    protected void onDraw(Canvas c) {
        float h = getHeight(), s = h / 1080f, panel = panelWidth(getWidth()), lean = 0.12f * panel, edge = panel + lean;
        c.save();
        shape.reset();
        Style.slant(shape, 0, edge, lean, h);
        c.clipPath(shape);
        ground.setBounds(0, 0, Math.round(edge), getHeight());
        ground.draw(c);
        c.restore();
        // over the clip's rough edge
        stripe(c, edge - 2 * s, edge + 12 * s, lean, h, Style.BLUE);
        stripe(c, edge + 12 * s, edge + 18 * s, lean, h, Style.CYAN);

        float hint = h - 42 * s, fourth = hint - 52 * s, first = fourth - 3 * 38 * s, line = first - 34 * s;
        float top = 112 * s, bottom = line - 8 * s, head = heading.isEmpty() ? 0 : 56 * s, rowHeight = 96 * s;
        float column = panel - 24 * s - 0.46f * panel, right = panel - 24 * s;
        // the texts' left side leans like the panel's edge
        float left = 28 * s, step = 0.05f * panel / (bottom - top);
        fitted(c, AppInfo.name(game), left + (bottom - 76 * s) * step, 76 * s, 54 * s, 40 * s, panel - 56 * s, true, Color.WHITE, Paint.Align.LEFT);
        maxScroll = Math.max(0, head + rows.size() * rowHeight - (bottom - top));
        if (!dragging && selected < rows.size()) {
            float from = selected == 0 ? 0 : head + selected * rowHeight, to = head + selected * rowHeight + rowHeight - 6 * s;
            if (from < scroll) scroll = from;
            if (to - scroll > bottom - top) scroll = to - (bottom - top);
        }
        scroll = Math.max(0, Math.min(maxScroll, scroll));
        if (armedRow != null && SystemClock.uptimeMillis() >= armedUntil) armedRow = null;

        c.save();
        c.clipRect(0, top, getWidth(), bottom);
        if (head > 0) {
            text(c, heading, left + (bottom - top) * step, top + 38 * s - scroll, 34 * s, true, Style.CYAN, Paint.Align.LEFT);
        }
        places.clear();
        for (int i = 0; i < rows.size(); i++) {
            Row r = rows.get(i);
            float y = top + head + i * rowHeight - scroll;
            RectF place = new RectF(14 * s, y, panel - 14 * s, y + rowHeight - 6 * s);
            places.add(y + rowHeight > top && y < bottom ? place : new RectF());
            if (y + rowHeight < top || y > bottom) continue;
            boolean on = i == selected;
            if (on) {
                float end = panel + lean * (1 - (y + rowHeight / 2) / h) + 32 * s;
                slab(c, -60 * s, y + 12 * s, end + 12 * s, y + 88 * s, 46 * s, Style.CYAN);
                slab(c, -60 * s, y + 4 * s, end, y + 80 * s, 46 * s, Style.ICE);
            }
            float base = y + (rowHeight - 6 * s) / 2 + 12 * s, x = left + (bottom - y) * step;
            float room = (r.changes() || r.kind == ACTION ? column : panel - 28 * s) - 8 * s - x;
            int ink = on ? r.dim ? DIM_INK : Style.NAVY : r.dim ? Style.DIM : Style.ICE;
            fitted(c, r.label, x, base, 36 * s, 18 * s, room, true, ink, Paint.Align.LEFT);
            float labelled = paint.measureText(r.label);
            if (r.changes()) {
                boolean lit = r.kind == TOGGLE && r.on && !r.dim;
                tag(c, column, right + 10 * s, y, s, lit ? Style.CYAN : !on ? TAG : r.dim ? Style.ROYAL : Style.BLUE);
                int colour = lit ? Style.NAVY : r.dim || r.kind == TOGGLE && !on ? Style.DIM : Color.WHITE;
                fitted(c, r.value, (column + right) / 2 + 5 * s, base, 34 * s, 17 * s, right - column - 52 * s, true, colour, Paint.Align.CENTER);
                if (on) {
                    text(c, "‹", column + 18 * s, base, 44 * s, true, colour, Paint.Align.CENTER);
                    text(c, "›", right - 8 * s, base, 44 * s, true, colour, Paint.Align.CENTER);
                }
            } else if (r.kind == CATEGORY) {
                text(c, "›", right - 8 * s, base, 44 * s, true, on ? Style.BLUE : Style.CYAN, Paint.Align.CENTER);
            } else if (r.kind == ACTION) {
                if (r.id.equals(armedRow)) {
                    sized(armedText, 30 * s, 16 * s, panel - 90 * s, true, Style.NAVY, Paint.Align.RIGHT);
                    tag(c, right - paint.measureText(armedText) - 22 * s, right + 20 * s, y, s, Style.GOLD);
                    paint.setColor(Style.NAVY);
                    c.drawText(armedText, right, base, paint);
                } else {
                    int colour = r.dim ? ink : on ? Style.BLUE : Style.CYAN;
                    fitted(c, r.value, right, base, 34 * s, 17 * s, right - x - labelled - 20 * s, true, colour, Paint.Align.RIGHT);
                }
            }
        }
        c.restore();
        slab(c, left, line, panel - 20 * s, line + 4 * s, s, Style.BLUE);

        if (note != null && SystemClock.uptimeMillis() < noteUntil) {
            wrapped(c, note, left, first - 4 * s, panel - 56 * s, 24 * s, Style.GOLD);
        } else {
            status(c, s, first);
        }
        // A and B are the game's, as in its own prompts
        fitted(c, actions.say("D-pad: move/change   A: confirm   B: back   Back: close"), left, hint, 22 * s, 12 * s, panel - 56 * s, true, Style.DIM, Paint.Align.LEFT);
        text(c, Look.CREDIT, left, h - 12 * s, 16 * s, false, Style.DIM, Paint.Align.LEFT);
        if (question != null) box(c, s);
    }

    private void status(Canvas c, float s, float first) {
        float[] f = new float[6];
        boolean ok = Host.fps(f);
        String[] lines = {
            ok ? String.format(Locale.US, "FPS %.1f    frame %.1f ms", f[0], f[2]) : "FPS -    frame -",
            ok && f[5] >= 0 ? String.format(Locale.US, "GPU %.1f ms a frame", f[5]) : "GPU -",
            status[0], status[1]};
        float room = panelWidth(getWidth()) - 56 * s;
        for (int i = 0; i < lines.length; i++) {
            fitted(c, i < 2 ? actions.say(lines[i]) : lines[i], 28 * s, first + i * 38 * s, (i == 3 ? 24 : 27) * s, 16 * s, room, true, i == 3 ? Style.DIM : Style.ICE, Paint.Align.LEFT);
        }
    }

    private void box(Canvas c, float s) {
        float w = getWidth(), h = getHeight(), width = Math.min(760 * s, w - 80 * s), height = 330 * s, x = (w - width) / 2, y = (h - height) / 2;
        c.drawColor(0xB0000000 | Style.NAVY & 0xFFFFFF);
        slab(c, x - 30 * s, y + 14 * s, x + width + 44 * s, y + height + 14 * s, 100 * s, Style.CYAN);
        slab(c, x - 40 * s, y, x + width + 40 * s, y + height, 100 * s, Style.NAVY);
        fitted(c, question, w / 2, y + 92 * s, 46 * s, 24 * s, width - 64 * s, true, Color.WHITE, Paint.Align.CENTER);
        wrapped(c, questionLine, x + 40 * s, y + 146 * s, width - 80 * s, 24 * s, Style.DIM);
        float bw = 200 * s, bh = 76 * s, gap = 40 * s, by = y + height - bh - 32 * s;
        yes.set(w / 2 - bw - gap / 2, by, w / 2 - gap / 2, by + bh);
        no.set(w / 2 + gap / 2, by, w / 2 + gap / 2 + bw, by + bh);
        for (int i = 0; i < 2; i++) {
            RectF r = i == 0 ? yes : no;
            if (choice == i) slab(c, r.left + 8 * s, r.top + 8 * s, r.right + 8 * s, r.bottom + 8 * s, 22 * s, Style.CYAN);
            slab(c, r.left, r.top, r.right, r.bottom, 22 * s, choice == i ? Style.ICE : TAG);
            text(c, actions.say(i == 0 ? "Yes" : "No"), r.centerX(), r.centerY() + 13 * s, 38 * s, true, choice == i ? Style.NAVY : Style.DIM, Paint.Align.CENTER);
        }
    }

    private void stripe(Canvas c, float left, float right, float lean, float h, int colour) {
        shape.reset();
        Style.slant(shape, left, right, lean, h);
        paint.setColor(colour);
        c.drawPath(shape, paint);
    }

    private void slab(Canvas c, float left, float top, float right, float bottom, float lean, int colour) {
        shape.reset();
        Style.chip(shape, left, top, right, bottom, lean);
        paint.setColor(colour);
        c.drawPath(shape, paint);
    }

    /** The slanted ground of a value in the row at y. */
    private void tag(Canvas c, float left, float right, float y, float s, int colour) {
        slab(c, left, y + 17 * s, right, y + 69 * s, 16 * s, colour);
    }

    private void font(float size, boolean head, int colour, Paint.Align align) {
        paint.setTextSize(size);
        paint.setTypeface(head ? Style.HEAD : Style.BODY);
        paint.setColor(colour);
        paint.setTextAlign(align);
    }

    private void text(Canvas c, String s, float x, float y, float size, boolean head, int colour, Paint.Align align) {
        font(size, head, colour, align);
        c.drawText(s, x, y, paint);
    }

    /** Shrinks the text until it fits, down to the smallest size. */
    private void fitted(Canvas c, String s, float x, float y, float size, float least, float room, boolean head, int colour, Paint.Align align) {
        sized(s, size, least, room, head, colour, align);
        c.drawText(s, x, y, paint);
    }

    private void sized(String s, float size, float least, float room, boolean head, int colour, Paint.Align align) {
        font(size, head, colour, align);
        while (size > least && paint.measureText(s) > room) paint.setTextSize(size -= 1);
    }

    /** Lines of text, the first on y. */
    private void wrapped(Canvas c, String s, float x, float y, float width, float size, int colour) {
        font(size, false, colour, Paint.Align.LEFT);
        StaticLayout lines = StaticLayout.Builder.obtain(s, 0, s.length(), new TextPaint(paint), Math.max(1, (int) width))
                .setIncludePad(false).setLineSpacing(0, 1.1f).build();
        c.save();
        c.translate(x, y - lines.getLineBaseline(0));
        lines.draw(c);
        c.restore();
    }
}
