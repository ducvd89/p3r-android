//! DecoderAmpere.cs and the parts of Decoder.cs it uses. Blocks are cut at BRA, BRX, EXIT, KILL, RET and CALL; a CALL's target is a
//! function, unless it never returns (then the CALL is a jump).

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use super::{
    AMPERE_INST_SIZE, AmpereOp, Block, BlockId, DecodeError, DecodedFunction, DecodedProgram,
    FunctionType, InstOp, InstProps, fail, has_uniform_guard, opcodes, register_consts, writes_rd,
};
use crate::accessor::Accessor;
use crate::defs::{AttributeUsage, ShaderDefinitions, attribute_consts as consts};
use crate::types::{FeatureFlags};
use crate::types::ShaderStage;

/// What one decoding pass collects.
struct Context<'a, 'j> {
    accessor: &'a Accessor<'j>,
    attribute_usage: AttributeUsage,
    used_features: FeatureFlags,
    clip_distances_written: u8,
    cb1_data_size: i32,
}

impl Context<'_, '_> {
    fn constant_buffer1_read(&mut self, offset: i32) -> u32 {
        self.cb1_data_size = self.cb1_data_size.max(offset.saturating_add(4));
        self.accessor.constant_buffer1_read(offset)
    }
}

/// The target of BRA / CALL: the next instruction plus the signed offset.
pub fn ampere_target(op: InstOp) -> u64 {
    (op.address as i64)
        .wrapping_add(AMPERE_INST_SIZE as i64)
        .wrapping_add(op.ampere().branch_offset()) as u64
}

/// An unconditional BRA, BRX, EXIT, KILL or RET. BRA and EXIT carry a condition predicate (87..90) besides the guard.
pub(super) fn is_unconditional_ampere(op: AmpereOp) -> bool {
    if op.opcode() == opcodes::CALL {
        return false;
    }
    if op.pred() != register_consts::PREDICATE_TRUE_INDEX || op.pred_inv() {
        return false;
    }
    if matches!(op.opcode(), opcodes::BRA | opcodes::EXIT | opcodes::KILL) {
        return op.bits(87, 90) == register_consts::PREDICATE_TRUE_INDEX && !op.bit(90);
    }
    true
}

pub fn decode_ampere(
    definitions: &mut ShaderDefinitions,
    accessor: &Accessor,
    start_address: u64,
) -> Result<DecodedProgram, DecodeError> {
    let mut jumps = HashSet::new();
    loop {
        let program = decode_pass(definitions, accessor, start_address, &jumps)?;
        let mut changed = false;
        for function in program.functions.iter().skip(1) {
            let returns = function
                .blocks
                .iter()
                .any(|b| !b.op_codes.is_empty() && b.last_op().ampere().opcode() == opcodes::RET);
            if !returns {
                changed |= jumps.insert(function.address);
            }
        }
        if !changed {
            return Ok(program);
        }
    }
}

/// One function's blocks while they are found: an arena, the address order, and the C#'s `visited` and work queue.
#[derive(Default)]
struct Blocks {
    arena: Vec<Block>,
    order: Vec<BlockId>,
    visited: HashMap<u64, BlockId>,
    queue: VecDeque<BlockId>,
}

impl Blocks {
    fn get(&mut self, address: u64) -> BlockId {
        if let Some(&id) = self.visited.get(&address) {
            return id;
        }
        let id = BlockId(self.arena.len() as u32);
        self.arena.push(Block::new(address));
        self.queue.push_back(id);
        self.visited.insert(address, id);
        id
    }

    fn edge(&mut self, from: BlockId, to: BlockId, first: bool) {
        let successors = &mut self.arena[from.index()].successors;
        if first {
            successors.insert(0, to);
        } else {
            successors.push(to);
        }
        self.arena[to.index()].predecessors.push(from);
    }

