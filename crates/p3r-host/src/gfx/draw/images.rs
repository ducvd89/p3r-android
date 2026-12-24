//! Images made before a draw or dispatch, and the block-compressed alias copies it reads (`vka_draw.c`:
//! `make_images`, `make_sampled_images`, `bc_sync_sampled_ids`, `bc_sync_reads`). A dry run records
//! nothing and answers at the first find: it is asked inside a pass, which the real run must end first.

use super::push::{shader, POOL_READS};
use super::table::{Walk, DESC_MAX};
use crate::gfx::bind::{what, Res, NSTAGE};
use crate::gfx::shader::types::Shader;
use crate::gfx::tex::rules::view_of_binding;
use crate::gfx::vk::*;
use crate::gfx::vka::Img;

/// Handles of a table the pool reads made here.
const NTABLE: usize = 512;
/// `DMSH_VK_BF_RW`: the shader writes the binding.
const BF_RW: u32 = 1;

/// What making images asks of the textures.
pub trait Api {
    /// A GPU store into a buffer texture is not done.
    fn tbuf_pending(&mut self) -> bool;
    fn is_buffer(&mut self, tid: i32) -> bool;
    /// `tbuf_img_gpu`: the buffer texture read as an image reads the GPU's copy.
    fn img_gpu(&mut self, tid: i32, dim: u8) -> bool;
    fn img_make(&mut self, tid: i32, dim: u8, dry: bool) -> bool;
    fn pending(&mut self, tid: i32, dim: u8) -> bool;
    fn storage_pending(&mut self, tid: i32) -> bool;
    fn view(&mut self, tid: i32, dim: u8, storage: i32);
    /// `vka_tabpool_ids` of stage `st`: how many of `ids` are written.
    fn table_ids(&mut self, st: usize, s: &Shader, ids: &mut [i32; NTABLE], dim: &mut u8) -> usize;
    fn premake(&mut self, tid: i32, dim: u8, dry: bool) -> bool;
}

fn is_texel(desc: u8) -> bool {
    let d = i32::from(desc);
    d == VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER || d == VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER
}

fn is_image(r: &Res) -> bool {
    (r.what == what::TEX || r.what == what::IMG) && r.tid != 0
}

fn is_sampled(r: &Res) -> bool {
    let d = i32::from(r.desc);
    is_image(r) && (d == VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER || d == VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE)
}

/// `make_images`: images first used by the draw, or remade with storage use. True when there is one.
pub fn make(api: &mut impl Api, walk: &Walk, sh: &[*mut Shader; NSTAGE], dry: bool) -> bool {
    let mut any = false;
    let tbuf_gw = api.tbuf_pending();
    for st in 0..NSTAGE {
        let Some(s) = shader(sh, st) else { continue };
        for r in walk.results(st) {
            if !is_image(r) || is_texel(r.desc) {
                continue;
            }
            let is_buf = api.is_buffer(r.tid);
            if tbuf_gw && is_buf && i32::from(r.desc) != VK_DESCRIPTOR_TYPE_STORAGE_IMAGE && api.img_gpu(r.tid, r.dim) {
                if r.what == what::TEX && api.img_make(r.tid, r.dim, dry) {
                    any = true;
                    if dry {
                        return true;
                    }
                }
            } else if api.pending(r.tid, r.dim) || (r.what == what::IMG && api.storage_pending(r.tid)) {
                any = true;
                if dry {
                    return true;
                }
                api.view(r.tid, r.dim, view_of_binding(r.what == what::IMG, u32::from(r.flags), BF_RW));
            }
        }
        // The first entries of a table of handles the stage reads through the pool are made here too:
        // the pool reads' feedback alone makes a texture a frame after its first read (black that frame).
        if walk.pool[st] & POOL_READS != 0 {
            let mut ids = [0i32; NTABLE];
            let mut dim = 1u8;
            let n = api.table_ids(st, s, &mut ids, &mut dim);
            for &tid in &ids[..n.min(NTABLE)] {
                if api.premake(tid, dim, dry) {
                    any = true;
                    if dry {
                        return true;
                    }
                }
            }
        }
    }
    any
}

/// `make_sampled_images`: before the storage images, so that a pending alias copy is ordered ahead of any
/// write the draw or dispatch is about to issue.
pub fn make_sampled(api: &mut impl Api, walk: &Walk, sh: &[*mut Shader; NSTAGE], dry: bool) -> bool {
    let mut any = false;
    for st in 0..NSTAGE {
        if shader(sh, st).is_none() {
            continue;
        }
        for r in walk.results(st) {
            if !is_sampled(r) || (api.is_buffer(r.tid) && api.img_gpu(r.tid, r.dim)) || !api.pending(r.tid, r.dim) {
                continue;
            }
            any = true;
            if dry {
                return true;
            }
            api.view(r.tid, r.dim, 0);
        }
    }
    any
}

/// `bc_sync_sampled_ids`: the texture IDs the stages sample, in order, into `ids`.
pub fn sampled_ids(walk: &Walk, sh: &[*mut Shader; NSTAGE], ids: &mut Vec<i32>) {
    ids.clear();
    for st in 0..NSTAGE {
        if shader(sh, st).is_none() {
            continue;
        }
        let room = NSTAGE * DESC_MAX - ids.len();
        ids.extend(walk.results(st).iter().filter(|r| is_sampled(r)).map(|r| r.tid).take(room));
    }
}

/// What the alias copies ask of the pass and the texture cache.
pub trait BcApi {
    fn any_pending(&mut self) -> bool;
    /// [`sampled_ids`] of the draw.
    fn sampled_ids(&mut self) -> Vec<i32>;
    /// The ids' memory back, for the next draw.
    fn done(&mut self, ids: Vec<i32>);
    /// Whether a pass is open, its colour targets and how many.
    fn pass_colors(&mut self) -> (bool, [*mut Img; 8], usize);
    fn reads_pending(&mut self, ids: &[i32], keep: &[*mut Img]) -> bool;
    fn rp_end(&mut self);
    fn flush_reads(&mut self, ids: &[i32], at: &str);
}

/// `bc_sync_reads`: pending alias copies the draw or dispatch reads, made before it. While the pass stays
/// open for the draw its own colour targets stay queued until it ends; any other match ends it.
pub fn bc_reads(api: &mut impl BcApi, keep_pass: bool, at: &str) {
    if !api.any_pending() {
        return;
    }
    let ids = api.sampled_ids();
    let (on, cim, nci) = api.pass_colors();
    let keep = if keep_pass && on { nci.min(cim.len()) } else { 0 };
    if api.reads_pending(&ids, &cim[..keep]) {
        if on {
            api.rp_end(); // finish writes to an alias before copying it for this compressed read
        }
        api.flush_reads(&ids, at);
    }
    api.done(ids);
}

#[cfg(test)]
mod tests;
