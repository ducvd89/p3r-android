package dev.p3r.guide;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.os.Bundle;

import java.io.IOException;
import java.io.InputStream;

/**
 * The player's own guide file, picked with the system's file picker, checked, kept and put in use.
 * The app ships no guide; {@link Prepare} makes one. Runs in the game's process.
 */
public final class PickGuide extends Activity {
    private static final int PICK = 1, LARGEST = 64 << 20;

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (saved != null) return;
        Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                .putExtra(Intent.EXTRA_MIME_TYPES, new String[] {"application/json", "text/plain", "application/octet-stream"});
        startActivityForResult(pick, PICK);
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        if (request != PICK || result != RESULT_OK || data == null || data.getData() == null) {
            finish();
            return;
        }
        String why;
        try (InputStream in = getContentResolver().openInputStream(data.getData())) {
            byte[] json = in.readNBytes(LARGEST + 1);
            if (json.length > LARGEST) throw new IOException("it is larger than 64 MB");
            why = new GuideFiles(this, Logic.titleId()).add(json, String.valueOf(data.getData().getLastPathSegment()));
            if (why == null) GuideFiles.followDate();
        } catch (IOException | RuntimeException e) {
            why = e.getMessage();
        }
        if (why == null) {
            finish();
            return;
        }
        if (why.endsWith(".")) why = why.substring(0, why.length() - 1);
        new AlertDialog.Builder(this).setTitle("Guide not imported").setMessage("This file cannot be used: " + why + ".")
                .setPositiveButton("OK", (d, w) -> finish()).setOnCancelListener(d -> finish()).show();
    }
}