    /// `Decoder.BinarySearch`: the block holding `address`, or the last one looked at.
    fn search(&self, address: u64) -> (bool, usize) {
        let mut index = 0;
        let mut left = 0isize;
        let mut right = self.order.len() as isize - 1;
        while left <= right {
            let middle = left + ((right - left) >> 1);
            let block = &self.arena[self.order[middle as usize].index()];
            index = middle as usize;
            if address >= block.address && address < block.end_address {
                return (true, index);
            }
            if address < block.address {
                right = middle - 1;
            } else {
                left = middle + 1;
            }
        }
        (false, index)
    }

    /// `Block.Split`: the ops from the right block's address on move to it.
    fn split(&mut self, left: BlockId, right: BlockId) -> Result<(), DecodeError> {
        let address = self.arena[right.index()].address;
        let ops = &self.arena[left.index()].op_codes;
        let (mut low, mut high, mut split) = (0isize, ops.len() as isize - 1, 0isize);
        while low <= high {
            split = low + ((high - low) >> 1);
            let at = ops[split as usize].address;
            if address == at {
                break;
            }
            if address < at {
                high = split - 1;
            } else {
                low = split + 1;
            }
        }
        let mut split = split as usize;
        let Some(op) = ops.get(split) else {
            return fail("Can't split at right block address.");
        };
        if op.address < address {
            split += 1;
        }
        if split >= ops.len() {
            return fail("Can't split at right block address.");
        }
        let block = &mut self.arena[left.index()];
        let moved = block.op_codes.split_off(split);
        let end = block.end_address;
        block.end_address = address;
        let successors = std::mem::replace(&mut block.successors, vec![right]);
        // One entry a successor edge: the right half is their predecessor now.
        for &successor in &successors {
            let predecessors = &mut self.arena[successor.index()].predecessors;
            if let Some(i) = predecessors.iter().position(|&p| p == left) {
                predecessors[i] = right;
            }
        }
        let block = &mut self.arena[right.index()];
        block.end_address = end;
        block.successors.extend(successors);
        block.predecessors.push(left);
        block.op_codes.extend(moved);
        Ok(())
    }

    /// The blocks in address order, renumbered to their places.
    fn finish(self) -> Vec<Block> {
        let mut place = vec![BlockId(0); self.arena.len()];
        for (i, id) in self.order.iter().enumerate() {
            place[id.index()] = BlockId(i as u32);
        }
        let mut arena: Vec<Option<Block>> = self.arena.into_iter().map(Some).collect();
        self.order
            .iter()
            .filter_map(|id| arena[id.index()].take())
            .map(|mut block| {
                for id in block.predecessors.iter_mut().chain(&mut block.successors) {
                    *id = place[id.index()];
                }
                block
            })
            .collect()
    }
}

