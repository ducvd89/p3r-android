package dev.nxnative.android;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.media.AudioManager;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.widget.FrameLayout;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.FileWriter;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;
import java.util.function.BooleanSupplier;
import java.util.function.Consumer;

import dev.peanuts.controllers.PadPrefs;
import dev.peanuts.controllers.PadSetup;
import dev.peanuts.solo.Solo;

/**
 * A one-game app's in-game menu (dev.peanuts.solo.Solo), after the FFR port's side menu: a panel 42 % of the screen wide that slides in from the left over the
 * game, a list of categories, each opening a page of settings rows (the value at the right, changed with left / right or a tap on its halves), and a status
 * block (the game's frame rate and frame time, the GPU time, the scene resolution) above a line of controls and the credit. Back (or a controller's Home)
 * opens and closes it; while it is open the pad and the touches are the menu's and the game gets none (GameActivity.releaseGameInput at the open).
 * A (or a tap on a row's label) never changes a value: it opens a category, runs an action (twice for one that cannot be undone), goes back or closes.
 * The categories are FFR's: Graphics, Frame generation, Controls, On-screen controls, Audio, Second screen, App and save data, Debug. Every row is the launcher's
 * own setting (Prefs, the profile's option groups, GameUpscaler, CrtFilter, Lsfg, TouchControls, SaveStore, AdvancedSettings, the guide's): a change applies now
 * where the game takes it live, else its value says " - next start".
 */
final class SoloMenu extends View {
    private static final long SLIDE_MS = 150, REPEAT_MS = 140, FIRST_REPEAT_MS = 380, ARM_MS = 3000;
    private static final float PANEL_FRAC = 0.42f;
    private static final boolean DEBUG = false;

    // ---- the model: rows of a page
    private static final int CHOICE = 0, TOGGLE = 1, ACTION = 2, CAT = 3, BACK = 4, CLOSE = 5;
    private abstract static class Row {
        final String label; final int kind;
        Row(String label, int kind) { this.label = label; this.kind = kind; }
        String value() { return ""; }
        boolean on() { return false; }   // a toggle's state
        void change(int dir) {}
        void activate() {}
        boolean dim() { return false; }
        String arm() { return "Press again to confirm"; }   // an action's second-press line
    }

    private final GameActivity act;
    private final TouchControls controls;
    private final String tid, name;
    private final Runnable release;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private final List<String> cats = new ArrayList<>();
    private final Map<String, Object> atStart = new HashMap<>();   // a next-start setting's value when the game started (" - next start" once it differs)
    private List<Row> rows = new ArrayList<>();
    private int page = -1;   // -1: the categories; else the category's index
    private int sel, mainSel, armed = -1;
    private long armedAt;
    private boolean open;
    private float scroll;
    private String msg; private long msgUntil;

    private static SoloMenu current;

    static boolean on() { return Solo.on(); }
    static boolean isOpen() { return current != null && current.open; }

    /** GameActivity.onCreate: the menu over the game view (under nothing), hidden until Back */
    static SoloMenu attach(GameActivity a, FrameLayout root, TouchControls controls, Runnable releaseInput) {
        SoloMenu m = new SoloMenu(a, controls, releaseInput);
        root.addView(m, new FrameLayout.LayoutParams(-1, -1));
        m.setVisibility(GONE);
        current = m;
        return m;
    }

    private SoloMenu(GameActivity a, TouchControls controls, Runnable releaseInput) {
        super(a);
        act = a; this.controls = controls; release = releaseInput;
        tid = a.getIntent().getStringExtra("title_id") == null ? BuildConfig.NX_GAMES : a.getIntent().getStringExtra("title_id");
        String n = a.getIntent().getStringExtra("name");
        name = n == null || n.isEmpty() ? "Persona 3 Reload" : n;
        cats.add("Graphics"); cats.add("Frame generation"); cats.add("Controls");
        if (controls != null) cats.add("On-screen controls");
        cats.add("Audio"); cats.add("Second screen"); cats.add("App & save data"); cats.add("Debug");
        setFocusable(false);
        setLayerType(LAYER_TYPE_HARDWARE, null);
    }

    // ---- open / close

    void toggle() { if (open) close(); else open(); }

    void open() {
        if (open) return;
        open = true; page = -1; sel = mainSel; armed = -1; scroll = 0;
        build();
        String failed = takeImportFailed(act);   // a failed Import save, said where the player looks for it
        if (failed != null) { msg = failed; msgUntil = System.currentTimeMillis() + 12000; }
        if (release != null) release.run();   // the game sees every key let go and the sticks centred
        setVisibility(VISIBLE);
        setTranslationX(-panelW());
        animate().translationX(0).setDuration(SLIDE_MS).withEndAction(null).start();
        tick.run();
    }

    void close() {
        if (!open) return;
        open = false; armed = -1; askQ = null; askYes = null;
        ui.removeCallbacks(tick); ui.removeCallbacks(repeat);
        animate().translationX(-panelW()).setDuration(SLIDE_MS).withEndAction(() -> { if (!open) setVisibility(GONE); }).start();
    }

    private final Runnable tick = new Runnable() { @Override public void run() { if (!open) return; checkAnswered(); invalidate(); ui.postDelayed(this, 500); } };

    // the player's update check: its answer as a note (a check that finds nothing newer leaves the row as it was, so it says so)
    private boolean checkAsked, upToDate;
    private void checkAnswered() {
        if (!checkAsked || dev.peanuts.update.Updates.phase() == dev.peanuts.update.Updates.Phase.CHECKING) return;
        checkAsked = false;
        dev.peanuts.update.Updates.Phase ph = dev.peanuts.update.Updates.phase();
        if (ph == dev.peanuts.update.Updates.Phase.NONE) { upToDate = true; note("You have the latest version, v" + Updater.version(act) + "."); }
        else if (ph == dev.peanuts.update.Updates.Phase.FOUND && dev.peanuts.update.Updates.offer() != null) note(dev.peanuts.update.Updates.offer().tag + " is available. Press again to download it.");
        else if (ph == dev.peanuts.update.Updates.Phase.FAILED) { dev.peanuts.update.Problem p = dev.peanuts.update.Updates.problem(); note("The check failed" + (p == null || p.getMessage() == null ? "." : ": " + p.getMessage())); }
    }

    private float panelW() { int w = getWidth() > 0 ? getWidth() : act.getWindow().getDecorView().getWidth(); return w * PANEL_FRAC; }

    // ---- pages

    private void build() {
        rows = new ArrayList<>();
        if (page < 0) {
            for (int i = 0; i < cats.size(); i++) { final int c = i; rows.add(new Row(cats.get(i), CAT) { @Override void activate() { mainSel = sel; page = c; sel = 0; scroll = 0; armed = -1; build(); } }); }
            rows.add(updateRow());   // the main page's last row before Close (owner, 2026-12-16): not inside a category
            rows.add(new Row("Close menu", CLOSE) { @Override void activate() { close(); } });
        } else if (sub != null) {   // a page under a category's row (Graphics › GPU driver)
            if (sub.equals("driver")) driverRows(); else driverDownloads();
            rows.add(new Row("Back", BACK) { @Override void activate() { back(); } });
        } else {
            switch (cats.get(page)) {
                case "Graphics": graphics(); break;
                case "Frame generation": frameGen(); break;
                case "Controls": pad(); break;
                case "On-screen controls": touch(); break;
                case "Audio": audio(); break;
                case "Second screen": screen(); break;
                case "App & save data": app(); break;
                default: debug(); break;
            }
            rows.add(new Row("Back", BACK) { @Override void activate() { back(); } });
        }
        if (sel >= rows.size()) sel = rows.size() - 1;
        invalidate();
    }

    private void back() {
        if (sub != null) { if (sub.equals("driver-get")) { sub = "driver"; sel = 0; } else { sub = null; sel = subSel; } scroll = 0; armed = -1; build(); return; }
        if (page < 0) close(); else { page = -1; sel = mainSel; scroll = 0; armed = -1; build(); }
    }

    // ---- Graphics › GPU driver: the game's driver (Default, the phone's own, or an installed one), a driver .zip to install (Download or the app's gpu_drivers
    // folder), and the owner's driver releases (DriverFetch.REPOS' first: github.com/ducvd89/Bloodborne-Android) to download. The same calls as the launcher's
    // driver page (GpuDriver, DriverFetch), in this menu's look. A pick is the game's own (GpuDriver.choice) and is used from its next start

    private String sub;            // null, "driver" or "driver-get"
    private int subSel;            // the category row to come back to
    private volatile String driverWork;   // what runs in the background (an install or a download), null when nothing
    private List<DriverFetch.Asset> driverAssets; private String driverListError; private boolean driverListing;

