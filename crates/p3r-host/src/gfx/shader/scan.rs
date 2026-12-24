//! What a module says about itself: `vka_imgdecl.h`'s `vkid_spv_scan`, on words, onto the `repr(C)` types of
//! [`crate::gfx::shader::types`].
//!
//! It walks the module from word 5 and stops at an instruction that does not fit; an id at or past the
//! bound is skipped, and at most [`ID_MAX`] results are kept.

use crate::gfx::shader::types::IdTab;
use crate::gfx::spv_patch::spv::{Module, op};

/// `VKID_MAX`.
pub const ID_MAX: usize = 16;
/// The id bound a scan will size its tables by.
const MAX_BOUND: u32 = 1 << 22;

/// The SPIR-V Image Format (1..39) to `VkFormat`, the specification's table.
pub fn vkid_vk_format(spv: u32) -> u32 {
    const T: [u16; 40] = [
        0, 109, 97, 100, 37, 38, 103, 83, 122, 76, 91, 64, 77, 16, 70, 9, 93, 78, 17, 71, 10, 108, 96, 42, 99, 102, 82, 21, 75, 14, 107, 95, 41, 98, 68, 101, 81, 20, 74, 13,
    ];
    if spv < 40 {
        u32::from(T[spv as usize])
    } else {
        0
    }
}

/// One id's facts for [`vkid_spv_scan`].
#[derive(Clone, Copy, Default)]
struct IdEnt {
    fmt: u32,
    bind: u32,
    hasb: bool,
    set1: u8,
}

/// The storage images (Sampled 2) of descriptor set 0 that declare a format. Images past [`ID_MAX`] are
/// left out.
pub fn vkid_spv_scan(w: &[u32]) -> IdTab {
    let mut t = IdTab { b: [0; ID_MAX], f: [0; ID_MAX], n: 0 };
    let Ok(m) = Module::open(w) else { return t };
    let bound = m.bound();
    if bound == 0 || bound > MAX_BOUND {
        return t;
    }
    let mut id = vec![IdEnt::default(); bound as usize];
    for x in m.insts(5) {
        let Ok(x) = x else { break };
        let a = m.words(x);
        // a[0] is the instruction's own word: operand k is a[k + 1]
        let at = |k: usize| a.get(k + 1).copied().unwrap_or(0);
        match x.op {
            op::DECORATE if x.len >= 4 && at(0) < bound => {
                if at(1) == dec::BINDING {
                    id[at(0) as usize].bind = at(2);
                    id[at(0) as usize].hasb = true;
                } else if at(1) == dec::DESCRIPTOR_SET {
                    id[at(0) as usize].set1 = if at(2) < 254 { (at(2) + 1) as u8 } else { 255 };
                }
            }
            op::TYPE_IMAGE if x.len >= 9 && at(0) < bound && at(6) == 2 => {
                id[at(0) as usize].fmt = vkid_vk_format(at(7));
            }
            op::TYPE_POINTER if x.len >= 4 && at(0) < bound && at(2) < bound => {
                id[at(0) as usize].fmt = id[at(2) as usize].fmt;
            }
            op::VARIABLE if x.len >= 4 && at(0) < bound && at(1) < bound => {
                let v = &id[at(1) as usize];
                if id[at(0) as usize].fmt != 0 && v.hasb && v.set1 <= 1 && (t.n as usize) < ID_MAX {
                    let n = t.n as usize;
                    t.b[n] = v.bind as u16;
                    t.f[n] = id[at(0) as usize].fmt;
                    t.n += 1;
                }
            }
            _ => {}
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::spv_patch::spv::{head, op, sc};

    /// A module of `bound` ids from (opcode, operands).
    fn module(bound: u32, insts: &[(u32, &[u32])]) -> Vec<u32> {
        let mut w = vec![0x0723_0203, 0x10300, 0, bound, 0];
        for (o, a) in insts {
            w.push(head(*o, a.len() + 1));
            w.extend_from_slice(a);
        }
        w
    }

    #[test]
    fn the_declared_format_table_is_the_specification_s() {
        assert_eq!(vkid_vk_format(0), 0);
        assert_eq!(vkid_vk_format(1), 109);
        assert_eq!(vkid_vk_format(2), 97);
        assert_eq!(vkid_vk_format(39), 13);
        assert_eq!(vkid_vk_format(40), 0);
    }

    #[test]
    fn a_storage_image_variable_gives_its_binding_and_declared_format() {
        // 1 int32, 2 image type, 3 pointer, 4 the variable, 5 a sampled image type, 6 its pointer, 7 its variable
        let w = module(8, &[
            (op::DECORATE, &[4, 34, 0]),
            (op::DECORATE, &[4, 33, 7]),
            (op::DECORATE, &[7, 34, 0]),
            (op::DECORATE, &[7, 33, 9]),
            (op::TYPE_INT, &[1, 32, 0]),
            (op::TYPE_IMAGE, &[2, 0, 1, 0, 0, 0, 2, 1]),
            (op::TYPE_POINTER, &[3, sc::IMAGE, 2]),
            (op::VARIABLE, &[3, 4, sc::IMAGE]),
            (op::TYPE_IMAGE, &[5, 0, 1, 0, 0, 0, 1, 7]),
            (op::TYPE_POINTER, &[6, sc::IMAGE, 5]),
            (op::VARIABLE, &[6, 7, sc::IMAGE]),
        ]);
        let t = vkid_spv_scan(&w);
        // the storage image (Sampled 2) at binding 7, in the format its declaration names
        assert_eq!((t.n, t.b[0], t.f[0]), (1, 7, 109));
        // the sampled image is not a storage image
        assert_eq!(vkid_spv_scan(&module(8, &[(op::TYPE_IMAGE, &[2, 0, 1, 0, 0, 0, 1, 1])])).n, 0);
    }

    #[test]
    fn an_id_past_the_bound_is_skipped_and_a_broken_length_stops_the_scan() {
        let w = module(3, &[
            (op::DECORATE, &[9, 33, 7]),
            (op::TYPE_IMAGE, &[2, 0, 1, 0, 0, 0, 2, 109]),
            (op::TYPE_POINTER, &[3, sc::IMAGE, 2]),
            (op::VARIABLE, &[3, 4, sc::IMAGE]),
        ]);
        // the variable's id is past the bound: nothing is recorded
        assert_eq!(vkid_spv_scan(&w).n, 0);
        // a length past the words ends the scan where it is
        let mut cut = module(8, &[(op::DECORATE, &[4, 33, 7]), (op::TYPE_IMAGE, &[2, 0, 1, 0, 0, 0, 2, 1]), (op::TYPE_POINTER, &[3, sc::IMAGE, 2]), (op::VARIABLE, &[3, 4, sc::IMAGE])]);
        cut[5] = head(op::DECORATE, 99);
        assert_eq!(vkid_spv_scan(&cut).n, 0);
        // no module at all
        assert_eq!(vkid_spv_scan(&[0x0723_0203, 0, 0, 0]).n, 0);
        assert_eq!(vkid_spv_scan(&module(0, &[])).n, 0);
    }

}

mod dec {
    pub const BINDING: u32 = 33;
    pub const DESCRIPTOR_SET: u32 = 34;
}