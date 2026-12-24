package dev.p3r;

import android.app.AlertDialog;
import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.text.Editable;
import android.text.InputFilter;
import android.text.TextWatcher;
import android.view.KeyEvent;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.widget.Button;
import android.widget.EditText;

import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.atomic.AtomicReference;

/** The system screens a game asks for, which the host calls from its own threads: keyboard, user picker, controllers. */
public final class Applets {
    private Applets() {}

    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static final long RETRY_MS = 500;

    /** One box on the game's screen: it is shown again when Android makes the screen again, and answers once. */
    private abstract static class Ask<T> {
        private final CountDownLatch done = new CountDownLatch(1);
        private final AtomicReference<T> answer = new AtomicReference<>();
        private AlertDialog dialog;
        private PlayActivity owner;

        abstract AlertDialog build(PlayActivity game);

        final void answer(T value) {
            answer.set(value);
            done.countDown();
        }

        private final Runnable watch = new Runnable() {
            @Override
            public void run() {
                if (done.getCount() == 0) return;
                PlayActivity game = PlayActivity.current();
                if (game != null && !game.isFinishing() && (game != owner || !dialog.isShowing())) {
                    owner = game;
                    game.release();
                    dialog = build(game);
                    dialog.setCanceledOnTouchOutside(false);
                    dialog.show();
                }
                MAIN.postDelayed(this, RETRY_MS);
            }
        };

        final T await(T otherwise) {
            MAIN.post(watch);
            try {
                done.await();
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                return otherwise;
            }
            MAIN.post(() -> {
                MAIN.removeCallbacks(watch);
                if (dialog != null && dialog.isShowing() && owner != null && !owner.isDestroyed()) dialog.dismiss();
            });
            return answer.get();
        }
    }

    /**
     * A controller's face buttons in a dialog. A press counts when it was both pushed and let go in the dialog, so the button that
     * opened it does nothing; an unused face button is swallowed, or Android would turn B into Back.
     */
    private static void pad(AlertDialog dialog, Context c, Runnable confirm, Runnable cancel) {
        PlayActivity game = (PlayActivity) c;
        boolean[] pushed = new boolean[2];
        dialog.setOnKeyListener((d, code, e) -> {
            if (code != KeyEvent.KEYCODE_BUTTON_A && code != KeyEvent.KEYCODE_BUTTON_B) return false;
            int i = code == KeyEvent.KEYCODE_BUTTON_A ? 0 : 1;
            if (e.getAction() == KeyEvent.ACTION_DOWN) {
                pushed[i] = true;
            } else if (pushed[i]) {
                pushed[i] = false;
                boolean yes = (code == KeyEvent.KEYCODE_BUTTON_A) == MenuActions.confirmIsA(game);
                (yes ? confirm : cancel).run();
            }
            return true;
        });
    }

    /** UTF-8 in and out; null when the player cancels. Blocks. */
    @SuppressWarnings("unused")
    public static byte[] keyboard(byte[] title, byte[] subtitle, byte[] guide, byte[] initial, int max, int min) {
        String[] typed = {utf8(initial)};
        return new Ask<byte[]>() {
            @Override
            AlertDialog build(PlayActivity game) {
                EditText field = new EditText(game);
                field.setSingleLine();
                field.setImeOptions(EditorInfo.IME_ACTION_DONE | EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_FLAG_NO_FULLSCREEN);
                if (max > 0) field.setFilters(new InputFilter[] {new InputFilter.LengthFilter(max)});
                field.setText(typed[0]);
                field.setSelection(field.length());
                field.setHint(utf8(guide));
                StringBuilder message = new StringBuilder(utf8(subtitle));
                if (min > 0) message.append(message.length() > 0 ? "\n" : "").append("At least ").append(min).append(min == 1 ? " character." : " characters.");
                AlertDialog.Builder b = new AlertDialog.Builder(game).setTitle(utf8(title).isEmpty() ? "Enter text" : utf8(title))
                        .setView(field)
                        .setPositiveButton("OK", (d, w) -> answer(field.getText().toString().getBytes(StandardCharsets.UTF_8)))
                        .setNegativeButton("Cancel", (d, w) -> answer(null))
                        .setOnCancelListener(d -> answer(null));
                if (message.length() > 0) b.setMessage(message);
                AlertDialog dialog = b.create();
                dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_VISIBLE);
                dialog.setOnShowListener(d -> {
                    Button ok = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
                    ok.setEnabled(field.length() >= min);
                    field.addTextChangedListener(new TextWatcher() {
                        @Override
                        public void afterTextChanged(Editable s) {
                            typed[0] = s.toString();
                            ok.setEnabled(s.length() >= min);
                        }

                        @Override
                        public void beforeTextChanged(CharSequence s, int start, int count, int after) {}

                        @Override
                        public void onTextChanged(CharSequence s, int start, int before, int count) {}
                    });
                    field.requestFocus();
                });
                pad(dialog, game, () -> {
                    Button ok = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
                    if (dialog.getButton(AlertDialog.BUTTON_NEGATIVE).isFocused()) answer(null);
                    else if (ok.isEnabled()) ok.performClick();
                }, () -> answer(null));
                return dialog;
            }
        }.await(null);
    }

    /** names: one a line; offered marks those that may be chosen. The chosen index, or -1. Blocks. */
    @SuppressWarnings("unused")
    public static int pickUser(byte[] names, int[] offered, int preselected) {
        String[] all = utf8(names).split("\n");
        List<String> shown = new ArrayList<>();
        List<Integer> index = new ArrayList<>();
        for (int i = 0; i < all.length && i < offered.length; i++) {
            if (offered[i] == 0) continue;
            shown.add(i == preselected ? all[i] + "  ·  current" : all[i]);
            index.add(i);
        }
        return new Ask<Integer>() {
            @Override
            AlertDialog build(PlayActivity game) {
                AlertDialog dialog = new AlertDialog.Builder(game).setTitle("Select a user")
                        .setItems(shown.toArray(new String[0]), (d, which) -> answer(index.get(which)))
                        .setNegativeButton("Cancel", (d, w) -> answer(-1))
                        .setOnCancelListener(d -> answer(-1))
                        .create();
                pad(dialog, game, () -> {
                    int at = dialog.getListView().getSelectedItemPosition();
                    if (at >= 0) answer(index.get(at));
                }, () -> answer(-1));
                return dialog;
            }
        }.await(-1);
    }

    @SuppressWarnings("unused")
    public static void controllers(boolean open) {
        MAIN.post(() -> {
            PlayActivity game = PlayActivity.current();
            if (game != null && game.hostRunning()) game.controllerScreen(open);
        });
    }

    private static String utf8(byte[] b) {
        return b == null ? "" : new String(b, StandardCharsets.UTF_8);
    }
}