fn decode_pass(
    definitions: &mut ShaderDefinitions,
    accessor: &Accessor,
    start_address: u64,
    jumps: &HashSet<u64>,
) -> Result<DecodedProgram, DecodeError> {
    let mut context = Context {
        accessor,
        attribute_usage: AttributeUsage::default(),
        used_features: FeatureFlags::None,
        clip_distances_written: 0,
        cb1_data_size: 0,
    };
    let mut brx_tables: HashMap<u64, BrxTable> = HashMap::new();
    // The functions found are also the queue: they are decoded in the order they were found.
    let mut addresses = vec![0u64];
    let mut by_address = HashMap::from([(0u64, 0usize)]);
    let mut functions = Vec::new();

    while let Some(&function_address) = addresses.get(functions.len()) {
        let mut blocks = Blocks::default();
        blocks.get(function_address);
        loop {
            while let Some(current) = blocks.queue.pop_front() {
                let address = blocks.arena[current.index()].address;
                let (found, index) = blocks.search(address);
                if found {
                    let holding = blocks.order[index];
                    if blocks.arena[holding.index()].address == address {
                        return fail("Found duplicate block address on the list.");
                    }
                    blocks.split(holding, current)?;
                    blocks.order.insert(index + 1, current);
                    continue;
                }

                let mut limit = u64::MAX;
                if index != blocks.order.len() {
                    let at = |i: usize| blocks.arena[blocks.order[i].index()].address;
                    if at(index) < address && index + 1 < blocks.order.len() {
                        limit = at(index + 1);
                    } else if at(index) > address {
                        limit = at(index);
                    }
                }

                fill_block(
                    definitions,
                    &mut context,
                    &mut blocks.arena[current.index()],
                    limit,
                    start_address,
                )?;

                let block = &blocks.arena[current.index()];
                if !block.op_codes.is_empty() {
                    let end = block.end_address;
                    let last_op = block.last_op();
                    let last = last_op.ampere();
                    let jump_call =
                        last.opcode() == opcodes::CALL && jumps.contains(&ampere_target(last_op));
                    if last.opcode() == opcodes::CALL && !jump_call {
                        let target = ampere_target(last_op);
                        by_address.entry(target).or_insert_with(|| {
                            addresses.push(target);
                            addresses.len() - 1
                        });
                    } else if last.opcode() == opcodes::BRA || jump_call {
                        let successor = blocks.get(ampere_target(last_op));
                        blocks.edge(current, successor, false);
                    }
                    if !is_unconditional_ampere(last)
                        && !(jump_call
                            && last.pred() == register_consts::PREDICATE_TRUE_INDEX
                            && !last.pred_inv())
                    {
                        let successor = blocks.get(end);
                        blocks.edge(current, successor, true);
                    }
                }

                let after = blocks
                    .order
                    .get(index)
                    .is_some_and(|id| blocks.arena[id.index()].address < address);
                blocks.order.insert(index + usize::from(after), current);
            }

            if !find_brx_targets(&mut context, start_address, &mut blocks, &mut brx_tables) {
                break;
            }
        }
        functions.push(DecodedFunction {
            address: function_address,
            kind: FunctionType::User,
            id: -1,
            blocks: blocks.finish(),
        });
    }

    Ok(DecodedProgram {
        functions,
        by_address,
        with_id: Vec::new(),
        attribute_usage: context.attribute_usage,
        used_features: context.used_features,
        clip_distances_written: context.clip_distances_written,
        cb1_data_size: context.cb1_data_size,
    })
}

fn word(bytes: &[u8]) -> u64 {
    let mut w = [0; 8];
    w.copy_from_slice(&bytes[..8]);
    u64::from_le_bytes(w)
}

fn fill_block(
    definitions: &mut ShaderDefinitions,
    context: &mut Context,
    block: &mut Block,
    limit_address: u64,
    start_address: u64,
) -> Result<(), DecodeError> {
    let mut address = block.address;
    loop {
        if address.wrapping_add(AMPERE_INST_SIZE - 1) >= limit_address {
            break;
        }
        let code = context
            .accessor
            .get_code(start_address.wrapping_add(address));
        if code.len() < 16 {
            break;
        }
        let op = InstOp::decode(address, word(code), word(&code[8..]));
        let a = op.ampere();
        let used = &mut context.used_features;
        match a.opcode() {
            opcodes::IPA => set_user_attribute_uses(
                definitions,
                context,
                a.bits(64, 72) << 2,
                1,
                false,
                false,
                false,
            ),
            opcodes::IPA_IDX => {
                set_user_attribute_uses(definitions, context, 0, 1, false, true, false)
            }
            opcodes::ALD | opcodes::AST => {
                let is_store = a.opcode() == opcodes::AST || a.bit(79);
                set_user_attribute_uses(
                    definitions,
                    context,
                    a.bits(40, 50),
                    a.bits(74, 76) + 1,
                    is_store,
                    a.ra() != register_consts::REGISTER_ZERO_INDEX,
                    a.bit(76),
                )
            }
            0x389 | 0x589 | 0x989 | 0xf89 => *used |= FeatureFlags::Shuffle,
            opcodes::LDL | 0x387 | 0x987 => *used |= FeatureFlags::LocalMemory,
            0x984 | 0x388 | 0x988 | 0x98c | 0x38c | 0xf8c => *used |= FeatureFlags::SharedMemory,
            0x986 | 0x386 | 0x98e | 0x9a8 | 0x3a8 | 0x9a9 | 0xb9b | 0x99b | 0x99d | 0x9a0
            | 0x9a2 => *used |= FeatureFlags::Store,
            _ => {}
        }
        block.op_codes.push(op);
        address += AMPERE_INST_SIZE;
        if op.props.has(InstProps::BRA) {
            break;
        }
    }
    block.end_address = address;
    Ok(())
}

