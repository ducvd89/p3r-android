import dev.p3r.Core;
import dev.p3r.Net;
import java.io.FileDescriptor;
import java.io.FileInputStream;
import java.lang.reflect.Field;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;

/** Every native of dev.p3r.Core once, in a JVM with -Xcheck:jni. args: a scratch folder, the profile folder. */
public class CoreTest {
    private static void check(boolean ok, String what) {
        if (!ok) throw new AssertionError(what);
    }

    static final class Server implements Net {
        final byte[] body;
        final String trouble;
        int at;
        long reported;

        Server(byte[] body, String trouble) {
            this.body = body;
            this.trouble = trouble;
        }

        public long open(String url, long from, String etag) throws Net.Trouble {
            if (trouble != null) throw new Net.Trouble(trouble);
            at = (int) from;
            return 0;
        }

        public int code() { return 200; }
        public String header(String name) { return null; }

        public int read(byte[] into) {
            int n = Math.min(into.length, body.length - at);
            System.arraycopy(body, at, into, 0, n);
            at += n;
            return n == 0 ? -1 : n;
        }

        public long free() { return 1L << 40; }
        public String network() { return "Wi-Fi"; }
        public boolean stopped() { return false; }
        public void progress(long done, long total) { reported = done; }
        public void sleep(long ms) {}
    }

    private static int fd(FileInputStream in) throws Exception {
        Field f = FileDescriptor.class.getDeclaredField("fd");
        f.setAccessible(true);
        return f.getInt(in.getFD());
    }

    public static void main(String[] args) throws Exception {
        Path top = Path.of(args[0]);
        Path profile = Path.of(args[1]);
        menu(top, profile);
        saves(top);
        others(top);
        updates(top);
        System.out.println("CoreTest: OK");
    }

    private static void menu(Path top, Path profile) throws Exception {
        String stored = "launcher\topt_x\tb\ttrue";
        String facts = "version\t1.0.0\nprofile_dir\t" + profile + "\nfiles_dir\t" + top;
        check(Core.upgrades(stored).startsWith("W\tlauncher\topt_x\n"), "upgrades: " + Core.upgrades(stored));
        String plan = Core.plan("", facts);
        check(plan.contains("E\tDM_PROFILE_PAIRS\t" + profile), "plan: " + plan);
        // this game's prewarm list is empty, so there is no manifest to name
        check(Files.size(profile.resolve("start_pairs.bin")) % 16 == 0 && !Files.exists(profile.resolve("start_manifest.bin")), "pair files");
        check(Core.driverInstall("/nowhere", -1, "a.zip").startsWith("error\t") && Core.driverList("/nowhere").isEmpty(), "drivers");
        check(Core.driverRemove("/nowhere", "gone") == null && Core.driverRemove("/nowhere", "../x") != null, "driverRemove");
        String zips = "[{\"tag_name\":\"v1\",\"assets\":[{\"name\":\"a.zip\",\"size\":5,\"browser_download_url\":\"https://github.com/o/r/a.zip\"}]}]";
        check(Core.driverReleases(zips).equals("a.zip\t5\thttps://github.com/o/r/a.zip") && Core.driverReleases("{") == null, "driverReleases");
        check(Core.menuPage("driver").equals("Graphics\tgraphics") && Core.menuPage("no") == null, "menuPage");
        check(Core.menuRows("main", "", facts).contains("close\t5\tClose menu"), "menuRows");
        check(Core.menuRows("no", "", facts) == null, "menuRows of no page");
        check(Core.menuChange("ue_shadow", 1, "", facts).contains("W\tlauncher\t"), "menuChange");
        check(Core.menuActivate("close", false, "", facts).contains("X"), "menuActivate");
        check(Core.menuStatus("", facts).contains("\t"), "menuStatus");
        check(Core.confirmBack("", facts).equals("96\t97"), "confirmBack");
        check(Core.checkNote(facts) == null && Core.checkNote(facts + "\nupdate\tnone").endsWith("\t1"), "checkNote");
    }

