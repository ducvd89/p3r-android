package dev.p3r;

import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.util.Log;
import android.widget.Toast;

import java.io.File;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Map;

import dev.p3r.guide.PickGuide;
import dev.p3r.guide.Prepare;

/** Behind the side menu: the facts Core's rows are made from, and the effects a change or press asks for. */
final class MenuActions {
    static final int PICK_DLL = 11, PICK_DRIVER = 12;

    /** Releases and work in progress outlive a screen. */
    private static volatile List<String[]> releases;
    private static volatile String releasesFailed, driverWork;
    private static String shot;
    private static volatile boolean saveBusy;
    private static volatile String news;

    private final PlayActivity game;
    private Menu menu;
    private String phone = "";
    /** The language the menu is shown in. */
    private volatile String language = "";
    private boolean checking;

    MenuActions(PlayActivity game) {
        this.game = game;
    }

    void opened(Menu shown) {
        menu = shown;
        readPhone();
        status();
        String failed = game.session.saves.takeImportFailed();
        if (failed != null) menu.note(say(failed), 12000);
    }

    /** What is read from files: once a menu, and after anything that may change it. */
    private void readPhone() {
        phone = new Facts().phone(game, game.session.card).screen(game, game.getDisplay()).toString();
    }

    private String facts() {
        Session s = game.session;
        Facts f = new Facts().add("live", s.ctl() != null).add("files_dir", game.getFilesDir());
        for (Map.Entry<String, String> e : s.env.entrySet()) f.add("started", e.getKey(), e.getValue());
        String[] cap = Host.fpsCapStatus().split(" ");
        f.add("fps_cap_live", cap[0]).add("frame_gen_status", Host.frameGenStatus());
        game.controllers.facts(f);
        f.add("touch", game.touch.mode(), game.touch.opacity(), game.touch.size());
        f.add("volume", game.sound.volume(), game.sound.maxVolume());
        f.add("save_busy", saveBusy).add("import_pending", s.saves.importWaits()).add("has_save", s.saves.hasSave());
        String zip = s.saves.newestExport();
        if (zip != null) f.add("export_zip", new File(zip).getName());
        String waiting = Core.pcWaiting(Folders.root(game).getPath());
        if (waiting != null) f.add("pc_waiting", waiting);
        String folder = Core.folderChosen(Folders.root(game).getPath());
        if (folder != null) f.add("save_folder", Wire.read(folder).get(0)[1]);
        f.add("steam_login", SteamLogin.stored(game));
        if (shot != null) f.add("shot", new File(shot).isFile());
        f.add("stamp", SaveKeeper.stamp());
        if (driverWork != null) f.add("driver_work", driverWork);
        if (Prepare.work() != null) f.add("guide_work", Prepare.work());
        if (releasesFailed != null) f.add("releases_failed", releasesFailed);
        if (releases != null) {
            f.add("releases_listed");
            for (String[] r : releases) f.add("release", r[0], r.length > 1 ? r[1] : "0");
        }
        Updates.of(game).facts(f);
        return phone + f;
    }

    String rows(String page) {
        return Core.menuRows(page, game.settings.stored(), facts());
    }

    /** A text of the menu in its language. */
    String say(String text) {
        return Core.menuSay(language, text);
    }

    private static String[] pageOf(String page) {
        List<String[]> r = Wire.read(Core.menuPage(page));
        return r.isEmpty() ? new String[0] : r.get(0);
    }

    String heading(String page) {
        String[] p = pageOf(page);
        return p.length > 0 ? say(p[0]).toUpperCase(Locale.forLanguageTag(language)) : "";
    }

    String parent(String page) {
        String[] p = pageOf(page);
        return p.length > 1 && !p[1].isEmpty() ? p[1] : null;
    }

    /** The status block's last lines; the language the menu is shown in comes with them. */
    String[] status() {
        String[] r = Wire.read(Core.menuStatus(game.settings.stored(), facts())).get(0);
        language = r[2];
        return new String[] {say(r[0]), say(r[1])};
    }

    /** What finished work has to say, once. */
    String news() {
        String said = news;
        news = null;
        if (said != null) {
            readPhone();
        } else if (checking) {
            List<String[]> r = Wire.read(Core.checkNote(facts()));
            if (!r.isEmpty()) {
                checking = false;
                said = r.get(0)[0];
            }
        }
        return said == null ? null : say(said);
    }

