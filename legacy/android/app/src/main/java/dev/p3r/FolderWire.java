package dev.p3r;

/** The player's folder for the library. Paths are names joined by {@code /}, from the picked folder. False or null: it failed, and {@link #why} says of what. */
public interface FolderWire {
    /** {@code -}: there is no such folder. Else a line each: name, and for a file its size and time. UTF-8. */
    byte[] list(String dir);

    byte[] read(String path);

    boolean write(String path, byte[] data);

    boolean makeDir(String path);

    boolean remove(String path);

    boolean rename(String path, String name);

    String why();
}