    private String driverLabel(String choice) {
        if (choice == null) { GpuDriver.Info d = GpuDriver.selected(act, tid); return "Default" + (d == null ? " (System)" : " (" + d.name + ")"); }
        if (choice.equals(GpuDriver.SYSTEM)) return "System";
        for (GpuDriver.Info i : GpuDriver.installed(act)) if (i.dir.getName().equals(choice)) return i.name;
        return choice + " (removed)";
    }

    private void driverRows() {
        final List<String> picks = new ArrayList<>();
        picks.add(null); picks.add(GpuDriver.SYSTEM);
        for (GpuDriver.Info i : GpuDriver.installed(act)) picks.add(i.dir.getName());
        rows.add(new Row("Driver", CHOICE) {
            @Override String value() { String c = GpuDriver.choice(act, tid); return driverLabel(c) + nextStart("gpu_driver", c); }
            @Override void change(int dir) {
                int i = Math.max(0, picks.indexOf(GpuDriver.choice(act, tid)));
                GpuDriver.choice(act, tid, picks.get(Math.floorMod(i + dir, picks.size())));
            }
        });
        String chosen = GpuDriver.choice(act, tid);
        for (GpuDriver.Info i : GpuDriver.installed(act)) if (i.dir.getName().equals(chosen)) {
            final GpuDriver.Info d = i;
            rows.add(new Row("Remove " + d.name, ACTION) {
                @Override String arm() { return "Press again to remove it from this phone"; }
                @Override void activate() {
                    if (driverWork != null || !pressAgain()) return;
                    GpuDriver.choice(act, tid, null);
                    DriverZip.deleteTree(d.dir);
                    note(d.name + " is removed. The game uses the default driver from its next start.");
                    build();
                }
            });
        }
        rows.add(new Row("Install from a .zip file", ACTION) {   // Android's file picker: the player chooses the one .zip (no listing of every .zip on the phone)
            @Override String value() { return driverWork != null ? driverWork : "›"; }
            @Override void activate() {
                if (driverWork != null) return;
                android.content.Intent i = new android.content.Intent(android.content.Intent.ACTION_OPEN_DOCUMENT).addCategory(android.content.Intent.CATEGORY_OPENABLE)
                        .setType("*/*").putExtra(android.content.Intent.EXTRA_MIME_TYPES, new String[] {"application/zip", "application/x-zip-compressed", "application/octet-stream"});
                try { act.startActivityForResult(i, REQ_DRIVER_ZIP); } catch (RuntimeException e) { note("No file picker on this phone: " + e.getMessage()); }
            }
        });
        rows.add(new Row("Download from GitHub", ACTION) {
            @Override String value() { return driverWork != null ? driverWork : "›"; }
            @Override void activate() { sub = "driver-get"; sel = 0; scroll = 0; armed = -1; driverList(); build(); }
        });
    }

    static final int REQ_DRIVER_ZIP = 0x5d21;   // GameActivity.onActivityResult hands the picked file to driverPicked

    /** The .zip the player picked (Install from a .zip file): installed and picked for the game, as a download is */
    void driverPicked(android.net.Uri uri) {
        if (uri == null) return;
        driverJob("Installing the driver", () -> GpuDriver.install(act, uri));
    }

    private void driverDownloads() {
        if (driverListing) { rows.add(new Row("Reading the releases…", ACTION) {}); return; }
        if (driverListError != null) {
            rows.add(new Row("Try again", ACTION) { @Override String value() { return driverListError; } @Override void activate() { driverList(); build(); } });
            return;
        }
        if (driverAssets == null || driverAssets.isEmpty()) { rows.add(new Row("No driver .zip in the releases", ACTION) {}); return; }
        for (DriverFetch.Asset as : driverAssets) rows.add(new Row(as.name.replaceAll("(?i)\\.zip$", ""), ACTION) {
            @Override String value() { return driverWork != null ? driverWork : String.format(java.util.Locale.US, "%.0f MB ›", as.size / 1048576.0); }
            @Override void activate() { driverJob("Downloading " + as.name, () -> DriverFetch.fetch(act, as)); }
        });
    }

    private void driverList() {
        if (driverListing) return;
        driverListing = true; driverListError = null;
        final String repo = DriverFetch.REPOS[0][0];
        new Thread(() -> {
            List<DriverFetch.Asset> got = null; String err = null;
            try { got = DriverFetch.list(repo); } catch (Exception e) { err = e.getMessage() == null ? e.toString() : e.getMessage(); }
            final List<DriverFetch.Asset> g = got; final String e2 = err;
            ui.post(() -> { driverListing = false; driverAssets = g; driverListError = e2 == null ? null : "No answer: " + e2; if (open && "driver-get".equals(sub)) build(); });
        }, "solo-driver-list").start();
    }

    /** An install or a download in the background; the driver it gives becomes the game's pick */
    private void driverJob(String what, GpuDriver.Job job) {
        if (driverWork != null) return;
        driverWork = "Working";
        note(what + "…");
        new Thread(() -> {
            GpuDriver.Info got = null; String err = null;
            try { got = job.run(); } catch (Exception e) { err = GpuDriver.why(e); }
            final GpuDriver.Info g = got; final String e2 = err;
            ui.post(() -> {
                driverWork = null;
                if (g != null) { GpuDriver.choice(act, tid, g.dir.getName()); note(g.label() + " is installed and picked. The game uses it from its next start."); sub = "driver"; sel = 0; }
                else note("It did not install: " + e2);
                if (open) build();
            });
        }, "solo-driver-job").start();
    }

    /** An action that cannot be undone: true on the second press within ARM_MS on the same row, else the row is armed ("Press again") */
    private boolean pressAgain() {
        long t = SystemClock.uptimeMillis();
        if (armed == sel && t - armedAt < ARM_MS) { armed = -1; return true; }
        armed = sel; armedAt = t; invalidate();
        return false;
    }

    /** " - next start" once a setting the game reads at its start differs from what this run started with */
    private String nextStart(String key, Object now) {
        if (!atStart.containsKey(key)) atStart.put(key, now);
        return Objects.equals(atStart.get(key), now) ? "" : " - next start";
    }

    /** A setting the running game takes through its live control file (DM_CTL): "" while it reads it, else " - next start" */
    private String live() { return act.live() ? "" : " - next start"; }

    /** One line into the running game's live control file (GameActivity's DM_CTL: <app files>/ctl.txt), as GameUpscaler and CrtFilter send theirs */
    private boolean ctl(String line) {
        File ext = act.getExternalFilesDir(null);
        if (ext == null) return false;
        try (FileWriter w = new FileWriter(new File(ext, "ctl.txt"), true)) { w.write(line + "\n"); return true; }
        catch (IOException e) { Native.note("[RED] side menu: \"" + line + "\" could not be sent to the game (" + e.getMessage() + ")"); return false; }
    }

    private static int step(int cur, int dir, int[] vals) {   // the next of vals (no wrap), from the nearest to cur
        int i = 0; for (int k = 0; k < vals.length; k++) if (Math.abs(vals[k] - cur) < Math.abs(vals[i] - cur)) i = k;
        return vals[Math.max(0, Math.min(vals.length - 1, i + dir))];
    }

    private Row toggle(String label, BooleanSupplier get, Consumer<Boolean> set, java.util.function.Supplier<String> suffix, BooleanSupplier dim) {
        return new Row(label, TOGGLE) {
            @Override boolean on() { return get.getAsBoolean(); }
            @Override String value() { return (on() ? "On" : "Off") + (suffix == null ? "" : suffix.get()); }
            @Override void change(int dir) { set.accept(!get.getAsBoolean()); }
            @Override boolean dim() { return dim != null && dim.getAsBoolean(); }
        };
    }

    // ---- Graphics: frame rate cap, scene resolution (FFR's game resolution), upscaler and its sharpness, the profile's Unreal options, CRT filter, FPS overlay,
    // background pipelines (FFR's async shaders)

    private void graphics() {
        rows.add(capRow());
        Profile prof = Profile.of(tid);
        if (prof != null) for (Profile.OptionGroup grp : prof.optionGroups) if (grp.name.equals("ue_res")) groupRow(prof, grp);
        if (prof != null) for (Profile.OptionGroup grp : prof.optionGroups) if (grp.name.equals("ue_upscale")) groupRow(prof, grp);   // TAA or GSR 2, after the scene's size
        if (prof != null) for (Profile.OptionGroup grp : prof.optionGroups) if (!grp.name.equals("ue_res") && !grp.name.equals("ue_upscale")) groupRow(prof, grp);
        rows.add(new Row("CRT filter", CHOICE) {
            @Override String value() { return CrtFilter.label(CrtFilter.mode(act, tid)) + live(); }
            @Override void change(int dir) { CrtFilter.mode(act, tid, Math.floorMod(CrtFilter.mode(act, tid) + dir, CrtFilter.MODES.length)); }
        });
        rows.add(new Row("GPU driver", ACTION) {   // this menu's own driver page (driverRows): the phone's drivers, a .zip, or a download; used from the next start
            @Override String value() { return driverLabel(GpuDriver.choice(act, tid)) + " ›"; }
            @Override void activate() { sub = "driver"; subSel = sel; sel = 0; scroll = 0; armed = -1; build(); }
        });
        rows.add(toggle("Show FPS overlay", () -> Prefs.overlay(act), v -> Prefs.overlay(act, v), null, null));
        rows.add(toggle("Async shaders", () -> Prefs.psoAsync(act, tid), v -> Prefs.psoAsync(act, tid, v), () -> nextStart("pso", Prefs.psoAsync(act, tid)), null));
    }

