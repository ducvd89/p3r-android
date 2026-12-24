package dev.p3r;

import android.app.Activity;
import android.content.Context;
import android.util.Log;
import android.view.Display;

import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.Date;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Starts the game in this process: pack, save, the environment from Core's plan, the host. {@link #prepare} reads the game file and may
 * wait for the GPU driver, so it runs off the main thread; {@link #launch} starts the host on it.
 */
final class GameBoot {
    private static final int LOGS_KEPT = 10;

    private final Context c;
    private final Settings settings;

    /** The screen of the page that starts the game. */
    private final Display shownOn;

    GameBoot(Context c, Settings settings) {
        this.c = c.getApplicationContext();
        shownOn = c instanceof Activity a ? a.getDisplay() : null;
        this.settings = settings;
    }

    /** A start that is ready: the save is locked and the game file open. */
    static final class Ready {
        final Session session;
        private final List<String> env, notes;
        private final GameCard.Opened file;
        private final SaveKeeper.Start save;

        private Ready(Session session, List<String> env, List<String> notes, GameCard.Opened file, SaveKeeper.Start save) {
            this.session = session;
            this.env = env;
            this.notes = notes;
            this.file = file;
            this.save = save;
        }

        /** What the player is to be told about the save and the language. */
        List<String> tell() {
            return save.tell;
        }

        /** Gives the save and the file back when the host is not started after all. */
        void abandon() {
            session.saves.release();
            file.close();
        }
    }

    /** IOException carries a sentence for the player. parameter and previous are those of a program that restarted the game. */
    Ready prepare(String parameter, int previous) throws IOException {
        settings.upgrade();
        GameCard card = GameCard.load(c);
        if (card == null) throw new IOException("No game file has been picked.");
        SaveKeeper saves = new SaveKeeper(c, settings, card);
        // stays open for the life of the process
        GameCard.Opened file = card.open(c);
        boolean ready = false;
        try {
            Host.load();
            File log = newLog();
            Shipped shipped = Shipped.of(c);
            File profile = shipped.profile;
            File aoc = new File(c.getFilesDir(), "aoc/" + AppInfo.TITLE_ID);
            placeFonts();

            // A first plan only to learn whether a test names its own save folder; Core takes the save lock on that one.
            String testSave = override(Core.plan(settings.stored(), facts(card, file, profile, aoc, "").toString()));
            SaveKeeper.Start save = saves.start(testSave);
            if (save.problem != null) throw new IOException(save.problem);

            String untranslated = Core.translate(settings.stored(),
                    facts(card, file, profile, aoc, "").add("translations_dir", shipped.translations).toString());
            if (untranslated != null) save.tell.add(untranslated);

            Session s = new Session(card, log, saves);
            List<String[]> plan = Wire.read(Core.plan(settings.stored(), facts(card, file, profile, aoc, save.save).toString()));
            List<String> env = new ArrayList<>();
            List<String> notes = new ArrayList<>();
            for (String[] r : plan) {
                switch (r[0]) {
                    case "W": settings.change(r, 1); break;
                    case "E":
                        env.add(r[1] + "=" + (r.length > 2 ? r[2] : ""));
                        s.env.put(r[1], r.length > 2 ? r[2] : "");
                        break;
                    case "N": notes.add(r[1]); break;
                    case "U": s.rumble = r[1].equals("1"); break;
                    case "T": s.pinThreads = r[1].equals("1"); break;
                    default: break;
                }
            }
            if (parameter != null) env.add("DM_LAUNCH_PARAM=" + parameter);
            if (previous >= 0) env.add("DM_PREV_PROGRAM=" + previous);
            s.driver = driverChoice(s.env.get("DM_VK_DRIVER"));
            checkDevice(s);
            notes.add(0, "[nxlaunch] game: " + card.game + ", pack " + card.pack + ", DM_ROMFS " + s.env.get("DM_ROMFS"));
            notes.add(1, "[nxlaunch] save: " + save.save + " (" + save.how + ")" + (save.note.isEmpty() ? "" : "; " + save.note));
            ready = true;
            return new Ready(s, env, notes, file, save);
        } finally {
            if (!ready) {
                saves.release();
                file.close();
            }
        }
    }

    /** Main thread, once a process. */
    void launch(Ready r) throws IOException {
        Session s = r.session;
        ExitRecord.started(c, android.os.Process.myPid());
        ExitRecord.log(c, s.log);
        File folder = Folders.root(c);
        Folders.made(new File(folder, "temp/" + AppInfo.TITLE_ID));
        // the game reads through the descriptor until the process ends
        r.file.detach();
        int code = Host.start(new String[] {"nxhost", s.card.pack.getPath()}, r.env.toArray(new String[0]), s.log.getPath(), folder.getPath());
        if (code != 0) throw new IOException("The game did not start (" + code + ").");
        for (String n : r.notes) Host.note(n);
        s.saves.startGuard(r.save.save);
    }

    private static String override(String plan) {
        for (String[] r : Wire.read(plan)) if (r[0].equals("S") && r.length > 1) return r[1];
        return null;
    }

    private Facts facts(GameCard card, GameCard.Opened file, File profile, File aoc, String save) {
        File root = Folders.root(c);
        return new Facts().phone(c, card)
                .screen(c, shownOn)
                .add("romfs", file.spec)
                .add("save_dir", save)
                .add("temp_dir", new File(root, "temp/" + AppInfo.TITLE_ID))
                .add("aoc_dir", aoc)
                .add("home", root)
                .add("cache_dir", c.getCacheDir())
                .add("files_dir", c.getFilesDir())
                .add("ctl_file", Folders.ctlFile(c))
                .add("exit_record", Folders.exitRecord(c))
                .add("shdump_dir", LiveShaders.captureDir(c))
                .add("enemies_file", new File(card.pack, "enemies.tsv"))
                .add("profile_dir", profile)
                .add("font_dir", new File(c.getFilesDir(), "fonts"))
                .add("shared_font", new File(c.getFilesDir(), "firmware/fonts/standard.ttf").isFile())
                .add("shared_font_ext", new File(c.getFilesDir(), "firmware/fonts/nintendo_ext.ttf").isFile())
                .add("env_txt", Facts.text(new File(root, "env.txt")))
                .add("env_game_txt", Facts.text(new File(root, "env-" + AppInfo.TITLE_ID + ".txt")));
    }

    /** The font the game shows its text in, and its button pictures. */
    private void placeFonts() {
        File dir = Folders.made(new File(c.getFilesDir(), "fonts"));
        String[][] fonts = {{"fonts/NotoSans-Regular-subset.ttf", "standard.ttf"}, {"fonts/nintendo_ext.ttf", "nintendo_ext.ttf"}};
        for (String[] font : fonts) {
            File to = new File(dir, font[1]), part = new File(dir, font[1] + ".part");
            try (InputStream in = c.getAssets().open(font[0])) {
                if (to.isFile() && to.length() == in.available()) continue;
                Files.copy(in, part.toPath(), StandardCopyOption.REPLACE_EXISTING);
                Files.move(part.toPath(), to.toPath(), StandardCopyOption.REPLACE_EXISTING);
            } catch (FileNotFoundException e) {
                Log.i("p3r", "no font " + font[0]);
            } catch (IOException e) {
                Log.w("p3r", "font: " + e);
            }
        }
    }

    private File newLog() {
        File dir = Folders.logs(c);
        File[] old = dir.listFiles((d, n) -> n.endsWith(".log"));
        if (old != null && old.length >= LOGS_KEPT) {
            Arrays.sort(old, Comparator.comparingLong(File::lastModified));
            for (int i = 0; i <= old.length - LOGS_KEPT; i++) old[i].delete();
        }
        return new File(dir, AppInfo.TITLE_ID + "-" + new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.ROOT).format(new Date()) + ".log");
    }

    private String driverChoice(String path) {
        if (path == null || path.isEmpty()) return ":system";
        for (String[] d : Drivers.list(c)) if (d.length > 3 && d[3].equals(path)) return d[0];
        return ":system";
    }

    /** What the GPU driver reports is kept: the recommended driver is chosen by it. Once a driver. */
    private void checkDevice(Session s) {
        String key = "vk_facts@" + s.driver;
        if (!settings.file(Settings.LAUNCHER).getString(key, "").isEmpty()) return;
        List<String> check = new ArrayList<>();
        for (Map.Entry<String, String> e : s.env.entrySet()) {
            if (!Arrays.asList("DM_ROMFS", "DM_SAVE", "DM_TEMP", "DM_AOC_DIR", "HOME").contains(e.getKey())) check.add(e.getKey() + "=" + e.getValue());
        }
        String report = Host.readiness(check.toArray(new String[0]));
        if (report != null && !report.isEmpty()) settings.file(Settings.LAUNCHER).edit().putString(key, report).commit();
    }
}
