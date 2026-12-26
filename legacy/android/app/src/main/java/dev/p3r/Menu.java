package dev.p3r;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/**
 * The side menu: the owner's design, in pixels of a 1080-high screen. It draws Core's rows; left and right change a value, confirm only
 * presses.
 */
final class Menu extends View {
    static final int CHOICE = 0, TOGGLE = 1, ACTION = 2, CATEGORY = 3, BACK = 4, CLOSE = 5;
    private static final long REDRAW_MS = 500, ARM_MS = 3000, NOTE_MS = 4000, REPEAT_FIRST_MS = 380, REPEAT_MS = 140;
    private static final float STICK = 0.6f;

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
    private final RectF box = new RectF(), yes = new RectF(), no = new RectF();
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
        setTranslationX(-panelWidth(game.getResources().getDisplayMetrics().widthPixels));
        animate().translationX(0).setDuration(150);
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
        for (String[] f : Wire.read(actions.rows(page))) {
            if (f.length < 7) continue;
            Row r = new Row();
            r.id = f[0];
            r.kind = f[1].isEmpty() ? ACTION : f[1].charAt(0) - '0';
            r.label = f[2];
            r.value = f[3];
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
        status = actions.status();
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
        float h = getHeight(), s = h / 1080f, panel = panelWidth(getWidth()), size = 1.07f;
        paint.setColor(Look.PANEL);
        box.set(-40 * s, 0, panel, h);
        c.drawRoundRect(box, 28 * s, 28 * s, paint);
        paint.setColor(0x50FFFFFF);
        c.drawRect(panel - 2 * s, 0, panel, h, paint);
        text(c, AppInfo.name(game), 28 * s, 72 * s, 40 * s, true, Look.TEXT, Paint.Align.LEFT);

        float hint = h - 42 * s, fourth = hint - 52 * s, first = fourth - 3 * 38 * s, line = first - 34 * s;
        float top = 112 * s, bottom = line - 8 * s, head = heading.isEmpty() ? 0 : 56 * s, rowHeight = 96 * s;
        float column = panel - 24 * s - 0.46f * panel, right = panel - 24 * s;
        maxScroll = Math.max(0, head + rows.size() * rowHeight - (bottom - top));
        if (!dragging && selected < rows.size()) {
            float from = selected == 0 ? 0 : head + selected * rowHeight, to = head + selected * rowHeight + rowHeight - 6 * s;
            if (from < scroll) scroll = from;
            if (to - scroll > bottom - top) scroll = to - (bottom - top);
        }
        scroll = Math.max(0, Math.min(maxScroll, scroll));
        if (armedRow != null && SystemClock.uptimeMillis() >= armedUntil) armedRow = null;

        c.save();
        c.clipRect(0, top, panel, bottom);
        if (head > 0) text(c, heading.toUpperCase(Locale.ROOT), 28 * s, top + 38 * s - scroll, 26 * s, true, Look.ACCENT, Paint.Align.LEFT);
        places.clear();
        for (int i = 0; i < rows.size(); i++) {
            Row r = rows.get(i);
            float y = top + head + i * rowHeight - scroll;
            RectF place = new RectF(14 * s, y, panel - 14 * s, y + rowHeight - 6 * s);
            places.add(y + rowHeight > top && y < bottom ? place : new RectF());
            if (y + rowHeight < top || y > bottom) continue;
            boolean on = i == selected;
            if (on) {
                paint.setColor(Look.SELECTED);
                c.drawRoundRect(place, 14 * s, 14 * s, paint);
            }
            float base = y + (rowHeight - 6 * s) / 2 + 10 * s * size;
            float room = (r.changes() || r.kind == ACTION ? column : panel - 28 * s) - 36 * s;
            fitted(c, r.label, 28 * s, base, 30 * s * size, 18 * s, room, false, r.dim ? Look.DIM : Look.TEXT, Paint.Align.LEFT);
            float labelled = paint.measureText(r.label);
            if (r.changes()) {
                int colour = r.dim ? Look.DIM : r.kind == TOGGLE ? r.on ? Look.GREEN : Look.DIM : Look.TEXT;
                fitted(c, r.value, (column + right) / 2, base, 30 * s * size, 17 * s, right - column - 36 * s, true, colour, Paint.Align.CENTER);
                if (on) {
                    text(c, "‹", column + 8 * s, base, 34 * s * size, true, Look.ACCENT, Paint.Align.CENTER);
                    text(c, "›", right - 8 * s, base, 34 * s * size, true, Look.ACCENT, Paint.Align.CENTER);
                }
            } else if (r.kind == CATEGORY) {
                text(c, "›", right - 8 * s, base, 34 * s * size, true, on ? Look.ACCENT : Look.DIM, Paint.Align.CENTER);
            } else if (r.kind == ACTION) {
                if (r.id.equals(armedRow)) text(c, armedText, right, base, 26 * s * size, true, Look.GOLD, Paint.Align.RIGHT);
                else {
                    float free = right - 28 * s - labelled - 20 * s;
                    fitted(c, r.value, right, base, 30 * s * size, 17 * s, free, false, !r.dim && on ? Look.ACCENT : Look.DIM, Paint.Align.RIGHT);
                }
            }
        }
        c.restore();
        paint.setColor(0x40FFFFFF);
        c.drawRect(20 * s, line, panel - 20 * s, line + 2 * s, paint);

        if (note != null && SystemClock.uptimeMillis() < noteUntil) {
            wrapped(c, note, 28 * s, first - 25 * s, panel - 56 * s, 24 * s, Look.GOLD);
        } else {
            status(c, s, first);
        }
        // A and B are the game's, as in its own prompts
        fitted(c, "D-pad: move/change   A: confirm   B: back   Back: close", 28 * s, hint, 19 * s, 12 * s, panel - 56 * s, false, Look.DIM, Paint.Align.LEFT);
        text(c, Look.CREDIT, 28 * s, h - 12 * s, 16 * s, false, Look.DIM, Paint.Align.LEFT);
        if (question != null) box(c, s);
    }

