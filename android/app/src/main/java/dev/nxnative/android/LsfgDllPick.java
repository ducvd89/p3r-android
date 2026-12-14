package dev.nxnative.android;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;

/**
 * PEANUTS: Choose Lossless.dll (frame generation's rows: the launcher's sheet and the in-game panel): the system file picker, the picked file copied into the app's private
 * files (Lsfg.install, where the host reads it: DM_LSFG_DLL), refused when it is not a Windows DLL. The LSFG engine takes it from the game's next start.
 */
public final class LsfgDllPick extends Activity {
    private static final int PICK = 1;

    static void open(Context c) {
        Intent i = new Intent(c, LsfgDllPick.class);
        if (!(c instanceof Activity)) i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        c.startActivity(i);
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (saved != null) return;
        dev.peanuts.ui.Toasts.makeText(this, "Pick your Lossless.dll (from your Lossless Scaling install)", android.widget.Toast.LENGTH_LONG).show();
        startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), PICK);
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != PICK || result != RESULT_OK || data == null || data.getData() == null) { finish(); return; }
        new Thread(() -> {
            String err = Lsfg.install(this, data.getData());
            runOnUiThread(() -> {
                dev.peanuts.ui.Toasts.makeText(this, err == null ? "Lossless.dll chosen: LSFG uses it from the game's next start" : "Not used: " + err, android.widget.Toast.LENGTH_LONG).show();
                finish();
            });
        }, "nx-lsfg-dll").start();
    }
}
