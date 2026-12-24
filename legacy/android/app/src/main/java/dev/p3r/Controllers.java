package dev.p3r;

import android.content.Context;
import android.content.SharedPreferences;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.hardware.input.InputManager;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * The gamepads: which the host knows, their keys and sticks, their own setup and their motion sensors. An external pad gets a player when
 * it connects, the phone's own controls and other devices with their first input, so that a resting device never takes player 1.
 */
final class Controllers implements InputManager.InputDeviceListener {
    interface Changed {
        /** The pads that are connected, or their players, changed. */
        void padsChanged();
    }

    // The axes the host reads; a device is asked only for those it has (an absent one would read 0 and pull a trigger back).
    private static final int[] AXES = {MotionEvent.AXIS_X, MotionEvent.AXIS_Y, MotionEvent.AXIS_Z, MotionEvent.AXIS_RZ, MotionEvent.AXIS_RX,
            MotionEvent.AXIS_RY, MotionEvent.AXIS_HAT_X, MotionEvent.AXIS_HAT_Y, MotionEvent.AXIS_LTRIGGER, MotionEvent.AXIS_RTRIGGER,
            MotionEvent.AXIS_GAS, MotionEvent.AXIS_BRAKE};
    private static final float WAKES = 0.5f;
    private static final String SETUP_DEFAULT = "v1;0;1;-1.00;-1.00;1.00;1.00;2;0;";
    private static final int NINTENDO = 0x057e, MOTION_PERIOD_US = 5000;

    private final Context context;
    private final Settings settings;
    private final Changed changed;
    private final InputManager input;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final Set<Integer> known = new HashSet<>(), added = new HashSet<>();
    private final Map<Integer, int[]> axes = new HashMap<>();
    private final Map<Integer, Set<Integer>> held = new HashMap<>();
    private final Map<Integer, Motion> motions = new HashMap<>();
    private HandlerThread sensors;
    private boolean sensing;
    private int lastPad = -1;
    /** The button map the menu chose for pads that connect later, null when none. */
    private String faceMap;

    Controllers(Context c, Settings settings, Changed changed) {
        context = c.getApplicationContext();
        this.settings = settings;
        this.changed = changed;
        input = context.getSystemService(InputManager.class);
    }

    static boolean gamepad(InputDevice d) {
        return d != null && !d.isVirtual() && (d.supportsSource(InputDevice.SOURCE_GAMEPAD) || d.supportsSource(InputDevice.SOURCE_JOYSTICK));
    }

