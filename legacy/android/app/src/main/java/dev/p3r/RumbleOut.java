package dev.p3r;

import android.content.Context;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.VibrationAttributes;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.os.VibratorManager;
import android.view.InputDevice;

import java.util.HashMap;
import java.util.IdentityHashMap;
import java.util.Map;

/**
 * The game's vibration on the vibrators: a player's own controller, else the phone for player 1. The host reports each change; the level
 * is held for a tick and then eases off, and each one-shot is finite so a missed stop never leaves a motor running.
 */
public final class RumbleOut {
    private static final int TICK_MS = 40, STEP = 6, SHOT_MS = 2000, RENEW_MS = 1000, PLAYERS = 8;
    private static final float FALL = 0.6f;
    private static final float[] GAIN = {0f, 0.5f, 1f, 1.5f};

    private static final class Motor {
        final Vibrator vibrator;
        float gain = 1, peak, level, now;
        int amplitude;
        long sentAt;

        Motor(Vibrator v) {
            vibrator = v;
        }
    }

    private final Vibrator phone;
    private final Map<Integer, Motor> players = new HashMap<>();
    private final HandlerThread thread = new HandlerThread("p3r-rumble");
    private Handler ticker;
    private boolean ticking, muted, running;

    RumbleOut(Context c) {
        Vibrator v = c.getSystemService(VibratorManager.class).getDefaultVibrator();
        phone = v.hasVibrator() ? v : null;
    }

    /** Right after the host started. */
    boolean start() {
        if (!Host.setRumbleListener(this)) return false;
        thread.start();
        ticker = new Handler(thread.getLooper());
        running = true;
        set(0, phone, 1);
        return true;
    }

    /** Routes each player again from the devices that have one. */
    synchronized void route(Controllers pads) {
        if (!running) return;
        Vibrator[] to = new Vibrator[PLAYERS];
        float[] gain = new float[PLAYERS];
        to[0] = phone;
        gain[0] = 1;
        for (int id : pads.players()) {
            InputDevice d = InputDevice.getDevice(id);
            int p = Host.devicePlayer(id);
            if (d == null || p < 0 || p >= PLAYERS) continue;
            VibratorManager own = d.getVibratorManager();
            to[p] = own.getVibratorIds().length > 0 ? own.getDefaultVibrator() : p == 0 ? phone : null;
            gain[p] = GAIN[pads.rumbleLevel(d)];
        }
        for (int p = 0; p < PLAYERS; p++) set(p, to[p], gain[p]);
    }

    private synchronized void set(int player, Vibrator v, float gain) {
        Motor old = players.get(player);
        if (old != null && old.vibrator == v) {
            old.gain = gain;
            return;
        }
        if (old != null) {
            old.vibrator.cancel();
            players.remove(player);
        }
        if (v != null) {
            Motor m = new Motor(v);
            m.gain = gain;
            players.put(player, m);
        }
        Host.rumbleRoute(player, v != null);
    }

    /** From the host's rumble thread: intensity 0..1, 0 is quiet. */
    @SuppressWarnings("unused")
    public synchronized void onRumble(int player, float intensity, float sharpness) {
        Motor m = players.get(player);
        if (m == null || muted || !running) return;
        m.now = Math.max(0, Math.min(1, intensity * m.gain));
        m.peak = Math.max(m.peak, m.now);
        if (!ticking && m.now > 0) {
            ticking = true;
            ticker.post(this::tick);
        }
    }

    private synchronized void tick() {
        Map<Vibrator, Motor> done = new IdentityHashMap<>();
        long at = System.currentTimeMillis();
        boolean active = false;
        for (Motor m : players.values()) {
            if (done.put(m.vibrator, m) != null) continue;
            float target = Math.max(m.peak, m.now);
            m.peak = 0;
            m.level = Math.max(target, m.level * FALL);
            if (m.level < 0.02f) m.level = 0;
            int amplitude = m.level <= 0 ? 0 : Math.max(1, Math.min(255, Math.round(255 * (float) Math.sqrt(m.level))));
            boolean renew = amplitude != 0 && m.amplitude != 0 && at - m.sentAt >= RENEW_MS;
            boolean same = amplitude == m.amplitude || amplitude != 0 && m.amplitude != 0 && Math.abs(amplitude - m.amplitude) < STEP;
            if (renew || !same) {
                m.amplitude = amplitude;
                m.sentAt = at;
                vibrate(m.vibrator, amplitude);
            }
            active |= m.level > 0;
        }
        ticking = active && running;
        if (ticking) ticker.postDelayed(this::tick, TICK_MS);
    }

    private static void vibrate(Vibrator v, int amplitude) {
        if (amplitude == 0) {
            v.cancel();
            return;
        }
        VibrationEffect shot = VibrationEffect.createOneShot(SHOT_MS, amplitude);
        if (Build.VERSION.SDK_INT >= 33) v.vibrate(shot, new VibrationAttributes.Builder().setUsage(VibrationAttributes.USAGE_MEDIA).build());
        else v.vibrate(shot);
    }

    /** The menu's switch: off stops at once, on takes the game's next change. */
    synchronized void mute(boolean on) {
        muted = on;
        if (on) stopAll();
    }

    synchronized void stopAll() {
        for (Motor m : players.values()) {
            m.now = m.peak = m.level = 0;
            m.amplitude = 0;
            m.vibrator.cancel();
        }
    }

    synchronized void close() {
        stopAll();
        running = false;
        if (ticker != null) thread.quitSafely();
    }
}
