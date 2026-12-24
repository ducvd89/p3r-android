//! Whether a texture object's image outlives the object, and which object owns a serial
//! (`vka_linger.h`, `vka_texown.h`). The present pin (`vka_presentpin.h`) is one `if` at its caller and
//! is not ported.

use std::collections::HashMap;

/// `vkln_keep`: a finalized texture object's image lingers for two frames so a texture of the same
/// storage and shape initialized again takes it over: on the Switch the storage keeps its bytes. Before,
/// only an image the GPU had already drawn lingered; the game thread runs ahead of the replay and
/// finalizes and initializes again its dynamic-resolution targets in the frame that draws them, before
/// the replay has recorded those draws, so the image was not GPU-drawn yet and went with its object.
///
/// `fresh`: an image whose content is the GPU's that was used this frame or the last lingers too.
pub fn linger(on: bool, has_mem: bool, gpu_owned: bool, refs: i32, lingering: bool, fresh: bool, gpu_content: bool, cur: u64, last: u64) -> bool {
    if !on || !has_mem || refs != 1 || lingering {
        return false;
    }
    if gpu_owned {
        return true;
    }
    fresh && gpu_content && last != 0 && cur <= last.wrapping_add(1)
}

/// `vka_texown.h`: which texture object owns a serial: the one nvnTextureInitialize ran on. NVNtexture is
/// plain data, and engines copy it by value and finalize the copy while the original stays in use; the
/// copy carries the original's serial, so the copy's Finalize must not let go of the original's image.
/// A Finalize, or a re-Initialize, of an object ends the texture unless another object is its owner and
/// still holds the texture's magic and serial.
#[derive(Default)]
pub struct Owners(pub HashMap<u64, usize>);

impl Owners {
    /// nvnTextureInitialize on `obj` gave it `serial`. A null serial or object is not recorded.
    pub fn own(&mut self, serial: u64, obj: usize) {
        if serial == 0 || obj == 0 {
            return;
        }
        self.0.insert(serial, obj);
    }

    /// A Finalize (or a re-Initialize) of `obj` for `serial`: true = it ends the texture (the owner's
    /// entry is dropped), false = `obj` is a copy and the owner still holds the texture. An unused table
    /// answers true, as the C's does before its first `own`.
    pub fn release(&mut self, serial: u64, obj: usize, holds: impl Fn(usize, u64) -> bool) -> bool {
        if serial == 0 || self.0.is_empty() {
            return true;
        }
        if let Some(&o) = self.0.get(&serial) {
            if o != obj && holds(o, serial) {
                return false;
            }
        }
        self.0.remove(&serial);
        true
    }
}

/// `vto_retire_fence`: last_use (the texture's explicit use stamp) need not include a recorded transfer
/// or memoized binding; when retiring its image also cover every submission that has begun recording.
pub fn retire_fence(last_use: u64, recorded: u64) -> u64 {
    if last_use > recorded {
        last_use
    } else {
        recorded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linger_rules() {
        assert!(!linger(false, true, false, 1, false, true, true, 5, 5));
        assert!(!linger(true, false, false, 1, false, true, true, 5, 5));
        assert!(!linger(true, true, false, 2, false, true, true, 5, 5)); // refs != 1
        assert!(!linger(true, true, false, 1, true, true, true, 5, 5)); // already lingering
        assert!(linger(true, true, true, 1, false, false, false, 5, 5)); // gpu_owned lingers
        // fresh GPU content within the frame window
        assert!(linger(true, true, false, 1, false, true, true, 5, 5));
        assert!(linger(true, true, false, 1, false, true, true, 6, 5)); // cur <= last + 1
        assert!(!linger(true, true, false, 1, false, true, true, 7, 5)); // past the window
        assert!(!linger(true, true, false, 1, false, false, true, 5, 5)); // not fresh
        assert!(!linger(true, true, false, 1, false, true, false, 5, 5)); // no gpu content
        assert!(!linger(true, true, false, 1, false, true, true, 5, 0)); // never used
    }

    #[test]
    fn owners_table() {
        let mut o = Owners::default();
        // an unused table answers true
        assert!(o.release(1, 100, |_, _| true));
        o.own(0, 100); // null serial: not recorded
        o.own(1, 0); // null object: not recorded
        assert!(o.0.is_empty());
        o.own(7, 100);
        // a copy (obj 200) whose owner (100) still holds: not ended
        assert!(!o.release(7, 200, |obj, _| obj == 100));
        // the owner itself finalizes: ended, entry dropped
        assert!(o.release(7, 100, |_, _| true));
        assert!(o.0.is_empty());
        // a serial with no owner: ended
        assert!(o.release(9, 100, |_, _| true));
    }

    #[test]
    fn retire_fence_takes_the_later() {
        assert_eq!(retire_fence(10, 4), 10);
        assert_eq!(retire_fence(4, 10), 10);
        assert_eq!(retire_fence(7, 7), 7);
    }
}
