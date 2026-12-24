//! `Translation/Ssa.cs`.

use std::collections::{HashMap, VecDeque};

use crate::error::{Error, Result, fail};
use crate::ir::{BlockId, Ir, OpId, OperandId};
use crate::types::{OperandType, Register, RegisterType, register_consts as rc};

const GPRS_AND_PREDS_COUNT: i32 = rc::GPRS_COUNT + rc::PREDS_COUNT;
const UNIFORMS_BASE: i32 = GPRS_AND_PREDS_COUNT + rc::FLAGS_COUNT;
const UNIFORM_PREDS_BASE: i32 = UNIFORMS_BASE + rc::UNIFORMS_COUNT;
const SHADOWS_BASE: i32 = UNIFORM_PREDS_BASE + rc::UNIFORM_PREDS_COUNT;
const TOTAL: usize = rc::TOTAL_COUNT as usize;

/// The definitions a block ends with.
struct DefMap {
    // Only looked up.
    map: HashMap<Register, OperandId>,
    phi_masks: Vec<u64>,
}

impl DefMap {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            phi_masks: vec![0; TOTAL.div_ceil(64)],
        }
    }

    fn add_phi(&mut self, key: usize) -> bool {
        let mask = 1u64 << (key & 63);
        if self.phi_masks[key / 64] & mask != 0 {
            return false;
        }
        self.phi_masks[key / 64] |= mask;
        true
    }

    fn has_phi(&self, key: usize) -> bool {
        self.phi_masks[key / 64] & (1u64 << (key & 63)) != 0
    }
}

struct LocalDefMap {
    map: Vec<Option<OperandId>>,
    uses: Vec<usize>,
}

impl LocalDefMap {
    fn new() -> Self {
        Self {
            map: vec![None; TOTAL],
            uses: Vec::new(),
        }
    }

    fn add(&mut self, key: usize, operand: OperandId) {
        if self.map[key].is_none() {
            self.uses.push(key);
        }
        self.map[key] = Some(operand);
    }

    fn clear(&mut self) {
        for &key in &self.uses {
            self.map[key] = None;
        }
        self.uses.clear();
    }
}

fn key_of(register: Register) -> Result<usize> {
    let base = match register.kind {
        RegisterType::Gpr => 0,
        RegisterType::Predicate => rc::GPRS_COUNT,
        RegisterType::Flag => GPRS_AND_PREDS_COUNT,
        RegisterType::Uniform => UNIFORMS_BASE,
        RegisterType::UniformPredicate => UNIFORM_PREDS_BASE,
        RegisterType::Shadow => SHADOWS_BASE,
    };
    usize::try_from(base + register.index)
        .ok()
        .filter(|&k| k < TOTAL)
        .ok_or_else(|| Error("register out of range".into()))
}

fn register_of_key(key: i32) -> Register {
    let (index, kind) = if key < rc::GPRS_COUNT {
        (key, RegisterType::Gpr)
    } else if key < GPRS_AND_PREDS_COUNT {
        (key - rc::GPRS_COUNT, RegisterType::Predicate)
    } else if key < UNIFORMS_BASE {
        (key - GPRS_AND_PREDS_COUNT, RegisterType::Flag)
    } else if key < UNIFORM_PREDS_BASE {
        (key - UNIFORMS_BASE, RegisterType::Uniform)
    } else if key < SHADOWS_BASE {
        (key - UNIFORM_PREDS_BASE, RegisterType::UniformPredicate)
    } else {
        (key - SHADOWS_BASE, RegisterType::Shadow)
    };
    Register::new(index, kind)
}

fn slot_of(ir: &Ir, block: BlockId, len: usize) -> Result<usize> {
    usize::try_from(ir[block].index)
        .ok()
        .filter(|&i| i < len)
        .ok_or_else(|| Error("block index out of range".into()))
}

fn register_operand(ir: &Ir, operand: Option<OperandId>) -> Option<Register> {
    operand
        .filter(|&o| ir[o].kind() == OperandType::Register)
        .map(|o| ir[o].register())
}