    /** One of the profile's option groups (Scene resolution, Shadows, Textures, Post effects, View distance): Default or a member, live members sent at once */
    private void groupRow(Profile prof, Profile.OptionGroup grp) {
        List<Profile.Option> members = Profile.groupMembers(prof.options, grp.name);
        if (members.isEmpty()) return;
        rows.add(new Row(grp.label, CHOICE) {
            int index() { Profile.Option cur = Profile.groupChoice(prof.options, grp.name, env -> Prefs.gameOption(act, tid, env)); return cur == null ? 0 : members.indexOf(cur) + 1; }
            @Override String value() { int i = index(); return (i == 0 ? (grp.name.equals("ue_upscale") ? "TAA" : "Default") : members.get(i - 1).label) + (members.get(0).live ? live() : nextStart("grp:" + grp.name, i)); }
            @Override void change(int dir) {
                int i = Math.floorMod(index() + dir, members.size() + 1);
                String env = i == 0 ? null : members.get(i - 1).env;
                Prefs.gameOptionGroup(act, tid, grp.name, env);
                GameUpscaler.pushGroup(act, tid, members, env);   // live members apply now
            }
        });
    }

    /** The frame rate cap, as the side panel's (SidePanel: a limit with paced caps, or the host's target cap) */
    private Row capRow() {
        final boolean limited = Prefs.limited(tid);
        final List<Integer> vals = new ArrayList<>();
        if (limited) { int[] allowed = Prefs.paceOffered(act, tid); for (int v : FrameRateCaps.menu()) if (FrameRateCaps.contains(allowed, v)) vals.add(v); }
        else { int[] allowed = Prefs.offeredCaps(act, tid); for (int v : FrameRateCaps.targetMenu()) if (FrameRateCaps.contains(allowed, v)) vals.add(v); }
        return new Row("Frame rate cap", CHOICE) {
            int cur() {
                if (limited) return Prefs.paceCap(act, tid);
                int live; try { live = Integer.parseInt(Native.fpsCapStatus().split(" ")[0]); } catch (RuntimeException | UnsatisfiedLinkError e) { live = -1; }
                return Prefs.ownRate(act, tid) ? 0 : live >= 0 ? live : Prefs.fpsCap(act, tid);
            }
            @Override String value() { int v = cur(); return limited ? Prefs.paceLabel(v) : v <= 0 ? "Game owned" : v + " fps"; }
            @Override void change(int dir) {
                if (vals.isEmpty()) return;
                int i = vals.indexOf(cur()); i = i < 0 ? 0 : Math.floorMod(i + dir, vals.size());
                int v = vals.get(i);
                Prefs.fpsCap(act, tid, v);
                if (limited) {
                    int hz = Prefs.displayMaxHz(act);
                    if (v != FrameRateCaps.GAME_OWNED && !act.gameOwnedAtStart() && !act.fpsRestartRequired(v)) {
                        Native.fpsLimitSet(FrameRateCaps.limitRate(v, hz));
                        Profile p = Profile.of(tid);
                        if (p != null && p.usesFpsModeTarget()) Native.fpsCapSet(p.fpsModeTarget(FrameRateCaps.onScreen(v, hz)));
                    } else note("The new cap applies at the next start.");
                } else Native.fpsCapSet(v);
            }
        };
    }

    // ---- Frame generation (Lsfg, Bloodframe): multiplier, target, flow scale, performance model, FP16, engine, the player's Lossless.dll

    private void frameGen() {
        if (!BuildConfig.NX_LSFG) { rows.add(new Row("Multiplier", CHOICE) { @Override String value() { return "Not in this build"; } @Override boolean dim() { return true; } }); return; }
        final BooleanSupplier off = () -> !Lsfg.on(act, tid);
        final Runnable push = () -> Lsfg.push(act, tid);   // Native.frameGenSet: from the next frame
        rows.add(new Row("Multiplier", CHOICE) {
            int cur() { return Lsfg.on(act, tid) ? Lsfg.multiplier(act) : 0; }
            @Override String value() {
                int m = cur();
                if (m == 0) return "Off";
                String st; try { st = Native.frameGenStatus(); } catch (RuntimeException | UnsatisfiedLinkError e) { st = ""; }
                int sp = st.indexOf(' ');
                int code; try { code = Integer.parseInt(sp > 0 ? st.substring(0, sp) : st); } catch (NumberFormatException e) { code = 0; }
                String why = sp > 0 ? st.substring(sp + 1) : "";
                if (code < 0 && why.contains("Lossless.dll") && Lsfg.ENGINE_LSFG.equals(Lsfg.engineFor(act))) return "No Lossless.dll";
                if (code < 0) return m + "x: failed";
                return Lsfg.target(act) == 0 ? m + "x" : "On, to " + Lsfg.target(act) + " fps";
            }
            @Override void change(int dir) {
                int i = Math.floorMod(cur() == 0 ? dir > 0 ? 1 : 3 : cur() - 1 + dir, 4);   // Off, 2x, 3x, 4x
                if (i > 0) Prefs.of(act).edit().putInt("lsfg_mult", i + 1).commit();
                Lsfg.on(act, tid, i > 0);
                push.run();
            }
        });
        rows.add(new Row("Target frame rate", CHOICE) {
            @Override String value() { int t = Lsfg.target(act); return t == 0 ? "Fixed multiplier" : t + " fps"; }
            @Override void change(int dir) {
                int i = 0; for (int k = 0; k < Lsfg.TARGETS.length; k++) if (Lsfg.TARGETS[k] == Lsfg.target(act)) i = k;
                Prefs.of(act).edit().putInt("lsfg_target", Lsfg.TARGETS[Math.floorMod(i + dir, Lsfg.TARGETS.length)]).commit();
                push.run();
            }
            @Override boolean dim() { return off.getAsBoolean(); }
        });
        rows.add(new Row("Flow scale", CHOICE) {
            @Override String value() { return Lsfg.flow(act) + " %"; }
            @Override void change(int dir) { Prefs.of(act).edit().putInt("lsfg_flow", step(Lsfg.flow(act), dir, Lsfg.FLOWS)).commit(); push.run(); }
            @Override boolean dim() { return off.getAsBoolean(); }
        });
        rows.add(toggle("Performance model", () -> Lsfg.perf(act), v -> { Lsfg.perf(act, v); ctl("env DM_BF_PERF=" + (v ? 1 : 0)); }, this::live, off));   // read at each frame: the library starts again with it
        rows.add(toggle("Half precision (FP16)", () -> Lsfg.fp16(act), v -> { Lsfg.fp16(act, v); ctl("env DM_BF_FP16=" + (v ? 1 : 0)); }, () -> nextStart("fp16", Lsfg.fp16(act)), off));   // read when the library starts
        rows.add(new Row("Engine", CHOICE) {
            @Override String value() { return (Lsfg.ENGINE_MAKO.equals(Lsfg.engineFor(act)) ? "MAKO-FG" : "LSFG 3.1") + nextStart("engine", Lsfg.engineFor(act)); }
            @Override void change(int dir) { Lsfg.engine(act, Lsfg.ENGINE_MAKO.equals(Lsfg.engineFor(act)) ? Lsfg.ENGINE_LSFG : Lsfg.ENGINE_MAKO); }
            @Override boolean dim() { return off.getAsBoolean(); }
        });
        rows.add(new Row(Lsfg.find(act) != null ? "Choose another Lossless.dll" : "Choose Lossless.dll", ACTION) {
            @Override String value() { return "›"; }
            @Override void activate() { close(); LsfgDllPick.open(act); }
        });
    }

    // ---- Controls: button layout (Prefs.padMap, live on the connected controllers), vibration (GameActivity.rumble), vibration strength (each controller's own)

    static final String MAP_XBOX = "BUTTON_A=A,BUTTON_B=B,BUTTON_X=X,BUTTON_Y=Y", MAP_NINTENDO = "BUTTON_A=B,BUTTON_B=A,BUTTON_X=Y,BUTTON_Y=X";
    private static volatile String liveFace;   // the face buttons the menu gave the controllers in this run (null: the start's DM_PAD_MAP holds)

