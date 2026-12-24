//! The dynamic state and the index buffer the command buffer holds (`DY`, `IB`): a draw sets only what
//! changed. Valid from the first draw of a submission until something binds a pipeline with static state
//! or the submission ends; every graphics pipeline of the draws has the same dynamic states, so binding one
//! keeps them.

use super::vin::Vin;
use crate::gfx::vk::*;

/// The command buffer's calls.
pub trait DynCmd {
    fn bind_pipeline(&mut self, p: VkPipeline);
    fn viewport(&mut self, vp: &VkViewport);
    fn scissor(&mut self, sc: &VkRect2D);
    fn cull_mode(&mut self, v: u32);
    fn front_face(&mut self, v: u32);
    fn topology(&mut self, v: u32);
    fn depth_test(&mut self, v: u32);
    fn depth_write(&mut self, v: u32);
    fn depth_compare(&mut self, v: u32);
    fn depth_bounds_test(&mut self, v: u32);
    fn stencil_test(&mut self, v: u32);
    fn stencil_op(&mut self, face: u32, op: [u32; 4]);
    fn stencil_compare_mask(&mut self, face: u32, v: u32);
    fn stencil_write_mask(&mut self, face: u32, v: u32);
    fn stencil_reference(&mut self, face: u32, v: u32);
    fn depth_bias_enable(&mut self, v: u32);
    fn depth_bias(&mut self, constant: f32, clamp: f32, slope: f32);
    fn rasterizer_discard(&mut self, v: u32);
    fn blend_constants(&mut self, c: &[f32; 4]);
    fn line_width(&mut self, w: f32);
    fn primitive_restart(&mut self, v: u32);
    fn feedback_loop(&mut self, aspects: u32);
    /// Whether the index buffer can be bound with a size.
    fn has_bind_index2(&self) -> bool;
    fn bind_index(&mut self, b: VkBuffer, o: u64, t: VkIndexType);
    fn bind_index2(&mut self, b: VkBuffer, o: u64, size: u64, t: VkIndexType);
}

/// The state as last set. Valid as zero bytes.
pub struct Dy {
    /// False until a draw has set everything: the values below do not count.
    pub valid: bool,
    pub pipe: VkPipeline,
    pub vp: VkViewport,
    pub sc: VkRect2D,
    pub cull: u32,
    pub ff: u32,
    pub topo: u32,
    pub dt: u32,
    pub dw: u32,
    pub dc: u32,
    pub dbt: u32,
    pub stt: u32,
    pub dbe: u32,
    pub rd: u32,
    pub pr: u32,
    pub sop: [u32; 8],
    pub smask: [u32; 6],
    /// The feedback loop's aspects.
    pub fbl: u32,
    pub db: [f32; 3],
    pub bc: [f32; 4],
}

fn vp_bits(v: &VkViewport) -> [u32; 6] {
    [v.x, v.y, v.width, v.height, v.minDepth, v.maxDepth].map(f32::to_bits)
}

fn rect(r: &VkRect2D) -> (i32, i32, u32, u32) {
    (r.offset.x, r.offset.y, r.extent.width, r.extent.height)
}

/// The setters of one draw. `filter` false: every setter calls (`Draw::dyn_filter`).
pub struct Set<'a, C: DynCmd> {
    pub dy: &'a mut Dy,
    pub cmd: &'a mut C,
    pub filter: bool,
}

macro_rules! scalar {
    ($($name:ident: $f:ident;)*) => {$(
        pub fn $name(&mut self, v: u32) {
            if self.all() || self.dy.$f != v {
                self.dy.$f = v;
                self.cmd.$name(v);
            }
        }
    )*};
}