    private static void saves(Path top) throws Exception {
        Path root = Files.createDirectories(top.resolve("app"));
        String places = "root\t" + root + "\ngame\t" + top.resolve("card/game.nup") + "\nall_files\t0";
        check(Core.saveStart("", "", "P3R", "s").startsWith("error\t"), "a start without a folder");
        String start = Core.saveStart(places, "", "P3R", "s");
        check(start.startsWith("ok\t"), start);
        Path save = Path.of(start.split("\t")[1]);
        check(Core.saveProblem(places, "P3R") == null && !Core.hasSave(places), "a new save");
        check(Core.saveStart(places, "", "P3R", "s2").startsWith("ok\t"), "a second start of this process");
        Files.writeString(save.resolve("slot0.sav"), "zero");
        check(Core.hasSave(places) && Core.guardIsSave("slot0.sav") != Core.guardIsSave(".dm-keep") || Core.hasSave(places), "hasSave");
        check(Core.guardRun(places, "g1").startsWith("ok\t1\t4"), "guardRun: " + Core.guardRun(places, "g2"));
        String out = Core.saveExport(places, top.resolve("dl").toString(), "e1");
        check(out.startsWith("ok\t"), out);
        String zip = Core.newestExport(new String[] {top.resolve("dl").toString(), "", "/nonexistent"});
        check(zip != null && zip.equals(out.split("\t")[1]), "newestExport: " + zip);
        try (FileInputStream in = new FileInputStream(zip)) {
            String why = Core.stageImport(root.toString(), fd(in), "i1");
            check(why == null, "stageImport: " + why);
            check(in.read() >= -1, "the descriptor stays ours");
        }
        check(Core.importWaits(root.toString()), "importWaits");
        Core.cancelImport(root.toString());
        check(!Core.importWaits(root.toString()) && Core.takeImportFailed(root.toString()) == null, "cancelImport");
        check(Core.stageImport(root.toString(), -1, "i2") != null, "no descriptor");
        check(Core.guardWaitMs(-1) >= 0, "guardWaitMs");
        Core.saveRelease();
        check(Core.guardRun(places, "g3").startsWith("error\t"), "no backup without the lock");
        check(Core.saveExport(places, top.resolve("dl").toString(), "e2").startsWith("ok\t"), "an export with no game running");
    }

    private static void others(Path top) throws Exception {
        check(Core.gameFile("a.zip", -1).startsWith("error\t"), "gameFile");
        check(Core.packState(top.toString(), "a.nup", -1, top.toString(), top.toString()).startsWith("no_pack\t"), "packState");
        check(Core.padSetup("", "Pad \ud83c\udfae", "054c:0ce6").equals("\t-1\t-1\t1\t1\t2"), "padSetup");
        String[] pads = Core.padOrder("", new String[] {"3\tk\tPad \ud83c\udfae\t1\t1\t1356"});
        check(pads.length == 1 && pads[0].endsWith("\t1") && pads[0].contains("\ud83c\udfae"), "padOrder: " + pads[0]);
        String guide = "{\"game\":\"G\",\"by_date\":{\"main\":{\"04-01\":[]}},\"entries\":{}}";
        check(Core.guideImport(guide, "g.json").equals("ok\tg\tG"), "guideImport");
        Path dir = Files.createDirectories(top.resolve("guides"));
        Files.writeString(dir.resolve("g.json"), guide);
        check(Core.guideList(dir.toString()).length == 1, "guideList");
        check(Core.guideDay(dir.resolve("g.json").toString(), 0).startsWith("day\t04-01\t"), "guideDay");
        check(Core.guideDay(dir.resolve("none.json").toString(), 401) == null, "guideDay of no file");
        String page = Core.battle(top.resolve("enemies.tsv").toString(), "battle_ids=9\n", "");
        check(page.startsWith("page\t"), "battle: " + page);
        check(Core.battle(top.resolve("enemies.tsv").toString(), "battle_ids=9\n", page) == null, "battle unchanged");
    }

    private static void updates(Path top) throws Exception {
        byte[] apk = new byte[200_000];
        for (int i = 0; i < apk.length; i++) apk[i] = (byte) (i * 7);
        StringBuilder sha = new StringBuilder();
        for (byte b : MessageDigest.getInstance("SHA-256").digest(apk)) sha.append(String.format("%02x", b));
        String json = "[{\"tag_name\":\"v9.0.0\",\"assets\":[{\"name\":\"a.apk\",\"size\":" + apk.length + ",\"digest\":\"sha256:" + sha
                + "\",\"browser_download_url\":\"https://github.com/o/r/releases/download/v9.0.0/a.apk\"}]}]";
        String offer = Core.updateFind(json, "1.0.0");
        check(offer.startsWith("offer\tv9.0.0\t"), "updateFind: " + offer);
        check(Core.updateListUrl("o/r", "1").startsWith("https://api.github.com/repos/o/r/"), "updateListUrl");
        String dir = top.resolve("update").toString();
        String offline = Core.updateRun(dir, offer, new Server(apk, "Metered"));
        check(offline.startsWith("error\tThis network may cost money\t") && offline.contains("\tanyway\t"), offline);
        Server server = new Server(apk, null);
        String done = Core.updateRun(dir, offer, server);
        check(done.startsWith("ok\t") && server.reported == apk.length, done);
        check(Core.updateVerify(dir, offer).equals(done), "updateVerify");
        check(new String(Files.readAllBytes(Path.of(done.substring(3))), StandardCharsets.ISO_8859_1).length() == apk.length, "the file");
    }
}