    /** GameActivity.padSetup: a controller's own map, over the face buttons the menu chose in this run (its own entries come last and win, as in the host) */
    private static final String[] FACE = {"BUTTON_A", "BUTTON_B", "BUTTON_X", "BUTTON_Y"};
    /** The layout in force: the first controller's own map when it sets the face buttons (it wins in the host), else this game's */
    private String layoutMap() {
        for (InputDevice d : gamepads()) { String m = PadPrefs.get(act, d).map; if (face(m) != null || hasFace(m)) return m; }
        return Prefs.padMap(act, tid);
    }
    private static java.util.Map<String, String> entries(String map) {
        java.util.Map<String, String> e = new java.util.LinkedHashMap<>();
        if (map != null) for (String kv : map.split(",")) { int i = kv.indexOf('='); if (i > 0) e.put(kv.substring(0, i).trim(), kv.substring(i + 1).trim()); }
        return e;
    }
    private static boolean hasFace(String map) { java.util.Map<String, String> e = entries(map); for (String k : FACE) if (e.containsKey(k)) return true; return false; }
    /** MAP_XBOX or MAP_NINTENDO when the map's face buttons are one of them ("" or none set: the positional default, Nintendo), else null */
    private static String face(String map) {
        java.util.Map<String, String> e = entries(map);
        if (!hasFace(map)) return MAP_NINTENDO;
        for (String m : new String[]{MAP_XBOX, MAP_NINTENDO}) { java.util.Map<String, String> w = entries(m); boolean same = true; for (String k : FACE) if (!w.get(k).equals(e.get(k))) { same = false; break; } if (same) return m; }
        return null;
    }
    /** The map with its face buttons replaced by those of f, its other entries kept */
    private static String withFace(String map, String f) {
        java.util.Map<String, String> e = entries(map), w = entries(f);
        for (String k : FACE) e.remove(k);
        StringBuilder b = new StringBuilder();
        for (java.util.Map.Entry<String, String> x : w.entrySet()) b.append(b.length() > 0 ? "," : "").append(x.getKey()).append('=').append(x.getValue());
        for (java.util.Map.Entry<String, String> x : e.entrySet()) b.append(',').append(x.getKey()).append('=').append(x.getValue());
        return b.toString();
    }

    static String padMapLive(String own) {
        String f = liveFace;
        if (f == null) return own;
        return own == null || own.isEmpty() ? f : f + "," + own;
    }

    private List<InputDevice> gamepads() {
        List<InputDevice> out = new ArrayList<>();
        for (int id : act.playerDevices()) { InputDevice d = id < 0 ? null : InputDevice.getDevice(id); if (d != null) out.add(d); }
        return out;
    }

    private void pad() {
        rows.add(new Row("Button layout", CHOICE) {
            @Override String value() { String f = face(layoutMap()); return f == null ? "Custom" : f.equals(MAP_XBOX) ? "Xbox (A bottom)" : "Nintendo (A right)"; }
            @Override void change(int dir) {
                boolean xbox = !MAP_XBOX.equals(face(layoutMap()));
                String f = xbox ? MAP_XBOX : MAP_NINTENDO;
                Prefs.padMap(act, tid, xbox ? MAP_XBOX : "");   // DM_PAD_MAP of the next start ("" is the positional map, the Nintendo one)
                liveFace = f;
                // each connected controller's own map (the Controllers page's, which wins over the game's) gets the same face buttons, so the two never disagree
                for (InputDevice d : gamepads()) {
                    PadSetup s = PadPrefs.get(act, d);
                    s.map = withFace(s.map, f);
                    PadPrefs.put(act, d, s);
                    Native.deviceSetup(d.getId(), padMapLive(s.map), s.dzLeft, s.dzRight, s.rangeLeft, s.rangeRight);
                }
            }
        });
        rows.add(toggle("Vibration", () -> Prefs.rumble(act, tid), act::rumble, null, null));
        rows.add(new Row("Vibration strength", CHOICE) {
            @Override String value() { List<InputDevice> l = gamepads(); return l.isEmpty() ? "No controller" : PadSetup.RUMBLE_NAMES[PadPrefs.get(act, l.get(0)).rumble]; }
            @Override void change(int dir) {
                List<InputDevice> l = gamepads();
                if (l.isEmpty()) { note("Connect a controller first. The phone's own vibration has no strength setting."); return; }
                int v = Math.max(0, Math.min(PadSetup.RUMBLE.length - 1, PadPrefs.get(act, l.get(0)).rumble + dir));
                for (InputDevice d : l) { PadSetup s = PadPrefs.get(act, d); s.rumble = v; PadPrefs.put(act, d, s); }   // each controller's own (the Controllers page's)
                act.rumbleReroute();
            }
            @Override boolean dim() { return !Prefs.rumble(act, tid) || gamepads().isEmpty(); }
        });
    }

    // ---- On-screen controls (TouchControls): show, opacity, size, the layout editor, reset

    private void touch() {
        final BooleanSupplier hidden = () -> controls.menuMode() == TouchControls.MODE_OFF;
        rows.add(new Row("Show on-screen controls", CHOICE) {
            @Override String value() { int m = controls.menuMode(); return m == TouchControls.MODE_AUTO ? "Auto (no controller)" : TouchControls.MODE_NAMES[m]; }
            @Override void change(int dir) { controls.menuMode(Math.floorMod(controls.menuMode() + dir, TouchControls.MODE_NAMES.length)); }
        });
        rows.add(new Row("Opacity", CHOICE) {
            @Override String value() { return controls.menuOpacity() + " %"; }
            @Override void change(int dir) { controls.menuOpacity(Math.max(10, Math.min(100, (controls.menuOpacity() + 5) / 10 * 10 + 10 * dir))); }
            @Override boolean dim() { return hidden.getAsBoolean(); }
        });
        rows.add(new Row("Size", CHOICE) {
            @Override String value() { return controls.menuSize() + " %"; }
            @Override void change(int dir) { controls.menuSize(Math.max(60, Math.min(150, (controls.menuSize() + 5) / 10 * 10 + 10 * dir))); }
            @Override boolean dim() { return hidden.getAsBoolean(); }
        });
        rows.add(new Row("Edit layout", ACTION) {
            @Override String value() { return "›"; }
            @Override void activate() { close(); controls.startEditLayout(); }
        });
        rows.add(new Row("Reset layout", ACTION) {
            @Override String value() { return "›"; }
            @Override String arm() { return "Press again to reset"; }
            @Override void activate() { if (!pressAgain()) return; controls.menuReset(); note("The on-screen controls are back where they start."); }
        });
    }

    // ---- Audio: the phone's media volume (the game plays on it)

    private void audio() {
        final AudioManager am = act.getSystemService(AudioManager.class);
        rows.add(new Row("Volume", CHOICE) {
            @Override String value() {
                if (am == null) return "-";
                int max = Math.max(1, am.getStreamMaxVolume(AudioManager.STREAM_MUSIC));
                return Math.round(100f * am.getStreamVolume(AudioManager.STREAM_MUSIC) / max) + " %";
            }
            @Override void change(int dir) {
                if (am == null) return;
                int max = am.getStreamMaxVolume(AudioManager.STREAM_MUSIC), v = Math.max(0, Math.min(max, am.getStreamVolume(AudioManager.STREAM_MUSIC) + dir));
                try { am.setStreamVolume(AudioManager.STREAM_MUSIC, v, 0); } catch (SecurityException e) { note("Android did not allow the change: use the volume buttons."); }
            }
        });
        // Play with other apps' sound (PeanutsPrefs.mixAudio, the launcher's Settings › App › Extras row): music or a video keeps playing beside the game. Live
        rows.add(new Row("Other apps' sound", TOGGLE) {
            @Override boolean on() { return dev.peanuts.PeanutsPrefs.mixAudio(act); }
            @Override String value() { return on() ? "Play beside the game" : "Pause while playing"; }
            @Override void change(int dir) {
                boolean mix = !on();
                dev.peanuts.PeanutsPrefs.mixAudio(act, mix);
                act.audioShare(mix);
                note(mix ? "Music and videos of other apps keep playing with the game." : "The game pauses other apps' music and videos.");
            }
        });
    }

