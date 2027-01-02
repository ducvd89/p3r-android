package dev.p3r;

/**
 * The app's decisions, in libp3rapp.so (crates/p3r-app). Text crosses as records ({@code Wire}): lines, fields split by TAB.
 * Every method may be called from any thread; null means "nothing".
 *
 * <p>{@code stored} is every saved preference the logic reads, one record a line: file, key, type (b, i, l, f, s), value.
 * {@code facts} is what facts.rs reads.
 *
 * <p>An effect is lines of: {@code W file key [type value]} (write, or remove without type), {@code L} control line,
 * {@code C} call, {@code N} note, {@code P} page, {@code A} text of an armed row, {@code Q question line rowId},
 * {@code X} close the menu.
 */
public final class Core {
    static {
        System.loadLibrary("p3rapp");
    }

    private Core() {}

    // Start and menu

    /** The {@code W} lines to apply before any preference is read. */
    public static native String upgrades(String stored);

    /**
     * The options of a start: {@code W}, {@code E name value}, {@code N} note, {@code S} save folder to lock, {@code R} refused
     * key, {@code U} rumble (0/1), {@code T} pin threads (0/1). A fact {@code profile_dir} (the shipped profile folder) makes
     * it write the profile's pair files there; {@code romfs} is the game file itself ({@code fd:N/name.nup} or its path),
     * {@code aoc_dir} gets the links to the add-ons of that file.
     */
    public static native String plan(String stored, String facts);

    /** {@code title parent}; null for no such page. */
    public static native String menuPage(String page);

    /** One line a row: id, kind (0 choice, 1 toggle, 2 action, 3 category, 4 back, 5 close), label, value, help, on, dim. */
    public static native String menuRows(String page, String stored, String facts);

    /** Left (-1) or right (1) on a row; an effect. */
    public static native String menuChange(String id, int dir, String stored, String facts);

    /** A press on a row; {@code armed}: it waits for its second press. An effect. */
    public static native String menuActivate(String id, boolean armed, String stored, String facts);

    /** Three fields: the scene's size, the bottom screen, the code of the language the menu is shown in. */
    public static native String menuStatus(String stored, String facts);

    /** A text of the menu in that language; as it is when there is no translation of it. */
    public static native String menuSay(String language, String text);

    /** Whether the second screen's map has been made in this pack, by this version's table. */
    public static native boolean mapMade(String pack);

    /** Two fields: the key codes that press A and B in the game with the saved layouts. */
    public static native String confirmBack(String stored, String facts);

    /** The languages of the game's texts, one record each: code, name, 1 for the one in use. */
    public static native String languages(String stored, String facts);

    /** Makes the chosen language's added texts from the game file when they are not there yet; null, or why it cannot. Not on the main thread. */
    public static native String translate(String stored, String facts);

    /** {@code text 1|0} after an update check (1: up to date); null while there is nothing to say. */
    public static native String checkNote(String facts);

    // Saves. places: one record a line, name and value: root, game, folder_save, save_dir, migrated, all_files (0/1).

    /**
     * Picks the save folder, takes its lock (held until {@link #saveRelease} or the process ends) and prepares it.
     * {@code testSave} "" for none; {@code stamp} is yyyyMMdd-HHmmss.
     * {@code ok save how note migratedFrom tell...} (empty fields for none) or {@code error why}.
     */
    public static native String saveStart(String places, String testSave, String gameName, String stamp);

    public static native void saveRelease();

    /** {@code chosen|folder|game text}; null when the save folder can be used. */
    public static native String saveProblem(String places, String gameName);

    public static native boolean hasSave(String places);

    /** {@code ok zip files bytes} or {@code error why}. */
    public static native String saveExport(String places, String intoDir, String stamp);

    /** The path of the newest export of this game in the folders, or null. */
    public static native String newestExport(String[] dirs);

    /** Stages the zip of {@code fd} (not closed) for the next start; null when staged, else why not. */
    public static native String stageImport(String root, int fd, String stamp);

    public static native boolean importWaits(String root);

    public static native void cancelImport(String root);

    /** The text of an import that failed, once; else null. */
    public static native String takeImportFailed(String root);

    // The player's folder that holds the same saves. records: what SaveKeeper.places gives

    /** {@code uri name} of the chosen folder, or null. */
    public static native String folderChosen(String root);

    /** The folder keeps what is in it. */
    public static native void folderForget(String root);

    /** {@code ok saves} (saves 1: there are some in it), or {@code error why}. */
    public static native String folderLook(FolderWire folder);

    /** mine: the app's saves go there with the next push; else the next start takes the folder's. Null, or why not. */
    public static native String folderChoose(String records, FolderWire folder, String uri, String name, boolean mine, String stamp);

    /** Before a start: {@code go}, {@code taken} (the folder's saves are the app's now), {@code ask here there} (the times of both), or {@code error why}. */
    public static native String folderStart(String records, FolderWire folder, String stamp);

    /** The answer: whether the app's saves count. Null, or why it failed. */
    public static native String folderAnswer(String records, FolderWire folder, boolean mine, String stamp);

    /** What the game saved goes into the folder: {@code done files}, {@code changed} (by something else: the next start asks), or {@code error why}. */
    public static native String folderPush(String records, FolderWire folder);

