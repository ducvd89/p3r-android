package dev.p3r;

import android.content.Context;

import java.io.File;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.nio.channels.FileChannel;
import java.nio.channels.FileLock;
import java.nio.channels.OverlappingFileLockException;

/**
 * A file lock the service holds while it prepares, which every process can ask about; a process that dies lets it go. Closing any
 * channel of the file drops this process's lock, so the service's own process never calls {@link #held}.
 */
final class RunningLock implements AutoCloseable {
    private final FileChannel channel;

    private RunningLock(FileChannel channel) { this.channel = channel; }

    private static File file(Context c) { return new File(c.getFilesDir(), "prepare.lock"); }

    static RunningLock take(Context c) throws IOException {
        FileChannel ch = new RandomAccessFile(file(c), "rw").getChannel();
        try {
            ch.lock();
        } catch (IOException | OverlappingFileLockException e) {
            ch.close();
            throw new IOException(e);
        }
        return new RunningLock(ch);
    }

    static boolean held(Context c) {
        try (FileChannel ch = new RandomAccessFile(file(c), "rw").getChannel()) {
            FileLock l = ch.tryLock();
            if (l == null) return true;
            l.release();
            return false;
        } catch (OverlappingFileLockException e) {
            return true;
        } catch (IOException e) {
            return false;
        }
    }

    @Override public void close() {
        try {
            channel.close();
        } catch (IOException ignored) {
            // the lock goes with the process
        }
    }
}
