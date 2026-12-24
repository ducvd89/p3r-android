package dev.p3r.guide;

import android.content.Context;
import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.SocketTimeoutException;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.function.Consumer;

import javax.net.ssl.HttpsURLConnection;

import dev.p3r.Core;
import dev.p3r.Wire;

/**
 * Makes the day-by-day guide: loads the walkthrough's page when the player asks for it, turns it into a
 * guide file (guide/walkthrough.rs) and puts that in use. The file stays in the app's own folder. The
 * request says nothing about the player.
 */
public final class Prepare {
    private static final int CONNECT_MS = 15000, READ_MS = 20000, LARGEST = 8 << 20;
    private static volatile String work, said;

    private Prepare() {}

    /** What is being done, null when nothing is. */
    public static String work() {
        return work;
    }

    /** How the last one ended, null before the first. */
    static String said() {
        return said;
    }

    /** ended gets how it went, on a thread of its own. */
    public static synchronized void start(Context c, Consumer<String> ended) {
        if (work != null) return;
        Context app = c.getApplicationContext();
        work = "Connecting…";
        new Thread(() -> {
            String end;
            try {
                end = "The guide is ready: " + make(app) + " days.";
            } catch (IOException | RuntimeException e) {
                Log.w("p3rguide", "guide not prepared: " + e);
                end = "The guide was not prepared: " + why(e) + ".";
            }
            said = end;
            work = null;
            ended.accept(end);
        }, "p3r-guide").start();
    }

    private static String make(Context c) throws IOException {
        String html = load(Core.guidePage());
        work = "Preparing…";
        String[] answer = Wire.read(Core.guideMake(html)).get(0);
        if (!answer[0].equals("ok")) throw new IOException(answer[1]);
        String refused = new GuideFiles(c, Logic.titleId()).add(answer[1].getBytes(StandardCharsets.UTF_8), "guide.json");
        if (refused != null) throw new IOException(refused);
        GuideFiles.followDate();
        return answer[2];
    }

    private static String load(String page) throws IOException {
        URL url = new URL(page);
        HttpsURLConnection net = (HttpsURLConnection) url.openConnection();
        try {
            net.setConnectTimeout(CONNECT_MS);
            net.setReadTimeout(READ_MS);
            net.setRequestProperty("User-Agent", "P3R-Android");
            int code = net.getResponseCode();
            if (code != 200) throw new IOException("the site answered with error " + code);
            // a login page of a public Wi-Fi, for one
            if (!net.getURL().getHost().equals(url.getHost())) throw new IOException("the network answered with another page");
            ByteArrayOutputStream all = new ByteArrayOutputStream(400_000);
            byte[] part = new byte[16384];
            try (InputStream in = net.getInputStream()) {
                for (int n; (n = in.read(part)) > 0; ) {
                    all.write(part, 0, n);
                    if (all.size() > LARGEST) throw new IOException("the page is too large");
                    work = "Downloading " + all.size() / 1024 + " KB";
                }
            }
            return all.toString("UTF-8");
        } finally {
            net.disconnect();
        }
    }

    private static String why(Exception e) {
        if (e instanceof SocketTimeoutException) return "the site is too slow to answer, try again later";
        if (e instanceof java.net.UnknownHostException || e instanceof java.net.SocketException) return "the site cannot be reached, check the internet connection";
        if (e instanceof javax.net.ssl.SSLException) return "there is no secure connection to the site";
        return e.getMessage() == null ? "something went wrong" : e.getMessage();
    }
}
