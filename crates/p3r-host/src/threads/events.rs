//! Kernel events the host's services make, and the service layer's SystemEvents.
//!
//! A service hands the client the read end of a kernel event, which the guest waits on through the
//! SDK. A SystemEvent is bound by having the SDK create it on a guest thread; the write end is kept
//! here, and then any thread, the audio thread included, can signal it.

use super::sched::*;
use super::sync::signal;

/// A new event's read end and, when asked for, its write end. Without one it is never signalled.
pub fn new_event(want_write: bool) -> (u32, Option<u32>) {
    let mut l = lock();
    let e = l.new_event_slot(if want_write { 2 } else { 1 });
    let r = l.new_handle(Handle::EventR(e));
    let w = want_write.then(|| l.new_handle(Handle::EventW(e)));
    (r, w)
}

/// A second read end of the same event (a service's handle copied to its client): each end closes on
/// its own. 0 when `h` is no read end.
pub fn dup_readable(h: u32) -> u32 {
    let mut l = lock();
    let Some(e) = l.event_r(h) else {
        log!("invalid handle {h:#x} (wanted a readable event)");
        return 0;
    };
    l.events[e as usize].refs += 1;
    l.new_handle(Handle::EventR(e))
}

/// Signals by write end; false once it is closed, which is a service's normal end.
pub fn signal_write_handle(h: u32) -> bool {
    let mut l = lock();
    let Some(e) = l.event_w(h) else { return false };
    signal(&mut l, e);
    true
}

fn write_end(l: &Locked, ev: u64) -> Option<u32> {
    l.bindings.iter().find(|b| b.ev == ev).map(|b| b.wh)
}

/// The event of a bound write end. A binding goes with its handle, so the handle is good.
fn bound_event(l: &Locked, wh: u32) -> u32 {
    match l.event_w(wh) {
        Some(e) => e,
        None => die!("SystemEvent write-end handle invalid {wh:#x}"),
    }
}

pub fn is_bound(ev: u64) -> bool {
    write_end(&lock(), ev).is_some()
}

pub fn bind(ev: u64, wh: u32) {
    let mut l = lock();
    if l.bindings.len() >= MAX_BINDINGS {
        die!("SystemEvent binding table full");
    }
    let id = l.next_binding;
    l.next_binding += 1;
    l.bindings.push(Binding { ev, wh, id });
}

/// The binding's lifetime ID; 0 when unbound.
pub fn binding_id(ev: u64) -> u64 {
    lock().bindings.iter().find(|b| b.ev == ev).map_or(0, |b| b.id)
}

/// Signals only this binding lifetime: a stale producer cannot signal a newer event that reuses the
/// address or the handle. Looked up and signalled under one hold of the lock, as CloseHandle unbinds.
pub fn signal_binding(id: u64) -> bool {
    let mut l = lock();
    let Some(wh) = l.bindings.iter().find(|b| b.id == id).map(|b| b.wh) else { return false };
    let e = bound_event(&l, wh);
    signal(&mut l, e);
    true
}

/// Signals a bound SystemEvent; false when it is not bound. One hold of the lock, so the handle
/// cannot be closed and its number reused in between.
pub fn signal_bound(ev: u64) -> bool {
    let mut l = lock();
    let Some(wh) = write_end(&l, ev) else { return false };
    let e = bound_event(&l, wh);
    signal(&mut l, e);
    true
}

/// Clears a bound SystemEvent; an unbound one has nothing to clear.
pub fn clear_bound(ev: u64) {
    let mut l = lock();
    let Some(wh) = write_end(&l, ev) else { return };
    let e = bound_event(&l, wh);
    l.events[e as usize].signaled = false;
}
