package dev.peanuts.update;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.util.Log;

/**
 * Starts the app again after an update the player asked to restart the game with (the one-game app's menu: "Update and restart the game?"): Android's installer
 * ends the app's processes, then tells the new version MY_PACKAGE_REPLACED. Within 15 minutes of the player's yes the launcher activity is opened, which starts
 * the game as a tap on the icon does. Android may refuse an activity started from the background: then the player opens the app themselves (logged).
 */
public final class Restart extends BroadcastReceiver {
    private static final String TAG = "nxupdate", KEY = "restart_at";
    private static final long WINDOW_MS = 15 * 60 * 1000L;

    private static SharedPreferences prefs(Context c) { return c.getSharedPreferences("peanuts_update", Context.MODE_PRIVATE); }

    /** The player said yes: the app opens again once the update is in */
    public static void after(Context c) { prefs(c).edit().putLong(KEY, System.currentTimeMillis()).commit(); }   // (commit: the installer may end the process soon after)

    @Override public void onReceive(Context c, Intent i) {
        if (!Intent.ACTION_MY_PACKAGE_REPLACED.equals(i.getAction())) return;
        long at = prefs(c).getLong(KEY, 0);
        prefs(c).edit().remove(KEY).apply();
        if (at <= 0 || System.currentTimeMillis() - at > WINDOW_MS) return;
        Intent go = c.getPackageManager().getLaunchIntentForPackage(c.getPackageName());
        if (go == null) return;
        go.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        try { c.startActivity(go); Log.i(TAG, "updated: the app starts again"); }
        catch (RuntimeException e) { Log.w(TAG, "updated: the app did not start again: " + e); }
    }
}