pub fn rename(ir: &mut Ir, blocks: &[BlockId]) -> Result<()> {
    let mut global_defs: Vec<DefMap> = blocks.iter().map(|_| DefMap::new()).collect();
    let mut local_defs = LocalDefMap::new();
    let mut df_phi_blocks = VecDeque::new();

    // First pass: all definitions, and the uses of those of the block itself.
    for &block in blocks {
        let mut node = ir[block].first();
        while let Some(op) = node {
            if !ir[op].is_phi() {
                for index in 0..ir[op].sources_count() {
                    let source = ir[op].get_source(index);
                    let renamed = match register_operand(ir, source) {
                        Some(register) => local_defs.map[key_of(register)?].or(source),
                        None => source,
                    };
                    ir.set_source(op, index, renamed)?;
                }
                for index in 0..ir[op].dests_count() {
                    if let Some(register) = register_operand(ir, ir[op].get_dest(index)) {
                        let local = ir.local();
                        local_defs.add(key_of(register)?, local);
                        ir.set_dest(op, index, Some(local))?;
                    }
                }
            }
            node = ir[op].next();
        }

        let slot = slot_of(ir, block, blocks.len())?;
        for use_index in 0..local_defs.uses.len() {
            let key = local_defs.uses[use_index];
            let Some(local) = local_defs.map[key] else {
                fail!("a definition without an operand");
            };
            let register = register_of_key(key as i32);
            global_defs[slot].map.entry(register).or_insert(local);

            df_phi_blocks.push_back(block);
            while let Some(df_phi_block) = df_phi_blocks.pop_front() {
                let frontiers: Vec<BlockId> = ir[df_phi_block]
                    .dominance_frontiers
                    .iter()
                    .copied()
                    .collect();
                for frontier in frontiers {
                    let slot = slot_of(ir, frontier, blocks.len())?;
                    if global_defs[slot].add_phi(key) {
                        df_phi_blocks.push_back(frontier);
                    }
                }
            }
        }
        local_defs.clear();
    }

    // Second pass: the variables defined in other blocks.
    for (position, &block) in blocks.iter().enumerate() {
        let mut node = ir[block].first();
        while let Some(op) = node {
            if !ir[op].is_phi() {
                for index in 0..ir[op].sources_count() {
                    let source = ir[op].get_source(index);
                    let renamed = match register_operand(ir, source) {
                        Some(register) => {
                            let key = key_of(register)?;
                            match local_defs.map[key] {
                                Some(local) => Some(local),
                                None => {
                                    let found = find_definition_for_curr(
                                        ir,
                                        &mut global_defs,
                                        block,
                                        register,
                                    )?;
                                    local_defs.add(key, found);
                                    Some(found)
                                }
                            }
                        }
                        None => source,
                    };
                    ir.set_source(op, index, renamed)?;
                }
            }
            node = ir[op].next();
        }
        if position + 1 < blocks.len() {
            local_defs.clear();
        }
    }
    Ok(())
}

fn find_definition_for_curr(
    ir: &mut Ir,
    global_defs: &mut [DefMap],
    current: BlockId,
    register: Register,
) -> Result<OperandId> {
    let slot = slot_of(ir, current, global_defs.len())?;
    if global_defs[slot].has_phi(key_of(register)?) {
        return insert_phi(ir, global_defs, current, register);
    }
    let Some(dominator) = ir[current].immediate_dominator else {
        fail!("block without an immediate dominator");
    };
    if current != dominator {
        return Ok(find_definition(ir, global_defs, dominator, register)?.1);
    }
    Ok(ir.undef())
}

/// The block that has the definition, and the definition.
fn find_definition(
    ir: &mut Ir,
    global_defs: &mut [DefMap],
    current: BlockId,
    register: Register,
) -> Result<(BlockId, OperandId)> {
    // `SelfAndImmediateDominators`.
    let mut block = current;
    let mut steps = 0usize;
    loop {
        let Some(dominator) = ir[block].immediate_dominator else {
            fail!("block without an immediate dominator");
        };
        let slot = slot_of(ir, block, global_defs.len())?;
        if let Some(&last_def) = global_defs[slot].map.get(&register) {
            return Ok((block, last_def));
        }
        if global_defs[slot].has_phi(key_of(register)?) {
            return Ok((block, insert_phi(ir, global_defs, block, register)?));
        }
        if block == dominator {
            break;
        }
        block = dominator;
        steps += 1;
        if steps > global_defs.len() {
            fail!("dominator walk does not end");
        }
    }
    Ok((current, ir.undef()))
}

fn insert_phi(
    ir: &mut Ir,
    global_defs: &mut [DefMap],
    block: BlockId,
    register: Register,
) -> Result<OperandId> {
    // The phi is made only now; it defines a new version of the variable looked for.
    let local = ir.local();
    let phi = ir.new_phi(local);
    add_phi(ir, block, phi);

    let slot = slot_of(ir, block, global_defs.len())?;
    global_defs[slot].map.entry(register).or_insert(local);

    for p in 0..ir[block].predecessors.len() {
        let predecessor = ir[block].predecessors[p];
        let (def_block, def) = find_definition(ir, global_defs, predecessor, register)?;
        ir.phi_add_source(phi, def_block, def)?;
    }
    Ok(local)
}

fn add_phi(ir: &mut Ir, block: BlockId, phi: OpId) {
    let mut node = ir[block].first();
    if let Some(mut at) = node {
        while let Some(next) = ir[at].next().filter(|&n| ir[n].is_phi()) {
            at = next;
        }
        node = Some(at);
    }
    match node.filter(|&n| ir[n].is_phi()) {
        Some(node) => {
            ir.add_after(node, phi);
        }
        None => {
            ir.add_first(block, phi);
        }
    }
}
