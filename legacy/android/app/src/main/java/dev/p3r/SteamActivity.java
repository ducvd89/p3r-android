package dev.p3r;

import android.app.Activity;
import android.app.ActivityManager;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.res.ColorStateList;
import android.graphics.Bitmap;
import android.net.Uri;
import android.net.http.SslError;
import android.os.Bundle;
import android.os.Process;
import android.util.Log;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.CookieManager;
import android.webkit.SslErrorHandler;
import android.webkit.WebResourceError;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebStorage;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;

import org.json.JSONArray;
import org.json.JSONException;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.text.DateFormatSymbols;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

import javax.net.ssl.HttpsURLConnection;

/**
 * Brings saves of the PC version in. The player signs in on Steam's own page, shown here as Steam sends it with its address above it; the app
 * reads only the list of the game's cloud files after that, and takes the files. Nothing of the sign-in is read or kept: cookies and
 * page data are cleared when the page opens and when it closes. A file picked from the phone works without Steam.
 */
public final class SteamActivity extends Activity {
    static final String SAVE = "save", CONFIRM_IS_A = "confirm_is_a";
    /** Persona 3 Reload on Steam. */
    private static final String CLOUD = "https://store.steampowered.com/account/remotestorageapp/?appid=2161700";
    private static final String ON_PC = "On the PC the saves are in %AppData%\\SEGA\\P3R\\Steam, in the folder with a number: SaveData001.sav is slot 1.";
    private static final int PICK = 1, LARGEST = 8 << 20, HOPS = 5;
    /** The save files' rows of the cloud page: slot TAB link, one a line. */
    private static final String ROWS = "(function(){var o=[];document.querySelectorAll('tr').forEach(function(r){"
            + "var m=/SaveData(\\d{3})\\.sav/i.exec(r.textContent),a=r.querySelectorAll('a[href^=\"https://\"]');"
            + "if(m&&a.length)o.push(m[1]+'\\t'+a[a.length-1].href)});return o.join('\\n')})()";