/// A BRX's jump table as far as the decoder has read it.
struct BrxTable {
    base: i32,
    entry: i32,
    ended: bool,
    targets: HashSet<u64>,
}

/// BRX Ra, imm goes to the next instruction + Ra + imm, Ra from a jump table in c1. A table is read one new target per pass, so that
/// the next BRX is decoded before this table runs into its table.
fn find_brx_targets(
    context: &mut Context,
    start_address: u64,
    blocks: &mut Blocks,
    tables: &mut HashMap<u64, BrxTable>,
) -> bool {
    let is_brx = |a: AmpereOp| matches!(a.opcode(), opcodes::BRX | opcodes::BRXU);
    let mut new_target = false;
    for &id in &blocks.order {
        let last = blocks.arena[id.index()].last_op();
        let op = last.ampere();
        if is_brx(op) && !tables.contains_key(&last.address) {
            let base = find_brx_table(&blocks.arena, id, op.ra(), op.opcode() == opcodes::BRXU);
            if base >= 0 {
                tables.insert(
                    last.address,
                    BrxTable {
                        base,
                        entry: 0,
                        ended: false,
                        targets: HashSet::new(),
                    },
                );
            }
        }
    }

    let table_bases: BTreeSet<i32> = tables.values().map(|t| t.base).collect();

    for i in 0..blocks.order.len() {
        let id = blocks.order[i];
        let last = blocks.arena[id.index()].last_op();
        let brx = last.ampere();
        if !is_brx(brx) {
            continue;
        }
        let Some(table) = tables.get_mut(&last.address).filter(|t| !t.ended) else {
            continue;
        };
        let next = (last.address as i64)
            .wrapping_add(AMPERE_INST_SIZE as i64)
            .wrapping_add(brx.branch_offset());
        let mut table_end = context.accessor.query_constant_buffer1_size();
        if let Some(&b) = table_bases.iter().find(|&&b| b > table.base) {
            table_end = table_end.min(b);
        }
        while i64::from(table.base) + i64::from(table.entry) * 4 + 4 <= i64::from(table_end) {
            let value = context.constant_buffer1_read(table.base + table.entry * 4) as i32;
            let target = next.wrapping_add(i64::from(value));
            table.entry += 1;
            if target == 0 {
                continue;
            }
            if target < 0
                || target % AMPERE_INST_SIZE as i64 != 0
                || context
                    .accessor
                    .get_code(start_address.wrapping_add(target as u64))
                    .len()
                    < 16
            {
                table.ended = true;
                break;
            }
            if table.targets.insert(target as u64) {
                let to = blocks.get(target as u64);
                blocks.arena[to.index()].predecessors.push(id);
                blocks.arena[id.index()].successors.push(to);
                new_target = true;
                break;
            }
        }
    }
    new_target
}

