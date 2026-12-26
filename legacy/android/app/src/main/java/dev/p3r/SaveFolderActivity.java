package dev.p3r;

import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.util.Log;

import java.util.ArrayList;
import java.util.List;
import java.util.function.Consumer;
import java.util.function.Supplier;

/** The player's folder for the saves: chosen here, then kept the same as the app's by {@link SaveKeeper}. */
public final class SaveFolderActivity extends PageActivity {
    /** What SaveKeeper says of the save's place. */
    static final String PLACES = "places";
    private static final int PICK = 1;
    private static final int GRANT = Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION;

    /** What Back does on the page shown; null: nothing, while something is under way. */
    private Runnable back;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        first();
    }

    @Override
    public void onBackPressed() {
        if (back != null) back.run();
    }

    private void page(Runnable back, String heading, String text, List<Object> buttons) {
        this.back = back;
        list(heading, text, buttons);
    }

    /** Off the screen's thread, and what it found on it. */
    private <T> void work(String doing, Supplier<T> call, Consumer<T> then) {
        page(null, "Save folder", doing, List.of());
        new Thread(() -> {
            T found = call.get();
            runOnUiThread(() -> {
                if (!isDestroyed()) then.accept(found);
            });
        }, "p3r-folder").start();
    }

    private String[] chosen() {
        String now = Core.folderChosen(root());
        return now == null ? null : Wire.read(now).get(0);
    }

    // ---- pages

    private void first() {
        String[] now = chosen();
        List<Object> b = new ArrayList<>(List.of(now == null ? "Choose a folder" : "Choose another folder", (Runnable) this::pick));
        if (now != null) b.addAll(List.of("Stop using this folder", (Runnable) this::stop));
        b.addAll(List.of("Back to the game", (Runnable) this::finish));
        String what = "The app reaches only the folder you choose. The game itself saves in the app, and each save is put into the folder right after. If the saves in the "
                + "folder change, by a sync app or another device, the game takes them at its next start.";
        page(this::finish, "Save folder", (now == null ? "Your saves are in the app alone, and Android deletes them with the app. Choose a folder on this device or an SD card "
                + "and your saves are there too." : "Your saves are kept in the folder \"" + now[1] + "\".") + "\n\n" + what, b);
    }

    private void stop() {
        page(this::first, "Stop using this folder?", "The saves in \"" + chosen()[1] + "\" stay there, but are no longer updated. The game goes on with the saves in the app.",
                List.of("Back", (Runnable) this::first, "Stop using it", (Runnable) () -> {
                    letGo(Uri.parse(chosen()[0]));
                    Core.folderForget(root());
                    first();
                }));
    }

    private void refused(String why) {
        page(this::first, "This folder does not work", why, List.of("Choose another folder", (Runnable) this::pick, "Back", (Runnable) this::first));
    }

    private void pick() {
        try {
            startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).addFlags(GRANT | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION), PICK);
        } catch (ActivityNotFoundException e) {
            refused("This device has no app to choose a folder with.");
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request != PICK || result != RESULT_OK || data == null || data.getData() == null) return;
        Uri picked = data.getData();
        try {
            getContentResolver().takePersistableUriPermission(picked, GRANT);
        } catch (SecurityException e) {
            refused("Android gives no lasting access to this folder.");
            return;
        }
        SaveTree tree = new SaveTree(this, picked);
        work("Looking into the folder…", () -> new String[][] {{tree.name()}, Wire.read(Core.folderLook(tree)).get(0)}, r -> {
            String name = r[0][0];
            if (AppInfo.TITLE_ID.equals(name)) {
                drop(picked);
                refused("This is the folder with the saves itself. Choose the folder that it is in.");
            } else if (!r[1][0].equals("ok") || name == null) {
                drop(picked);
                refused("The folder cannot be used: " + (r[1].length > 1 ? r[1][1] : "no answer") + ".");
            } else if (r[1][1].equals("0")) {
                choose(tree, picked, name, true);
            } else {
                Runnable cancel = () -> {
                    drop(picked);
                    first();
                };
                page(cancel, "There are saves in this folder", "\"" + name + "\" has saves of this game. Use them, or replace them with the ones you play now? A backup of the "
                        + "others is kept in the app.\n\nTo use them the game restarts: anything you have not saved is lost.",
                        List.of("Back", cancel, "Use the saves in the folder", (Runnable) () -> choose(tree, picked, name, false),
                                "Replace them with mine", (Runnable) () -> choose(tree, picked, name, true)));
            }
        });
    }

    private void choose(SaveTree tree, Uri picked, String name, boolean mine) {
        String places = getIntent().getStringExtra(PLACES);
        String[] before = chosen();
        work(mine ? "Your saves are copied into the folder…" : "One moment…", () -> {
            String why = Core.folderChoose(places, tree, picked.toString(), name, mine, SaveKeeper.stamp());
            if (why != null) return why;
            if (before != null && !before[0].equals(picked.toString())) letGo(Uri.parse(before[0]));
            if (!mine) return "";
            String[] r = Wire.read(Core.folderPush(places, tree)).get(0);
            Log.i("p3r", "save folder: " + String.join(" ", r));
            return r[0].equals("done") ? "" : r.length > 1 ? r[1] : r[0];
        }, why -> {
            if (why.isEmpty() && !mine) {
                setResult(RESULT_OK);
                finish();
            } else if (why.isEmpty()) {
                page(this::finish, "Your saves are in the folder", "\"" + name + "\" has a folder " + AppInfo.TITLE_ID + " with your saves now, and every new save goes there too.",
                        List.of("Back to the game", (Runnable) this::finish));
            } else {
                refused("The saves could not be put into the folder: " + why + ". Your saves in the app are as they were.");
            }
        });
    }

    // ---- Android's lasting access

    /** A folder that was picked but not chosen. */
    private void drop(Uri picked) {
        String[] now = chosen();
        if (now == null || !now[0].equals(picked.toString())) letGo(picked);
    }

    private void letGo(Uri folder) {
        try {
            getContentResolver().releasePersistableUriPermission(folder, GRANT);
        } catch (SecurityException e) {
            Log.w("p3r", "save folder: " + e.getMessage());
        }
    }
}
