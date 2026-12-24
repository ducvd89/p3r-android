package dev.p3r;

import android.os.Handler;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;

/**
 * Puts the game's threads on the fast cores: always with "use fast cores", otherwise only while Android has moved the game out of its top
 * group (a touch on the other screen does that on two-screen phones).
 */
final class CoreThreads {
    private static final long PINNED_MS = 5000, LOOK_MS = 1000;

    private final Handler main;
    private boolean always, pinned, running;
    private final Runnable look = this::look;

    CoreThreads(Handler main) {
        this.main = main;
    }

    void start(boolean always) {
        stop();
        this.always = always;
        running = true;
        main.post(look);
    }

    void stop() {
        running = false;
        main.removeCallbacks(look);
    }

    private void look() {
        if (!running) return;
        if (always || demoted()) {
            if (Host.pinThreads(true) < 0) {
                running = false;
                return;
            }
            pinned = true;
        } else if (pinned) {
            Host.unpinThreads();
            pinned = false;
        }
        main.postDelayed(look, always ? PINNED_MS : LOOK_MS);
    }

    private static boolean demoted() {
        try {
            for (String line : Files.readAllLines(Paths.get("/proc/self/cgroup"), StandardCharsets.US_ASCII)) {
                if (line.contains(":cpu:")) return !line.endsWith("top-app");
            }
        } catch (IOException e) {
            return false;
        }
        return false;
    }
}