impl<C: DynCmd> Set<'_, C> {
    fn all(&self) -> bool {
        !self.dy.valid || !self.filter
    }

    scalar! {
        cull_mode: cull;
        front_face: ff;
        topology: topo;
        depth_test: dt;
        depth_write: dw;
        depth_compare: dc;
        depth_bounds_test: dbt;
        stencil_test: stt;
        depth_bias_enable: dbe;
        rasterizer_discard: rd;
        primitive_restart: pr;
        feedback_loop: fbl;
    }

    pub fn viewport(&mut self, vp: VkViewport) {
        if self.all() || vp_bits(&self.dy.vp) != vp_bits(&vp) {
            self.dy.vp = vp;
            self.cmd.viewport(&vp);
        }
    }

    pub fn scissor(&mut self, sc: VkRect2D) {
        if self.all() || rect(&self.dy.sc) != rect(&sc) {
            self.dy.sc = sc;
            self.cmd.scissor(&sc);
        }
    }

    /// Front {fail, pass, depth fail, compare}, then back.
    pub fn stencil_op(&mut self, so: [u32; 8]) {
        if self.all() || self.dy.sop != so {
            self.dy.sop = so;
            self.cmd.stencil_op(VK_STENCIL_FACE_FRONT_BIT, [so[0], so[1], so[2], so[3]]);
            self.cmd.stencil_op(VK_STENCIL_FACE_BACK_BIT, [so[4], so[5], so[6], so[7]]);
        }
    }

    /// Compare masks, write masks and references, each front then back.
    pub fn stencil_masks(&mut self, sm: [u32; 6]) {
        if self.all() || self.dy.smask != sm {
            self.dy.smask = sm;
            self.cmd.stencil_compare_mask(VK_STENCIL_FACE_FRONT_BIT, sm[0]);
            self.cmd.stencil_compare_mask(VK_STENCIL_FACE_BACK_BIT, sm[1]);
            self.cmd.stencil_write_mask(VK_STENCIL_FACE_FRONT_BIT, sm[2]);
            self.cmd.stencil_write_mask(VK_STENCIL_FACE_BACK_BIT, sm[3]);
            self.cmd.stencil_reference(VK_STENCIL_FACE_FRONT_BIT, sm[4]);
            self.cmd.stencil_reference(VK_STENCIL_FACE_BACK_BIT, sm[5]);
        }
    }

    /// {constant, clamp, slope}, compared as bits.
    pub fn depth_bias(&mut self, db: [f32; 3]) {
        if self.all() || self.dy.db.map(f32::to_bits) != db.map(f32::to_bits) {
            self.dy.db = db;
            self.cmd.depth_bias(db[0], db[1], db[2]);
        }
    }

    pub fn blend_constants(&mut self, bc: [f32; 4]) {
        if self.all() || self.dy.bc.map(f32::to_bits) != bc.map(f32::to_bits) {
            self.dy.bc = bc;
            self.cmd.blend_constants(&bc);
        }
    }

    /// Once per validity: the width never changes.
    pub fn line_width(&mut self) {
        if !self.dy.valid {
            self.cmd.line_width(1.0);
        }
    }

    /// Every setter of the draw ran.
    pub fn done(self) {
        self.dy.valid = true;
    }
}

impl Dy {
    /// `ds_forget`: Qualcomm's older driver does not carry the depth / stencil state into a new render
    /// pass, so the pass's first draw sets it again (at each pass begin).
    pub fn ds_forget(&mut self) {
        self.dt = u32::MAX;
        self.dw = u32::MAX;
        self.dc = u32::MAX;
        self.dbt = u32::MAX;
        self.stt = u32::MAX;
        self.sop = [u32::MAX; 8];
        self.smask = [u32::MAX; 6];
    }

    /// `fbl_pass_begin`: the feedback loop state is set again at the pass's first draw: Turnip takes a
    /// pass out of tile memory when the state is set inside it.
    pub fn fbl_pass_begin(&mut self) {
        self.fbl = u32::MAX;
    }
}

/// The index buffer as last bound. Valid as zero bytes.
pub struct Ib {
    pub valid: bool,
    b: VkBuffer,
    o: u64,
    size: u64,
    t: VkIndexType,
}

impl Ib {
    /// `ib_bind`: bound again only when it changes.
    pub fn bind(&mut self, cmd: &mut impl DynCmd, b: VkBuffer, o: u64, size: u64, t: VkIndexType) {
        // the legacy bind has no range argument
        let size = if cmd.has_bind_index2() { size } else { VK_WHOLE_SIZE };
        if self.valid && self.b == b && self.o == o && self.size == size && self.t == t {
            return;
        }
        if size == VK_WHOLE_SIZE {
            cmd.bind_index(b, o, t);
        } else {
            cmd.bind_index2(b, o, size, t);
        }
        *self = Ib { valid: true, b, o, size, t };
    }
}

/// What the command buffer holds of the draws' state. Valid as zero bytes.
pub struct Bound {
    pub vin: Vin,
    pub dy: Dy,
    pub ib: Ib,
}

impl Bound {
    /// The setters of one draw.
    pub fn set<'a, C: DynCmd>(&'a mut self, cmd: &'a mut C, filter: bool) -> Set<'a, C> {
        Set { dy: &mut self.dy, cmd, filter }
    }

    /// The draw's pipeline, bound when it is not the one held.
    pub fn bind_pipeline(&mut self, cmd: &mut impl DynCmd, filter: bool, p: VkPipeline) {
        if !self.dy.valid || !filter || self.dy.pipe != p {
            cmd.bind_pipeline(p);
            self.dy.pipe = p;
            self.vin.vb.stale = true;
        }
    }

