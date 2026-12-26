package dev.p3r;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.res.Configuration;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.util.Log;
import android.view.Gravity;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.util.List;

import dev.p3r.touch.TouchPad;

/**
 * The game's screen, in the process of the host. The host starts once a process: a screen that Android makes again takes the running game
 * over, and the game ends with its process.
 */
public final class PlayActivity extends Activity implements SurfaceHolder.Callback {
    static final String EXTRA_GAME = "game", EXTRA_PACK = "pack", EXTRA_FRONTEND = "frontend", EXTRA_NO_PAUSE = "no_pause",
            EXTRA_PARAMETER = "program_parameter", EXTRA_PREVIOUS = "previous_program";
    /** The PC save import; its OK means that a save waits for the restart. */
    static final int IMPORT_PC = 90, SAVE_FOLDER = 91, STEAM = 92;
    private static final long PLAYERS_MS = 1000, COMBO_MS = 500, END_MS = 300;

    private static volatile PlayActivity current;
    private static boolean leftForBackground;

    final Handler main = new Handler(Looper.getMainLooper());
    Settings settings;
    Session session;
    Controllers controllers;
    RumbleOut rumble;
    SoundFocus sound;
    ScreenMode screen;
    TouchPad touch;
    Menu menu;

    private MenuActions menuActions;
    private FrameLayout root;
    private SurfaceView surface;
    private TextView pausedView;
    private StartCover cover;
    private ControllersBox controllerBox;
    private CoreThreads threads;
    private FpsOverlay fps;
    private LiveShaders liveShaders;
    private FourFingers fourFingers;
    private boolean surfaceReady, resumed, started, stopped, paused, destroyed, fourTaken;
    private final Runnable combo = this::toggleMenu;
    private boolean selectHeld, startHeld;
    private final Runnable players = this::players;

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        settings = new Settings(this);
        if (saved != null && Session.current == null) {
            only("The game was stopped", "Android ended it while it was in the background. Unsaved progress is lost; start the game again.");
            return;
        }
        try {
            // before the screen is built: the on-screen controls talk to the host at once
            Host.load();
        } catch (IllegalStateException e) {
            only("Cannot start the game", e.getMessage());
            return;
        }
        current = this;
        if (Session.current != null) {
            nameFiles(Session.current);
        }
        build();
        screen.window();
        if (Session.current != null) attach();
        else start();
    }

    /** A page instead of the game. */
    private void only(String heading, String message) {
        StatusView v = new StatusView(this);
        v.message(heading, message, false);
        v.buttons("Close", (Runnable) this::end);
        setContentView(v);
    }

    /** An intent that only brought the game back names no files; the guide reads them from it. */
    private void nameFiles(Session s) {
        getIntent().putExtra(EXTRA_PACK, s.card.pack.getPath()).putExtra(EXTRA_GAME, s.card.game.getPath());
    }

    private void build() {
        root = new FrameLayout(this);
        surface = new SurfaceView(this);
        surface.getHolder().addCallback(this);
        surface.setOnTouchListener((v, e) -> gameTouch(e));
        root.addView(surface);
        touch = new TouchPad(this, () -> { });
        touch.onMenu(this::toggleMenu);
        touch.show(false);
        root.addView(touch);
        pausedView = new TextView(this);
        pausedView.setText("Paused\n\nTap to continue (A or Start on a gamepad)");
        pausedView.setTextColor(Look.TEXT);
        pausedView.setTextSize(22);
        pausedView.setGravity(Gravity.CENTER);
        pausedView.setBackgroundColor(0xB0000000);
        pausedView.setVisibility(View.GONE);
        pausedView.setOnClickListener(v -> resumeGame());
        root.addView(pausedView);
        controllerBox = new ControllersBox(this);
        root.addView(controllerBox);
        menuActions = new MenuActions(this);
        menu = new Menu(this, menuActions);
        root.addView(menu);
        setContentView(root);
        screen = new ScreenMode(this, settings, main);
        controllers = new Controllers(this, settings, this::padsChanged);
        sound = new SoundFocus(this, settings, main);
        threads = new CoreThreads(main);
        fps = new FpsOverlay(this, settings, main);
        fourFingers = new FourFingers(Look.dp(this, 40));
    }

    private void start() {
        cover = new StartCover(this, main, this::end);
        cover.add(root);
        Intent intent = getIntent();
        String parameter = intent.getStringExtra(EXTRA_PARAMETER);
        int previous = intent.getIntExtra(EXTRA_PREVIOUS, -1);
        GameBoot boot = new GameBoot(this, settings);
        new Thread(() -> {
            GameBoot.Ready ready = null;
            String problem = null;
            try {
                ready = boot.prepare(parameter, previous);
            } catch (IOException | RuntimeException e) {
                Log.e("p3r", "start", e);
                problem = e.getMessage() == null ? e.toString() : e.getMessage();
            }
            GameBoot.Ready r = ready;
            String why = problem;
            main.post(() -> launch(boot, r, why));
        }, "p3r-start").start();
    }

    private void launch(GameBoot boot, GameBoot.Ready ready, String problem) {
        if (destroyed || isFinishing()) {
            if (ready != null) ready.abandon();
            return;
        }
        if (ready == null) {
            cover.fail("Cannot start the game", problem, null);
            return;
        }
        try {
            boot.launch(ready);
        } catch (IOException | RuntimeException e) {
            Log.e("p3r", "launch", e);
            cover.fail("Cannot start the game", e.getMessage(), ready.session.log);
            return;
        }
        Session.current = session = ready.session;
        nameFiles(session);
        for (String t : ready.tell()) Toast.makeText(this, t, Toast.LENGTH_LONG).show();
        running();
        screen.event("starting");
        if (surfaceReady) Host.setSurface(surface.getHolder().getSurface());
        if (!started) {
            Host.lifecycle(0);
            Host.lifecycle(1);
        }
        cover.watch(session.log, () -> {
            touch.show(true);
            screen.event("first_frame");
            hint();
        });
    }

    /** Takes over the running game: nothing of the start runs again. */
    private void attach() {
        session = Session.current;
        boolean wasPaused = Host.paused() == 1;
        if (Host.paused() < 0) Host.lifecycle(5);
        running();
        touch.show(true);
        screen.event("first_frame");
        if (wasPaused || leftForBackground && pauseOnReturn()) pause();
    }

    private void running() {
        rumble = null;
        if (session.rumble) {
            RumbleOut out = new RumbleOut(this);
            if (out.start()) rumble = out;
        }
        controllers.start();
        sound.start(this);
        screen.start();
        if (stopped) {
            screen.event("pause");
            screen.away(true);
        }
        threads.start(session.pinThreads);
        fps.start(root);
        HoldService.start(this);
        liveShaders = LiveShaders.start(this, session.card.pack);
        if (resumed) {
            // onResume came before the host ran
            Host.lifecycle(3);
            resumeSensors();
        }
        main.postDelayed(players, PLAYERS_MS);
    }

    private void hint() {
        if (settings.file(Settings.LAUNCHER).getBoolean("panel_hint", false)) return;
        settings.file(Settings.LAUNCHER).edit().putBoolean("panel_hint", true).apply();
        Toast.makeText(this, "Menu: swipe in from the right edge, or press Back\nController: press Home, or hold − and +", Toast.LENGTH_LONG).show();
    }

    /** The host moves controllers between players on its own, so the vibration follows once a second. */
    private void players() {
        if (rumble != null) rumble.route(controllers);
        main.postDelayed(players, PLAYERS_MS);
    }

    private void padsChanged() {
        if (!controllers.any()) touch.controller(false);
        if (rumble != null) rumble.route(controllers);
    }

    // ---- surface

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        surfaceReady = true;
        screen.surface(holder);
        if (session != null) Host.setSurface(holder.getSurface());
    }

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        if (session != null) Host.setSurface(holder.getSurface());
    }

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {
        surfaceReady = false;
        if (session != null) Host.setSurface(null);
    }

    // ---- life cycle

    @Override
    protected void onStart() {
        super.onStart();
        boolean back = stopped;
        stopped = false;
        started = true;
        if (session == null) return;
        screen.away(false);
        screen.event("resume");
        if (back && !paused && pauseOnReturn()) pause();
        leftForBackground = false;
        sound.back();
        Host.lifecycle(2);
        fps.start(root);
        threads.start(session.pinThreads);
    }

    @Override
    protected void onResume() {
        super.onResume();
        resumed = true;
        if (session == null) return;
        Host.lifecycle(3);
        resumeSensors();
    }

    private void resumeSensors() {
        if (paused) return;
        Host.motionStart();
        controllers.sense(true);
    }

    @Override
    protected void onPause() {
        resumed = false;
        if (session != null) {
            stopSensors();
            if (rumble != null) rumble.stopAll();
            Host.lifecycle(0);
        }
        super.onPause();
    }

    private void stopSensors() {
        Host.motionStop();
        controllers.sense(false);
    }

    @Override
    protected void onStop() {
        started = false;
        stopped = true;
        if (session != null) {
            leftForBackground = !isChangingConfigurations();
            release();
            Host.lifecycle(1);
            fps.stop();
            threads.stop();
            screen.event("pause");
            if (!isChangingConfigurations()) screen.away(true);
        }
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        destroyed = true;
        if (current == this) current = null;
        main.removeCallbacksAndMessages(null);
        if (controllers != null) controllers.close();
        if (cover != null) cover.stop();
        if (session != null) {
            screen.event("end");
            screen.close();
            sound.close();
            if (rumble != null) rumble.close();
            threads.stop();
            fps.stop();
            if (liveShaders != null) liveShaders.stop();
            if (isFinishing()) HoldService.stop(this);
        }
        super.onDestroy();
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        if (screen != null) screen.window();
    }

    @Override
    public void onWindowFocusChanged(boolean focus) {
        super.onWindowFocusChanged(focus);
        if (focus && screen != null) screen.focused();
    }

    /** Leaves the game for good: the host cannot be stopped, so the process goes. */
    void end() {
        if (getIntent().getBooleanExtra(EXTRA_FRONTEND, false)) moveTaskToBack(true);
        endProcess(this);
        finish();
    }

    /** Ends the game's process in a moment, also when its screen is already gone. */
    static void endProcess(Context c) {
        ExitRecord.stopped(c);
        HoldService.stop(c);
        new Handler(Looper.getMainLooper()).postDelayed(() -> Process.killProcess(Process.myPid()), END_MS);
    }

    // ---- pause

    private boolean pauseOnReturn() {
        return !getIntent().getBooleanExtra(EXTRA_NO_PAUSE, false)
                && settings.file(Settings.LAUNCHER).getBoolean(Settings.titleKey("pause_return"), true);
    }

    private void pause() {
        if (paused) return;
        paused = true;
        Host.lifecycle(4);
        stopSensors();
        if (!touch.editing()) pausedView.setVisibility(View.VISIBLE);
    }

    private void resumeGame() {
        if (!paused) return;
        paused = false;
        pausedView.setVisibility(View.GONE);
        Host.lifecycle(5);
        if (resumed) resumeSensors();
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        // the player may have turned "Stay signed in" where they signed in
        if ((request == IMPORT_PC || request == STEAM) && data != null && menuActions != null) menuActions.staySignedIn(data.getBooleanExtra(SteamPages.STAY, false));
        if (request == STEAM) return;
        if (request == IMPORT_PC || request == SAVE_FOLDER) {
            // no session: Android had ended the game meanwhile, and the start under way takes the change
            if (result == RESULT_OK && session != null) restart(new Intent());
            else if (request == SAVE_FOLDER && session != null) session.saves.watch(session.env.get("DM_SAVE"));
            return;
        }
        if (result == RESULT_OK && data != null && data.getData() != null && menuActions != null) menuActions.picked(request, data.getData());
    }

    // ---- menu and boxes

    /** There is no cover on a screen that took over a running game. */
    private boolean coverTakesPad() {
        return cover != null && cover.shown() && cover.takesPad();
    }

    boolean hostRunning() {
        return session != null;
    }

    void toggleMenu() {
        if (session == null || coverTakesPad()) return;
        if (menu.open()) closeMenu();
        else openMenu();
    }

    private void openMenu() {
        if (touch.editing()) {
            touch.edit(false, null);
            return;
        }
        release();
        selectHeld = startHeld = false;
        main.removeCallbacks(combo);
        screen.event("menu_open");
        menu.show();
    }

    void closeMenu() {
        menu.hide();
        screen.event("menu_closed");
    }

    /** Nothing stays held while something else has the input. */
    void release() {
        if (session == null) return;
        controllers.release();
        long now = android.os.SystemClock.uptimeMillis();
        MotionEvent cancel = MotionEvent.obtain(now, now, MotionEvent.ACTION_CANCEL, 0, 0, 0);
        touch.feed(cancel);
        cancel.recycle();
    }

    /** The host's controller screen opens or closes. */
    void controllerScreen(boolean open) {
        if (open) release();
        controllerBox.open(open);
    }

    // ---- input

    private boolean gameTouch(MotionEvent e) {
        if (session == null) return true;
        if (fourFingers.feed(e) && screen != null) {
            Boolean shown = screen.toggleSecond();
            if (shown != null) {
                root.performHapticFeedback(android.view.HapticFeedbackConstants.LONG_PRESS);
                Toast.makeText(this, shown ? "Second screen back. Four-finger tap to hide it." : "Second screen hidden. Four-finger tap to show it.",
                        Toast.LENGTH_SHORT).show();
            }
        }
        if (fourFingers.took()) {
            if (!fourTaken) release();
            fourTaken = true;
        }
        if (!fourTaken) touch.feed(e);
        if (e.getActionMasked() == MotionEvent.ACTION_UP || e.getActionMasked() == MotionEvent.ACTION_CANCEL) fourTaken = false;
        return true;
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent e) {
        int code = e.getKeyCode();
        if (session == null || coverTakesPad()) {
            int meaning = KeyEvent.isGamepadButton(code) && controllers != null ? PadKeys.of(PadKeys.saved(controllers, settings), code) : PadKeys.NONE;
            if (meaning == PadKeys.CONFIRM) return super.dispatchKeyEvent(PadKeys.press(e));
            if (meaning == PadKeys.BACK) {
                if (e.getAction() == KeyEvent.ACTION_UP) onBackPressed();
                return true;
            }
            return PadKeys.face(code) || super.dispatchKeyEvent(e);
        }
        boolean down = e.getAction() == KeyEvent.ACTION_DOWN, gamepad = Controllers.fromGamepad(e.getSource());
        if (menu.open()) return menu.key(e) || super.dispatchKeyEvent(e);
        boolean padBack = code == KeyEvent.KEYCODE_BACK && gamepad && (e.getFlags() & KeyEvent.FLAG_FALLBACK) == 0;
        if (padBack || code == KeyEvent.KEYCODE_BUTTON_MODE) {
            if (!down && !e.isCanceled()) toggleMenu();
            return true;
        }
        if (code == KeyEvent.KEYCODE_BUTTON_SELECT) selectHeld = down;
        if (code == KeyEvent.KEYCODE_BUTTON_START) startHeld = down;
        if (selectHeld && startHeld) {
            if (down && e.getRepeatCount() == 0) main.postDelayed(combo, COMBO_MS);
        } else {
            main.removeCallbacks(combo);
        }
        if (controllerBox.isOpen() && controllerBox.key(e)) return true;
        if (paused && gamepad) {
            if (down && (code == KeyEvent.KEYCODE_BUTTON_START || KeyEvent.isGamepadButton(code) && controllers.meaning(e) == PadKeys.CONFIRM)) resumeGame();
            return true;
        }
        if (gamepad && down) touch.controller(true);
        return controllers.key(e) || super.dispatchKeyEvent(e);
    }

    @Override
    public boolean dispatchGenericMotionEvent(MotionEvent e) {
        if (session == null || coverTakesPad() || (e.getSource() & InputDevice.SOURCE_JOYSTICK) != InputDevice.SOURCE_JOYSTICK) {
            return super.dispatchGenericMotionEvent(e);
        }
        if (menu.open()) return menu.motion(e);
        if (paused || controllerBox.isOpen()) return true;
        for (int axis : new int[] {MotionEvent.AXIS_X, MotionEvent.AXIS_Y, MotionEvent.AXIS_Z, MotionEvent.AXIS_RZ, MotionEvent.AXIS_HAT_X,
                MotionEvent.AXIS_HAT_Y}) {
            if (Math.abs(e.getAxisValue(axis)) > 0.5f) {
                touch.controller(true);
                break;
            }
        }
        return controllers.motion(e) || super.dispatchGenericMotionEvent(e);
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        if (session == null) end();
        else if (menu.open()) menu.back();
        else toggleMenu();
    }

    // ---- called by the host

    /** The game asks to start a program (a restart of itself here), from a host thread: a new process runs it with the parameter. */
    @SuppressWarnings("unused")
    public static boolean runProgram(int index, byte[] parameter) {
        PlayActivity game = current;
        if (game == null || game.session == null) return false;
        File file = new File(game.getCacheDir(), "oe-launch-" + Process.myPid() + ".bin");
        try (OutputStream out = new FileOutputStream(file)) {
            if (parameter != null) out.write(parameter);
        } catch (IOException e) {
            Log.w("p3r", "program: " + e);
            return false;
        }
        game.main.post(() -> game.restart(new Intent().putExtra(EXTRA_PARAMETER, file.getPath()).putExtra(EXTRA_PREVIOUS, 0)));
        return true;
    }

    /** Ends this process and starts the game in a new one. */
    void restart(Intent with) {
        session.saves.release();
        startActivity(new Intent(this, RestartActivity.class).putExtras(with).putExtra("pid", Process.myPid())
                .putExtra(EXTRA_FRONTEND, getIntent().getBooleanExtra(EXTRA_FRONTEND, false)));
        end();
    }

    static PlayActivity current() {
        return current;
    }
}
