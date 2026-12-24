package dev.p3r;

import android.content.Context;

import java.io.IOException;
import java.util.List;

/** Whether the pack is ready to play the game file, and if not, why. */
final class PackState {
    enum Why { READY, NO_PACK, OLD_CODE, SHADERS, OTHER_BUILD, BAD_GAME }

    final Why why;
    /** For the player; empty when ready. */
    final String reason;

    private PackState(Why why, String reason) {
        this.why = why;
        this.reason = reason;
    }

    boolean ready() {
        return why == Why.READY;
    }

    boolean prepares() {
        return why != Why.READY && why != Why.BAD_GAME;
    }

    /** Reads the game file: off the UI thread. */
    static PackState of(Context c, GameCard card) {
        try (GameCard.Opened file = card.open(c)) {
            Shipped shipped = Shipped.of(c);
            return parse(Core.packState(card.pack.getPath(), file.name, file.fd, shipped.plans.getPath(), shipped.profile.getPath()));
        } catch (IOException e) {
            return new PackState(Why.BAD_GAME, e.getMessage());
        }
    }

    static PackState parse(String text) {
        List<String[]> r = Wire.read(text);
        String[] f = r.isEmpty() ? new String[] {""} : r.get(0);
        String reason = f.length > 1 ? f[1] : "";
        switch (f[0]) {
            case "ready": return new PackState(Why.READY, "");
            case "no_pack": return new PackState(Why.NO_PACK, reason);
            case "old_code": return new PackState(Why.OLD_CODE, reason);
            case "shaders": return new PackState(Why.SHADERS, reason);
            case "other_build": return new PackState(Why.OTHER_BUILD, reason);
            default: return new PackState(Why.BAD_GAME, reason.isEmpty() ? "The game file cannot be checked." : reason);
        }
    }
}
