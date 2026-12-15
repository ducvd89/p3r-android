package dev.peanuts.guide;

import android.app.Activity;
import android.content.Context;
import android.content.SharedPreferences;
import android.view.Gravity;
import android.view.View;
import android.widget.FrameLayout;

/**
 * The guide over the game (the game menu › Peanuts › Guide: Show over the game, Opacity), a panel on the right of the game's screen. Its choices are the game's
 * own (the game process's "peanuts_panel" preferences, as the bottom screen's page is). One hook in GameActivity.onCreate ({@link #attach}).
 */
public final class GuideFloat {
    private GuideFloat() {}
    private static GuideView view;
    private static String titleId;

    static SharedPreferences prefs(Context c) { return c.getSharedPreferences("peanuts_panel", Context.MODE_PRIVATE); }
    public static boolean on(Context c, String id) { return prefs(c).getBoolean("guide_float_" + id, false); }
    public static int opacity(Context c, String id) { return prefs(c).getInt("guide_alpha_" + id, 80); }   // percent, 20..100
    public static void on(Context c, String id, boolean v) { prefs(c).edit().putBoolean("guide_float_" + id, v).apply(); refresh(c); }
    public static void opacity(Context c, String id, int v) { prefs(c).edit().putInt("guide_alpha_" + id, Math.max(20, Math.min(100, v))).apply(); refresh(c); }

    private static Activity activity;
    private static final android.os.Handler UI = new android.os.Handler(android.os.Looper.getMainLooper());
    // Out of the way while a menu is open (the game menu, the quick menu, the side panel: InGamePanel.anyOpen), checked four times a second
    private static final Runnable watch = new Runnable() { @Override public void run() { if (activity == null) return; refresh(activity); UI.postDelayed(this, 250); } };

    /** A third of the screen's width and 60 % of its height, top right, clear of the right edge's strip that opens the side panel (GameActivity's handle) */
    public static void attach(Activity a, FrameLayout root, String id) {
        if (id == null || id.isEmpty()) return;
        titleId = id; activity = a;
        view = new GuideView(a, id);
        view.compact();
        android.util.DisplayMetrics dm = a.getResources().getDisplayMetrics();
        FrameLayout.LayoutParams lp = new FrameLayout.LayoutParams(Math.round(Math.max(dm.widthPixels, dm.heightPixels) * 0.33f), Math.round(Math.min(dm.widthPixels, dm.heightPixels) * 0.6f), Gravity.END | Gravity.TOP);
        lp.rightMargin = Math.round(32 * dm.density); lp.topMargin = Math.round(Math.min(dm.widthPixels, dm.heightPixels) * 0.12f);
        root.addView(view, lp);
        refresh(a);
        UI.removeCallbacks(watch); UI.post(watch);
        a.getApplication().registerActivityLifecycleCallbacks(new android.app.Application.ActivityLifecycleCallbacks() {
            @Override public void onActivityDestroyed(Activity x) { if (x == activity) { activity = null; view = null; UI.removeCallbacks(watch); } }
            @Override public void onActivityCreated(Activity x, android.os.Bundle b) {} @Override public void onActivityStarted(Activity x) {} @Override public void onActivityResumed(Activity x) {}
            @Override public void onActivityPaused(Activity x) {} @Override public void onActivityStopped(Activity x) {} @Override public void onActivitySaveInstanceState(Activity x, android.os.Bundle b) {}
        });
    }
    static void refresh(Context c) {
        if (view == null) return;
        boolean show = on(c, titleId) && Guide.installed(c, titleId) && !(activity != null && dev.nxnative.android.InGamePanel.anyOpen(activity));
        int v = show ? View.VISIBLE : View.GONE;
        if (view.getVisibility() != v) view.setVisibility(v);
        view.backdrop(Math.round(opacity(c, titleId) * 2.55f));
    }
}
