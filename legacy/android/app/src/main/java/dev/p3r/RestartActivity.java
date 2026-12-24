package dev.p3r;

import android.app.Activity;
import android.app.ActivityManager;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.os.SystemClock;

/** Waits in the launcher's process until the game's process is gone, then starts the game again. */
public final class RestartActivity extends Activity {
    private static final long KILL_MS = 1000, GIVE_UP_MS = 3500, LOOK_MS = 50;

    private final Handler main = new Handler(Looper.getMainLooper());
    private final long since = SystemClock.uptimeMillis();

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        look();
    }

    private void look() {
        int pid = getIntent().getIntExtra("pid", -1);
        long waited = SystemClock.uptimeMillis() - since;
        boolean alive = false;
        for (ActivityManager.RunningAppProcessInfo p : getSystemService(ActivityManager.class).getRunningAppProcesses()) alive |= p.pid == pid;
        if (alive && waited < GIVE_UP_MS) {
            if (waited > KILL_MS) Process.killProcess(pid);
            main.postDelayed(this::look, LOOK_MS);
            return;
        }
        startActivity(new Intent(this, StartActivity.class).putExtras(getIntent()).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        finish();
    }

    @Override
    protected void onDestroy() {
        main.removeCallbacksAndMessages(null);
        super.onDestroy();
    }
}