    static boolean fromGamepad(int source) {
        return (source & InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD || (source & InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK;
    }

    /** After the host started: registers what is connected, in Core's order. */
    void start() {
        input.registerInputDeviceListener(this, main);
        List<String> pads = new ArrayList<>();
        for (int id : input.getInputDeviceIds()) {
            InputDevice d = InputDevice.getDevice(id);
            if (!gamepad(d)) continue;
            known.add(id);
            pads.add(record(d));
        }
        join(pads);
        changed.padsChanged();
    }

    private String record(InputDevice d) {
        boolean[] ab = d.hasKeys(KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_BUTTON_B);
        boolean full = ab[0] && ab[1] && d.getMotionRange(MotionEvent.AXIS_X) != null && d.getMotionRange(MotionEvent.AXIS_Y) != null;
        return Wire.record(d.getId(), d.getDescriptor(), d.getName(), d.isExternal(), full, d.getVendorId());
    }

    /** Adds those that join at connect; the others wait for their first button. */
    private void join(List<String> pads) {
        if (pads.isEmpty()) return;
        String[] order = Core.padOrder(settings.stored(), pads.toArray(new String[0]));
        if (order == null) return;
        for (String row : order) {
            for (String[] f : Wire.read(row)) {
                InputDevice d = f.length > 6 && f[f.length - 1].equals("1") ? InputDevice.getDevice(Integer.parseInt(f[0])) : null;
                if (d != null) add(d);
            }
        }
    }

    void close() {
        input.unregisterInputDeviceListener(this);
        sense(false);
        if (sensors != null) sensors.quitSafely();
        sensors = null;
    }

    /** Whether a gamepad is connected (the on-screen controls hide then). */
    boolean any() {
        for (int id : input.getInputDeviceIds()) if (gamepad(InputDevice.getDevice(id))) return true;
        return false;
    }

    /** The devices that have a player, in no particular order. */
    Set<Integer> players() {
        return new HashSet<>(added);
    }

    @Override
    public void onInputDeviceAdded(int id) {
        InputDevice d = InputDevice.getDevice(id);
        if (!gamepad(d)) return;
        known.add(id);
        join(java.util.Collections.singletonList(record(d)));
        changed.padsChanged();
    }

    @Override
    public void onInputDeviceRemoved(int id) {
        if (!known.remove(id)) return;
        added.remove(id);
        axes.remove(id);
        held.remove(id);
        stopMotion(motions.remove(id));
        Host.deviceRemoved(id);
        changed.padsChanged();
    }

    @Override
    public void onInputDeviceChanged(int id) {
        axes.remove(id);
    }

    private void add(InputDevice d) {
        if (!added.add(d.getId())) return;
        known.add(d.getId());
        setUp(d, faceMap);
        Host.deviceAdded(d.getId(), d.getName(), false);
        startMotion(d);
    }

    private void setUp(InputDevice d, String map) {
        String[] f = setup(d, settings.stored());
        if (f == null) return;
        try {
            // the later entries win: a controller's own buttons stay when the menu changes the layout
            String all = map == null ? f[0] : f[0].isEmpty() ? map : map + "," + f[0];
            Host.deviceSetup(d.getId(), all, Float.parseFloat(f[1]), Float.parseFloat(f[2]), Float.parseFloat(f[3]), Float.parseFloat(f[4]));
        } catch (NumberFormatException e) {
            Host.note("[RED] controller setup: " + e.getMessage());
        }
    }

    /** map, dead zones, ranges, rumble level. */
    private static String[] setup(InputDevice d, String stored) {
        String ids = String.format(java.util.Locale.ROOT, "%04x:%04x", d.getVendorId() & 0xffff, d.getProductId() & 0xffff);
        List<String[]> r = Wire.read(Core.padSetup(stored, d.getName(), ids));
        return r.isEmpty() || r.get(0).length < 6 ? null : r.get(0);
    }

    /** What a key means on the app's own screens while the game runs, a {@link PadKeys} value: the same button as in the game. */
    int meaning(KeyEvent e) {
        InputDevice d = e.getDevice();
        if (!gamepad(d)) return Host.keyMeaning(-1, e.getKeyCode());
        add(d);
        lastPad = d.getId();
        return Host.keyMeaning(d.getId(), e.getKeyCode());
    }

    /** The meanings of the pad used last, for a screen in another process. */
    int[] meanings() {
        int[] table = new int[PadKeys.LAST - PadKeys.FIRST + 1];
        for (int i = 0; i < table.length; i++) table[i] = Host.keyMeaning(lastPad, PadKeys.FIRST + i);
        return table;
    }

    /** A gamepad key; true when the host took it. */
    boolean key(KeyEvent e) {
        InputDevice d = e.getDevice();
        if (!gamepad(d)) return false;
        boolean down = e.getAction() == KeyEvent.ACTION_DOWN;
        if (down) {
            add(d);
            held.computeIfAbsent(d.getId(), k -> new HashSet<>()).add(e.getKeyCode());
            // the game reads only player 1: that is the pad whose buttons are used
            if (e.getRepeatCount() == 0 && Host.devicePlayer(d.getId()) > 0 && Host.deviceFirst(d.getId(), d.getName()) == 0) changed.padsChanged();
        } else if (held.containsKey(d.getId())) {
            held.get(d.getId()).remove(e.getKeyCode());
        }
        return Host.key(d.getId(), e.getKeyCode(), down);
    }

    boolean motion(MotionEvent e) {
        InputDevice d = e.getDevice();
        if (d == null || (e.getSource() & InputDevice.SOURCE_JOYSTICK) != InputDevice.SOURCE_JOYSTICK || e.getAction() != MotionEvent.ACTION_MOVE) return false;
        int[] have = axes.computeIfAbsent(d.getId(), k -> axesOf(d, e.getSource()));
        float[] values = new float[have.length];
        boolean pushed = false;
        for (int i = 0; i < have.length; i++) {
            values[i] = e.getAxisValue(have[i]);
            pushed |= Math.abs(values[i]) > WAKES;
        }
        if (!added.contains(d.getId())) {
            if (!pushed) return true;
            add(d);
            changed.padsChanged();
        }
        return Host.axes(d.getId(), have, values);
    }

    private static int[] axesOf(InputDevice d, int source) {
        int[] found = new int[AXES.length];
        int n = 0;
        for (int a : AXES) if (d.getMotionRange(a, source) != null) found[n++] = a;
        return Arrays.copyOf(found, n);
    }

    /** Lets go of every button and stick, so nothing stays held while a menu or a box has the pad. */
    void release() {
        for (Map.Entry<Integer, Set<Integer>> pad : held.entrySet()) {
            for (int code : pad.getValue()) Host.key(pad.getKey(), code, false);
            pad.getValue().clear();
        }
        for (Map.Entry<Integer, int[]> a : axes.entrySet()) Host.axes(a.getKey(), a.getValue(), new float[a.getValue().length]);
    }

    /** The menu's face button map, for the pads now and later. */
    void faceMap(String map) {
        faceMap = map;
        for (int id : added) {
            InputDevice d = InputDevice.getDevice(id);
            if (d != null) setUp(d, map);
        }
    }

    /** The names and maps the menu lists, in the order of {@link #padMap}'s indexes: connected pads by id. */
    List<InputDevice> connected() {
        List<InputDevice> out = new ArrayList<>();
        int[] ids = input.getInputDeviceIds().clone();
        Arrays.sort(ids);
        for (int id : ids) {
            InputDevice d = InputDevice.getDevice(id);
            if (gamepad(d)) out.add(d);
        }
        return out;
    }

    /** One record a connected pad for the menu: its stored button map and its rumble level. */
    void facts(Facts facts) {
        String stored = settings.stored();
        for (InputDevice d : connected()) {
            String[] f = setup(d, stored);
            facts.add("pad", f == null ? "" : f[0], f == null ? 2 : f[5]);
        }
    }

    /** The menu changed a pad's map: kept with that controller's setup and applied. */
    void padMap(int index, String map) {
        List<InputDevice> pads = connected();
        if (index < 0 || index >= pads.size()) return;
        InputDevice d = pads.get(index);
        String[] f = setupText(d).split(";", 10);
        if (f.length < 9) f = SETUP_DEFAULT.split(";", 10);
        String value = String.join(";", Arrays.copyOf(f, 9)) + ";" + map;
        SharedPreferences.Editor edit = settings.file(Settings.CONTROLLERS).edit().putString("setup:" + model(d), value);
        if (!d.getName().trim().isEmpty()) edit.putString("setup:sent:" + d.getName().trim(), value);
        edit.commit();
        if (added.contains(d.getId())) setUp(d, faceMap);
    }

    private static String model(InputDevice d) {
        String ids = String.format(java.util.Locale.ROOT, "%04x:%04x", d.getVendorId() & 0xffff, d.getProductId() & 0xffff);
        String name = d.getName().trim();
        return name.isEmpty() ? ids : ids + ":" + name;
    }

    private String setupText(InputDevice d) {
        SharedPreferences p = settings.file(Settings.CONTROLLERS);
        String own = p.getString("setup:" + model(d), null);
        return own != null ? own : p.getString("setup:" + d.getName().trim(), SETUP_DEFAULT);
    }

    /** 0 off to 3 strong. */
    int rumbleLevel(InputDevice d) {
        String[] f = setup(d, settings.stored());
        try {
            return f == null ? 2 : Math.max(0, Math.min(3, Integer.parseInt(f[5])));
        } catch (NumberFormatException e) {
            return 2;
        }
    }

    // ---- the pads' own motion sensors

    private static final class Motion implements SensorEventListener {
        final int id;
        final SensorManager manager;
        final Sensor acceleration, rotation;
        /** Nintendo's pads report X and Y half a turn about Z from Android's frame. */
        final float turn;
        private final float[] a = new float[3];
        private boolean haveAcceleration, refused;

        Motion(InputDevice d, SensorManager manager, Sensor acceleration, Sensor rotation) {
            id = d.getId();
            this.manager = manager;
            this.acceleration = acceleration;
            this.rotation = rotation;
            turn = d.getVendorId() == NINTENDO ? -1 : 1;
        }

        @Override
        public void onSensorChanged(SensorEvent e) {
            if (e.sensor.getType() == Sensor.TYPE_ACCELEROMETER) {
                a[0] = turn * e.values[0];
                a[1] = turn * e.values[1];
                a[2] = e.values[2];
                haveAcceleration = true;
            } else if (haveAcceleration && !refused && !Host.padMotion(id, a[0], a[1], a[2], turn * e.values[0], turn * e.values[1], e.values[2])) {
                // the host takes no motion from this pad: stop asking
                refused = true;
                manager.unregisterListener(this);
            }
        }

        @Override
        public void onAccuracyChanged(Sensor sensor, int accuracy) {}
    }

    private void startMotion(InputDevice d) {
        SensorManager m = d.getSensorManager();
        Sensor a = m.getDefaultSensor(Sensor.TYPE_ACCELEROMETER), g = m.getDefaultSensor(Sensor.TYPE_GYROSCOPE);
        if (a == null || g == null) return;
        Motion motion = new Motion(d, m, a, g);
        motions.put(d.getId(), motion);
        if (sensing) listen(motion);
    }

    /** The sensors run only while the game is in front and not paused. */
    void sense(boolean on) {
        if (on == sensing) return;
        sensing = on;
        for (Motion m : motions.values()) {
            if (on) listen(m);
            else stopMotion(m);
        }
    }

    private void listen(Motion m) {
        if (sensors == null) {
            sensors = new HandlerThread("p3r-pad-motion");
            sensors.start();
        }
        Handler h = new Handler(sensors.getLooper());
        m.manager.registerListener(m, m.acceleration, MOTION_PERIOD_US, 0, h);
        m.manager.registerListener(m, m.rotation, MOTION_PERIOD_US, 0, h);
    }

    private static void stopMotion(Motion m) {
        if (m != null) m.manager.unregisterListener(m);
    }
}
