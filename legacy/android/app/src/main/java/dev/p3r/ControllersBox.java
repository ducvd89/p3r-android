package dev.p3r;

import android.view.Gravity;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.nio.charset.StandardCharsets;
import java.util.List;

/**
 * The game's "choose controllers" screen. It takes no focus: the buttons pressed on the pads go to the host, which gives each pad its
 * player when L and R are pressed together.
 */
final class ControllersBox extends LinearLayout {
    private static final long POLL_MS = 100;
    private static final int CANCEL = 0, OK = 1, TOUCH_JOINS = 2;

    private final PlayActivity game;
    private final TextView heading, players, help;
    private final Button cancel, touch, proceed;
    private final Runnable poll = this::poll;
    private boolean open, canEnd;

    ControllersBox(PlayActivity game) {
        super(game);
        this.game = game;
        setOrientation(VERTICAL);
        setGravity(Gravity.CENTER);
        setBackgroundColor(Look.PANEL);
        setClickable(true);
        TextView title = text(28, Look.TEXT);
        title.setText("Players");
        heading = text(16, Look.SOFT);
        players = text(18, Look.TEXT);
        help = text(14, Look.DIM);
        LinearLayout row = new LinearLayout(game);
        row.setGravity(Gravity.CENTER);
        addView(row);
        cancel = button(row, "Cancel (B)", () -> Host.ctrlButton(CANCEL));
        touch = button(row, "Play with touch", () -> Host.ctrlButton(TOUCH_JOINS));
        proceed = button(row, "Continue (A)", () -> Host.ctrlButton(OK));
        setVisibility(GONE);
    }

    private TextView text(int size, int colour) {
        TextView t = new TextView(getContext());
        t.setTextSize(size);
        t.setTextColor(colour);
        t.setGravity(Gravity.CENTER);
        t.setPadding(0, 0, 0, Look.dp(getContext(), 10));
        addView(t);
        return t;
    }

    private Button button(LinearLayout row, String label, Runnable run) {
        Button b = Look.button(getContext(), label, run);
        b.setFocusable(false);
        LayoutParams p = new LayoutParams(-2, -2);
        p.setMargins(Look.dp(getContext(), 7), 0, Look.dp(getContext(), 7), 0);
        row.addView(b, p);
        return b;
    }

    boolean isOpen() {
        return open;
    }

    void open(boolean on) {
        open = on;
        setVisibility(on ? VISIBLE : GONE);
        game.main.removeCallbacks(poll);
        if (on) poll();
    }

    private void poll() {
        byte[] state = Host.ctrlState();
        List<String[]> rows = Wire.read(state == null ? "" : new String(state, StandardCharsets.UTF_8));
        if (rows.isEmpty() || !rows.get(0)[0].equals("open") || rows.get(0).length < 7) {
            open(false);
            return;
        }
        String[] head = rows.get(0);
        int min = number(head[1]), max = number(head[2]);
        canEnd = head[4].equals("1");
        String wants = max <= 1 ? "1 player" : min <= 1 ? "up to " + max + " players" : min == max ? min + " players" : min + " to " + max + " players";
        heading.setText(AppInfo.name(game) + " wants " + wants);
        StringBuilder list = new StringBuilder();
        int ready = 0;
        for (int i = 1; i < rows.size(); i++) {
            String[] r = rows.get(i);
            if (r.length < 5) continue;
            int player = number(r[0]) + 1;
            list.append("Player ").append(player).append(": ");
            if (number(r[1]) == -1) {
                list.append(player <= min ? "Press L + R (needed)" : "Press L + R (optional)");
            } else {
                list.append(number(r[1]) == -2 ? "On-screen controls" : r[2]).append(", ").append(r[4].isEmpty() ? "ready" : r[4]);
                ready++;
            }
            list.append('\n');
        }
        players.setText(list.toString().trim());
        help.setText(max <= 1 ? "Press L and R together on the controller you want to play with." : "Each player presses L and R together.");
        int missing = Math.max(0, min - ready);
        proceed.setText(canEnd ? "Continue (A)" : missing == 1 ? "1 more player needed" : missing + " more players needed");
        proceed.setEnabled(canEnd);
        touch.setVisibility(head[5].equals("1") ? VISIBLE : GONE);
        game.main.postDelayed(poll, POLL_MS);
    }

    private static int number(String s) {
        try {
            return Integer.parseInt(s);
        } catch (NumberFormatException e) {
            return 0;
        }
    }

    boolean key(KeyEvent e) {
        int code = e.getKeyCode();
        boolean down = e.getAction() == KeyEvent.ACTION_DOWN;
        if (e.getRepeatCount() > 0) return true;
        int meaning = KeyEvent.isGamepadButton(code) ? game.controllers.meaning(e) : PadKeys.NONE;
        if (code == KeyEvent.KEYCODE_BACK || meaning == PadKeys.BACK) {
            if (!down) Host.ctrlButton(CANCEL);
            return true;
        }
        if (meaning == PadKeys.CONFIRM) {
            if (canEnd) {
                if (!down) Host.ctrlButton(OK);
                return true;
            }
            // a pad without shoulder buttons joins with A
            InputDevice d = e.getDevice();
            if (d != null && !d.hasKeys(KeyEvent.KEYCODE_BUTTON_L1)[0]) {
                Host.key(d.getId(), KeyEvent.KEYCODE_BUTTON_L1, down);
                Host.key(d.getId(), KeyEvent.KEYCODE_BUTTON_R1, down);
                return true;
            }
        }
        game.controllers.key(e);
        return true;
    }
}
