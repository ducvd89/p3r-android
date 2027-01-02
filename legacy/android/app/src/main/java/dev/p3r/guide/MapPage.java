package dev.p3r.guide;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.Rect;
import android.graphics.RectF;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.GestureDetector;
import android.view.MotionEvent;
import android.view.ScaleGestureDetector;
import android.view.View;

import dev.p3r.Ask;
import dev.p3r.Wire;

import java.io.File;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * The map of where the player is, with the game's own pictures, in the look of its minimap. It follows the player;
 * one finger drags it away, two fingers zoom, and FOLLOW or a double tap goes back to the player.
 */
final class MapPage extends View {
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final ExecutorService READER = Executors.newSingleThreadExecutor();
    private static final float MOST = 6f, LEAST = 0.35f;
    /** Between two steps of the player's way on screen; before a busy service, and one that failed, is asked again. */
    private static final long STEP_MS = 33, BUSY_MS = 5000, FAILED_MS = 60_000;
    /** The dots where the player walked: how many stay, and the way between two on screen (dp) before any zoom. */
    private static final int DOTS = 12;
    private static final float DOT_WAY = 13;
    /** No walking is this fast: another place on the map (its pixels between two looks). */
    private static final float JUMP = 60;
    /** Another place: bands sweep over the map, stay until its pictures are read, and go; the new map comes up behind them. */
    private static final long SWEEP_MS = 260, READ_MS = 500, OPEN_MS = 420;
    /** The game tells of a new place in parts while it loads: it counts once it has stayed the same for this long. */
    private static final long SETTLED_MS = 200;
    /** What the tabs in the corner take of a page's bottom. */
    static final int TABS_DP = 56;
    private static final int LABEL = 0xFF18216B, YELLOW = 0xFFFFE600;

    /** One line of the scene: a picture, an icon out of a sheet, or the Velvet Room's door. */
    private static final class Item {
        String file;
        Rect from;
        float x, y, angle;
        boolean turns, door;
    }

