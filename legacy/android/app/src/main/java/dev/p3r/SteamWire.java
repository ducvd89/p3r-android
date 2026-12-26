package dev.p3r;

/** What the library needs of the phone to speak with Steam. False or null: it failed, and {@link #why} says of what. Called on one thread. */
public interface SteamWire {
    /** A request over https; headers: name, value, name, value… The answer's body. */
    byte[] http(String method, String url, String[] headers, byte[] body);

    /** The one lasting connection, over TLS. */
    boolean open(String host, int port);

    boolean write(byte[] data);

    /** The next bytes; an empty array at the end. */
    byte[] read();

    void close();

    /** {@code qr}: a link, then the lines of its code. {@code work}: what is being done. {@code part}: how many of how many. */
    void show(String what, String text);

    void sleep(long ms);

    boolean stopped();

    String why();
}
