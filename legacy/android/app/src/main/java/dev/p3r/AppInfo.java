package dev.p3r;

import android.content.Context;

/** What this build is. The only class that reads the generated BuildConfig. */
final class AppInfo {
    private AppInfo() {}

    static final String VERSION = BuildConfig.VERSION_NAME;
    static final String COMMIT = BuildConfig.COMMIT;
    static final String TITLE_ID = BuildConfig.GAME_ID;
    static final String UPDATE_REPO = BuildConfig.UPDATE_REPO;
    static final boolean FRAME_GEN = true;

    static String name(Context c) {
        return c.getApplicationInfo().loadLabel(c.getPackageManager()).toString();
    }

    static int notificationIcon(Context c) {
        int id = c.getResources().getIdentifier("ic_app_p3r_monochrome", "drawable", c.getPackageName());
        return id != 0 ? id : c.getApplicationInfo().icon;
    }
}
