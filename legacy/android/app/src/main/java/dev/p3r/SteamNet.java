package dev.p3r;

import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.URL;
import java.util.Arrays;
import java.util.Locale;
import java.util.function.BiConsumer;

import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLException;
import javax.net.ssl.SSLParameters;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.SSLSocketFactory;

/** The connections to Steam, all over TLS with the server's name checked. Nothing that is sent or received is logged. */
final class SteamNet implements SteamWire {
    private static final int CONNECT_MS = 15000, READ_MS = 30000, LARGEST = 16 << 20;

    private final BiConsumer<String, String> shows;
    private volatile Socket socket;
    private volatile boolean stopped;
    private String why = "";

    SteamNet(BiConsumer<String, String> shows) {
        this.shows = shows;
    }

    /** From any thread: what waits for the network ends. */
    void stop() {
        stopped = true;
        // the end of a TLS connection is sent, which Android does not allow on the screen's thread
        new Thread(this::close, "p3r-steam-close").start();
        synchronized (this) {
            notifyAll();
        }
    }

    private void failed(IOException e) {
        Log.w("p3r", "steam: " + e.getClass().getSimpleName());
        if (stopped) why = "Stopped";
        else if (e instanceof Answered) why = e.getMessage();
        else if (e instanceof SSLException) why = "The connection to Steam is not secure or was cut";
        else why = "Steam cannot be reached. Some internet providers block it: try another network";
    }

    private static final class Answered extends IOException {
        Answered(String why) {
            super(why);
        }
    }

    @Override
    public byte[] http(String method, String url, String[] headers, byte[] body) {
        HttpsURLConnection c = null;
        try {
            URL u = new URL(url);
            if (!u.getProtocol().equals("https")) throw new Answered("The connection to Steam is not secure");
            c = (HttpsURLConnection) u.openConnection();
            c.setInstanceFollowRedirects(false);
            c.setConnectTimeout(CONNECT_MS);
            c.setReadTimeout(READ_MS);
            c.setRequestMethod(method);
            c.setRequestProperty("User-Agent", "P3R-Android");
            c.setRequestProperty("Accept-Encoding", "identity");
            for (int i = 0; i + 1 < headers.length; i += 2) {
                String name = headers[i].toLowerCase(Locale.ROOT);
                // these two follow from the address and the body
                if (!name.equals("host") && !name.equals("content-length")) c.setRequestProperty(headers[i], headers[i + 1]);
            }
            if (!method.equals("GET")) {
                c.setDoOutput(true);
                c.setFixedLengthStreamingMode(body.length);
                c.getOutputStream().write(body);
            }
            int code = c.getResponseCode();
            if (code < 200 || code > 299) throw new Answered("Steam answered " + code);
            try (InputStream in = c.getInputStream()) {
                ByteArrayOutputStream out = new ByteArrayOutputStream();
                byte[] piece = new byte[32 << 10];
                for (int n; (n = in.read(piece)) > 0; ) {
                    if (out.size() + n > LARGEST) throw new Answered("Steam sent something too large");
                    if (stopped) throw new IOException();
                    out.write(piece, 0, n);
                }
                return out.toByteArray();
            }
        } catch (IOException e) {
            failed(e);
            return null;
        } finally {
            if (c != null) c.disconnect();
        }
    }

    @Override
    public boolean open(String host, int port) {
        close();
        Socket plain = new Socket();
        try {
            plain.connect(new InetSocketAddress(host, port), CONNECT_MS);
            plain.setSoTimeout(READ_MS);
            SSLSocket s = (SSLSocket) ((SSLSocketFactory) SSLSocketFactory.getDefault()).createSocket(plain, host, port, true);
            SSLParameters p = s.getSSLParameters();
            p.setEndpointIdentificationAlgorithm("HTTPS");   // a bare socket does not check the name by itself
            s.setSSLParameters(p);
            socket = s;
            s.startHandshake();
            if (stopped) throw new IOException();
            return true;
        } catch (IOException e) {
            failed(e);
            close();
            try {
                plain.close();
            } catch (IOException ignored) {
                // it is gone either way
            }
            return false;
        }
    }

    @Override
    public boolean write(byte[] data) {
        Socket s = socket;
        try {
            if (s == null) throw new IOException();
            s.getOutputStream().write(data);
            return true;
        } catch (IOException e) {
            failed(e);
            return false;
        }
    }

    @Override
    public byte[] read() {
        Socket s = socket;
        try {
            if (s == null) throw new IOException();
            byte[] piece = new byte[32 << 10];
            int n = s.getInputStream().read(piece);
            return Arrays.copyOf(piece, Math.max(n, 0));
        } catch (IOException e) {
            failed(e);
            return null;
        }
    }

    @Override
    public void close() {
        Socket s = socket;
        socket = null;
        if (s == null) return;
        try {
            s.close();
        } catch (IOException ignored) {
            // it is gone either way
        }
    }

    @Override
    public void show(String what, String text) {
        shows.accept(what, text);
    }

    @Override
    public synchronized void sleep(long ms) {
        long end = System.nanoTime() / 1_000_000 + ms;
        try {
            for (long left; !stopped && (left = end - System.nanoTime() / 1_000_000) > 0; ) wait(left);
        } catch (InterruptedException e) {
            stopped = true;
        }
    }

    @Override
    public boolean stopped() {
        return stopped;
    }

    @Override
    public String why() {
        return why;
    }
}