    private WebView web;
    private TextView address, working;
    /** The page's own progress, above it; the wheel over it while there is nothing to see yet. */
    private ProgressBar progress, saved;
    private View wheel, turning;
    private File files;
    private String save;
    private boolean fetching, confirmIsA, atFirst;
    /** Counts the downloads begun or left, so one that was left says nothing. */
    private volatile int round;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        save = getIntent().getStringExtra(SAVE);
        confirmIsA = getIntent().getBooleanExtra(CONFIRM_IS_A, true);
        files = new File(getCacheDir(), "pc-saves");
        Folders.delete(files);
        first();
    }

    @Override
    protected void onDestroy() {
        round++;
        closeWeb();
        if (isFinishing()) Folders.delete(files);
        super.onDestroy();
    }

    /** The side menu's buttons: the one that confirms there confirms here. Left to Android, B is always back. */
    @Override
    public boolean dispatchKeyEvent(KeyEvent e) {
        int code = e.getKeyCode();
        if (code != KeyEvent.KEYCODE_BUTTON_A && code != KeyEvent.KEYCODE_BUTTON_B) return super.dispatchKeyEvent(e);
        if ((code == KeyEvent.KEYCODE_BUTTON_A) == confirmIsA) {
            return super.dispatchKeyEvent(new KeyEvent(e.getDownTime(), e.getEventTime(), e.getAction(), KeyEvent.KEYCODE_DPAD_CENTER, e.getRepeatCount()));
        }
        if (e.getAction() == KeyEvent.ACTION_DOWN && e.getRepeatCount() == 0) onBackPressed();
        return true;
    }

    @Override
    public void onBackPressed() {
        if (web != null && web.canGoBack() && !fetching) web.goBack();
        else if (web != null || !atFirst) first();
        else leave();
    }

    /** With a save waiting, the game restarts to take it in. */
    private void leave() {
        if (Core.pcWaiting(root()) != null) setResult(RESULT_OK);
        finish();
    }

    private String leaveLabel() {
        return Core.pcWaiting(root()) != null ? "Restart the game" : "Back to the game";
    }

    // ---- pages of the app

    private void first() {
        closeWeb();
        fetching = false;
        round++;
        String waiting = Core.pcWaiting(root());
        List<Object> b = new ArrayList<>(List.of("Sign in to Steam", (Runnable) this::steam, "Choose a .sav file", (Runnable) this::pick));
        if (waiting != null) {
            b.add("Cancel the import into slot " + waiting);
            b.add((Runnable) () -> {
                Core.pcCancel(root());
                first();
            });
        }
        b.add(leaveLabel());
        b.add((Runnable) this::leave);
        list("Import a PC save", "Sign in on Steam's own page to take your saves from the Steam Cloud, or choose a SaveData file you copied "
                + "from your PC. The app does not see or keep your password, and signs out of Steam when you leave the page.\n\n" + ON_PC, b);
        atFirst = true;
    }

    private void said(String heading, String text) {
        list(heading, text, List.of("Back", (Runnable) this::first, leaveLabel(), (Runnable) this::leave));
    }

    /** Label, action, label, action… */
    private void list(String heading, String text, List<Object> buttons) {
        atFirst = false;
        LinearLayout page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        int side = Look.dp(this, 48);
        page.setPadding(side, Look.dp(this, 28), side, Look.dp(this, 28));
        page.addView(label(heading, 28, Look.TEXT));
        page.addView(label(text, 17, Look.SOFT));
        for (int i = 0; i + 1 < buttons.size(); i += 2) {
            LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(-1, -2);
            p.topMargin = Look.dp(this, 10);
            page.addView(Look.button(this, (String) buttons.get(i), (Runnable) buttons.get(i + 1)), p);
        }
        TextView keys = label(confirmIsA ? "A: choose   B: back" : "B: choose   A: back", 14, Look.DIM);
        keys.setPadding(0, Look.dp(this, 14), 0, 0);
        page.addView(keys);
        ScrollView scroll = new ScrollView(this);
        scroll.setBackgroundColor(Look.BG);
        scroll.addView(page);
        setContentView(scroll);
        if (page.getChildCount() > 2) page.getChildAt(2).requestFocus();
    }

    private TextView label(String text, int size, int colour) {
        TextView t = new TextView(this);
        t.setText(text);
        t.setTextSize(size);
        t.setTextColor(colour);
        t.setPadding(0, 0, 0, Look.dp(this, 12));
        return t;
    }

    // ---- which save, which slot

    /** A line of Core.pcList: name ok slot month day level. */
    private static String describe(String[] r) {
        int month = Integer.parseInt(r[3]);
        String[] months = new DateFormatSymbols(Locale.ENGLISH).getMonths();
        return (month >= 1 && month <= 12 ? months[month - 1] : "?") + " " + r[4] + ", level " + r[5];
    }

    private void choose() {
        List<Object> b = new ArrayList<>();
        String bad = null;
        for (String[] r : Wire.read(Core.pcList(files.getPath()))) {
            if (r.length < 6 || !r[1].equals("ok")) {
                bad = r.length > 2 ? r[2] : "it cannot be read";
                continue;
            }
            int slot = Integer.parseInt(r[2]);
            String what = describe(r);
            b.add((slot > 0 ? "PC slot " + slot + ": " : "") + what);
            b.add((Runnable) () -> into(new File(files, r[0]), what));
        }
        if (b.isEmpty()) {
            said("No save to import", bad == null ? "No Persona 3 Reload save was found." : "The file cannot be used: " + bad + ".");
            return;
        }
        b.add("Back");
        b.add((Runnable) this::first);
        list("Which PC save?", "Choose the save to bring over.", b);
    }

    private void into(File file, String what) {
        String[] here = new String[16];
        if (save != null) {
            for (String[] r : Wire.read(Core.pcList(save))) {
                for (int i = 1; i <= 15; i++) {
                    if (r[0].equals(String.format(Locale.ROOT, "SaveData%03d", i))) here[i] = r.length >= 6 ? describe(r) : "a save that cannot be read";
                }
            }
        }
        List<Object> b = new ArrayList<>();
        for (int i = 1; i <= 15; i++) {
            int slot = i;
            b.add("Slot " + i + ": " + (here[i] == null ? "empty" : here[i]));
            b.add((Runnable) () -> confirm(file, what, slot, here[slot]));
        }
        b.add("Back");
        b.add((Runnable) this::choose);
        list("Into which slot?", what + " goes into the slot you choose. The game restarts for it.", b);
    }

    /** The restart loses what was not saved, so it is said before it. */
    private void confirm(File file, String what, int slot, String here) {
        String text = what + " goes into slot " + slot + (here == null ? "" : ", in place of " + here) + ". Your saves are backed up first.\n\n"
                + "The game restarts after it: anything you have not saved is lost.";
        List<Object> b = new ArrayList<>(List.of("Import", (Runnable) () -> stage(file, what, slot)));
        // over a save, a hasty press must not replace it
        b.addAll(here == null ? b.size() : 0, List.of("Choose another slot", (Runnable) () -> into(file, what)));
        list(here == null ? "Import into slot " + slot + "?" : "Replace slot " + slot + "?", text, b);
    }

    private void stage(File file, String what, int slot) {
        String why = Core.pcStage(root(), file.getPath(), slot);
        if (why != null) {
            said("Not imported", "The save cannot be used: " + why + ".");
            return;
        }
        list("Save imported", what + " is in slot " + slot + " after the restart. Load it from the title menu.\n\n"
                + "The graphics can be glitched right after you load a PC save. Go to another area once and they are fixed. If the protagonist cannot be "
                + "seen, change the outfit too.",
                List.of("Restart the game", (Runnable) this::leave, "Import another save", (Runnable) this::choose));
    }

    // ---- a file of the phone

    private void pick() {
        try {
            startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), PICK);
        } catch (ActivityNotFoundException e) {
            said("No file picker", "This phone has no app to choose a file with.");
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request != PICK || result != RESULT_OK || data == null || data.getData() == null) return;
        Uri uri = data.getData();
        clearFiles();
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            if (in == null) throw new IOException("the file cannot be read");
            keep(in, "picked.sav", -1, share -> {});
            choose();
        } catch (IOException | RuntimeException e) {
            said("Not imported", "The file cannot be used: " + e.getMessage() + ".");
        }
    }

    private void clearFiles() {
        Folders.delete(files);
        Folders.made(files);
    }

    private interface Part {
        void is(float share);
    }

    /** size: what the server says is coming, or -1. */
    private void keep(InputStream in, String name, long size, Part part) throws IOException {
        byte[] piece = new byte[32 << 10];
        long all = 0;
        try (FileOutputStream out = new FileOutputStream(new File(files, name))) {
            for (int n; (n = in.read(piece)) > 0; ) {
                all += n;
                if (all > LARGEST) throw new IOException("it is larger than a save");
                out.write(piece, 0, n);
                if (size > 0) part.is(Math.min(1, (float) all / size));
            }
        }
        if (size >= 0 && all != size) throw new IOException("the download stopped early");
    }

    // ---- Steam's pages

    private void steam() {
        LinearLayout page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        page.setBackgroundColor(Look.BG);
        LinearLayout bar = new LinearLayout(this);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        int gap = Look.dp(this, 8);
        bar.setPadding(gap, gap, gap, gap);
        bar.addView(Look.button(this, "Close", this::first));
        address = label("Connecting to Steam…", 15, Look.GREEN);
        address.setPadding(gap * 2, 0, gap * 2, 0);
        bar.addView(address, new LinearLayout.LayoutParams(0, -2, 1));
        bar.addView(Look.button(this, "My P3R saves", () -> {
            if (web == null || fetching) return;
            loading();
            web.loadUrl(CLOUD);
        }));
        page.addView(bar);
        progress = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        progress.setProgressTintList(ColorStateList.valueOf(Look.ACCENT));
        progress.setMax(100);
        page.addView(progress, new LinearLayout.LayoutParams(-1, Look.dp(this, 6)));
        try {
            web = new WebView(this);
        } catch (RuntimeException e) {
            Log.w("p3r", "steam: " + e);
            said("Steam's page cannot open", "Android System WebView is missing or being updated. You can still choose a .sav file.");
            return;
        }
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);   // Steam's sign-in needs it
        s.setDomStorageEnabled(true);
        s.setAllowFileAccess(false);
        s.setAllowContentAccess(false);
        s.setGeolocationEnabled(false);
        s.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        web.setWebViewClient(new Pages());
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public void onProgressChanged(WebView v, int percent) {
                if (v == web && !fetching) progress(percent);
            }
        });
        FrameLayout shows = new FrameLayout(this);
        shows.addView(web, new FrameLayout.LayoutParams(-1, -1));
        wheel = wheel();
        shows.addView(wheel, new FrameLayout.LayoutParams(-1, -1));
        page.addView(shows, new LinearLayout.LayoutParams(-1, 0, 1));
        loading();
        setContentView(page);
        web.requestFocus();
        WebView shown = web;
        clearWeb(() -> {
            if (shown == web) web.loadUrl(CLOUD);
        });
    }

    private View wheel() {
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setGravity(Gravity.CENTER);
        box.setBackgroundColor(Look.BG);
        ProgressBar round = new ProgressBar(this);
        round.setIndeterminateTintList(ColorStateList.valueOf(Look.ACCENT));
        turning = round;
        box.addView(turning, new LinearLayout.LayoutParams(Look.dp(this, 64), Look.dp(this, 64)));
        working = label("", 20, Look.TEXT);
        working.setGravity(Gravity.CENTER);
        working.setPadding(0, Look.dp(this, 16), 0, 0);
        box.addView(working);
        // while the saves come, instead of the wheel
        saved = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        saved.setProgressTintList(ColorStateList.valueOf(Look.ACCENT));
        saved.setMax(1000);
        saved.setVisibility(View.GONE);
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(Look.dp(this, 420), Look.dp(this, 24));
        p.topMargin = Look.dp(this, 16);
        box.addView(saved, p);
        return box;
    }

    /** Until the page has something to show, which over a slow connection takes a while. */
    private void loading() {
        progress(0);
        working.setText("Connecting to Steam…");
        turning.setVisibility(View.VISIBLE);
        saved.setVisibility(View.GONE);
        wheel.setVisibility(View.VISIBLE);
    }

    /** The bar moves from the start, so a page that waits for its first answer does not look stuck. */
    private void progress(int percent) {
        progress.setIndeterminate(percent < 15);
        progress.setProgress(percent);
        progress.setVisibility(percent < 100 ? View.VISIBLE : View.INVISIBLE);
    }

    /** Steam's own hosts, over https; every other page stays out, so what the address bar shows is always Steam. */
    static boolean isSteam(Uri u) {
        String host = u.getHost();
        if (!"https".equals(u.getScheme()) || host == null || u.getUserInfo() != null) return false;
        host = host.toLowerCase(Locale.ROOT);
        return host.equals("steampowered.com") || host.endsWith(".steampowered.com") || host.equals("steamcommunity.com") || host.endsWith(".steamcommunity.com");
    }

    private static boolean isCloudList(Uri u) {
        return isSteam(u) && "store.steampowered.com".equals(u.getHost()) && u.getPath() != null && u.getPath().startsWith("/account/remotestorageapp");
    }

    private final class Pages extends WebViewClient {
        @Override
        public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest r) {
            if (!r.isForMainFrame() || isSteam(r.getUrl())) return false;
            Log.i("p3r", "steam: a page outside Steam is not opened: " + r.getUrl().getHost());
            return true;
        }

        @Override
        public void onPageStarted(WebView v, String url, Bitmap icon) {
            if (v == web && !fetching) progress(0);
        }

        @Override
        public void onPageCommitVisible(WebView v, String url) {
            if (v == web && !fetching) wheel.setVisibility(View.GONE);
        }

        /** Without this the browser's own error page would pass for a cloud page with no saves. */
        @Override
        public void onReceivedError(WebView v, WebResourceRequest r, WebResourceError e) {
            if (r.isForMainFrame()) unreachable(v, e.getErrorCode() + " " + e.getDescription());
        }

        @Override
        public void onReceivedSslError(WebView v, SslErrorHandler handler, SslError e) {
            handler.cancel();
            if (e.getUrl() != null && e.getUrl().equals(v.getUrl())) unreachable(v, "certificate");
        }

        @Override
        public void doUpdateVisitedHistory(WebView v, String url, boolean reload) {
            show(url);
        }

        @Override
        public void onPageFinished(WebView v, String url) {
            show(url);
            if (v == web && !fetching) wheel.setVisibility(View.GONE);
            if (v != web || fetching || url == null || !isCloudList(Uri.parse(url))) return;
            v.evaluateJavascript(ROWS, answer -> {
                if (v == web && !fetching) found(answer);
            });
        }

        private void show(String url) {
            if (url != null && address != null) address.setText(Uri.parse(url).getScheme() + "://" + Uri.parse(url).getHost());
        }
    }

    private void unreachable(WebView v, String why) {
        Log.w("p3r", "steam: no connection: " + why);
        // not inside the browser's own call: the page is taken down here
        v.post(() -> {
            if (v != web) return;
            closeWeb();
            list("Steam cannot be reached", "The connection to Steam's store was closed or got no answer. Some internet providers block it. Try again on another "
                    + "network, or copy a save from your PC and choose the file.\n\n" + ON_PC,
                    List.of("Try again", (Runnable) this::steam, "Choose a .sav file", (Runnable) this::pick, "Back", (Runnable) this::first));
        });
    }

    /** answer: a JSON string of ROWS' lines. */
    private void found(String answer) {
        List<String[]> rows = new ArrayList<>();
        try {
            for (String line : new JSONArray("[" + answer + "]").optString(0, "").split("\n")) {
                String[] f = line.split("\t", 2);
                if (f.length == 2) rows.add(f);
            }
        } catch (JSONException e) {
            Log.w("p3r", "steam: the list cannot be read");
        }
        Log.i("p3r", "steam: " + rows.size() + " saves in the list");
        if (rows.isEmpty()) {
            address.setText("No Persona 3 Reload saves on this page");
            return;
        }
        fetching = true;
        int mine = ++round;
        String agent = web.getSettings().getUserAgentString();
        clearFiles();
        web.setVisibility(View.GONE);
        wheel.setVisibility(View.VISIBLE);
        getting(0, 0, rows.size());
        new Thread(() -> {
            int got = 0;
            String failed = null;
            for (int i = 0; i < rows.size(); i++) {
                String[] row = rows.get(i);
                int at = i;
                Part part = share -> runOnUiThread(() -> {
                    if (round == mine) getting(at, share, rows.size());
                });
                part.is(0);
                if (round != mine) return;
                try {
                    fetch(row[1], agent, String.format(Locale.ROOT, "%s-%02d.sav", row[0], got), part);
                    got++;
                } catch (IOException e) {
                    failed = e.getMessage();
                    Log.w("p3r", "steam: slot " + row[0] + ": " + e.getClass().getSimpleName());
                }
            }
            int done = got;
            String why = failed;
            runOnUiThread(() -> {
                if (isDestroyed() || round != mine) return;
                fetching = false;
                closeWeb();
                if (done > 0) choose();
                else said("Steam did not send the saves", "The download failed: " + why + ". Try again, or download them on a PC and choose the file here.");
            });
        }, "p3r-steam").start();
    }

    /** part: how much of the save after the done ones is here, 0 to 1. */
    private void getting(int done, float part, int all) {
        if (web == null) return;
        working.setText("Getting save " + Math.min(done + 1, all) + " of " + all + " from Steam…");
        progress.setVisibility(View.INVISIBLE);
        turning.setVisibility(View.GONE);
        saved.setVisibility(View.VISIBLE);
        saved.setProgress(Math.round(1000 * (done + part) / all));
    }

    /** One file of the list. Steam's cookies go to Steam alone, not to the storage hosts its links lead to. */
    private void fetch(String link, String agent, String name, Part part) throws IOException {
        for (int hop = 0; hop < HOPS; hop++) {
            URL url = new URL(link);
            if (!url.getProtocol().equals("https")) throw new IOException("the link is not secure");
            HttpsURLConnection c = (HttpsURLConnection) url.openConnection();
            try {
                c.setInstanceFollowRedirects(false);
                c.setConnectTimeout(15000);
                c.setReadTimeout(20000);
                c.setRequestProperty("User-Agent", agent);
                c.setRequestProperty("Accept-Encoding", "identity");   // packed, the answer has no length to show progress by
                String cookies = isSteam(Uri.parse(link)) ? CookieManager.getInstance().getCookie(link) : null;
                if (cookies != null) c.setRequestProperty("Cookie", cookies);
                int code = c.getResponseCode();
                String next = c.getHeaderField("Location");
                if (code >= 300 && code < 400 && next != null) {
                    link = new URL(url, next).toString();
                    continue;
                }
                if (code != HttpURLConnection.HTTP_OK) throw new IOException("Steam answered " + code);
                try (InputStream in = c.getInputStream()) {
                    keep(in, name, c.getContentLengthLong(), part);
                }
                return;
            } finally {
                c.disconnect();
            }
        }
        throw new IOException("the link leads on and on");
    }

    // ---- nothing of the sign-in stays

    /** At a start without a running game: what a visit left that was killed before it could clear up, the browser's folder and the saves. */
    static void forget(Context c) {
        for (ActivityManager.RunningAppProcessInfo p : c.getSystemService(ActivityManager.class).getRunningAppProcesses()) {
            if (p.processName.endsWith(":steam")) Process.killProcess(p.pid);
        }
        Folders.delete(new File(c.getDataDir(), "app_webview"));
        Folders.delete(new File(c.getCacheDir(), "WebView"));
        Folders.delete(new File(c.getCacheDir(), "pc-saves"));
    }

    private void clearWeb(Runnable then) {
        CookieManager.getInstance().removeAllCookies(any -> {
            CookieManager.getInstance().flush();
            then.run();
        });
        WebStorage.getInstance().deleteAllData();
        if (web != null) web.clearCache(true);
    }

    private void closeWeb() {
        if (web == null) return;
        web.stopLoading();
        clearWeb(() -> {});
        if (web.getParent() instanceof ViewGroup) ((ViewGroup) web.getParent()).removeView(web);
        web.destroy();
        web = null;
        address = working = null;
        progress = saved = null;
        wheel = turning = null;
    }

    private String root() {
        return Folders.root(this).getPath();
    }
}