    private final File pack, game, folder;
    private final GuideFiles files;
    private final Map<String, Bitmap> pictures = new HashMap<>();
    private final Set<String> reading = new HashSet<>();
    private final Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG | Paint.ANTI_ALIAS_FLAG), type = new Paint(Paint.ANTI_ALIAS_FLAG), fill = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path path = new Path(), letters = new Path();
    private final RectF box = new RectF(), follow = new RectF();
    private final float dp = getResources().getDisplayMetrics().density;
    /** The dots in the map's pixels, a ring; `dots` is how many were ever dropped here. */
    private final float[] dotX = new float[DOTS], dotY = new float[DOTS];
    private int dots;
    private final ScaleGestureDetector pinch;
    private final GestureDetector touch;
    private List<Item> items = new ArrayList<>();
    private String place = "", title = "", sub = "", word = "", said = "";
    private float scale = 0.7f, turn, zoom;
    /** Where the player is, and where they are drawn: the one goes after the other. In the map's pixels; the angle from up. */
    private float toX, toY, toAngle, meX, meY, meAngle;
    private float lookX, lookY;
    private boolean following = true, known, making;
    private long askAgain;
    /** The place the map changes to once the bands cover it; when they set out, and when they began to go (0: not yet). */
    private String coming;
    private long sweptAt, openedAt;
    private String ahead = "";
    private long aheadSince;

    /** game: the player's game file, null when not known. */
    MapPage(Context c, File pack, File game, GuideFiles files) {
        super(c);
        this.pack = pack;
        this.game = game;
        this.files = files;
        folder = new File(pack, "map");
        zoom = files.mapZoom();
        type.setTypeface(Style.HEAD);
        pinch = new ScaleGestureDetector(c, new ScaleGestureDetector.SimpleOnScaleGestureListener() {
            @Override public boolean onScale(ScaleGestureDetector d) {
                float before = pixels(), x = d.getFocusX() - getWidth() / 2f, y = d.getFocusY() - getHeight() / 2f;
                zoom = Math.max(LEAST, Math.min(MOST, zoom * d.getScaleFactor()));
                if (!following) move(x / before - x / pixels(), y / before - y / pixels());   // what is between the fingers stays there
                invalidate();
                return true;
            }

            @Override public void onScaleEnd(ScaleGestureDetector d) {
                files.mapZoom(zoom);
            }
        });
        pinch.setQuickScaleEnabled(false);   // a double tap is the way back to the player
        touch = new GestureDetector(c, new GestureDetector.SimpleOnGestureListener() {
            @Override public boolean onDown(MotionEvent e) {
                return true;
            }

            @Override public boolean onScroll(MotionEvent from, MotionEvent to, float dx, float dy) {
                if (items.isEmpty()) return true;
                if (following) {
                    if (to.getPointerCount() > 1) return true;   // two fingers only zoom while it follows
                    following = false;
                    lookX = meX;
                    lookY = meY;
                }
                move(dx / pixels(), dy / pixels());
                invalidate();
                return true;
            }

            @Override public boolean onDoubleTap(MotionEvent e) {
                back();
                return true;
            }

            @Override public boolean onSingleTapUp(MotionEvent e) {
                if (!following && follow.contains(e.getX(), e.getY())) back();
                return true;
            }
        });
        setFocusable(false);   // a gamepad's D-pad stays the game's
    }

    /** Moves the middle of the view by a way on screen, in the map's pixels, inside what there is to see. */
    private void move(float x, float y) {
        double a = Math.toRadians(-turn);
        lookX += (float) (x * Math.cos(a) - y * Math.sin(a));
        lookY += (float) (x * Math.sin(a) + y * Math.cos(a));
        float l = meX, t = meY, r = meX, b = meY;
        for (Item i : items) {
            l = Math.min(l, i.x - 130);
            t = Math.min(t, i.y - 130);
            r = Math.max(r, i.x + 130);
            b = Math.max(b, i.y + 130);
        }
        for (Item i : items) {   // an area's one picture is larger than a room's
            Bitmap p = i.from == null && !i.door ? pictures.get(i.file) : null;
            if (p == null) continue;
            l = Math.min(l, i.x - p.getWidth() / 2f);
            t = Math.min(t, i.y - p.getHeight() / 2f);
            r = Math.max(r, i.x + p.getWidth() / 2f);
            b = Math.max(b, i.y + p.getHeight() / 2f);
        }
        lookX = Math.max(l, Math.min(r, lookX));
        lookY = Math.max(t, Math.min(b, lookY));
    }

    private void back() {
        following = true;
        invalidate();
    }

    /** The screen's pixels in one of the map's. */
    private float pixels() {
        return Math.max(1, Math.min(getWidth(), getHeight())) / 330f * scale * zoom;
    }

    @Override public boolean onTouchEvent(MotionEvent e) {
        pinch.onTouchEvent(e);
        touch.onTouchEvent(e);
        return true;
    }

    /** At each look at the game outside fights. Once the map was opened it follows behind the other tab too. */
    void update(String snapshot) {
        if (getVisibility() != VISIBLE && place.isEmpty()) return;
        int from = snapshot.indexOf("map_area=");
        String at = Logic.value(snapshot, "map_at");
        if (from < 0 || at == null) {
            say("THE MAP SHOWS HERE WHEN YOU WALK AROUND");
            return;
        }
        String next = snapshot.substring(from);   // the lines that change only with the place come last
        if (coming != null) {
            coming = next;
            return;
        }
        if (!making && SystemClock.uptimeMillis() >= askAgain && !next.equals(place)) {
            if (isShown() && !place.isEmpty() && !area(next).equals(area(place))) {
                long now = SystemClock.uptimeMillis();
                if (!ahead.equals(area(next))) {
                    ahead = area(next);
                    aheadSince = now;
                }
                if (now - aheadSince >= SETTLED_MS) sweep(next);
                return;
            }
            read(next);
        }
        String[] n = at.split(",");
        float x = Float.parseFloat(n[0]), y = Float.parseFloat(n[1]);
        if (!known || Math.abs(x - toX) + Math.abs(y - toY) > JUMP) dots = 0;
        toX = x;
        toY = y;
        toAngle = Float.parseFloat(n[2]);
        drop();
        float far = Math.abs(toX - meX) + Math.abs(toY - meY);
        if (!known || far > JUMP) {
            known = true;
            meX = toX;
            meY = toY;
            meAngle = toAngle;
            invalidate();
        } else if (far > 0.05f || Math.abs(away()) > 0.5f) {
            invalidate();
        }
    }

    private void sweep(String next) {
        coming = next;
        sweptAt = SystemClock.uptimeMillis();
        openedAt = 0;
        invalidate();
        postDelayed(() -> {
            String now = coming;
            coming = null;
            read(now);
            open();
        }, SWEEP_MS);
    }

    private void open() {
        if (coming != null) return;   // on to yet another place
        long now = SystemClock.uptimeMillis();
        if ((!reading.isEmpty() || !known) && now < sweptAt + SWEEP_MS + READ_MS) {
            postDelayed(this::open, 16);
            return;
        }
        openedAt = now;
        invalidate();
    }

    /** How far the new map has come up, 0 to 1; quick first. */
    private float opened() {
        float left = 1 - Math.min(1, (SystemClock.uptimeMillis() - openedAt) / (float) OPEN_MS);
        return 1 - left * left * left;
    }

    /** From one dot to the next, in the map's pixels. */
    private float dotWay() {
        return DOT_WAY * dp / pixels() * zoom;
    }

    private float fromLastDot() {
        int last = (dots + DOTS - 1) % DOTS;
        return (float) Math.hypot(toX - dotX[last], toY - dotY[last]);
    }

    private void drop() {
        if (dots > 0 && fromLastDot() < dotWay()) return;
        dotX[dots % DOTS] = toX;
        dotY[dots % DOTS] = toY;
        dots++;
    }

    private float away() {
        return ((toAngle - meAngle) % 360 + 540) % 360 - 180;
    }

    private void say(String what) {
        if (what.equals(said)) return;
        said = what;
        invalidate();
    }

    private static String area(String place) {
        return Logic.value(place, "map_area") + Logic.value(place, "map_floor");
    }

    private void read(String next) {
        List<String[]> lines = Wire.read(Logic.map(folder.getPath(), next));
        String[] head = lines.get(0);
        if (head[0].equals("make")) {
            make();
            return;
        }
        boolean other = !area(next).equals(area(place));
        place = next;
        List<Item> all = new ArrayList<>();
        Set<String> used = new HashSet<>();
        if (head[0].equals("none")) {
            title = head[1];
            sub = "";
            word = head[2];
            said = "THE GAME HAS NO MAP OF THIS PLACE";
        } else {
            title = head[1];
            sub = head[2];
            scale = Float.parseFloat(head[3]);
            turn = Float.parseFloat(head[4]);
            word = head[5];
            said = "";
            for (String[] f : lines.subList(1, lines.size())) {
                Item i = item(f);
                all.add(i);
                if (i.file != null) used.add(i.file);
            }
        }
        items = all;
        if (other) {
            following = true;
            known = false;
            letters.rewind();
            pictures.keySet().retainAll(used);
        }
        for (String file : used) load(file);
        invalidate();
    }

    private static Item item(String[] f) {
        Item i = new Item();
        int at = 2;
        if (f[0].equals("door")) {
            i.door = true;
            at = 1;
        } else {
            i.file = f[1];
            if (f[0].equals("icon")) {
                i.from = new Rect(Integer.parseInt(f[2]), Integer.parseInt(f[3]), Integer.parseInt(f[4]), Integer.parseInt(f[5]));
                i.turns = f[9].equals("1");
                at = 6;
            }
            i.angle = Float.parseFloat(f[at + 2]);
        }
        i.x = Float.parseFloat(f[at]);
        i.y = Float.parseFloat(f[at + 1]);
        return i;
    }

    private void load(String file) {
        if (pictures.containsKey(file) || !reading.add(file)) return;
        READER.execute(() -> {
            BitmapFactory.Options o = new BitmapFactory.Options();
            o.inScaled = false;
            Bitmap b = BitmapFactory.decodeFile(new File(folder, file + ".png").getPath(), o);
            UI.post(() -> {
                reading.remove(file);
                if (b == null) return;
                pictures.put(file, b);
                invalidate();
            });
        });
    }

    /** Has the map made from the game file; a busy service is asked again. */
    private void make() {
        if (game == null) {
            askAgain = Long.MAX_VALUE;
            say("THE MAP CANNOT BE MADE: THE GAME FILE IS NOT KNOWN");
            return;
        }
        making = true;
        say("MAKING THE MAP FROM YOUR GAME FILE (ONCE)");
        Ask.map(getContext(), pack, game, (code, line) -> {
            Log.i("p3rguide", "map: " + line + " (code " + code + ")");
            making = false;   // the next look reads it
            if (code == Ask.OK) return;
            askAgain = SystemClock.uptimeMillis() + (code == Ask.BUSY ? BUSY_MS : FAILED_MS);
            if (code != Ask.BUSY) say("THE MAP WAS NOT MADE: " + line.toUpperCase(java.util.Locale.ROOT));
        });
    }

    @Override protected void onSizeChanged(int w, int h, int oldW, int oldH) {
        letters.rewind();
    }

    @Override protected void onDraw(Canvas c) {
        float w = getWidth(), h = getHeight(), disc = Math.min(w, h) / 2;
        float up = sweptAt == 0 || openedAt == 0 ? 1 : opened();
        fill.setColor(0x1A4FD8FF);
        c.drawCircle(w / 2, h / 2, disc, fill);
        fill.setColor(0x8C040A28);
        c.drawCircle(w / 2, h / 2, disc * 0.93f, fill);
        place(c, w, h);
        if (!items.isEmpty()) {
            boolean moving = step();
            if (following) {
                lookX = meX;
                lookY = meY;
            }
            float k = pixels(), icon = Math.min(w, h) / 640f * (float) Math.sqrt(Math.max(0.5f, zoom));
            c.save();
            c.clipRect(0, 0, w, h);
            c.translate(w / 2, h / 2);
            c.scale(k * (0.8f + 0.2f * up), k * (0.8f + 0.2f * up));
            c.rotate(turn);
            c.translate(-lookX, -lookY);
            for (Item i : items) if (i.from == null && !i.door) picture(c, i);
            for (Item i : items) if (i.from != null) icon(c, i, icon / k);
                else if (i.door) door(c, i, icon / k);
            trail(c, k);
            me(c, icon / k);
            c.restore();
            if (moving) postInvalidateDelayed(STEP_MS);
        }
        c.save();
        c.translate((up - 1) * w * 0.5f, 0);
        if (!title.isEmpty()) label(c, w);
        c.restore();
        words(c, w, h);
        if (sweptAt != 0) bands(c, w, h);
    }

    /** The bands over the map, from the left and on to the right, leaning as the second screen's. */
    private void bands(Canvas c, float w, float h) {
        float lean = h * 0.25f, way = w + lean + 60 * dp;
        if (openedAt == 0) {
            float in = Math.min(1, (SystemClock.uptimeMillis() - sweptAt) / (float) SWEEP_MS), edge = way * in * in * (3 - 2 * in);
            band(c, -lean, edge, lean, h, Style.ROYAL);
            band(c, edge, edge + 26 * dp, lean, h, Style.BLUE);
            band(c, edge + 26 * dp, edge + 34 * dp, lean, h, Style.CYAN);
        } else {
            float edge = way * opened();
            if (edge >= way) {
                sweptAt = 0;
                return;
            }
            band(c, edge - 34 * dp, edge - 26 * dp, lean, h, Style.CYAN);
            band(c, edge - 26 * dp, edge, lean, h, Style.BLUE);
            band(c, edge, way + lean, lean, h, Style.ROYAL);
        }
        postInvalidateOnAnimation();
    }

    private void band(Canvas c, float left, float right, float lean, float h, int color) {
        path.rewind();
        Style.slant(path, left, right, lean, h);
        fill.setStyle(Paint.Style.FILL);
        fill.setColor(color);
        c.drawPath(path, fill);
    }

    /** The place's word behind the map, outlined, as on the game's place cards. */
    private void place(Canvas c, float w, float h) {
        if (word.isEmpty()) return;
        if (letters.isEmpty()) {
            type.setTextSize(h * 0.3f);
            type.setTextSize(h * 0.3f * Math.min(1, w * 0.8f / type.measureText(word)));
            type.getTextPath(word, 0, word.length(), w - type.measureText(word) - 10 * dp, h - (TABS_DP + 12) * dp, letters);
            letters.op(new Path(), Path.Op.UNION);   // a letter's strokes overlap; only its outline is drawn
        }
        line(0x4DE6F0FF, 1.3f * dp);
        c.drawPath(letters, fill);
        fill.setStyle(Paint.Style.FILL);
    }

    private void line(int color, float wide) {
        fill.setStyle(Paint.Style.STROKE);
        fill.setStrokeJoin(Paint.Join.ROUND);
        fill.setStrokeWidth(wide);
        fill.setColor(color);
    }

    /** The way the player came, fading towards its far end as they walk on; it stays while they stand. */
    private void trail(Canvas c, float k) {
        float next = Math.min(1, fromLastDot() / dotWay());
        for (int age = Math.min(dots, DOTS) - 1; age >= 0; age--) {
            float left = 1 - (age + next) / DOTS, seen = (float) Math.pow(left, 1.6);
            int i = (dots - 1 - age) % DOTS;
            fill.setColor(Math.round(110 * seen * seen) << 24 | 0x0A1A55);   // gone long before the dot, which it would only darken
            c.drawCircle(dotX[i], dotY[i], (2.3f + 1.2f * left) * dp / k, fill);
            fill.setColor(Math.round(255 * seen) << 24 | YELLOW & 0xFFFFFF);
            c.drawCircle(dotX[i], dotY[i], (1.6f + 1.2f * left) * dp / k, fill);
        }
    }

    /** Takes the drawn player a part of the way; whether there is more to go. */
    private boolean step() {
        float x = toX - meX, y = toY - meY, a = away();
        if (Math.abs(x) + Math.abs(y) < 0.05f && Math.abs(a) < 0.5f) {
            meX = toX;
            meY = toY;
            meAngle = toAngle;
            return false;
        }
        meX += x * 0.45f;
        meY += y * 0.45f;
        meAngle += a * 0.45f;
        return true;
    }

    private void picture(Canvas c, Item i) {
        Bitmap b = pictures.get(i.file);
        if (b == null) return;
        c.save();
        c.translate(i.x, i.y);
        c.rotate(i.angle);
        c.drawBitmap(b, -b.getWidth() / 2f, -b.getHeight() / 2f, paint);
        c.restore();
    }

    private void icon(Canvas c, Item i, float k) {
        Bitmap b = pictures.get(i.file);
        if (b == null) return;
        c.save();
        c.translate(i.x, i.y);
        c.rotate(i.turns ? i.angle : i.angle - turn);
        float w = i.from.width() * k / 2, h = i.from.height() * k / 2;
        box.set(-w, -h, w, h);
        c.drawBitmap(b, i.from, box, paint);
        c.restore();
    }

    /** The Velvet Room's door: its picture in the game moves, so this one is drawn. */
    private void door(Canvas c, Item i, float k) {
        c.save();
        c.translate(i.x, i.y);
        c.rotate(-turn);
        c.scale(k, k);
        fill.setColor(0xFFFFFFFF);
        c.drawRoundRect(-17, -26, 17, 26, 5, 5, fill);
        fill.setColor(0xFF2138D8);
        c.drawRoundRect(-13, -22, 13, 22, 3, 3, fill);
        fill.setColor(0xFF7FC4FF);
        c.drawCircle(8, 2, 3, fill);
        c.restore();
    }

    /** The player: the arrow of the game's minimap. */
    private void me(Canvas c, float k) {
        path.rewind();
        path.moveTo(0, -31);
        path.lineTo(21, 26);
        path.lineTo(0, 15);
        path.lineTo(-21, 26);
        path.close();
        c.save();
        c.translate(meX, meY);
        c.rotate(meAngle);
        c.scale(0.66f * k, 0.66f * k);
        line(0x66040C33, 8);
        c.drawPath(path, fill);
        fill.setStyle(Paint.Style.FILL);
        fill.setColor(YELLOW);
        c.drawPath(path, fill);
        c.restore();
    }

    private void words(Canvas c, float w, float h) {
        if (!said.isEmpty()) {
            type.setTextSize(13 * dp);
            type.setColor(Style.ICE);
            android.text.StaticLayout l = android.text.StaticLayout.Builder.obtain(said, 0, said.length(), new android.text.TextPaint(type), Math.max(1, Math.round(w * 0.6f)))
                    .setAlignment(android.text.Layout.Alignment.ALIGN_CENTER).build();
            c.save();
            c.translate(w * 0.2f, items.isEmpty() ? (h - l.getHeight()) / 2f : h - l.getHeight() - 16 * dp);
            l.draw(c);
            c.restore();
        }
        if (!following && !items.isEmpty()) followButton(c, w);
    }

    /** The place's name on the game's navy label, from the edge to a round end. */
    private void label(Canvas c, float w) {
        float top = 9 * dp, high = 39 * dp, from = 19 * dp, gap = sub.isEmpty() ? 0 : 10 * dp;
        type.setTextSize(20.5f * dp);
        float wide = type.measureText(title) + type.measureText(sub);
        if (wide > w * 0.8f) type.setTextSize(20.5f * dp * w * 0.8f / wide);
        float name = type.measureText(title);
        fill.setColor(LABEL);
        c.drawRoundRect(-20 * dp, top, from + name + gap + type.measureText(sub) + 24 * dp, top + high, 8 * dp, 8 * dp, fill);
        fill.setColor(Style.CYAN);
        c.drawRect(0, top, 4 * dp, top + high, fill);
        type.setColor(0xFFFFFFFF);
        c.drawText(title, from, top + high * 0.68f, type);
        type.setColor(Style.CYAN);
        c.drawText(sub, from + name + gap, top + high * 0.68f, type);
    }

    /** Small, in the top right corner, as the tabs in the bottom one: a pin over its name. */
    private void followButton(Canvas c, float w) {
        float high = 46 * dp, lean = high * 0.25f, pin = 6 * dp;
        follow.set(w - 70 * dp, 8 * dp, w - 8 * dp, 8 * dp + high);
        path.rewind();
        Style.chip(path, follow.left, follow.top, follow.right, follow.bottom, lean);
        fill.setColor(Style.BLUE);
        c.drawPath(path, fill);
        c.save();
        c.clipPath(path);
        fill.setColor(Style.CYAN);
        c.drawRect(follow.left, follow.bottom - 2.5f * dp, follow.right, follow.bottom, fill);
        c.restore();
        float x = follow.centerX() + high * 0.04f, y = follow.top + 14 * dp;
        box.set(x - pin, y - pin, x + pin, y + pin);
        path.rewind();
        path.arcTo(box, 144, 252);
        path.lineTo(x, y + 13 * dp);
        path.close();
        fill.setColor(0xFFFFFFFF);
        c.drawPath(path, fill);
        fill.setColor(Style.BLUE);
        c.drawCircle(x, y, 2.5f * dp, fill);
        type.setTextSize(10.5f * dp);
        type.setColor(0xFFFFFFFF);
        c.drawText("FOLLOW", follow.centerX() - high * 0.05f - type.measureText("FOLLOW") / 2, follow.top + high * 0.84f, type);
    }
}
