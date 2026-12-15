package dev.peanuts.guide;

import android.content.Context;
import android.graphics.Typeface;
import android.text.SpannableStringBuilder;
import android.text.Spanned;
import android.text.style.ForegroundColorSpan;
import android.text.style.LeadingMarginSpan;
import android.text.style.RelativeSizeSpan;
import android.text.style.StyleSpan;
import android.text.style.TypefaceSpan;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;

/**
 * The day-by-day guides the player installed for a game ({@code files/guides/<title ID>/<name>.json}, {@link GuidePick}, one of them in use: {@link #use});
 * the app ships none. Two kinds of guide export are read:
 * <ul>
 * <li>{@code by_date.main} ("MM-DD" to entry IDs, the days in the game's order from April) and {@code entries} (each with {@code blocks}: heading, paragraph,
 * list, ordered_list, note, table);</li>
 * <li>{@code by_date} ("MM-DD" to a key of {@code schedule}; days that share one item share its key) and {@code schedule} (each with {@code label} and
 * {@code periods}: {@code time} and {@code actions}, each action's {@code text} with the parts in {@code highlight} marked).</li>
 * </ul>
 * The in-game date comes from the host (the snapshot's guide_date line, dm/peanuts/peanuts.c cal_poll, on with {@code DM_PN_GUIDE=1}: {@link #enable}).
 * Loaded once per process, off the UI thread.
 */
public final class Guide {
    /** One installed guide: its file name without .json, and its title as read at import */
    public static final class Item { public final String name, title; Item(String n, String t) { name = n; title = t; } }

    private static File dir(Context c, String titleId) { return new File(c.getFilesDir(), "guides/" + titleId); }
    private static android.content.SharedPreferences prefs(Context c) { return c.getSharedPreferences("peanuts_panel", Context.MODE_PRIVATE); }

    /** Bumped when the guide in use changes, so open pages load it again */
    static volatile int generation;

    /** The guides of a game, by title. A guide from before several were kept (files/guides/<title ID>.json) moves into the folder first */
    public static synchronized List<Item> list(Context c, String titleId) {
        List<Item> out = new ArrayList<>();
        if (titleId == null || titleId.isEmpty()) return out;
        File old = new File(c.getFilesDir(), "guides/" + titleId + ".json");
        if (old.isFile()) {
            try { byte[] b = Files.readAllBytes(old.toPath()); String t = parse(new String(b, StandardCharsets.UTF_8)).title; store(c, titleId, b, t); } catch (Exception ignored) {}
            old.delete();
        }
        File[] fs = dir(c, titleId).listFiles((d, n) -> n.endsWith(".json"));
        for (int i = 0; fs != null && i < fs.length; i++) {
            String n = fs[i].getName().substring(0, fs[i].getName().length() - 5), t = n;
            try { t = new String(Files.readAllBytes(new File(fs[i].getParentFile(), n + ".title").toPath()), StandardCharsets.UTF_8).trim(); } catch (Exception ignored) {}
            out.add(new Item(n, t));
        }
        out.sort((x, y) -> x.title.compareToIgnoreCase(y.title));
        return out;
    }
    public static boolean installed(Context c, String titleId) { return !list(c, titleId).isEmpty(); }

    /** The guide in use: the one chosen, else the one imported last */
    public static String inUse(Context c, String titleId) {
        List<Item> all = list(c, titleId);
        if (all.isEmpty()) return null;
        String n = prefs(c).getString("guide_use_" + titleId, null);
        for (Item i : all) if (i.name.equals(n)) return n;
        File best = null;
        for (Item i : all) { File f = new File(dir(c, titleId), i.name + ".json"); if (best == null || f.lastModified() > best.lastModified()) best = f; }
        return best.getName().substring(0, best.getName().length() - 5);
    }
    public static void use(Context c, String titleId, String name) { prefs(c).edit().putString("guide_use_" + titleId, name).apply(); generation++; }
    public static File file(Context c, String titleId) { String n = inUse(c, titleId); return n == null ? null : new File(dir(c, titleId), n + ".json"); }

    /** Keeps a guide (GuidePick: already checked with problem) under a name from its title, the same guide again replacing it, and puts it in use */
    static String save(Context c, String titleId, byte[] json) throws Exception {
        String t = parse(new String(json, StandardCharsets.UTF_8)).title;
        String n = store(c, titleId, json, t);
        use(c, titleId, n);
        return n;
    }
    private static String store(Context c, String titleId, byte[] json, String title) throws java.io.IOException {
        String n = title.toLowerCase(java.util.Locale.ROOT).replaceAll("[^a-z0-9]+", "-").replaceAll("^-+|-+$", "");
        if (n.isEmpty()) n = "guide";
        if (n.length() > 60) n = n.substring(0, 60);
        File d = dir(c, titleId); d.mkdirs();
        File f = new File(d, n + ".json"), tmp = new File(d, n + ".json.tmp");
        try (java.io.FileOutputStream o = new java.io.FileOutputStream(tmp)) { o.write(json); }
        if (!tmp.renameTo(f)) throw new java.io.IOException("cannot save it");
        Files.write(new File(d, n + ".title").toPath(), title.getBytes(StandardCharsets.UTF_8));
        generation++;
        return n;
    }

