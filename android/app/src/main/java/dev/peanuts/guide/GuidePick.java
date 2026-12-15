package dev.peanuts.guide;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;

/**
 * Guide › Import: the player's own day-by-day guide file (a JSON guide export) picked with the system file picker, checked ({@link Guide#problem}) and copied to
 * {@code files/guides/<title ID>.json}. Nothing is downloaded and the app ships no guide. Then the host's date finder is turned on ({@link Guide#enable}).
 */
public final class GuidePick extends Activity {
    public static final String EXTRA_TITLE = "title_id";
    private static final int PICK = 1;

    public static void open(Context c, String titleId) {
        Intent i = new Intent(c, GuidePick.class).putExtra(EXTRA_TITLE, titleId);
        if (!(c instanceof Activity)) i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        c.startActivity(i);
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (saved != null) return;
        Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                .putExtra(Intent.EXTRA_MIME_TYPES, new String[]{"application/json", "text/plain", "application/octet-stream"});
        startActivityForResult(pick, PICK);
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        if (request != PICK || result != RESULT_OK || data == null || data.getData() == null) { finish(); return; }
        String id = getIntent().getStringExtra(EXTRA_TITLE);
        String why;
        try (InputStream in = getContentResolver().openInputStream(data.getData())) {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[1 << 16]; int n; long total = 0;
            while (in != null && (n = in.read(buf)) > 0) { out.write(buf, 0, n); if ((total += n) > 64L << 20) throw new java.io.IOException("larger than 64 MB"); }
            String json = new String(out.toByteArray(), StandardCharsets.UTF_8);
            why = Guide.problem(json);
            if (why == null) {
                File f = Guide.file(this, id), tmp = new File(f.getPath() + ".tmp");
                f.getParentFile().mkdirs();
                try (FileOutputStream o = new FileOutputStream(tmp)) { o.write(out.toByteArray()); }
                if (!tmp.renameTo(f)) throw new java.io.IOException("cannot save it");
                Guide.enable();
            }
        } catch (Exception e) { why = e.getMessage(); }
        if (why == null) { finish(); return; }
        new AlertDialog.Builder(this).setTitle("Guide not imported").setMessage("This file cannot be used: " + why + ".")
                .setPositiveButton("OK", (d, w) -> finish()).setOnCancelListener(d -> finish()).show();
    }
}
