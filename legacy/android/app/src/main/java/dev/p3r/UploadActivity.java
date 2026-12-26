package dev.p3r;

import android.os.Bundle;
import android.util.Log;

import java.io.File;
import java.util.ArrayList;
import java.util.List;

/** Puts a save into the player's Steam Cloud, for the PC version. */
public final class UploadActivity extends SteamPages {
    /** Whether this is only to sign out. */
    static final String OUT = "out";

    private File backups;

    /** The save to upload, and where to. */
    private File mine;
    private String what;
    private boolean leaveOut;
    private String[] there = new String[SLOTS + 1];

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        backups = new File(root(), "steam-backups");
        if (getIntent().getBooleanExtra(OUT, false)) signOut();
        else first();
    }

    @Override
    void first() {
        List<Object> b = new ArrayList<>();
        String[] here = save == null ? new String[SLOTS + 1] : slots(save, "");
        for (int i = 1; i <= SLOTS; i++) {
            if (here[i] == null) continue;
            String text = here[i];
            File file = new File(save, slotName(i));
            b.add("Slot " + i + ": " + text);
            b.add((Runnable) () -> {
                mine = file;
                what = text;
                connect(this::fetched);
            });
        }
        String text = b.isEmpty() ? "There is no save to upload yet. Save in the game first."
                : "Choose the save to put into your Steam Cloud, for the PC version. Close the game on the PC first. Your save here stays as it is.\n\n"
                + (login != null ? "You are signed in to Steam." : "You sign in with a QR code in the next step.") + " " + NOT_VALVES;
        b.add("Back to the game");
        b.add((Runnable) this::leave);
        page(this::leave, "Upload a save to Steam", text, b);
    }

    private void fetched() {
        there = slots(saves().getPath(), ".sav");
        dlc();
    }

    /** A PC without a set does not load a save that has it, so this is asked before the slot. */
    private void dlc() {
        List<String[]> lines = Wire.read(Core.steamDlc(cloud.getPath(), mine.getPath(), backups.getPath()));
        String[] r = lines.isEmpty() ? new String[] {"error", "The app failed"} : lines.get(0);
        if (!r[0].equals("ok")) {
            failed("No upload", "The save cannot be converted: " + r[1]);
            return;
        }
        Runnable keep = () -> slot(false), out = () -> slot(true);
        switch (r[1]) {
            case "unknown" -> {
                int personas = Integer.parseInt(r[3]);
                page(this::first, "Leave out DLC?", "This save uses DLC that your newest PC save does not know: " + r[2] + ".\n\nWithout these DLC on the PC, the game "
                        + "there does not load the save. Leave them out then" + (personas == 0 ? "" : ": the uploaded save loses " + personas
                        + (personas == 1 ? " DLC persona" : " DLC personas") + " you carry") + ". Your save here keeps everything.",
                        List.of("Leave out DLC", out, "Keep DLC: my PC has it", keep, "Back", (Runnable) this::first));
            }
            case "fixed" -> page(this::first, "This save needs its DLC", "It uses DLC that your newest PC save does not know, and it cannot be left out: " + r[2]
                    + ".\n\nWithout the DLC on the PC, the game there does not load the save.", List.of("Back", (Runnable) this::first, "Keep DLC: my PC has it", keep));
            default -> slot(false);
        }
    }

    private void slot(boolean leaveOut) {
        this.leaveOut = leaveOut;
        List<Object> b = new ArrayList<>();
        for (int i = 1; i <= SLOTS; i++) {
            int slot = i;
            b.add("PC slot " + i + ": " + (there[i] == null ? "empty" : there[i]));
            b.add((Runnable) () -> confirm(slot));
        }
        b.add("Back");
        b.add((Runnable) this::first);
        page(this::first, "Into which PC slot?", what + " goes into the slot you choose.", b);
    }

    private void confirm(int slot) {
        Runnable go = () -> upload(slot), other = () -> slot(leaveOut);
        String text = what + (leaveOut ? ", without DLC," : "") + " goes into PC slot " + slot;
        if (there[slot] == null) {
            page(other, "Upload to PC slot " + slot + "?", text + ". It is empty now.", List.of("Upload", go, "Choose another slot", other));
        } else {
            // over a save, a hasty press must not replace it
            page(other, "Replace PC slot " + slot + "?", text + ", in place of " + there[slot] + ". That save is replaced on Steam and then on your PC. A copy of it stays "
                    + "on this device.", List.of("Choose another slot", other, "Replace it", go));
        }
    }

    private void upload(int slot) {
        SteamLogin me = login;
        boolean out = leaveOut;
        work("Converting the save…", n -> Core.steamUpload(n, me.account, me.token, cloud.getPath(), mine.getPath(), slot, out, backups.getPath()), r -> {
            if (!r[0].equals("ok")) {
                failed("Not uploaded", r[1]);
                return;
            }
            Log.i("p3r", "steam: a save was uploaded into slot " + slot);
            page(this::leave, "Save uploaded", what + " is in slot " + slot + " of your Steam Cloud. Start the game on the PC through Steam and load it there. If Steam "
                    + "asks about a conflict, choose the cloud's saves.\n\nWarning: on the PC, the graphics can be glitched right after you load this save. Go to another "
                    + "area once and they are fixed."
                    + (r[1].isEmpty() ? "" : "\n\nThe replaced save is kept as " + new File(backups, r[1]).getPath()),
                    List.of("Back to the game", (Runnable) this::leave, "Upload another save", (Runnable) this::first));
        });
    }
}
