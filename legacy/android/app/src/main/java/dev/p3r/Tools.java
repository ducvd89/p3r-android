package dev.p3r;

import android.os.ParcelFileDescriptor;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.function.Consumer;

/** The native tools (libp3rapp.so, crates/p3r-app): prepare, live shaders, enemy table. */
public final class Tools {
    /** A command while another runs, and a command that was stopped. */
    static final int BUSY = -2, INTERRUPTED = 130;

    static {
        System.loadLibrary("p3rapp");
    }

    private Tools() {}

    static native int run(byte[] args, int fd);
    static native void cancel();
    static native byte[] packKeys(byte[] plans);

    /** Runs a command on this thread; every line it writes goes to {@code line}, on another thread. */
    static int run(List<String> args, Consumer<String> line) throws IOException {
        ParcelFileDescriptor[] pipe = ParcelFileDescriptor.createPipe();
        Thread reader = new Thread(() -> read(pipe[0], line), "p3r-lines");
        reader.start();
        try {
            return run(String.join("\0", args).getBytes(StandardCharsets.UTF_8), pipe[1].detachFd());
        } finally {
            join(reader);
        }
    }

    private static void read(ParcelFileDescriptor end, Consumer<String> line) {
        try (BufferedReader in = new BufferedReader(new InputStreamReader(new ParcelFileDescriptor.AutoCloseInputStream(end), StandardCharsets.UTF_8))) {
            for (String l; (l = in.readLine()) != null; ) line.accept(l);
        } catch (IOException e) {
            line.accept("[RED] " + e.getMessage());
        }
    }

    private static void join(Thread t) {
        try {
            t.join();
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }
}
