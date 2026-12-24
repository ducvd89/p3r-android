//! Which group a record id belongs to, and the text of the encoder's pace line (`vka_enc.c`).
//!
//! The encoder thread counts every call by id and times one call in 16; the pace line folds those into
//! twelve groups and prints each group's mean time and its count per frame.

use super::calls::{self, id};

/// The groups, in the order the line prints them.
pub const PUSH: usize = 0;
pub const DRAW: usize = 1;
pub const PIPE: usize = 2;
pub const VTX: usize = 3;
pub const SETS: usize = 4;
pub const STATE: usize = 5;
pub const PASS: usize = 6;
pub const BAR: usize = 7;
pub const COPY: usize = 8;
pub const DISP: usize = 9;
pub const QRY: usize = 10;
pub const OWN: usize = 11;
/// How many groups there are.
pub const N: usize = 12;

/// The groups' names, in the order of their numbers.
pub const NAMES: [&str; N] = [
    "push descriptors",
    "draws",
    "pipelines",
    "vertex/index buffers",
    "sets+constants",
    "dynamic state",
    "passes",
    "barriers",
    "copies/clears",
    "dispatches",
    "queries",
    "part submits",
];

/// The group of one record id. An id that is none of the calls above is dynamic state, as in the C.
pub fn group(rec: u32) -> usize {
    if rec == id::vkCmdPushDescriptorSetKHR {
        PUSH
    } else if rec == id::vkCmdDraw
        || rec == id::vkCmdDrawIndexed
        || rec == id::vkCmdDrawIndirect
        || rec == id::vkCmdDrawIndexedIndirect
        || rec == id::vkCmdDrawIndirectCount
        || rec == id::vkCmdDrawIndexedIndirectCount
    {
        DRAW
    } else if rec == id::vkCmdBindPipeline {
        PIPE
    } else if rec == id::vkCmdBindVertexBuffers2 || rec == id::vkCmdBindIndexBuffer || rec == id::vkCmdBindIndexBuffer2KHR || rec == id::vkCmdSetVertexInputEXT {
        VTX
    } else if rec == id::vkCmdBindDescriptorSets || rec == id::vkCmdPushConstants {
        SETS
    } else if rec == id::vkCmdBeginRendering
        || rec == id::vkCmdEndRendering
        || rec == id::vkCmdBeginRenderPass
        || rec == id::vkCmdEndRenderPass
        || rec == id::vkCmdClearAttachments
    {
        PASS
    } else if rec == id::vkCmdPipelineBarrier {
        BAR
    } else if rec == id::vkCmdDispatch || rec == id::vkCmdDispatchBase || rec == id::vkCmdDispatchIndirect {
        DISP
    } else if rec == id::vkCmdBeginQuery || rec == id::vkCmdEndQuery {
        QRY
    } else if rec == calls::CALL {
        OWN
    } else if rec >= id::vkCmdCopyBuffer && rec <= id::vkCmdClearDepthStencilImage {
        COPY
    } else {
        STATE
    }
}

/// The line: every group that has a count, `", "` between them, its mean time in milliseconds and its
/// count per frame. Empty when no group has a count.
pub fn line(ms: &[f64; N], cnt: &[f64; N], frames: f64) -> String {
    let mut s = String::new();
    for (g, name) in NAMES.iter().enumerate() {
        if cnt[g] == 0.0 {
            continue;
        }
        if !s.is_empty() {
            s.push_str(", ");
        }
        s.push_str(name);
        s.push_str(&format!(" {:.2} ({:.0})", ms[g] / frames, cnt[g] / frames));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_id_is_in_one_group() {
        for i in 0..calls::N {
            assert!(group(i as u32) < N, "id {i}");
        }
        assert_eq!(group(calls::CALL), OWN);
        assert_eq!(group(id::vkCmdPushDescriptorSetKHR), PUSH);
        assert_eq!(group(id::vkCmdDraw), DRAW);
        assert_eq!(group(id::vkCmdDrawIndexedIndirectCount), DRAW);
        assert_eq!(group(id::vkCmdBindPipeline), PIPE);
        assert_eq!(group(id::vkCmdBindVertexBuffers2), VTX);
        assert_eq!(group(id::vkCmdSetVertexInputEXT), VTX);
        assert_eq!(group(id::vkCmdBindDescriptorSets), SETS);
        assert_eq!(group(id::vkCmdPushConstants), SETS);
        assert_eq!(group(id::vkCmdBeginRenderPass), PASS);
        assert_eq!(group(id::vkCmdClearAttachments), PASS);
        assert_eq!(group(id::vkCmdPipelineBarrier), BAR);
        assert_eq!(group(id::vkCmdDispatchBase), DISP);
        assert_eq!(group(id::vkCmdEndQuery), QRY);
        assert_eq!(group(id::vkCmdCopyBuffer), COPY);
        assert_eq!(group(id::vkCmdClearDepthStencilImage), COPY);
        // Everything else, including the wrap record and the states, is dynamic state.
        assert_eq!(group(super::super::ring::WRAP), STATE);
        assert_eq!(group(id::vkCmdSetCullMode), STATE);
        assert_eq!(group(id::vkCmdSetLineWidth), STATE);
        assert_eq!(group(id::vkCmdSetAttachmentFeedbackLoopEnableEXT), STATE);
    }

    #[test]
    fn the_line_is_the_groups_that_have_a_count() {
        let mut ms = [0.0; N];
        let mut cnt = [0.0; N];
        assert_eq!(line(&ms, &cnt, 2.0), "");
        cnt[DRAW] = 8000.0;
        ms[DRAW] = 4.0;
        assert_eq!(line(&ms, &cnt, 2.0), "draws 2.00 (4000)");
        cnt[BAR] = 100.0;
        ms[BAR] = 1.0;
        assert_eq!(line(&ms, &cnt, 2.0), "draws 2.00 (4000), barriers 0.50 (50)");
        // A group with no count is left out even when it has a time.
        ms[PIPE] = 9.0;
        assert_eq!(line(&ms, &cnt, 2.0), "draws 2.00 (4000), barriers 0.50 (50)");
    }
}
