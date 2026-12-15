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
 * A day-by-day guide the player installed for a game ({@code files/guides/<title ID>.json}, {@link GuidePick}); the app ships none. The file is a guide
 * export with {@code by_date.main} ("MM-DD" to entry IDs, the days in the game's order from April) and {@code entries} (each with {@code blocks}: heading,
 * paragraph, list, ordered_list, note, table). The in-game date comes from the host (the snapshot's guide_date line, dm/peanuts/peanuts.c cal_poll, on with
 * {@code DM_PN_GUIDE=1}: {@link #enable}). Loaded once per process, off the UI thread.
 */
public final class Guide {
    public static File file(Context c, String titleId) { return new File(c.getFilesDir(), "guides/" + titleId + ".json"); }
    public static boolean installed(Context c, String titleId) { return titleId != null && !titleId.isEmpty() && file(c, titleId).isFile(); }

    /** The host's date finder on, now (the game runs in this process: the host reads the environment again while it is off) or at the start (GameActivity) */
    public static void enable() { try { android.system.Os.setenv("DM_PN_GUIDE", "1", true); } catch (Exception ignored) {} }

    private static Guide cached; private static String cachedPath; private static long cachedStamp;

    /** The guide, parsed (null without one or when it cannot be read); call off the UI thread */
    public static synchronized Guide get(Context c, String titleId) {
        File f = file(c, titleId);
        if (!f.isFile()) return null;
        if (cached != null && f.getPath().equals(cachedPath) && f.lastModified() == cachedStamp) return cached;
        try { cached = parse(new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8)); cachedPath = f.getPath(); cachedStamp = f.lastModified(); return cached; }
        catch (Exception e) { return null; }
    }

    /** Whether text is a guide this reader can show (GuidePick checks a picked file with it) */
    static String problem(String json) {
        try { JSONObject o = new JSONObject(json); if (o.getJSONObject("by_date").getJSONObject("main").length() == 0) return "it has no days"; o.getJSONObject("entries"); return null; }
        catch (Exception e) { return "it is not a day-by-day guide export (" + e.getMessage() + ")"; }
    }

    final String title;
    private final TreeMap<Integer, String> days = new TreeMap<>();   // game order -> "MM-DD"
    private final Map<String, JSONArray> byDate = new java.util.HashMap<>();
    private final JSONObject entries;

    private Guide(JSONObject o) throws Exception {
        String t = o.optString("game", "Guide"), a = o.optString("author", ""), v = o.optString("version", "");
        title = t + (a.isEmpty() ? "" : " by " + a) + (v.isEmpty() ? "" : " v" + v);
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
    private static void line(SpannableStringBuilder b, String t) { b.append(t).append("\n\n"); }
    private static void styled(SpannableStringBuilder b, String t, Object... spans) {
        int at = b.length(); b.append(t);
        for (Object s : spans) b.setSpan(s, at, b.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        b.append("\n\n");
    }
}
