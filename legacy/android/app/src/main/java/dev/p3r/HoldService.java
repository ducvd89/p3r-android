package dev.p3r;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.IBinder;
import android.util.Log;
import dev.p3r.guide.PickGuide;

/**
 * Keeps the game's process in front while its screen is there (the second screen, a brief switch away). Android ends the process when a
 * started foreground service is stopped before it called startForeground, which two screen moves in a row can do (seen on the AYN Thor),
 * so a stop that comes early waits for the service to stop itself.
 */
public final class HoldService extends Service {
    private static final String CHANNEL = "peanuts_game";
    private static final int NOTE = 7101;

    // main thread of the game process only
    private static boolean wanted, pending, up, stopping;

    static void start(Context c) {
        wanted = true;
        if (pending || up && !stopping) return;
        try {
            c.startForegroundService(new Intent(c, HoldService.class));
            pending = true;
            stopping = false;
        } catch (RuntimeException e) {
            Log.w("p3r", "hold: " + e);
        }
    }

    static void stop(Context c) {
        wanted = false;
        if (pending || !up) return;
        c.stopService(new Intent(c, HoldService.class));
        stopping = true;
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        pending = false;
        up = true;
        getSystemService(NotificationManager.class)
                .createNotificationChannel(new NotificationChannel(CHANNEL, "Game running", NotificationManager.IMPORTANCE_MIN));
        Notification n = new Notification.Builder(this, CHANNEL).setSmallIcon(AppInfo.notificationIcon(this)).setOngoing(true)
                .setContentTitle(AppInfo.name(this)).setContentText("Playing").build();
        try {
            startForeground(NOTE, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
        } catch (RuntimeException e) {
            Log.w("p3r", "hold: " + e);
            stopSelf();
            return START_NOT_STICKY;
        }
        if (!wanted) {
            stopping = true;
            stopSelf();
        }
        return START_NOT_STICKY;
    }

    /** The player swiped the app away: the game ends, like with Quit. Small screens of the app's own are not the game. */
    @Override
    public void onTaskRemoved(Intent root) {
        ComponentName screen = root == null ? null : root.getComponent();
        String name = screen == null ? "" : screen.getClassName();
        for (Class<?> other : new Class<?>[] {SteamActivity.class, UploadActivity.class, SaveFolderActivity.class, PickGuide.class, RestartActivity.class}) {
            if (name.equals(other.getName())) return;
        }
        Log.i("p3r", "hold: swiped away, the game ends");
        PlayActivity.endProcess(this);
    }

    @Override
    public void onDestroy() {
        if (!pending) up = false;
        stopping = false;
        stopForeground(STOP_FOREGROUND_REMOVE);
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
