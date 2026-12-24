package dev.p3r;

import android.view.MotionEvent;

/** Finds a short tap of four fingers. */
final class FourFingers {
    private static final long DOWN_MS = 350, UP_MS = 600;

    private final float slop;
    private final float[] x = new float[32], y = new float[32];
    private long first;
    private boolean counting, four;

    FourFingers(float slop) {
        this.slop = slop;
    }

    /** True once, when the fourth finger's tap ends. */
    boolean feed(MotionEvent e) {
        int action = e.getActionMasked(), index = e.getActionIndex();
        if (action == MotionEvent.ACTION_DOWN) {
            first = e.getEventTime();
            counting = true;
            four = false;
        }
        if (!counting) return false;
        if (action == MotionEvent.ACTION_DOWN || action == MotionEvent.ACTION_POINTER_DOWN) {
            int id = e.getPointerId(index);
            if (id >= x.length || e.getPointerCount() > 4) {
                counting = false;
                return false;
            }
            x[id] = e.getX(index);
            y[id] = e.getY(index);
            if (e.getPointerCount() == 4) four = e.getEventTime() - first <= DOWN_MS;
        }
        if (action == MotionEvent.ACTION_MOVE) {
            for (int i = 0; i < e.getPointerCount(); i++) {
                int id = e.getPointerId(i);
                if (id < x.length && Math.hypot(e.getX(i) - x[id], e.getY(i) - y[id]) > slop) counting = false;
            }
        }
        if (action == MotionEvent.ACTION_CANCEL) counting = false;
        if (action == MotionEvent.ACTION_UP) {
            boolean tap = counting && four && e.getEventTime() - first <= UP_MS;
            counting = false;
            return tap;
        }
        return false;
    }

    /** Whether four fingers are down now: the game gets a cancel. */
    boolean took() {
        return counting && four;
    }
}
