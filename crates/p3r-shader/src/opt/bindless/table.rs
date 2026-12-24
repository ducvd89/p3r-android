//! `TryTableHandle`: a handle that reaches the access through phis among other values can only name what its `c[2]` words give.

use std::collections::HashSet;

use super::utils::{asg_operation, delete_node};
use super::{
    NVN_TEXTURE_BUFFER_INDEX, Pass, constant, data, is_c2_word, is_pooled, is_sampler_word,
};
use crate::error::Result;
use crate::ir::{Ir, OpId, OperandId};
use crate::types::{Instruction, OperandType, SamplerType, StorageKind};

#[derive(PartialEq, Eq)]
pub(super) enum TableHandle {
    None,
    Set,
    Deferred,
}

type Candidate = (OperandId, Option<OperandId>);

/// The values a phi can take, through the phis it merges (each visited once).
pub(super) fn phi_leaves(ir: &Ir, operand: OperandId) -> Result<Vec<OperandId>> {
    let mut leaves = Vec::new();
    let mut visited = HashSet::new(); // only looked up
    let mut pending = vec![operand];
    while let Some(current) = pending.pop() {
        match ir[current].asg_op.filter(|&op| ir[op].is_phi()) {
            Some(phi) => {
                if visited.insert(phi) {
                    for index in 0..ir[phi].sources_count() {
                        pending.push(ir[phi].src(index)?);
                    }
                }
            }
            None => leaves.push(current),
        }
    }
    Ok(leaves)
}

/// A global load `GlobalToStorage` served is a copy that keeps the load's storage kind.
fn is_loaded(ir: &Ir, leaf: OperandId) -> bool {
    asg_operation(ir, leaf).is_some_and(|op| {
        matches!(ir[op].inst(), Instruction::Load | Instruction::Call)
            || (ir[op].inst() == Instruction::Copy && ir[op].storage_kind != StorageKind::None)
    })
}

/// A `c[2]` word that can name a texture.
fn is_table_word(ir: &Ir, operand: OperandId) -> bool {
    is_c2_word(ir, operand) && !is_sampler_word(ir, operand)
}

fn add_candidate(
    ir: &Ir,
    found: &mut Vec<Candidate>,
    texture: OperandId,
    sampler: Option<OperandId>,
) {
    let value = |id: OperandId| (ir[id].kind(), ir[id].value());
    let known = found
        .iter()
        .any(|&(t, s)| ir[t].value() == ir[texture].value() && s.map(value) == sampler.map(value));
    if !known {
        found.push((texture, sampler));
    }
}

/// Whether a texture of one type can be read as the other (1D and buffer are told apart only by the descriptor).
fn same_shape(a: SamplerType, b: SamplerType) -> bool {
    let of = |t: SamplerType| {
        let t = t & (SamplerType::Mask | SamplerType::Array | SamplerType::Multisample);
        if t == SamplerType::TextureBuffer {
            SamplerType::Texture1D
        } else {
            t
        }
    };
    of(a) == of(b)
}