/// The c1 byte offset of the LDC that last wrote `reg` before this block ends, on every path to it, or -1. BRXU's register is a uniform
/// one, loaded by the uniform LDC (ULDC 0xabb).
fn find_brx_table(arena: &[Block], block: BlockId, reg: i32, uniform: bool) -> i32 {
    let mut visited = HashSet::from([block]);
    let mut pending = vec![block];
    let mut table = -1;
    let load = if uniform { 0xabb } else { opcodes::LDC };
    while let Some(current) = pending.pop() {
        let current = &arena[current.index()];
        let mut written = false;
        for op in current.op_codes.iter().rev() {
            let op = op.ampere();
            if op.opcode() == load && op.rd() == reg {
                let offset = if op.bits(54, 59) == 1 && op.bits(78, 80) == 0 {
                    op.signed_field(38, 54) as i32
                } else {
                    -1
                };
                if offset < 0 || (table >= 0 && table != offset) {
                    return -1;
                }
                table = offset;
                written = true;
                break;
            } else if op.rd() == reg
                && writes_rd(op.opcode())
                && has_uniform_guard(op.opcode()) == uniform
            {
                return -1;
            }
        }
        if !written {
            if current.predecessors.is_empty() {
                return -1;
            }
            for &predecessor in &current.predecessors {
                if visited.insert(predecessor) {
                    pending.push(predecessor);
                }
            }
        }
    }
    table
}

fn set_user_attribute_uses(
    definitions: &mut ShaderDefinitions,
    context: &mut Context,
    offset: i32,
    count: i32,
    is_store: bool,
    indexed: bool,
    per_patch: bool,
) {
    if indexed {
        if is_store {
            context.attribute_usage.set_all_output_user_attributes();
            definitions.enable_output_indexing();
        } else {
            context.attribute_usage.set_all_input_user_attributes();
            definitions.enable_input_indexing();
        }
        return;
    }
    let stage = definitions.stage;
    for element in 0..count {
        let attr = offset + element * 4;
        if per_patch {
            if (consts::USER_ATTRIBUTE_PER_PATCH_BASE..consts::USER_ATTRIBUTE_PER_PATCH_END)
                .contains(&attr)
            {
                let index = (attr - consts::USER_ATTRIBUTE_PER_PATCH_BASE) / 16;
                if is_store {
                    context
                        .attribute_usage
                        .set_output_user_attribute_per_patch(index);
                } else {
                    context
                        .attribute_usage
                        .set_input_user_attribute_per_patch(index);
                }
            }
        } else if (consts::USER_ATTRIBUTE_BASE..consts::USER_ATTRIBUTE_END).contains(&attr) {
            let user = attr - consts::USER_ATTRIBUTE_BASE;
            let index = user / 16;
            if is_store {
                context.attribute_usage.set_output_user_attribute(index);
            } else {
                context
                    .attribute_usage
                    .set_input_user_attribute(index, (user >> 2) & 3);
            }
        }

        if !is_store
            && (attr == consts::FOG_COORD
                || (consts::FRONT_COLOR_DIFFUSE_R..consts::CLIP_DISTANCE0).contains(&attr)
                || (consts::TEX_COORD_BASE..consts::TEX_COORD_END).contains(&attr))
        {
            context.used_features |= FeatureFlags::FixedFuncAttr;
        } else if is_store {
            match attr {
                consts::LAYER if !matches!(stage, ShaderStage::Compute | ShaderStage::Fragment) => {
                    context.used_features |= FeatureFlags::RtLayer;
                }
                consts::VIEWPORT_INDEX if stage != ShaderStage::Fragment => {
                    context.used_features |= FeatureFlags::ViewportIndex;
                }
                consts::CLIP_DISTANCE0..=consts::CLIP_DISTANCE7
                    if attr % 4 == 0 && stage.is_vtg() =>
                {
                    context.clip_distances_written |=
                        (1u32 << ((attr - consts::CLIP_DISTANCE0) / 4)) as u8;
                }
                consts::VIEWPORT_MASK if stage != ShaderStage::Fragment => {
                    context.used_features |= FeatureFlags::ViewportMask;
                }
                _ => {}
            }
        } else {
            match attr {
                consts::POSITION_X | consts::POSITION_Y if stage == ShaderStage::Fragment => {
                    context.used_features |= FeatureFlags::FragCoordXY;
                }
                consts::INSTANCE_ID if stage == ShaderStage::Vertex => {
                    context.used_features |= FeatureFlags::InstanceId;
                }
                _ => {}
            }
        }
    }
}