    /// A pipeline bound whatever is held, after which the vertex state is bound in full. The caller also
    /// forgets the graphics push (target 6).
    pub fn bind_pipeline_anew(&mut self, cmd: &mut impl DynCmd, p: VkPipeline) {
        cmd.bind_pipeline(p);
        self.dy.pipe = p;
        self.vin.vb.valid = false;
    }

    /// `vka_dyn_invalidate`: everything is set again at the next draw. `pushes` forgets the graphics and
    /// compute pushed sets (target 6).
    pub fn invalidate(&mut self, pushes: impl FnOnce()) {
        self.dy.valid = false;
        self.vin.invalidate();
        self.ib.valid = false;
        pushes();
    }
}

/// The calls into a command buffer being recorded.
#[cfg(all(target_os = "android", not(test)))]
pub struct Cmd(pub VkCommandBuffer);

#[cfg(all(target_os = "android", not(test)))]
mod live {
    use super::{Cmd, DynCmd};
    use crate::gfx::vka;
    use crate::gfx::vk::*;

    macro_rules! set {
        ($($name:ident => $call:ident;)*) => {$(
            fn $name(&mut self, v: u32) {
                // SAFETY: the command buffer is being recorded.
                unsafe { vka::$call(self.0, v as _) };
            }
        )*};
    }

    macro_rules! face {
        ($($name:ident => $call:ident;)*) => {$(
            fn $name(&mut self, face: u32, v: u32) {
                // SAFETY: as above.
                unsafe { vka::$call(self.0, face, v) };
            }
        )*};
    }

    impl DynCmd for Cmd {
        set! {
            cull_mode => vkCmdSetCullMode;
            front_face => vkCmdSetFrontFace;
            topology => vkCmdSetPrimitiveTopology;
            depth_test => vkCmdSetDepthTestEnable;
            depth_write => vkCmdSetDepthWriteEnable;
            depth_compare => vkCmdSetDepthCompareOp;
            depth_bounds_test => vkCmdSetDepthBoundsTestEnable;
            stencil_test => vkCmdSetStencilTestEnable;
            depth_bias_enable => vkCmdSetDepthBiasEnable;
            rasterizer_discard => vkCmdSetRasterizerDiscardEnable;
            primitive_restart => vkCmdSetPrimitiveRestartEnable;
            feedback_loop => vkCmdSetAttachmentFeedbackLoopEnableEXT;
        }

        face! {
            stencil_compare_mask => vkCmdSetStencilCompareMask;
            stencil_write_mask => vkCmdSetStencilWriteMask;
            stencil_reference => vkCmdSetStencilReference;
        }

        fn bind_pipeline(&mut self, p: VkPipeline) {
            // SAFETY: as above.
            unsafe { vka::vkCmdBindPipeline(self.0, VK_PIPELINE_BIND_POINT_GRAPHICS, p) };
        }

        fn viewport(&mut self, vp: &VkViewport) {
            // SAFETY: one viewport.
            unsafe { vka::vkCmdSetViewport(self.0, 0, 1, vp) };
        }

        fn scissor(&mut self, sc: &VkRect2D) {
            // SAFETY: one scissor.
            unsafe { vka::vkCmdSetScissor(self.0, 0, 1, sc) };
        }

        fn stencil_op(&mut self, face: u32, op: [u32; 4]) {
            // SAFETY: as above.
            unsafe { vka::vkCmdSetStencilOp(self.0, face, op[0] as _, op[1] as _, op[2] as _, op[3] as _) };
        }

        fn depth_bias(&mut self, constant: f32, clamp: f32, slope: f32) {
            // SAFETY: as above.
            unsafe { vka::vkCmdSetDepthBias(self.0, constant, clamp, slope) };
        }

        fn blend_constants(&mut self, c: &[f32; 4]) {
            // SAFETY: four floats.
            unsafe { vka::vkCmdSetBlendConstants(self.0, c.as_ptr()) };
        }

        fn line_width(&mut self, w: f32) {
            // SAFETY: as above.
            unsafe { vka::vkCmdSetLineWidth(self.0, w) };
        }

        fn has_bind_index2(&self) -> bool {
            // SAFETY: the table is filled when the device is made, before any draw.
            unsafe { (*std::ptr::addr_of!(vka::vk)).vkCmdBindIndexBuffer2KHR.is_some() }
        }

        fn bind_index(&mut self, b: VkBuffer, o: u64, t: VkIndexType) {
            // SAFETY: as above.
            unsafe { vka::vkCmdBindIndexBuffer(self.0, b, o, t) };
        }

        fn bind_index2(&mut self, b: VkBuffer, o: u64, size: u64, t: VkIndexType) {
            // SAFETY: the call is loaded (has_bind_index2).
            unsafe { vka::vkCmdBindIndexBuffer2KHR(self.0, b, o, size, t) };
        }
    }
}

#[cfg(test)]
mod tests;