    private void screen() {
        final boolean guide = dev.peanuts.guide.Guide.installed(act, tid);
        rows.add(new Row("Bottom screen", CHOICE) {
            @Override String value() { return guide && dev.peanuts.PeanutsPrefs.GAMES_GUIDE.equals(dev.peanuts.ui.GameScreen.page(act)) ? "Guide" : "Off"; }
            @Override void change(int dir) {
                if (!guide) { note("Import a guide first (below)."); return; }
                dev.peanuts.ui.GameScreen.page(act, value().equals("Guide") ? dev.peanuts.PeanutsPrefs.GAMES_OFF : dev.peanuts.PeanutsPrefs.GAMES_GUIDE);
            }
        });
        if (guide) {
            rows.add(new Row("Guide over the game", TOGGLE) {
                @Override boolean on() { return dev.peanuts.guide.GuideFloat.on(act, tid); }
                @Override String value() { return on() ? "On" : "Off"; }
                @Override void change(int dir) { dev.peanuts.guide.GuideFloat.on(act, tid, !on()); }
            });
            rows.add(new Row("Guide opacity", CHOICE) {
                @Override String value() { return dev.peanuts.guide.GuideFloat.opacity(act, tid) + " %"; }
                @Override void change(int dir) { dev.peanuts.guide.GuideFloat.opacity(act, tid, dev.peanuts.guide.GuideFloat.opacity(act, tid) + 10 * dir); }
                @Override boolean dim() { return !dev.peanuts.guide.GuideFloat.on(act, tid); }
            });
            final List<dev.peanuts.guide.Guide.Item> all = dev.peanuts.guide.Guide.list(act, tid);
            if (all.size() > 1) rows.add(new Row("Guide", CHOICE) {
                int index() { String n = dev.peanuts.guide.Guide.inUse(act, tid); for (int i = 0; i < all.size(); i++) if (all.get(i).name.equals(n)) return i; return 0; }
                @Override String value() { return all.get(index()).title; }
                @Override void change(int dir) { dev.peanuts.guide.Guide.use(act, tid, all.get(Math.floorMod(index() + dir, all.size())).name); }
            });
        }
        rows.add(new Row(guide ? "Import another guide" : "Import a guide", ACTION) {
            @Override String value() { return "›"; }
            @Override void activate() { close(); dev.peanuts.guide.GuidePick.open(act, tid); }
        });
    }

    // ---- App and save data: pause on return (Prefs.pauseOnReturn), export / import the save (SaveStore, SaveZip), quit

    private volatile boolean saveBusy;
    private File importZip;   // the zip the first press of Import save found

    private void app() {
        rows.add(toggle("Pause in background", () -> Prefs.pauseOnReturn(act, tid), v -> Prefs.pauseOnReturn(act, tid, v), null, null));
        rows.add(new Row("Export save", ACTION) {
            @Override String value() { return saveBusy ? "Working" : "›"; }
            @Override void activate() { exportSave(); }
        });
        rows.add(new Row("Import save", ACTION) {
            @Override String value() { return saveBusy ? "Working" : importPending(act) ? "Next start" : "›"; }
            @Override String arm() { return importPending(act) ? "Press again to cancel" : "Press again to import"; }
            @Override void activate() {
                if (saveBusy) return;
                if (importPending(act)) { if (pressAgain()) { SaveStore.deleteTree(importBase(act)); note("The import is cancelled. The save stays as it is."); } return; }
                if (armed != sel) {   // the first press: find the newest export of this game
                    importZip = newestZip();
                    if (importZip == null) { note("No save-" + tid + "-*.zip found in Download or in the app's exports folder."); return; }
                    note(importZip.getName() + " replaces your save at the next start. Your save is backed up first.");
                }
                if (pressAgain()) importSave(importZip);
            }
        });
        rows.add(new Row("Quit game", ACTION) {
            @Override String value() { return "›"; }
            @Override String arm() { return "Press again to quit"; }
            @Override void activate() { if (!pressAgain()) return; close(); act.quitFromMenu(); }
        });
    }

    /** The app's update, all in this row (no page of its own): check, download, then Android's installer (which ends the game); Updater.source: -PnxUpdateRepo's releases */
    private Row updateRow() {
        return new Row("App update", ACTION) {
            dev.peanuts.update.Offer o() { return dev.peanuts.update.Updates.offer(); }
            @Override String value() {
                dev.peanuts.update.Updates.Phase ph = dev.peanuts.update.Updates.phase();
                dev.peanuts.update.Offer o = o();
                switch (ph) {
                    case CHECKING: return "Checking…";
                    case FOUND: case PAUSED: return o == null ? "Check ›" : o.tag + " available: download ›";
                    case RUNNING: { long t = dev.peanuts.update.Updates.total(), d = dev.peanuts.update.Updates.done(); return "Downloading " + (t > 0 ? (int) (100 * d / t) + " %" : "…"); }
                    case READY: return (o == null ? "" : o.tag + " ") + "ready: install ›";
                    case INSTALLING: return "Installing…";
                    case FAILED: {
                        dev.peanuts.update.Problem p = dev.peanuts.update.Updates.problem();
                        if (again(p)) return p.why.title + ": download again ›";
                        return "Failed" + (p == null || p.getMessage() == null ? "" : ": " + p.getMessage()) + " ›";
                    }
                    default: return "v" + Updater.version(act) + (upToDate ? ": latest ›" : ": check ›");
                }
            }
            @Override void activate() {
                dev.peanuts.update.Updates.Phase ph = dev.peanuts.update.Updates.phase();
                if (!Updater.available(act)) { note("This build has no update source."); return; }
                switch (ph) {
                    case FOUND: case PAUSED: dev.peanuts.update.Updates.download(act, true); note("Downloading " + o().tag + "."); break;
                    case READY: case INSTALLING:
                        if (!act.getPackageManager().canRequestPackageInstalls()) {
                            note("Allow installs from this app in Android's settings, then press again.");
                            act.startActivity(new android.content.Intent(android.provider.Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, android.net.Uri.parse("package:" + act.getPackageName())));
                            break;
                        }
                        if (ph == dev.peanuts.update.Updates.Phase.INSTALLING) { dev.peanuts.update.Updates.install(act, true); break; }   // Android's question again
                        ask("Update and restart the game?", "Save first: the game closes, Android installs the update, then the game starts again.", () -> {
                            dev.peanuts.update.Restart.after(act);   // the app opens again once the update is in
                            dev.peanuts.update.Updates.install(act, true);   // the player agreed: the game closes
                        });
                        break;
                    case CHECKING: case RUNNING: break;
                    case FAILED:
                        if (again(dev.peanuts.update.Updates.problem()) && o() != null) {   // the file is not the release's (its SHA-256): deleted, never installed
                            ask("Download the update again?", "The downloaded file does not match the release's checksum, so it was deleted and not installed.", () -> {
                                dev.peanuts.update.Updates.download(act, true);
                                note("Downloading " + o().tag + " again.");
                            });
                            break;
                        }
                        // other failures: check again (a later press downloads or installs what the check finds)
                    default: checkAsked = true; upToDate = false; dev.peanuts.update.Updates.check(act, Updater.source(act)); break;
                }
            }
        };
    }

    /** A failure whose fix is a new download (a damaged or changed file: Problem.Next.AGAIN) */
    private static boolean again(dev.peanuts.update.Problem p) { return p != null && p.why.next == dev.peanuts.update.Problem.Next.AGAIN; }