    private void status(Canvas c, float s, float first) {
        float[] f = new float[6];
        boolean ok = Host.fps(f);
        String[] lines = {
            ok ? String.format(Locale.US, "FPS %.1f    frame %.1f ms", f[0], f[2]) : "FPS -    frame -",
            ok && f[5] >= 0 ? String.format(Locale.US, "GPU %.1f ms a frame", f[5]) : "GPU -",
            status[0], status[1]};
        for (int i = 0; i < lines.length; i++) {
            text(c, lines[i], 28 * s, first + i * 38 * s, (i == 3 ? 22 : 25) * s, false, 0xFFB0BACD, Paint.Align.LEFT);
        }
    }

    private void box(Canvas c, float s) {
        float w = getWidth(), h = getHeight(), width = Math.min(760 * s, w - 80 * s), height = 330 * s, x = (w - width) / 2, y = (h - height) / 2;
        paint.setColor(0xA0000000);
        c.drawRect(0, 0, w, h, paint);
        box.set(x, y, x + width, y + height);
        paint.setColor(Look.BG);
        c.drawRoundRect(box, 24 * s, 24 * s, paint);
        outline(c, box, 24 * s, 2 * s, 0x50FFFFFF);
        fitted(c, question, w / 2, y + 92 * s, 38 * s, 24 * s, width - 64 * s, true, Look.TEXT, Paint.Align.CENTER);
        wrapped(c, questionLine, x + 40 * s, y + 146 * s, width - 80 * s, 24 * s, Look.DIM);
        float bw = 200 * s, bh = 76 * s, gap = 40 * s, by = y + height - bh - 32 * s;
        yes.set(w / 2 - bw - gap / 2, by, w / 2 - gap / 2, by + bh);
        no.set(w / 2 + gap / 2, by, w / 2 + gap / 2 + bw, by + bh);
        for (int i = 0; i < 2; i++) {
            RectF r = i == 0 ? yes : no;
            paint.setColor(choice == i ? Look.SELECTED : Look.TRACK);
            c.drawRoundRect(r, 16 * s, 16 * s, paint);
            if (choice == i) outline(c, r, 16 * s, 3 * s, Look.ACCENT);
            text(c, i == 0 ? "Yes" : "No", r.centerX(), r.centerY() + 12 * s, 32 * s, true, choice == i ? Look.TEXT : Look.DIM, Paint.Align.CENTER);
        }
    }

    private void outline(Canvas c, RectF r, float corner, float width, int colour) {
        paint.setStyle(Paint.Style.STROKE);
        paint.setStrokeWidth(width);
        paint.setColor(colour);
        c.drawRoundRect(r, corner, corner, paint);
        paint.setStyle(Paint.Style.FILL);
    }

    private void font(float size, boolean bold, int colour, Paint.Align align) {
        paint.setTextSize(size);
        paint.setTypeface(bold ? Look.BOLD : android.graphics.Typeface.DEFAULT);
        paint.setColor(colour);
        paint.setTextAlign(align);
    }

    private void text(Canvas c, String s, float x, float y, float size, boolean bold, int colour, Paint.Align align) {
        font(size, bold, colour, align);
        c.drawText(s, x, y, paint);
    }

    /** Shrinks the text until it fits, down to the smallest size. */
    private void fitted(Canvas c, String s, float x, float y, float size, float least, float room, boolean bold, int colour, Paint.Align align) {
        font(size, bold, colour, align);
        while (size > least && paint.measureText(s) > room) paint.setTextSize(size -= 1);
        c.drawText(s, x, y, paint);
    }

    private void wrapped(Canvas c, String s, float x, float y, float width, float size, int colour) {
        font(size, false, colour, Paint.Align.LEFT);
        StringBuilder line = new StringBuilder();
        for (String word : s.split(" ")) {
            if (line.length() > 0 && paint.measureText(line + " " + word) > width) {
                c.drawText(line.toString(), x, y, paint);
                y += size * 1.3f;
                line.setLength(0);
            }
            if (line.length() > 0) line.append(' ');
            line.append(word);
        }
        if (line.length() > 0) c.drawText(line.toString(), x, y, paint);
    }
}
