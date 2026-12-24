package dev.p3r;

import android.content.Context;
import android.net.ConnectivityManager;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.net.SocketTimeoutException;
import java.net.URL;
import java.net.UnknownHostException;

import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLException;

/** The update download's connection: https only, no redirects followed, nothing about the player in the request. */
final class HttpNet implements Net {
    private static final int CONNECT_MS = 15000, READ_MS = 20000;

    interface Progress {
        void at(long done, long total);
    }

    private final Context context;
    private final File into;
    private final Progress progress;
    private HttpsURLConnection connection;
    private InputStream body;
    private int code;
    private volatile boolean stopped;

    HttpNet(Context c, File into, Progress progress) {
        context = c.getApplicationContext();
        this.into = into;
        this.progress = progress;
    }

    void stop() {
        stopped = true;
    }

    void close() {
        if (connection != null) connection.disconnect();
        connection = null;
        body = null;
    }

    @Override
    public long open(String url, long from, String etag) throws Trouble {
        close();
        try {
            URL u = new URL(url);
            if (!u.getProtocol().equals("https")) throw new Trouble("Secure");
            connection = (HttpsURLConnection) u.openConnection();
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(CONNECT_MS);
            connection.setReadTimeout(READ_MS);
            connection.setRequestProperty("User-Agent", "p3r-updater");
            connection.setRequestProperty("Accept", "application/octet-stream");
            connection.setRequestProperty("Accept-Encoding", "identity");
            if (from > 0) {
                connection.setRequestProperty("Range", "bytes=" + from + "-");
                if (etag != null) connection.setRequestProperty("If-Range", etag);
            }
            code = connection.getResponseCode();
            body = code < 300 ? connection.getInputStream() : null;
            return 0;
        } catch (IOException e) {
            throw trouble(e);
        }
    }

    @Override
    public int code() {
        return code;
    }

    @Override
    public String header(String name) {
        return connection == null ? null : connection.getHeaderField(name);
    }

    @Override
    public int read(byte[] into) throws Trouble {
        try {
            return body == null ? -1 : body.read(into);
        } catch (IOException e) {
            throw trouble(e);
        }
    }

    private static Trouble trouble(IOException e) {
        return new Trouble(e instanceof SocketTimeoutException ? "Slow" : e instanceof SSLException ? "Secure"
                : e instanceof UnknownHostException || e instanceof java.net.SocketException ? "Offline" : "Slow");
    }

    @Override
    public long free() {
        return into.getUsableSpace();
    }

    @Override
    public String network() throws Trouble {
        ConnectivityManager net = context.getSystemService(ConnectivityManager.class);
        if (net.getActiveNetwork() == null) throw new Trouble("Offline");
        if (net.isActiveNetworkMetered()) throw new Trouble("Metered");
        return "";
    }

    @Override
    public boolean stopped() {
        return stopped;
    }

    @Override
    public void progress(long done, long total) {
        progress.at(done, total);
    }

    @Override
    public void sleep(long ms) {
        try {
            Thread.sleep(ms);
        } catch (InterruptedException e) {
            stopped = true;
        }
    }
}
