package dev.p3r;

import java.util.Locale;

/** Turns Prepare's lines (crates/p3r-pack report.rs) into the step's text and how far it is. The fraction only grows. */
final class StepProgress {
    private static final String PROGRESS = "progress ", STAGE = "stage: ", RED = "[RED] ";

    String step = "Starting.";
    float fraction;
    /** The last [RED] line's text: why it failed. */
    String reason;

    /** Takes one line; true when the step or the fraction changed. */
    boolean take(String line) {
        if (line.startsWith(RED)) {
            reason = line.substring(RED.length()).trim();
            return false;
        }
        if (line.startsWith(PROGRESS)) return progress(line.substring(PROGRESS.length()));
        if (line.startsWith(STAGE)) return stage(line.substring(STAGE.length()).trim());
        return false;
    }

    // "<done> <total> [<name>]"
    private boolean progress(String rest) {
        String[] f = rest.split(" ");
        if (f.length < 3) return false;
        long done, total;
        try {
            done = Long.parseLong(f[0]);
            total = Long.parseLong(f[1]);
        } catch (NumberFormatException e) {
            return false;
        }
        if (total <= 0) return false;
        float part = Math.min(1f, (float) done / total);
        switch (f[2]) {
            case "code":
                return to(step, 0.05f * part);
            case "translate":
                return to(String.format(Locale.US, "Translating shaders: %,d of %,d", done, total), 0.15f + 0.65f * part);
            case "library":
                return to("Saving the shaders.", 0.8f);
            case "done":
                return to(step, 0.9f);
            default:
                return false;
        }
    }

    private boolean stage(String text) {
        if (text.isEmpty()) return false;
        float at = fraction;
        if (text.startsWith("reading the game")) at = 0.05f;
        else if (text.startsWith("checking the converted code")) at = 0.95f;
        return to(Character.toUpperCase(text.charAt(0)) + text.substring(1) + ".", at);
    }

    private boolean to(String text, float at) {
        float f = Math.max(fraction, at);
        if (text.equals(step) && f == fraction) return false;
        step = text;
        fraction = f;
        return true;
    }
}
