package dev.p3r;

import android.content.Context;
import android.media.AudioAttributes;
import android.media.AudioDeviceCallback;
import android.media.AudioDeviceInfo;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.os.Handler;
import android.os.HandlerThread;

/**
 * The game's sound and the other apps': by default it plays beside them and stops only for a phone call; with "pause while playing" it
 * takes the audio focus. Also tells the host when the output device changes, and holds the volume the menu shows.
 */
final class SoundFocus {
    private final AudioManager audio;
    private final Settings settings;
    private final Handler main;
    private AudioFocusRequest request;
    private AudioManager.OnModeChangedListener mode;
    private boolean lost;
    private HandlerThread routes;
    private AudioDeviceCallback devices;

    SoundFocus(Context c, Settings settings, Handler main) {
        audio = c.getSystemService(AudioManager.class);
        this.settings = settings;
        this.main = main;
    }

    private boolean mixing() {
        return settings.file(Settings.APP).getBoolean("mix_audio", true);
    }

    void start(Context c) {
        apply(c);
        // registering can take seconds on some phones, so it stays off the UI thread
        routes = new HandlerThread("p3r-audio-route");
        routes.start();
        devices = new AudioDeviceCallback() {
            private boolean first = true;

            @Override
            public void onAudioDevicesAdded(AudioDeviceInfo[] added) {
                // the first call lists what is already there
                if (!first) Host.audioRouteChanged();
                first = false;
            }

            @Override
            public void onAudioDevicesRemoved(AudioDeviceInfo[] removed) {
                Host.audioRouteChanged();
            }
        };
        Handler h = new Handler(routes.getLooper());
        h.post(() -> audio.registerAudioDeviceCallback(devices, h));
    }

    /** After the choice about other apps' sound changed, and at the start. */
    void apply(Context c) {
        drop();
        if (mixing()) {
            mode = m -> Host.audioInterrupt(call(m));
            audio.addOnModeChangedListener(main::post, mode);
            Host.audioInterrupt(call(audio.getMode()));
            return;
        }
        request = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME).build())
                .setOnAudioFocusChangeListener(change -> {
                    if (change == AudioManager.AUDIOFOCUS_LOSS) lost = true;
                    else if (change == AudioManager.AUDIOFOCUS_GAIN) lost = false;
                    Host.audioInterrupt(change != AudioManager.AUDIOFOCUS_GAIN);
                }, main)
                .build();
        take();
    }

    private void take() {
        boolean granted = audio.requestAudioFocus(request) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
        lost = !granted;
        Host.audioInterrupt(!granted);
    }

    private static boolean call(int mode) {
        return mode == AudioManager.MODE_RINGTONE || mode == AudioManager.MODE_IN_CALL || mode == AudioManager.MODE_CALL_SCREENING
                || mode == AudioManager.MODE_CALL_REDIRECT;
    }

    /** Back in front: a focus lost for good has no return without asking again. */
    void back() {
        if (request != null && lost) take();
        else if (request == null) Host.audioInterrupt(call(audio.getMode()));
    }

    private void drop() {
        if (mode != null) audio.removeOnModeChangedListener(mode);
        if (request != null) audio.abandonAudioFocusRequest(request);
        mode = null;
        request = null;
    }

    void close() {
        drop();
        if (devices != null) audio.unregisterAudioDeviceCallback(devices);
        if (routes != null) routes.quitSafely();
    }

    int volume() {
        return audio.getStreamVolume(AudioManager.STREAM_MUSIC);
    }

    int maxVolume() {
        return audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC);
    }

    void volume(int v) {
        audio.setStreamVolume(AudioManager.STREAM_MUSIC, Math.max(0, Math.min(maxVolume(), v)), 0);
    }
}
