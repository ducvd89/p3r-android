package dev.p3r;

/** The connection of an update download, as {@link Core#updateRun} reaches it. Called on the thread that runs the download. */
public interface Net {
    /** Trouble of the connection: why is Offline, Slow, Secure or Metered. */
    final class Trouble extends Exception {
        public Trouble(String why) {
            super(why);
        }
    }

    /**
     * Starts a request from byte {@code from} (0: all of it; else a Range request, with If-Range {@code etag} when not null).
     * Redirects are not followed. {@code code}, {@code header} and {@code read} then speak of this request. The result is not used.
     */
    long open(String url, long from, String etag) throws Trouble;

    int code();

    /** A header of the answer, null when it has none. */
    String header(String name);

    /** The next bytes of the answer; 0 or less at its end. */
    int read(byte[] into) throws Trouble;

    /** Free bytes where the download goes. */
    long free();

    /** Throws when the connection must not be used now; the result is not used. */
    String network() throws Trouble;

    boolean stopped();

    void progress(long done, long total);

    void sleep(long ms);
}
