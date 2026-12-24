package dev.p3r;

import android.content.Context;
import android.os.ParcelFileDescriptor;
import android.util.Log;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.List;

import javax.net.ssl.HttpsURLConnection;

/** The GPU drivers: the one the APK carries, a zip the player picks, and a download from the owner's repository. */
final class Drivers {
    private Drivers() {}

    private static final String REPOSITORY = "ducvd89/Bloodborne-Android";
    private static final String BUNDLED_ASSET = "drivers/Turnip_v27.0.0-R4.zip", BUNDLED = "Turnip_v27.0.0-R4";
    private static final long LARGEST = 512L << 20;

    /** dir, name, version, path of each installed driver. */
    static List<String[]> list(Context c) {
        try {
            return Wire.read(Core.driverList(Folders.drivers(c).getPath()));
        } catch (UnsatisfiedLinkError e) {
            Log.w("p3r", "drivers: " + e.getMessage());
            return new ArrayList<>();
        }
    }

    /** Puts the APK's driver in place once, and picks it when nothing was chosen. Off the UI thread. */
    static synchronized void installBundled(Context c, Settings settings) {
        if (settings.file(Settings.LAUNCHER).contains("bundled_driver")) return;
        File copy = new File(c.getCacheDir(), "bundled-driver.zip");
        try (InputStream in = c.getAssets().open(BUNDLED_ASSET)) {
            Files.copy(in, copy.toPath(), StandardCopyOption.REPLACE_EXISTING);
            String why = install(c, copy, BUNDLED);
            if (why != null) {
                Log.w("p3r", "bundled driver: " + why);
                return;
            }
            android.content.SharedPreferences.Editor edit = settings.file(Settings.LAUNCHER).edit().putString("bundled_driver", "Turnip v27.0.0-R4");
            if (!settings.file(Settings.LAUNCHER).contains("gpu_driver")) edit.putString("gpu_driver", BUNDLED);
            edit.commit();
        } catch (IOException e) {
            Log.w("p3r", "bundled driver: " + e);
        } finally {
            copy.delete();
        }
    }

    /** null when installed, else why not. */
    private static String install(Context c, File zip, String name) throws IOException {
        try (ParcelFileDescriptor p = ParcelFileDescriptor.open(zip, ParcelFileDescriptor.MODE_READ_ONLY)) {
            return install(c, p, name);
        }
    }

    /** Core answers "ok ..." or "error why". null when installed. */
    static String install(Context c, ParcelFileDescriptor zip, String name) {
        try {
            List<String[]> r = Wire.read(Core.driverInstall(Folders.drivers(c).getPath(), zip.getFd(), name));
            if (r.isEmpty() || r.get(0)[0].equals("ok")) return null;
            return r.get(0).length > 1 ? r.get(0)[1] : "It is not a driver package.";
        } catch (UnsatisfiedLinkError e) {
            return "This build cannot install drivers.";
        }
    }

    static void remove(Context c, String dir) {
        try {
            Core.driverRemove(Folders.drivers(c).getPath(), dir);
        } catch (UnsatisfiedLinkError e) {
            Log.w("p3r", "drivers: " + e.getMessage());
        }
    }

    /** name, size and address of each downloadable driver. Network: off the UI thread. */
    static List<String[]> releases() throws IOException {
        HttpsURLConnection h = open("https://api.github.com/repos/" + REPOSITORY + "/releases?per_page=30", "application/vnd.github+json");
        StringBuilder body = new StringBuilder();
        try (BufferedReader in = new BufferedReader(new InputStreamReader(h.getInputStream(), StandardCharsets.UTF_8))) {
            char[] b = new char[8192];
            for (int n; (n = in.read(b)) > 0; ) body.append(b, 0, n);
        } finally {
            h.disconnect();
        }
        try {
            return Wire.read(Core.driverReleases(body.toString()));
        } catch (UnsatisfiedLinkError e) {
            throw new IOException("This build cannot list drivers.");
        }
    }

    /** Downloads one release row and installs it; or throws why. */
    static void fetch(Context c, String[] release) throws IOException {
        String name = release[0], url = release[release.length - 1];
        File zip = new File(c.getCacheDir(), "driver.zip");
        HttpsURLConnection h = open(url, "application/octet-stream");
        try (InputStream in = h.getInputStream(); java.io.OutputStream out = Files.newOutputStream(zip.toPath())) {
            byte[] b = new byte[1 << 16];
            long total = 0;
            for (int n; (n = in.read(b)) > 0; ) {
                if ((total += n) > LARGEST) throw new IOException("That file is too large to be a driver.");
                out.write(b, 0, n);
            }
            out.close();
            String why = install(c, zip, name.replaceAll("(?i)\\.zip$", ""));
            if (why != null) throw new IOException(why);
        } finally {
            h.disconnect();
            zip.delete();
        }
    }

    private static HttpsURLConnection open(String url, String accept) throws IOException {
        URL u = new URL(url);
        if (!u.getProtocol().equals("https")) throw new IOException("Not a secure address.");
        HttpsURLConnection h = (HttpsURLConnection) u.openConnection();
        h.setRequestProperty("User-Agent", "p3r-drivers");
        h.setRequestProperty("Accept", accept);
        h.setConnectTimeout(15000);
        h.setReadTimeout(30000);
        int code = h.getResponseCode();
        if (code == 200) return h;
        h.disconnect();
        throw new IOException(code == 403 || code == 429 ? "GitHub is busy, try again later." : "GitHub answered HTTP " + code + ".");
    }

}