    private File downloads() { return Environment.isExternalStorageManager() ? Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS) : null; }
    private File exportsDir() { return act.getExternalFilesDir("exports"); }

    /**
     * Export save: the running game's save copied as the game menu's Back up the save does (SaveStore.backupRunning under the lock this process holds, into
     * SaveUi.target; tried 3 times, a Commit in between fails a copy), then that backup as a zip (SaveZip) in Download, or in the app's exports folder without
     * All files access, read back and checked file by file
     */
    private void exportSave() {
        if (saveBusy) return;
        File save = GameActivity.runSave();
        if (save == null) { note("This game has no save yet."); return; }
        File to = SaveUi.target(act, InGamePanel.game(act));
        saveBusy = true; note("Exporting the save.");
        new Thread(() -> {
            String err = null, where = null;
            try {
                String stamp = SaveUi.stamp();
                SaveStore.Backup b = null;
                for (int i = 0; i < 3 && b == null; i++) {
                    try { b = SaveStore.backupRunning(save, to, stamp); err = null; }
                    catch (IOException | RuntimeException e) { err = String.valueOf(e.getMessage()); if (err.contains("no save folder")) break; Thread.sleep(400); }
                }
                if (b == null) throw new IOException(err);
                File dl = downloads(), dir = dl != null && (dl.isDirectory() || dl.mkdirs()) ? dl : exportsDir();
                if (dir == null || !dir.isDirectory() && !dir.mkdirs()) throw new IOException("no folder to write the zip to");
                File zip = new File(dir, SaveZip.zipName(tid, stamp));
                try {
                    try (OutputStream o = new FileOutputStream(zip)) { SaveZip.write(b.dir, o); }
                    String bad; try (InputStream in = new FileInputStream(zip)) { bad = SaveZip.check(in, b.dir); }
                    if (bad != null) throw new IOException("the zip does not match the save (" + bad + ")");
                } catch (IOException | RuntimeException e) { zip.delete(); throw e; }
                where = (dir == dl ? "Download/" : "Android/data/" + act.getPackageName() + "/files/exports/") + zip.getName() + " (" + b.files + " files, checked)";
                Native.note("save exported from the side menu: " + zip + ", " + b.files + " files, " + b.bytes + " bytes");
                err = null;
            } catch (IOException | RuntimeException | InterruptedException e) { err = String.valueOf(e.getMessage()); Native.note("[RED] side menu: save export: " + err); }
            String fe = err, fw = where;
            ui.post(() -> {
                saveBusy = false;
                if (fw != null) note("Exported to " + fw + ".");
                else note(fe != null && fe.contains("changed while") ? "The game kept saving while it was copied. Try again in a moment." : "Not exported: " + fe + ". The save was only read.");
            });
        }, "solo-save-export").start();
    }

    /** The newest save-<title ID>-*.zip in Download (with All files access) and the app's exports folder; null: none */
    private File newestZip() {
        String pre = ("save-" + tid + "-").toLowerCase(Locale.ROOT);
        File best = null;
        for (File d : new File[] {downloads(), exportsDir()}) {
            File[] l = d == null ? null : d.listFiles((x, n) -> n.toLowerCase(Locale.ROOT).startsWith(pre) && n.toLowerCase(Locale.ROOT).endsWith(".zip"));
            if (l != null) for (File f : l) if (f.isFile() && (best == null || f.lastModified() > best.lastModified())) best = f;
        }
        return best;
    }

    static File importBase(Context c) { return new File(AppStorage.root(c), "save-import-menu"); }
    static boolean importPending(Context c) { return new File(importBase(c), "pending").isFile(); }
    /** Why the last Import save was not restored at a start (applyImport), until the player has seen it (the side menu's next open) */
    static File importFailedFile(Context c) { return new File(AppStorage.root(c), "save-import-failed.txt"); }
    static String importFailedText(String why) {
        return "The save you imported was not used: " + why + ". Your own save is as it was. Import it again from App & save data.";
    }
    private static String takeImportFailed(Context c) {
        File f = importFailedFile(c);
        if (!f.isFile()) return null;
        try { return importFailedText(new String(java.nio.file.Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8).trim()); }
        catch (IOException e) { return importFailedText("the reason was not read"); }
        finally { f.delete(); }
    }

    /**
     * Import save: the zip unpacked into a staging folder of the app (SaveZip.unpack refuses a zip slip; SaveZip.importRoot finds the save in it; SaveStore.source
     * checks a backup's manifest), named in a "pending" file. The running game holds its save, so the restore itself runs at the next start, before the
     * game's lock (applyImport)
     */
    private void importSave(File zip) {
        saveBusy = true; note("Reading " + zip.getName() + ".");
        new Thread(() -> {
            String err = null;
            File base = importBase(act), st = new File(base, SaveUi.stamp());
            try {
                SaveStore.deleteTree(base);
                try (InputStream in = new FileInputStream(zip)) { SaveZip.unpack(in, st); }
                File root = SaveZip.importRoot(st);
                SaveStore.source(root);
                File save = GameActivity.runSave();
                String why = save == null ? null : SaveStore.refuseSource(root, save);
                if (why != null) throw new IOException(why);
                try (OutputStream o = new FileOutputStream(new File(base, "pending"))) { o.write(root.getAbsolutePath().getBytes(StandardCharsets.UTF_8)); }
                Native.note("side menu: " + zip + " staged as the save of the next start");
            } catch (IOException | RuntimeException e) { err = String.valueOf(e.getMessage()); SaveStore.deleteTree(base); Native.note("[RED] side menu: save import: " + err); }
            String fe = err;
            ui.post(() -> {
                saveBusy = false;
                note(fe == null ? "Imported. Quit the game and start it again to play this save." : "Not imported: " + fe + ". Nothing was changed.");
            });
        }, "solo-save-import").start();
    }

    /**
     * GameActivity.saveDir, before it takes the save's lock: a save Import save staged replaces the save now (SaveStore.restore: the current save backed up
     * first into backups, every step checked, rolled forward after a crash). The staging folder goes either way. Returns the log line, null when none waits
     */
    static String applyImport(Context c, String id, File save, File backups) {
        if (!Solo.on() || !importPending(c)) return null;
        File base = importBase(c);
        try {
            File from = new File(new String(java.nio.file.Files.readAllBytes(new File(base, "pending").toPath()), StandardCharsets.UTF_8).trim());
            SaveStore.Restored r = SaveStore.restore(from, save, backups, SaveUi.stamp());
            importFailedFile(c).delete();
            return "the save imported in the side menu replaced the save (" + r.now.files + " files" + (r.before != null ? "; the old one is in " + r.before.dir : "") + ")";
        } catch (IOException | RuntimeException e) {
            // the player is told (GameActivity's start note, and the side menu's next open), not only the log: they would play on with their old save unawares.
            // The staged copy still goes: when it is what cannot be read, keeping it would fail the same way at every start
            try { java.nio.file.Files.write(importFailedFile(c).toPath(), String.valueOf(e.getMessage()).getBytes(StandardCharsets.UTF_8)); } catch (IOException ignored) {}
            return "[RED] the save imported in the side menu was not restored (" + e.getMessage() + "); the save is as it was";
        } finally {
            SaveStore.deleteTree(base);
        }
    }

    // ---- Debug: the next frame as a PNG (the host's "shot" control line), occlusion queries (AdvancedSettings DM_VK_OCCLUSION)

    private File shot;

    private void debug() {
        rows.add(new Row("Dump next frame", ACTION) {
            @Override String value() { return shot == null ? "›" : shot.isFile() ? "Saved" : "Requested"; }
            @Override void activate() {
                if (!act.live()) { note("This run takes no live commands."); return; }
                File dir = act.getExternalFilesDir("shots");
                if (dir == null) return;
                File f = new File(dir, tid + "-" + SaveUi.stamp() + ".png");
                if (ctl("shot " + f.getPath())) { shot = f; note("The next frame goes to Android/data/" + act.getPackageName() + "/files/shots/" + f.getName() + "."); }
            }
            @Override boolean dim() { return !act.live(); }
        });
        final String occ = "DM_VK_OCCLUSION";
        final String[] vals = {null, "1", "0"}, names = {"Auto", "GPU queries", "Always visible"};
        rows.add(new Row("Occlusion culling", CHOICE) {
            int index() { String v = AdvancedSettings.effective(act, occ, tid); for (int i = 1; i < vals.length; i++) if (vals[i].equals(v)) return i; return 0; }
            @Override String value() { return names[index()] + nextStart("occl", index()); }
            @Override void change(int dir) { AdvancedSettings.set(act, occ, tid, vals[Math.floorMod(index() + dir, vals.length)]); }   // read once by the host, at the first query
        });
    }

    // ---- a yes / no question over the menu: left / right choose (No first), confirm answers, B and Back are no; a tap on Yes or No answers
    private String askQ, askSub; private Runnable askYes; private int askSel = 1;
    private final RectF askYesR = new RectF(), askNoR = new RectF();
    private void ask(String q, String sub, Runnable yes) { askQ = q; askSub = sub; askYes = yes; askSel = 1; armed = -1; invalidate(); }
    private void answer(boolean yes) { Runnable r = yes ? askYes : null; askQ = null; askYes = null; invalidate(); if (r != null) r.run(); }

    private void note(String m) { msg = m; msgUntil = System.currentTimeMillis() + 4000; invalidate(); }

    // ---- input

    private void move(int d) { if (rows.isEmpty()) return; armed = -1; sel = Math.floorMod(sel + d, rows.size()); invalidate(); }
    private void change(int d) { Row r = rows.get(sel); if (r.kind == CHOICE || r.kind == TOGGLE) { r.change(d); invalidate(); } }
    /** A: never a value change (left / right do that); a category, an action, Back or Close */
    private void confirm() { Row r = rows.get(sel); if (r.kind == CHOICE || r.kind == TOGGLE) return; r.activate(); invalidate(); }

    /** GameActivity.dispatchKeyEvent first: Back / Home toggle the menu; while it is open every pad key is the menu's. true: the event was taken */
    boolean key(KeyEvent e) {
        int k = e.getKeyCode(); boolean down = e.getAction() == KeyEvent.ACTION_DOWN;
        if (DEBUG) android.util.Log.i("solomenu", "key " + KeyEvent.keyCodeToString(k) + " " + (down ? "down" : "up") + " rep " + e.getRepeatCount() + " src 0x" + Integer.toHexString(e.getSource()) + " open " + open);
        if (controls != null && controls.editing() && (k == KeyEvent.KEYCODE_BACK || k == KeyEvent.KEYCODE_BUTTON_MODE)) {   // the layout editor: Back is its Done
            if (k == KeyEvent.KEYCODE_BACK && down && e.getRepeatCount() == 0) controls.endEditLayout();
            return true;
        }
        if (open && askQ != null) {   // the question takes every key until it is answered
            boolean pad = (e.getSource() & (InputDevice.SOURCE_GAMEPAD | InputDevice.SOURCE_DPAD | InputDevice.SOURCE_JOYSTICK)) != 0;
            if (!down || e.getRepeatCount() > 0) return pad || isNav(k) || k == KeyEvent.KEYCODE_BACK || k == KeyEvent.KEYCODE_BUTTON_MODE;
            switch (k) {
                case KeyEvent.KEYCODE_DPAD_LEFT: askSel = 0; invalidate(); return true;
                case KeyEvent.KEYCODE_DPAD_RIGHT: askSel = 1; invalidate(); return true;
                case KeyEvent.KEYCODE_DPAD_CENTER: case KeyEvent.KEYCODE_ENTER: answer(askSel == 0); return true;
                case KeyEvent.KEYCODE_BUTTON_A: case KeyEvent.KEYCODE_BUTTON_B: {
                    boolean confirmKey = (k == KeyEvent.KEYCODE_BUTTON_A) == MAP_XBOX.equals(face(layoutMap()));
                    answer(confirmKey && askSel == 0); return true;
                }
                case KeyEvent.KEYCODE_BACK: case KeyEvent.KEYCODE_BUTTON_MODE: answer(false); return true;
                default: return pad || isNav(k);
            }
        }
        if (k == KeyEvent.KEYCODE_BACK || k == KeyEvent.KEYCODE_BUTTON_MODE) {
            if (down && e.getRepeatCount() == 0) { if (open && k == KeyEvent.KEYCODE_BACK && page >= 0) back(); else toggle(); }
            return true;
        }
        if (!open) return false;
        boolean pad = (e.getSource() & (InputDevice.SOURCE_GAMEPAD | InputDevice.SOURCE_DPAD | InputDevice.SOURCE_JOYSTICK)) != 0;
        if (!down) return pad || isNav(k);
        switch (k) {
            case KeyEvent.KEYCODE_DPAD_UP: move(-1); return true;
            case KeyEvent.KEYCODE_DPAD_DOWN: move(1); return true;
            case KeyEvent.KEYCODE_DPAD_LEFT: change(-1); return true;
            case KeyEvent.KEYCODE_DPAD_RIGHT: change(1); return true;
            case KeyEvent.KEYCODE_DPAD_CENTER: case KeyEvent.KEYCODE_ENTER: if (e.getRepeatCount() == 0) confirm(); return true;
            case KeyEvent.KEYCODE_BUTTON_A: case KeyEvent.KEYCODE_BUTTON_B: {   // the game's A confirms, its B goes back: with the Nintendo layout the right button is A
                boolean confirmKey = (k == KeyEvent.KEYCODE_BUTTON_A) == MAP_XBOX.equals(face(layoutMap()));
                if (e.getRepeatCount() == 0) { if (confirmKey) confirm(); else back(); }
                return true;
            }
            default: return pad;
        }
    }
    private static boolean isNav(int k) { return k == KeyEvent.KEYCODE_DPAD_UP || k == KeyEvent.KEYCODE_DPAD_DOWN || k == KeyEvent.KEYCODE_DPAD_LEFT || k == KeyEvent.KEYCODE_DPAD_RIGHT || k == KeyEvent.KEYCODE_ENTER; }

    // the hat and the left stick as directions, with a repeat while held
    private int heldDir;   // 1 up, 2 down, 3 left, 4 right
    private final Runnable repeat = new Runnable() { @Override public void run() { if (!open || heldDir == 0) return; dir(heldDir); ui.postDelayed(this, REPEAT_MS); } };
    private void dir(int d) { if (askQ != null) { if (d == 3 || d == 4) { askSel = d == 3 ? 0 : 1; invalidate(); } return; } if (d == 1) move(-1); else if (d == 2) move(1); else if (d == 3) change(-1); else if (d == 4) change(1); }

    /** GameActivity.dispatchGenericMotionEvent first: while open the sticks and the hat are the menu's. true: taken */
    boolean motion(MotionEvent e) {
        if (!open || (e.getSource() & InputDevice.SOURCE_JOYSTICK) == 0) return false;
        float x = e.getAxisValue(MotionEvent.AXIS_HAT_X), y = e.getAxisValue(MotionEvent.AXIS_HAT_Y);
        if (Math.abs(x) < 0.5f && Math.abs(y) < 0.5f) { x = e.getAxisValue(MotionEvent.AXIS_X); y = e.getAxisValue(MotionEvent.AXIS_Y); if (Math.abs(x) < 0.6f) x = 0; if (Math.abs(y) < 0.6f) y = 0; }
        int d = Math.abs(y) >= Math.abs(x) ? (y < -0.5f ? 1 : y > 0.5f ? 2 : 0) : (x < -0.5f ? 3 : x > 0.5f ? 4 : 0);
        if (DEBUG && d != heldDir) android.util.Log.i("solomenu", "motion dir " + d + " x " + x + " y " + y + " dev " + (e.getDevice() == null ? "?" : e.getDevice().getName()));
        if (d != heldDir) { heldDir = d; ui.removeCallbacks(repeat); if (d != 0) { dir(d); ui.postDelayed(repeat, FIRST_REPEAT_MS); } }
        return true;
    }

    // touch: a tap on a row selects it; on a value's left half it lowers the value, on its right half raises it (a toggle flips on either half); a tap on a
    // category, action, Back or Close row acts; outside the panel closes; a drag scrolls
    private float downX, downY, downScroll; private boolean dragging;
    @Override public boolean onTouchEvent(MotionEvent e) {
        if (!open) return false;
        if (DEBUG && e.getActionMasked() != MotionEvent.ACTION_MOVE) android.util.Log.i("solomenu", "touch " + e.getActionMasked() + " at " + e.getX() + "," + e.getY());
        float P = panelW(), S = getHeight() / 1080f;
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_DOWN: downX = e.getX(); downY = e.getY(); downScroll = scroll; dragging = false; return true;
            case MotionEvent.ACTION_MOVE:
                if (askQ != null) return true;
                if (Math.abs(e.getY() - downY) > 24 * S) dragging = true;
                if (dragging) { scroll = Math.max(0, Math.min(maxScroll, downScroll - (e.getY() - downY))); invalidate(); }
                return true;
            case MotionEvent.ACTION_UP:
                if (askQ != null) { if (askYesR.contains(e.getX(), e.getY())) answer(true); else if (askNoR.contains(e.getX(), e.getY())) answer(false); return true; }
                if (dragging) return true;
                if (e.getX() > P) { close(); return true; }
                for (int i = 0; i < rows.size(); i++) {
                    if (e.getY() < rowTop[i] || e.getY() > rowBot[i]) continue;
                    if (i != sel) armed = -1;
                    sel = i; Row r = rows.get(i);
                    if (r.kind == CHOICE || r.kind == TOGGLE) { if (e.getX() > vx0) r.change(e.getX() < (vx0 + P - 24 * S) / 2 ? -1 : 1); }
                    else r.activate();
                    invalidate();
                    return true;
                }
                return true;
        }
        return true;
    }

    // ---- drawing (the FFR side menu's layout, in pixels of a 1080-high screen)

    private float[] rowTop = new float[0], rowBot = new float[0];
    private float vx0, maxScroll;

    @Override protected void onDraw(Canvas c) {
        float h = getHeight(), S = h / 1080f, P = panelW(), fs = 1.07f;
        Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        p.setColor(Solo.PANEL); c.drawRoundRect(new RectF(-40 * S, 0, P, h), 28 * S, 28 * S, p);
        p.setColor(0x50FFFFFF); c.drawRect(P - 2 * S, 0, P, h, p);
        text(c, name, 28 * S, 72 * S, 40 * S, true, Solo.TEXT, 0);

        float hintY = h - 42 * S, s3 = hintY - 52 * S, s2 = s3 - 38 * S, s1 = s2 - 38 * S, s0 = s1 - 38 * S, sepY = s0 - 34 * S;
        float regTop = 112 * S, regBot = sepY - 8 * S, hh = 56 * S, rh = 96 * S;
        vx0 = P - 24 * S - 0.46f * P; float vx1 = P - 24 * S, vcx = (vx0 + vx1) / 2;
        int n = rows.size();
        if (rowTop.length != n) { rowTop = new float[n]; rowBot = new float[n]; }
        float y = regTop, hdr = -1;
        if (page >= 0) { hdr = y + 38 * S; y += hh; }
        float selTop = 0, selBot = 0;
        for (int i = 0; i < n; i++) { rowTop[i] = y; rowBot[i] = y + rh; if (i == sel) { selTop = i == 0 && page >= 0 ? y - hh : y; selBot = y + rh - 6 * S; } y += rh; }
        maxScroll = Math.max(0, y - regBot);
        if (!dragging) { if (selTop - scroll < regTop) scroll = selTop - regTop; if (selBot - scroll > regBot) scroll = selBot - regBot; }
        scroll = Math.max(0, Math.min(maxScroll, scroll));
        for (int i = 0; i < n; i++) { rowTop[i] -= scroll; rowBot[i] -= scroll; }
        if (armed >= 0 && SystemClock.uptimeMillis() - armedAt >= ARM_MS) armed = -1;   // a second press comes within 3 s, else the row is as before
        c.save(); c.clipRect(0, regTop, P, regBot);
        if (hdr >= 0) text(c, cats.get(page).toUpperCase(Locale.ROOT), 28 * S, hdr - scroll, 26 * S, true, Solo.ACCENT, 0);
        for (int i = 0; i < n; i++) {
            if (rowBot[i] < regTop || rowTop[i] > regBot) continue;
            Row r = rows.get(i); boolean on = i == sel;
            if (on) { p.setColor(Solo.SEL); c.drawRoundRect(new RectF(14 * S, rowTop[i], P - 14 * S, rowBot[i] - 6 * S), 14 * S, 14 * S, p); }
            float base = (rowTop[i] + rowBot[i] - 6 * S) / 2 + 10 * S * fs;
            boolean hasVal = r.kind == CHOICE || r.kind == TOGGLE;
            float lsz = 30 * S * fs, avail = (hasVal || r.kind == ACTION ? vx0 : P - 28 * S) - 36 * S;
            while (lsz > 18 * S && measure(r.label, lsz, false) > avail) lsz -= 1.5f * S;
            boolean dim = r.dim();
            text(c, r.label, 28 * S, base, lsz, false, dim ? Solo.DIM : Solo.TEXT, 0);
            String v = r.value();
            if (hasVal) {
                int col = r.kind == TOGGLE ? (r.on() && !dim ? Solo.GREEN : Solo.DIM) : dim ? Solo.DIM : Solo.TEXT;
                float vsz = 30 * S * fs; while (vsz > 17 * S && measure(v, vsz, true) > vx1 - vx0 - 36 * S) vsz -= 1.5f * S;
                text(c, v, vcx, base, vsz, true, col, 1);
                if (on) { text(c, "‹", vx0 + 8 * S, base, 34 * S * fs, true, Solo.ACCENT, 1); text(c, "›", vx1 - 8 * S, base, 34 * S * fs, true, Solo.ACCENT, 1); }
            } else if (r.kind == CAT) text(c, "›", vx1 - 8 * S, base, 34 * S * fs, true, on ? Solo.ACCENT : Solo.DIM, 1);
            else if (r.kind == ACTION) {
                if (armed == i) text(c, r.arm(), vx1, base, 26 * S * fs, true, Solo.GOLD, 2);
                else text(c, v, vx1, base, 30 * S * fs, false, dim ? Solo.DIM : on ? Solo.ACCENT : Solo.DIM, 2);
            }
        }
        c.restore();
        p.setColor(0x40FFFFFF); c.drawRect(20 * S, sepY, P - 20 * S, sepY + 2 * S, p);

        if (msg != null && System.currentTimeMillis() < msgUntil) wrapText(c, msg, 28 * S, s0 - 25 * S, P - 56 * S, 24 * S, Solo.GOLD);
        else {
            float[] f = new float[6]; boolean ok = InGamePanel.gameFps(f);
            String l0 = ok ? String.format(Locale.US, "FPS %.1f    frame %.1f ms", f[0], f[2]) : "FPS -    frame -";
            String l1 = ok && f[5] >= 0 ? String.format(Locale.US, "GPU %.1f ms a frame", f[5]) : "GPU -";
            Profile.Option res = sceneRes();
            String l2 = "Scene resolution " + (res == null ? "100 %" : res.label.replace("%", " %"));
            String l3 = "Bottom screen: " + (dev.peanuts.guide.Guide.installed(act, tid) && dev.peanuts.PeanutsPrefs.GAMES_GUIDE.equals(dev.peanuts.ui.GameScreen.page(act)) ? "guide" : "off");
            String[] ls = {l0, l1, l2, l3}; float[] ys = {s0, s1, s2, s3};
            for (int i = 0; i < 4; i++) text(c, ls[i], 28 * S, ys[i], (i == 3 ? 22 : 25) * S, false, 0xFFB0BACD, 0);
        }
        text(c, "D-pad: move/change   A: confirm   B: back   Back: close", 28 * S, hintY, 19 * S, false, Solo.DIM, 0);
        text(c, Solo.CREDIT, 28 * S, h - 12 * S, 16 * S, false, Solo.DIM, 0);
        if (askQ != null) drawAsk(c, S);
    }

    /** The question: the screen dimmed, a box in its middle with the question, a smaller line under it, and Yes / No (the chosen one filled) */
    private void drawAsk(Canvas c, float S) {
        float w = getWidth(), h = getHeight(), bw = Math.min(760 * S, w - 80 * S), bh = 330 * S, x0 = (w - bw) / 2, y0 = (h - bh) / 2;
        Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        p.setColor(0xA0000000); c.drawRect(0, 0, w, h, p);
        p.setColor(Solo.BG); c.drawRoundRect(new RectF(x0, y0, x0 + bw, y0 + bh), 24 * S, 24 * S, p);
        p.setStyle(Paint.Style.STROKE); p.setStrokeWidth(2 * S); p.setColor(0x50FFFFFF); c.drawRoundRect(new RectF(x0, y0, x0 + bw, y0 + bh), 24 * S, 24 * S, p); p.setStyle(Paint.Style.FILL);
        float qs = 38 * S; while (qs > 24 * S && measure(askQ, qs, true) > bw - 64 * S) qs -= 1.5f * S;
        text(c, askQ, w / 2, y0 + 92 * S, qs, true, Solo.TEXT, 1);
        if (askSub != null) wrapText(c, askSub, x0 + 40 * S, y0 + 146 * S, bw - 80 * S, 24 * S, Solo.DIM);
        float btW = 200 * S, btH = 76 * S, gap = 40 * S, by = y0 + bh - btH - 32 * S, bx = w / 2 - btW - gap / 2;
        askYesR.set(bx, by, bx + btW, by + btH); askNoR.set(w / 2 + gap / 2, by, w / 2 + gap / 2 + btW, by + btH);
        for (int i = 0; i < 2; i++) {
            RectF r = i == 0 ? askYesR : askNoR; boolean on = askSel == i;
            p.setColor(on ? Solo.SEL : Solo.TRACK); c.drawRoundRect(r, 16 * S, 16 * S, p);
            if (on) { p.setStyle(Paint.Style.STROKE); p.setStrokeWidth(3 * S); p.setColor(Solo.ACCENT); c.drawRoundRect(r, 16 * S, 16 * S, p); p.setStyle(Paint.Style.FILL); }
            text(c, i == 0 ? "Yes" : "No", r.centerX(), r.centerY() + 12 * S, 32 * S, true, on ? Solo.TEXT : Solo.DIM, 1);
        }
    }

    private Profile.Option sceneRes() {
        Profile prof = Profile.of(tid);
        return prof == null ? null : Profile.groupChoice(prof.options, "ue_res", env -> Prefs.gameOption(act, tid, env));
    }

    private static void wrapText(Canvas c, String s, float x, float y, float w, float size, int color) {
        Paint p = paint(size, false, color);
        StringBuilder line = new StringBuilder();
        for (String word : s.split(" ")) {
            if (line.length() > 0 && p.measureText(line + " " + word) > w) { c.drawText(line.toString(), x, y, p); y += size * 1.3f; line.setLength(0); }
            if (line.length() > 0) line.append(' ');
            line.append(word);
        }
        if (line.length() > 0) c.drawText(line.toString(), x, y, p);
    }

    private static Paint paint(float size, boolean bold, int color) {
        Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        p.setTextSize(size); p.setColor(color); p.setTypeface(bold ? android.graphics.Typeface.DEFAULT_BOLD : android.graphics.Typeface.DEFAULT);
        return p;
    }
    private static float measure(String s, float size, boolean bold) { return paint(size, bold, 0).measureText(s); }
    /** align: 0 left of x, 1 centred on x, 2 right of x */
    private static void text(Canvas c, String s, float x, float y, float size, boolean bold, int color, int align) {
        Paint p = paint(size, bold, color);
        p.setTextAlign(align == 1 ? Paint.Align.CENTER : align == 2 ? Paint.Align.RIGHT : Paint.Align.LEFT);
        c.drawText(s, x, y, p);
    }

    @Override protected void onDetachedFromWindow() { ui.removeCallbacksAndMessages(null); if (current == this) current = null; super.onDetachedFromWindow(); }

}
