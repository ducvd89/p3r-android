package dev.p3r;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInstaller;
import android.util.Log;

/** Android's installer reports here, and the new version starts the app again when the player asked for a restart. */
public final class UpdateReceiver extends BroadcastReceiver {
    private static final long REOPEN_MS = 15 * 60 * 1000;

    @Override
    @SuppressWarnings("deprecation")
    public void onReceive(Context c, Intent intent) {
        if (Intent.ACTION_MY_PACKAGE_REPLACED.equals(intent.getAction())) {
            SharedPreferences prefs = c.getSharedPreferences(Updates.PREFS, Context.MODE_PRIVATE);
            long at = prefs.getLong(Updates.RESTART_AT, 0);
            prefs.edit().remove(Updates.RESTART_AT).apply();
            if (at > 0 && System.currentTimeMillis() - at < REOPEN_MS) open(c, new Intent(c, StartActivity.class));
            return;
        }
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Intent ask = intent.getParcelableExtra(Intent.EXTRA_INTENT);
            if (ask != null) open(c, ask);
        } else if (status != PackageInstaller.STATUS_SUCCESS) {
            Updates.ended(c, status == PackageInstaller.STATUS_FAILURE_ABORTED ? ""
                    : status == PackageInstaller.STATUS_FAILURE_STORAGE ? "Not enough free space."
                    : "Android did not install it. Try again, or restart the device first.");
        }
    }

    /** Android may refuse a screen opened from the background; the player then opens the app. */
    private static void open(Context c, Intent screen) {
        try {
            c.startActivity(screen.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        } catch (RuntimeException e) {
            Log.w("p3r", "update: " + e);
        }
    }
}