    // Saves of the PC version

    /** One line a file of the folder, of either version: {@code name ok slot month day level} (slot 0: not known) or {@code name bad why}. */
    public static native String pcList(String dir);

    /** Converts a PC save for a slot (1 to 15), put in at the next start; null when it waits, else why not. */
    public static native String pcStage(String root, String file, int slot);

    /** The slots that a PC save waits for, to read; null for none. */
    public static native String pcWaiting(String root);

    public static native void pcCancel(String root);

    // Steam Cloud. The answers' first field: ok, signin (the sign-in is no longer good) or error, then why

    /** Whether the player chose to stay signed in to Steam. */
    public static native boolean steamStay(String stored);

    /** Shows Steam's code until it was scanned: {@code ok account token}. */
    public static native String steamSignIn(SteamWire net);

    /** Fills {@code dir} with the PC version's cloud saves, those in its folder {@code saves}: {@code ok count}. */
    public static native String steamFetch(SteamWire net, String account, String token, String dir);

    /** The save's DLC that the PC's saves in {@code dir} do not know: {@code ok known}, {@code ok unknown sets personas} or {@code ok fixed why}. */
    public static native String steamDlc(String dir, String save, String backups);

    /** Converts the save and puts it into the cloud's slot: {@code ok name}, the replaced save's copy in {@code backups} or empty. */
    public static native String steamUpload(SteamWire net, String account, String token, String dir, String save, int slot, boolean leaveOutDlc, String backups);

    /** Ends the sign-in at Steam; null when Steam confirmed it, else why not. */
    public static native String steamSignOut(SteamWire net, String account, String token);

    /** How long to wait before backing up after a save; {@code sinceLastMs} -1: never backed up. */
    public static native long guardWaitMs(long sinceLastMs);

    /** Whether a changed file of the save folder is the game saving. */
    public static native boolean guardIsSave(String fileName);

    /** Backs the running save up: {@code ok files bytes} or {@code error why}. */
    public static native String guardRun(String places, String stamp);

    // Game file and pack. fd: an open descriptor of the file, not closed here, or -1 to open name as a path.

    /** {@code ok version mainBuildId} or {@code error sentence}. */
    public static native String gameFile(String name, int fd);

    /**
     * {@code ready}, or {@code no_pack|old_code|shaders|other_build|bad_game reason}.
     * {@code plans} and {@code profile} are the folders {@code Shipped} makes.
     */
    public static native String packState(String pack, String name, int fd, String plans, String profile);

    // Controllers

    /**
     * {@code map deadLeft deadRight rangeLeft rangeRight rumble(0..3)} of one controller; the first five are what
     * {@code Host.deviceSetup} takes. {@code descriptor} "vvvv:pppp" (vendor and product in hex) finds its saved setup
     * exactly; anything else finds it by name.
     */
    public static native String padSetup(String stored, String name, String descriptor);

    /**
     * Each pad is a record {@code id key name external(0/1) full(0/1) vendor [onTv(0/1)]}. They come back in the order to add
     * them to the host, each with {@code joins(0/1)} added: 0 waits for its first button.
     */
    public static native String[] padOrder(String stored, String[] pads);

    // Guide

    /** {@code ok name title} (name: what to save it as, ".json" added) or {@code error why}; nothing is written. */
    public static native String guideImport(String text, String fileName);

    /** The address of the walkthrough {@link #guideMake} reads. */
    public static native String guidePage();

    /** A guide from the walkthrough's page: {@code ok json days} or {@code error why}; nothing is written. */
    public static native String guideMake(String html);

    /**
     * {@code day shown earlier later title}, {@code text ...}, then {@code mark from to style} lines; the date may be month*100+day alone, 0 is the first day.
     * Null when the file is no guide.
     */
    public static native String guideDay(String path, int yyyymmdd);

    /** One record a guide: file name without .json, title, newest(0/1). Sorted by title. */
    public static native String[] guideList(String dir);

    /** The battle page ({@code page count tableRead otherLanguage}, then {@code card ...} lines); null while it equals {@code previous}. */
    public static native String battle(String enemiesPath, String snapshot, String previous);

    // Updates. want: the offer record.

    /** {@code offer tag name url size sha256}; "" when up to date; {@code error title text}. */
    public static native String updateFind(String json, String version);

    /** {@code ok path} or {@code error title text next(retry|page|anyway|storage|again) detail}. */
    public static native String updateRun(String dir, String want, Net net);

    /** The path of the offer's file when it is all there, else "". */
    public static native String updateReady(String dir, String want);

    /** {@code ok path} or the error record of {@link #updateRun}. */
    public static native String updateVerify(String dir, String want);

    public static native String updateListUrl(String repo, String token);

    // GPU drivers

    /** The zip behind {@code fd}, which stays the caller's; {@code file} names a driver that has no name of its own: "ok TAB folder TAB name" or "error TAB why". */
    public static native String driverInstall(String root, int fd, String file);

    /** "folder TAB name TAB version TAB path", one line each. */
    public static native String driverList(String root);

    /** null when it is gone, else why not. */
    public static native String driverRemove(String root, String dir);

    /** GitHub's list of releases as "file name TAB size TAB address" lines; null when it is no such list. */
    public static native String driverReleases(String json);
}