    /** The host's date finder on, now (the game runs in this process: the host reads the environment again while it is off) or at the start (GameActivity) */
    public static void enable() { try { android.system.Os.setenv("DM_PN_GUIDE", "1", true); } catch (Exception ignored) {} }

    private static Guide cached; private static String cachedPath; private static long cachedStamp;

    /** The guide in use, parsed (null without one or when it cannot be read); call off the UI thread */
    public static synchronized Guide get(Context c, String titleId) {
        File f = file(c, titleId);
        if (f == null || !f.isFile()) return null;
        if (cached != null && f.getPath().equals(cachedPath) && f.lastModified() == cachedStamp) return cached;
        try { cached = parse(new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8)); cachedPath = f.getPath(); cachedStamp = f.lastModified(); return cached; }
        catch (Exception e) { return null; }
    }

    /** Whether text is a guide this reader can show (GuidePick checks a picked file with it) */
    static String problem(String json) {
        try {
            JSONObject o = new JSONObject(json);
            if (o.has("schedule")) { if (o.getJSONObject("by_date").length() == 0 || o.getJSONObject("schedule").length() == 0) return "it has no days"; return null; }
            if (o.getJSONObject("by_date").getJSONObject("main").length() == 0) return "it has no days";
            o.getJSONObject("entries"); return null;
        } catch (Exception e) { return "it is not a day-by-day guide export (" + e.getMessage() + ")"; }
    }

    final String title;
    private final TreeMap<Integer, String> days = new TreeMap<>();   // game order -> "MM-DD"
    private final Map<String, JSONArray> byDate = new java.util.HashMap<>();
    private final JSONObject entries;
    private final Map<String, String> scheduleKey = new java.util.HashMap<>();   // the schedule kind: "MM-DD" -> its item
    private final JSONObject schedule;

    private Guide(JSONObject o) throws Exception {
        String t = o.optString("game", o.optString("title", "Guide")), a = o.optString("author", ""), v = o.optString("version", "");
        title = t + (a.isEmpty() ? "" : " by " + a) + (v.isEmpty() ? "" : " v" + v);
        schedule = o.optJSONObject("schedule");
        if (schedule != null) {
            JSONObject bd = o.getJSONObject("by_date");
            for (java.util.Iterator<String> it = bd.keys(); it.hasNext(); ) { String k = it.next(); int o2 = order(k); String key = bd.optString(k, k); if (o2 >= 0 && schedule.has(key)) { days.put(o2, k); scheduleKey.put(k, key); } }
            entries = null;
            return;
        }
        JSONObject main = o.getJSONObject("by_date").getJSONObject("main");
        for (java.util.Iterator<String> it = main.keys(); it.hasNext(); ) { String k = it.next(); int o2 = order(k); if (o2 >= 0) { days.put(o2, k); byDate.put(k, main.getJSONArray(k)); } }
        entries = o.getJSONObject("entries");
    }
    private static Guide parse(String json) throws Exception { return new Guide(new JSONObject(json)); }

    /** "MM-DD" in the game's year order (April first): April 1 is 0. -1 for anything else */
    static int order(String mmdd) {
        try { int m = Integer.parseInt(mmdd.substring(0, 2)), d = Integer.parseInt(mmdd.substring(3, 5)); return m < 1 || m > 12 || d < 1 || d > 31 ? -1 : ((m + 8) % 12) * 100 + d; }
        catch (Exception e) { return -1; }
    }
    static String label(String mmdd) { return Integer.parseInt(mmdd.substring(0, 2)) + "/" + Integer.parseInt(mmdd.substring(3, 5)); }

    /** The day the guide has for a date: the date itself, else the last earlier day it covers (null before its first) */
    String dayFor(String mmdd) { Map.Entry<Integer, String> e = days.floorEntry(order(mmdd)); return e == null ? null : e.getValue(); }
    String first() { return days.isEmpty() ? null : days.firstEntry().getValue(); }
    String step(String mmdd, int dir) {
        int o = order(mmdd); Map.Entry<Integer, String> e = dir > 0 ? days.higherEntry(o) : days.lowerEntry(o);
        return e == null ? mmdd : e.getValue();
    }

    /** One day's entries as styled text, for a dark background */
    CharSequence text(String mmdd) {
        SpannableStringBuilder b = new SpannableStringBuilder();
        if (schedule != null) { scheduled(b, mmdd); return b; }
        JSONArray ids = byDate.get(mmdd);
        if (ids == null) return b;
        String topic = null;
        for (int i = 0; i < ids.length(); i++) {
            JSONObject e = entries.optJSONObject(ids.optString(i));
            if (e == null) continue;
            String t = e.optString("topic", "");
            if (topic == null) topic = t;
            JSONArray blocks = e.optJSONArray("blocks");
            for (int k = 0; blocks != null && k < blocks.length(); k++) block(b, blocks.optJSONObject(k), topic);
        }
        return b;
    }
    private static void block(SpannableStringBuilder b, JSONObject bl, String topic) {
        if (bl == null) return;
        String type = bl.optString("type"), text = bl.optString("text", "").trim();
        switch (type) {
            case "heading": if (!text.equals(topic)) styled(b, text, new TypefaceSpan(P3Style.HEAD), new RelativeSizeSpan(1.2f), new ForegroundColorSpan(P3Style.CYAN)); break;
            case "paragraph":
                if (text.isEmpty() || text.equals(topic)) break;
                if (text.length() <= 28 && text.indexOf('.') < 0 && text.indexOf(':') < 0) styled(b, text.toUpperCase(java.util.Locale.ROOT), new P3Style.Tag());   // Early Morning, After School, Evening
                else line(b, text);
                break;
            case "note": styled(b, text, new StyleSpan(Typeface.ITALIC), new ForegroundColorSpan(P3Style.GOLD), new LeadingMarginSpan.Standard(24)); break;
            case "list": case "ordered_list": {
                JSONArray items = bl.optJSONArray("items");
                for (int i = 0; items != null && i < items.length(); i++) {
                    int at = b.length(); String mark = type.equals("list") ? "◆  " : (i + 1) + ".  ";
                    b.append(mark).append(items.optString(i)).append('\n');
                    b.setSpan(new ForegroundColorSpan(P3Style.CYAN), at, at + mark.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                    b.setSpan(new LeadingMarginSpan.Standard(0, 40), at, b.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                }
                b.append('\n');
                break;
            }
            case "table": {
                JSONArray rows = bl.optJSONArray("rows");
                for (int r = 0; rows != null && r < rows.length(); r++) {
                    JSONArray cells = rows.optJSONArray(r); List<String> cs = new ArrayList<>();
                    for (int c = 0; cells != null && c < cells.length(); c++) cs.add(cells.optString(c).trim());
                    int at = b.length(); b.append(String.join("   ▸ ", cs)).append('\n');
                    b.setSpan(new ForegroundColorSpan(r == 0 ? P3Style.CYAN : P3Style.DIM), at, b.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                    if (r == 0) b.setSpan(new TypefaceSpan(P3Style.HEAD), at, b.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                }
                b.append('\n');
                break;
            }
            default: if (!text.isEmpty()) line(b, text);
        }
    }
    /** A day of the schedule kind: its label when several days share it, then each time of day as a tag and its actions as a list, the highlighted parts in red */
    private void scheduled(SpannableStringBuilder b, String mmdd) {
        String key = scheduleKey.get(mmdd);
        JSONObject day = key == null ? null : schedule.optJSONObject(key);
        if (day == null) return;
        if (!key.equals(mmdd)) styled(b, day.optString("label", ""), new TypefaceSpan(P3Style.HEAD), new ForegroundColorSpan(P3Style.CYAN));
        JSONArray periods = day.optJSONArray("periods");
        for (int p = 0; periods != null && p < periods.length(); p++) {
            JSONObject per = periods.optJSONObject(p);
            if (per == null) continue;
            String time = per.optString("time", "").trim();
            if (!time.isEmpty()) styled(b, time.toUpperCase(java.util.Locale.ROOT), new P3Style.Tag());
            JSONArray acts = per.optJSONArray("actions");
            for (int i = 0; acts != null && i < acts.length(); i++) {
                JSONObject act = acts.optJSONObject(i);
                String text = act == null ? acts.optString(i) : act.optString("text", "");
                if (text.trim().isEmpty()) continue;
                int at = b.length(); String mark = "◆  ";
                b.append(mark).append(text.trim()).append('\n');
                b.setSpan(new ForegroundColorSpan(P3Style.CYAN), at, at + mark.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                JSONArray hl = act == null ? null : act.optJSONArray("highlight");
                for (int h = 0; hl != null && h < hl.length(); h++) {
                    String part = hl.optString(h).trim();
                    int from = part.isEmpty() ? -1 : b.toString().indexOf(part, at + mark.length());
                    if (from < 0) continue;
                    b.setSpan(new ForegroundColorSpan(P3Style.RED), from, from + part.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                    b.setSpan(new StyleSpan(Typeface.BOLD), from, from + part.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                }
                b.setSpan(new LeadingMarginSpan.Standard(0, 40), at, b.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            }
            b.append('\n');
        }
    }
    private static void line(SpannableStringBuilder b, String t) { b.append(t).append("\n\n"); }
    private static void styled(SpannableStringBuilder b, String t, Object... spans) {
        int at = b.length(); b.append(t);
        for (Object s : spans) b.setSpan(s, at, b.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        b.append("\n\n");
    }
}