    void change(String id, int by) {
        effect(id, Core.menuChange(id, by, game.settings.stored(), facts()));
    }

    void activate(String id, boolean armed) {
        effect(id, Core.menuActivate(id, armed, game.settings.stored(), facts()));
    }

    private void effect(String row, String effect) {
        boolean close = false;
        for (String[] r : Wire.read(effect)) {
            String first = r.length > 1 ? r[1] : "";
            switch (r[0]) {
                case "W" -> game.settings.change(r, 1);
                case "L" -> game.session.send(first);
                case "C" -> call(first);
                case "N" -> menu.note(say(first));
                case "P" -> menu.page(first);
                case "A" -> menu.arm(row, say(first));
                case "Q" -> menu.ask(say(first), r.length > 2 ? say(r[2]) : "", r.length > 3 ? r[3] : row);
                case "X" -> close = true;
                default -> Log.w("p3r", "menu: unknown effect " + r[0]);
            }
        }
        if (close) game.closeMenu();
    }

    /** The host's and Android's part of an effect: a name and its arguments. */
    private void call(String line) {
        int space = line.indexOf(' ');
        String name = space < 0 ? line : line.substring(0, space), rest = space < 0 ? "" : line.substring(space + 1);
        String[] a = rest.split(" ");
        try {
            switch (name) {
                case "fps_cap" -> Host.fpsCapSet(Integer.parseInt(a[0]));
                case "framegen" -> Host.frameGenSet(!a[0].equals("0") && !a[0].equals("off"), Integer.parseInt(a[1]), Integer.parseInt(a[2]),
                        Integer.parseInt(a[3]));
                case "pad_face" -> game.controllers.faceMap(rest);
                case "pad_map" -> game.controllers.padMap(Integer.parseInt(a[0]), a.length > 1 ? a[1] : "");
                case "pad_rumble", "rumble" -> {
                    if (game.rumble != null) game.rumble.route(game.controllers);
                }
                case "touch_mode" -> game.touch.settings(Integer.parseInt(a[0]), game.touch.opacity(), game.touch.size());
                case "touch_opacity" -> game.touch.settings(game.touch.mode(), Integer.parseInt(a[0]), game.touch.size());
                case "touch_size" -> game.touch.settings(game.touch.mode(), game.touch.opacity(), Integer.parseInt(a[0]));
                case "touch_edit" -> game.touch.edit(true, () -> {
                    game.touch.edit(false, null);
                    game.screen.focused();
                });
                case "touch_reset" -> game.touch.reset();
                case "volume" -> game.sound.volume(Integer.parseInt(a[0]));
                case "audio_share" -> game.sound.apply(game);
                case "bottom_screen" -> game.screen.choose(a[0].equals("guide"));
                case "guide_refresh", "guide_changed" -> readPhone();
                case "guide_pick" -> game.startActivity(new Intent(game, PickGuide.class));
                case "guide_prepare" -> Prepare.start(game, this::tell);
                case "driver_list" -> listDrivers();
                case "driver_fetch" -> fetchDriver(Integer.parseInt(a[0]));
                case "driver_pick_zip" -> pick(PICK_DRIVER, "application/zip", "application/octet-stream", "application/x-zip-compressed");
                case "driver_delete" -> {
                    Drivers.remove(game, rest);
                    readPhone();
                }
                case "lsfg_pick" -> pick(PICK_DLL);
                case "export_save" -> export();
                case "import_save" -> importSave(rest);
                case "import_cancel" -> game.session.saves.cancelImport();
                case "import_pc" -> steam(SteamActivity.class, PlayActivity.IMPORT_PC, false);
                case "save_folder" -> game.startActivityForResult(new Intent(game, SaveFolderActivity.class).putExtra(SaveFolderActivity.PLACES, game.session.saves.places())
                        .putExtra(PageActivity.KEYS, game.controllers.meanings()), PlayActivity.SAVE_FOLDER);
                case "upload_pc" -> steam(UploadActivity.class, PlayActivity.STEAM, false);
                case "steam_out" -> steam(UploadActivity.class, PlayActivity.STEAM, true);
                case "quit" -> game.end();
                case "restart" -> game.restart(new Intent());
                case "shot" -> {
                    shot = rest;
                    game.session.send("shot " + rest);
                }
                case "update_check" -> {
                    checking = true;
                    Updates.of(game).check();
                }
                case "update_download" -> Updates.of(game).download();
                case "update_install" -> Updates.of(game).install(true);
                case "update_allow_installs" -> game.startActivity(Updates.of(game).allowInstalls());
                default -> Log.w("p3r", "menu: unknown call " + name);
            }
        } catch (NumberFormatException | ArrayIndexOutOfBoundsException | ActivityNotFoundException e) {
            Log.w("p3r", "menu: " + line + ": " + e);
        }
    }

