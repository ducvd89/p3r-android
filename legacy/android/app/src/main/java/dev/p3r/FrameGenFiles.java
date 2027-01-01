package dev.p3r;

import android.content.Context;
import android.content.res.AssetManager;
import android.net.Uri;
import android.util.Log;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;

/** The files frame generation needs: the player's own Lossless.dll (never shipped) and the model the APK carries. */
final class FrameGenFiles {
    private FrameGenFiles() {}

    private static final String[] PLACES = {"/storage/emulated/0/Documents/Emulation/bios/Lossless.dll", "/storage/emulated/0/Switch2/Lossless.dll",
            "/storage/emulated/0/Download/Lossless.dll"};
    private static final String MODEL = "bloodframe/mako-fg";

    private static File copy(Context c) {
        return new File(c.getFilesDir(), "lsfg/Lossless.dll");
    }

    private static File picked(Context c) {
        return new File(c.getFilesDir(), "lsfg/picked");
    }

    /** The private copy of the DLL found in a usual place or picked earlier; null when there is none. */
    static String dll(Context c) {
        File own = copy(c);
        // a file the player picked stays until they pick another
        if (picked(c).isFile() && isDll(own)) return own.getPath();
        File[] places = new File[PLACES.length + 1];
        for (int i = 0; i < PLACES.length; i++) places[i] = new File(PLACES[i]);
        places[PLACES.length] = new File(Folders.root(c), "Lossless.dll");
        for (File f : places) {
            if (!isDll(f)) continue;
            if (own.isFile() && own.length() == f.length() && own.lastModified() == f.lastModified()) break;
            try (InputStream in = new FileInputStream(f)) {
                put(in, own);
                own.setLastModified(f.lastModified());
                break;
            } catch (IOException | SecurityException e) {
                Log.w("p3r", "Lossless.dll: " + e);
            }
        }
        return isDll(own) ? own.getPath() : null;
    }

    /** Takes a picked file in; null when done, else why not. */
    static String install(Context c, Uri uri) {
        File own = copy(c), part = new File(own.getPath() + ".new");
        try (InputStream in = c.getContentResolver().openInputStream(uri)) {
            if (in == null) return "The file cannot be opened.";
            put(in, part);
            if (!isDll(part)) return "That file is not Lossless.dll.";
            Files.move(part.toPath(), own.toPath(), StandardCopyOption.REPLACE_EXISTING);
            picked(c).createNewFile();
            return null;
        } catch (IOException | SecurityException e) {
            return e.getMessage();
        } finally {
            part.delete();
        }
    }

    private static boolean isDll(File f) {
        if (!f.isFile() || f.length() < 100_000) return false;
        try (InputStream in = new FileInputStream(f)) {
            return in.read() == 'M' && in.read() == 'Z';
        } catch (IOException | SecurityException e) {
            return false;
        }
    }

    private static void put(InputStream in, File to) throws IOException {
        Folders.made(to.getParentFile());
        File part = new File(to.getPath() + ".part");
        Files.copy(in, part.toPath(), StandardCopyOption.REPLACE_EXISTING);
        Files.move(part.toPath(), to.toPath(), StandardCopyOption.REPLACE_EXISTING);
    }

    /** The model, copied out of the APK once; null when this APK has none. */
    static String model(Context c) {
        File root = new File(c.getFilesDir(), MODEL), model = new File(root, "model");
        AssetManager assets = c.getAssets();
        try {
            String[] files = assets.list(MODEL + "/model");
            if (files == null || files.length == 0) return null;
            for (String name : files) unpack(assets, MODEL + "/model/" + name, new File(model, name));
            // the model's licence stays with it
            unpack(assets, MODEL + "/LICENSE", new File(root, "LICENSE"));
            return model.getPath();
        } catch (IOException e) {
            Log.w("p3r", "frame generation model: " + e);
            return null;
        }
    }

    private static void unpack(AssetManager assets, String name, File to) throws IOException {
        try (InputStream in = assets.open(name)) {
            if (to.isFile() && to.length() == in.available()) return;
            put(in, to);
        }
    }
}