impl Pass<'_, '_> {
    pub(super) fn try_table_handle(
        &mut self,
        node: OpId,
        defer_several: bool,
    ) -> Result<TableHandle> {
        let handle = self.ir[node].src(0)?;
        if !self.ir[handle]
            .asg_op
            .is_some_and(|op| self.ir[op].is_phi())
            || self.is_bindless_handle_allowed(handle)?
        {
            return Ok(TableHandle::None);
        }

        let Some(mut found) = self.candidates(node, handle)? else {
            return Ok(TableHandle::None);
        };
        let inst = self.ir[node].inst();
        let kind = data(self.ir, node)?.sampler_type;

        if found.len() > 1 {
            if inst.is_image_store() {
                return Ok(TableHandle::None); // one operation per candidate would store into every candidate
            }
            if defer_several {
                return Ok(TableHandle::Deferred);
            }
            found.retain(|&(texture, _)| {
                self.rm
                    .get_texture_types(
                        NVN_TEXTURE_BUFFER_INDEX,
                        self.ir[texture].cbuf_offset(),
                        inst.is_image(),
                    )
                    .into_iter()
                    .all(|t| same_shape(t, kind))
            });
        }

        let Some((&last_candidate, others)) = found.split_last() else {
            return Ok(TableHandle::None);
        };
        let mut matches = Vec::new();
        let mut results = Vec::new();

        for &candidate_pair in others {
            let candidate = self.candidate_handle(node, candidate_pair);
            let mut sources = Vec::new();
            for index in 0..self.ir[node].sources_count() {
                sources.push(if index == 0 {
                    candidate
                } else {
                    self.ir[node].src(index)?
                });
            }
            let dests: Vec<OperandId> = (0..self.ir[node].dests_count())
                .map(|_| self.ir.local())
                .collect();
            let listed: Vec<Option<OperandId>> = dests.iter().map(|&d| Some(d)).collect();
            let tex = data(self.ir, node)?;
            let index = self.ir[node].index;
            let read = self.ir.new_texture_op(
                self.ir[node].inst(),
                tex.sampler_type,
                tex.format,
                tex.flags,
                tex.set,
                tex.binding,
                index,
                &listed,
                &sources,
            );
            self.ir.add_before(node, read);

            if !self.try_convert_bindless(read)? {
                for &dest in &dests {
                    let zero = self.ir.constant(0);
                    let copy = self.ir.new_op(Instruction::Copy, Some(dest), &[zero]);
                    self.ir.add_before(read, copy);
                }
                delete_node(self.ir, read)?;
            }

            let matched = self.ir.local();
            let compare = self.ir.new_op(
                Instruction::CompareEqual,
                Some(matched),
                &[handle, candidate],
            );
            self.ir.add_before(node, compare);
            matches.push(matched);
            results.push(dests);
        }

        let chosen = self.candidate_handle(node, last_candidate);
        self.ir.set_source(node, 0, Some(chosen))?;

        let mut after = node;
        #[allow(clippy::needless_range_loop)] // the index is the destination, as in the C#
        for dest_index in 0..self.ir[node].dests_count() {
            if matches.is_empty() {
                break;
            }
            let dest = self.ir[node].get_dest(dest_index);
            let mut value = self.ir.local();
            self.ir.set_dest(node, dest_index, Some(value))?;
            for index in (0..matches.len()).rev() {
                let selected = if index == 0 {
                    dest
                } else {
                    Some(self.ir.local())
                };
                let select = self.ir.new_op(
                    Instruction::ConditionalSelect,
                    selected,
                    &[matches[index], results[index][dest_index], value],
                );
                after = self.ir.add_after(after, select);
                if let Some(selected) = selected {
                    value = selected;
                }
            }
        }

        let count = found.len();
        self.accessor.log(&if count == 1 {
            "Bindless handle taken from the one c[2] handle among its phi inputs.".to_string()
        } else {
            format!(
                "Bindless handle chosen at run time among {count} c[2] handles of its phi inputs."
            )
        });
        Ok(TableHandle::Set)
    }

    /// The `c[2]` handles among the leaves of the handle's phis; `None` when it is a real bindless access.
    fn candidates(&self, node: OpId, handle: OperandId) -> Result<Option<Vec<Candidate>>> {
        let ir = &*self.ir;
        let is_image = ir[node].inst().is_image();
        let pooled = is_pooled(ir, node)?;
        let mut found = Vec::new();
        for leaf in phi_leaves(ir, handle)? {
            let or = asg_operation(ir, leaf).filter(|&op| ir[op].inst() == Instruction::BitwiseOr);
            if is_table_word(ir, leaf) {
                add_candidate(ir, &mut found, leaf, None);
            } else if let Some(or) = or.filter(|_| !is_image) {
                let textures = phi_leaves(ir, ir[or].src(0)?)?;
                let samplers = phi_leaves(ir, ir[or].src(1)?)?;
                if pooled
                    && (textures.iter().any(|&t| is_loaded(ir, t))
                        || samplers.iter().any(|&s| is_loaded(ir, s)))
                {
                    return Ok(None); // loaded from memory on some path
                }
                for &texture in &textures {
                    for &sampler in &samplers {
                        let (t, s) =
                            if is_sampler_word(ir, texture) && !is_sampler_word(ir, sampler) {
                                (sampler, texture)
                            } else {
                                (texture, sampler)
                            };
                        if is_table_word(ir, t)
                            && (is_c2_word(ir, s)
                                || (ir[s].kind() == OperandType::Constant
                                    && constant(ir, s).is_some_and(|v| (v & 0xfffff) == 0)))
                        {
                            add_candidate(ir, &mut found, t, Some(s));
                        }
                    }
                }
            } else if asg_operation(ir, leaf).is_some_and(|op| ir[op].inst() == Instruction::Load)
                || (pooled && is_loaded(ir, leaf))
            {
                return Ok(None); // a handle from memory or an input
            }
        }
        Ok(Some(found))
    }

    fn candidate_handle(&mut self, node: OpId, candidate: Candidate) -> OperandId {
        match candidate {
            (texture, None) => texture,
            (texture, Some(sampler)) => {
                let combined = self.ir.local();
                let or =
                    self.ir
                        .new_op(Instruction::BitwiseOr, Some(combined), &[texture, sampler]);
                self.ir.add_before(node, or);
                combined
            }
        }
    }
}