    /** out: only to sign out. */
    private void steam(Class<? extends SteamPages> pages, int request, boolean out) {
        game.startActivityForResult(new Intent(game, pages).putExtra(PageActivity.SAVE, game.session.env.get("DM_SAVE"))
                .putExtra(PageActivity.KEYS, game.controllers.meanings()).putExtra(UploadActivity.OUT, out)
                .putExtra(SteamPages.STAY, Core.steamStay(game.settings.stored())), request);
    }

    /** What the player chose on the sign-in page. */
    void staySignedIn(boolean stay) {
        if (stay == Core.steamStay(game.settings.stored())) return;
        for (String[] r : Wire.read(Core.menuChange("steam_stay", 1, game.settings.stored(), facts()))) if (r[0].equals("W")) game.settings.change(r, 1);
    }

    // ---- files the player picks

    private void pick(int request, String... types) {
        Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*");
        if (types.length > 0) i.putExtra(Intent.EXTRA_MIME_TYPES, types);
        game.startActivityForResult(i, request);
    }

    void picked(int request, Uri uri) {
        PlayActivity context = game;
        new Thread(() -> {
            String said;
            if (request == PICK_DLL) {
                String why = FrameGenFiles.install(context, uri);
                said = why == null ? "Lossless.dll chosen." : "Not used: " + why;
                if (why == null) {
                    game.main.post(() -> {
                        readPhone();
                        activate("lsfg_dll_new", false);
                    });
                }
            } else {
                String name = displayName(context, uri).replaceAll("(?i)\\.zip$", "");
                String why;
                try (ParcelFileDescriptor zip = context.getContentResolver().openFileDescriptor(uri, "r")) {
                    why = zip == null ? "The file cannot be read." : Drivers.install(context, zip, name);
                } catch (IOException | RuntimeException e) {
                    why = e.getMessage();
                }
                said = why == null ? name + " is installed. Pick it in the driver list; the game uses it from its next start." : "It did not install: " + why;
            }
            tell(said);
        }, "p3r-pick").start();
    }

    private static String displayName(PlayActivity c, Uri uri) {
        try (android.database.Cursor q = c.getContentResolver().query(uri, new String[] {android.provider.OpenableColumns.DISPLAY_NAME}, null,
                null, null)) {
            if (q != null && q.moveToFirst() && q.getString(0) != null) return q.getString(0);
        } catch (RuntimeException e) {
            Log.w("p3r", "name: " + e);
        }
        return "driver";
    }

    /** In the menu when it is open, else on the screen. */
    private void tell(String text) {
        news = text;
        game.main.post(() -> {
            if (!game.menu.open() && !game.isDestroyed()) Toast.makeText(game, say(text), Toast.LENGTH_LONG).show();
        });
    }

    // ---- work off the screen's thread

    private void listDrivers() {
        releases = null;
        releasesFailed = null;
        new Thread(() -> {
            try {
                releases = new ArrayList<>(Drivers.releases());
            } catch (IOException e) {
                releasesFailed = e.getMessage();
            }
        }, "p3r-drivers").start();
    }

    private void fetchDriver(int index) {
        List<String[]> list = releases;
        if (driverWork != null || list == null || index < 0 || index >= list.size()) return;
        String[] release = list.get(index);
        driverWork = "Installing…";
        new Thread(() -> {
            String said;
            try {
                Drivers.fetch(game, release);
                said = release[0] + " is installed. The game uses it from its next start, once picked.";
            } catch (IOException e) {
                said = "It did not install: " + e.getMessage();
            }
            driverWork = null;
            tell(said);
        }, "p3r-drivers").start();
    }

    private void export() {
        saveBusy = true;
        SaveKeeper saves = game.session.saves;
        new Thread(() -> {
            String said = saves.export();
            saveBusy = false;
            tell(said);
        }, "p3r-save").start();
    }

    private void importSave(String zip) {
        saveBusy = true;
        SaveKeeper saves = game.session.saves;
        new Thread(() -> {
            String said = saves.stageImport(zip);
            saveBusy = false;
            tell(said);
        }, "p3r-save").start();
    }
}
