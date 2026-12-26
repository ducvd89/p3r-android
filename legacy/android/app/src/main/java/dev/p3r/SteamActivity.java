package dev.p3r;

import android.app.ActivityManager;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.os.Process;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;

/** Brings saves of the PC version in: from the player's Steam Cloud, or from a file of the phone, which works without Steam. */
public final class SteamActivity extends SteamPages {
    private static final String ON_PC = "On the PC the saves are in %AppData%\\SEGA\\P3R\\Steam, in the folder with a number: SaveData001.sav is slot 1.";
    private static final int PICK = 1, LARGEST = 8 << 20;

    /** The picked file. */
    private File files;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        files = picked(this);
        clearFiles();
        first();
    }

    @Override
    protected void onDestroy() {
        if (isFinishing()) Folders.delete(files);
        super.onDestroy();
    }

    private static File picked(Context c) {
        return new File(c.getCacheDir(), "pc-saves");
    }

    /** With a save waiting, the game restarts to take it in. */
    @Override
    int outcome() {
        return Core.pcWaiting(root()) != null ? RESULT_OK : RESULT_CANCELED;
    }

    private String leaveLabel() {
        return Core.pcWaiting(root()) != null ? "Restart the game" : "Back to the game";
    }

    // ---- pages

    @Override
    void first() {
        String waiting = Core.pcWaiting(root());
        List<Object> b = new ArrayList<>(List.of(login != null ? "Get my saves from Steam" : "Sign in to Steam", (Runnable) () -> connect(() -> choose(saves())),
                "Choose a .sav file", (Runnable) this::pick));
        if (waiting != null) {
            b.add("Cancel the import into slot " + waiting);
            b.add((Runnable) () -> {
                Core.pcCancel(root());
                first();
            });
        }
        b.add(leaveLabel());
        b.add((Runnable) this::leave);
        page(this::leave, "Import a PC save", (login != null ? "You are signed in to Steam. Take your saves from the Steam Cloud," : "Sign in with a QR code to take your saves "
                + "from the Steam Cloud,") + " or choose a SaveData file you copied from your PC. " + NOT_VALVES + "\n\n" + ON_PC, b);
    }

    private void said(String heading, String text) {
        page(this::first, heading, text, List.of("Back", (Runnable) this::first, leaveLabel(), (Runnable) this::leave));
    }

    // ---- which save, which slot

    private void choose(File from) {
        List<Object> b = new ArrayList<>();
        String bad = null;
        for (String[] r : Wire.read(Core.pcList(from.getPath()))) {
            if (r.length < 6 || !r[1].equals("ok")) {
                bad = r.length > 2 ? r[2] : "it cannot be read";
                continue;
            }
            int slot = Integer.parseInt(r[2]);
            String what = describe(r);
            b.add((slot > 0 ? "PC slot " + slot + ": " : "") + what);
            b.add((Runnable) () -> into(new File(from, r[0]), what));
        }
        if (b.isEmpty()) {
            said("No save to import", bad == null ? "No Persona 3 Reload save was found." : "The file cannot be used: " + bad + ".");
            return;
        }
        b.add("Back");
        b.add((Runnable) this::first);
        page(this::first, "Which PC save?", "Choose the save to bring over.", b);
    }

    private void into(File file, String what) {
        String[] here = save == null ? new String[SLOTS + 1] : slots(save, "");
        List<Object> b = new ArrayList<>();
        for (int i = 1; i <= SLOTS; i++) {
            int slot = i;
            b.add("Slot " + i + ": " + (here[i] == null ? "empty" : here[i]));
            b.add((Runnable) () -> confirm(file, what, slot, here[slot]));
        }
        b.add("Back");
        b.add((Runnable) () -> choose(file.getParentFile()));
        page(() -> choose(file.getParentFile()), "Into which slot?", what + " goes into the slot you choose. The game restarts for it.", b);
    }

    /** The restart loses what was not saved, so it is said before it. */
    private void confirm(File file, String what, int slot, String here) {
        String text = what + " goes into slot " + slot + (here == null ? "" : ", in place of " + here) + ". Your saves are backed up first.\n\n"
                + "The game restarts after it: anything you have not saved is lost.";
        List<Object> b = new ArrayList<>(List.of("Import", (Runnable) () -> stage(file, what, slot)));
        // over a save, a hasty press must not replace it
        b.addAll(here == null ? b.size() : 0, List.of("Choose another slot", (Runnable) () -> into(file, what)));
        page(() -> into(file, what), here == null ? "Import into slot " + slot + "?" : "Replace slot " + slot + "?", text, b);
    }

    private void stage(File file, String what, int slot) {
        String why = Core.pcStage(root(), file.getPath(), slot);
        if (why != null) {
            said("Not imported", "The save cannot be used: " + why + ".");
            return;
        }
        page(this::first, "Save imported", what + " is in slot " + slot + " after the restart. Load it from the title menu.\n\n"
                + "The graphics can be glitched right after you load a PC save. Go to another area once and they are fixed. If the protagonist cannot be "
                + "seen, change the outfit too.",
                List.of("Restart the game", (Runnable) this::leave, "Import another save", (Runnable) () -> choose(file.getParentFile())));
    }

    // ---- a file of the phone

    private void pick() {
        try {
            startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), PICK);
        } catch (ActivityNotFoundException e) {
            said("No file picker", "This phone has no app to choose a file with.");
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request != PICK || result != RESULT_OK || data == null || data.getData() == null) return;
        Uri uri = data.getData();
        clearFiles();
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            if (in == null) throw new IOException("the file cannot be read");
            byte[] save = in.readNBytes(LARGEST + 1);
            if (save.length > LARGEST) throw new IOException("it is larger than a save");
            Files.write(new File(files, "picked.sav").toPath(), save);
            choose(files);
        } catch (IOException | RuntimeException e) {
            said("Not imported", "The file cannot be used: " + e.getMessage() + ".");
        }
    }

    private void clearFiles() {
        Folders.delete(files);
        Folders.made(files);
    }

    /** At a start without a running game: what a visit left that was killed before it could clear up. */
    static void forget(Context c) {
        for (ActivityManager.RunningAppProcessInfo p : c.getSystemService(ActivityManager.class).getRunningAppProcesses()) {
            if (p.processName.endsWith(":steam")) Process.killProcess(p.pid);
        }
        clear(c);
        Folders.delete(picked(c));
        // up to 1.3.2 the sign-in was Steam's web page, in a browser of the app's own
        Folders.delete(new File(c.getDataDir(), "app_webview"));
        Folders.delete(new File(c.getCacheDir(), "WebView"));
    }
}
