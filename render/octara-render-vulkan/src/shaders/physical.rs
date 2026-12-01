//! Lower the common WGSL chunk-header binding to a physical buffer pointer.
//!
//! WGSL describes the shared descriptor ABI used by portable and authored
//! shaders. The built-in Vulkan programs replace binding 10 with the mapped
//! ring's device address in push constants at byte offset 16.

use spirv::{AddressingModel, Capability, Decoration, MemoryAccess, Op, StorageClass};
use std::collections::{BTreeMap, BTreeSet};

struct Instruction {
    op: u16,
    operands: Vec<u32>,
}

impl Instruction {
    fn new(op: Op, operands: impl Into<Vec<u32>>) -> Self {
        Self { op: op as u16, operands: operands.into() }
    }

    fn is(&self, op: Op) -> bool {
        self.op == op as u16
    }

    fn write(self, words: &mut Vec<u32>) {
        words.push(((self.operands.len() as u32 + 1) << 16) | u32::from(self.op));
        words.extend(self.operands);
    }
}

pub(super) fn lower_chunk_headers(words: Vec<u32>) -> Result<Vec<u32>, &'static str> {
    let mut instructions = Vec::new();
    let mut cursor = 5;
    while cursor < words.len() {
        let code = words[cursor];
        let count = (code >> 16) as usize;
        let end = cursor + count;
        if count == 0 || end > words.len() {
            return Err("invalid SPIR-V instruction length");
        }
        instructions.push(Instruction { op: code as u16, operands: words[cursor + 1..end].to_vec() });
        cursor = end;
    }
    let descriptor = instructions.iter().find(|i| i.is(Op::Decorate) && i.operands.get(1..) == Some(&[Decoration::Binding as u32, 10]));
    let Some(descriptor) = descriptor else { return Ok(words) };
    let chunk_variable = descriptor.operands[0];

    let mut bound = words[3];
    let mut next_id = || {
        let id = bound;
        bound += 1;
        id
    };
    let definition = |op, id| instructions.iter().find(|i| i.is(op) && i.operands.first() == Some(&id));
    let push = instructions
        .iter()
        .find(|i| i.is(Op::Variable) && i.operands[2] == StorageClass::PushConstant as u32)
        .ok_or("chunk shader is missing its Vulkan push constants")?;
    let wrapper_ty = definition(Op::TypePointer, push.operands[0]).ok_or("missing push pointer type")?.operands[2];
    let globals_ty = definition(Op::TypeStruct, wrapper_ty).ok_or("missing push block type")?.operands[1];
    let globals = definition(Op::TypeStruct, globals_ty).ok_or("missing pass globals type")?;
    let address_ty = *globals.operands.get(3).ok_or("missing chunk address at byte 16")?;
    let u32_ty = definition(Op::TypeVector, address_ty).ok_or("chunk address must be vec2u")?.operands[1];
    let block_pointer_ty = instructions
        .iter()
        .find(|i| i.is(Op::Variable) && i.operands[1] == chunk_variable)
        .ok_or("missing chunk header descriptor")?
        .operands[0];
    let push_variable = push.operands[1];
    let pointers: BTreeMap<_, _> = instructions
        .iter()
        .filter(|i| i.is(Op::TypePointer) && i.operands[1] == StorageClass::StorageBuffer as u32)
        .map(|i| (i.operands[0], i.operands[2]))
        .collect();

    let mut extra = Vec::new();
    let u64_ty = next_id();
    extra.push(Instruction::new(Op::TypeInt, [u64_ty, 64, 0]));
    let address_pointer_ty = instructions
        .iter()
        .find(|i| i.is(Op::TypePointer) && i.operands[1..] == [StorageClass::PushConstant as u32, address_ty])
        .map(|i| i.operands[0])
        .unwrap_or_else(|| {
            let id = next_id();
            extra.push(Instruction::new(Op::TypePointer, [id, StorageClass::PushConstant as u32, address_ty]));
            id
        });
    let mut constant = |value| {
        let id = next_id();
        extra.push(Instruction::new(Op::Constant, [u32_ty, id, value]));
        id
    };
    let zero = constant(0);
    let member = constant(2);
    let mut physical_pointers = BTreeMap::new();
    let mut allocate_pointer = |original, extra: &mut Vec<Instruction>, next_id: &mut dyn FnMut() -> u32| {
        let pointee = *pointers.get(&original).ok_or("chunk header pointer is missing its storage type")?;
        Ok(*physical_pointers.entry(pointee).or_insert_with(|| {
            let id = next_id();
            extra.push(Instruction::new(Op::TypePointer, [id, StorageClass::PhysicalStorageBuffer as u32, pointee]));
            id
        }))
    };
    let physical_block_ty = allocate_pointer(block_pointer_ty, &mut extra, &mut next_id)?;
    let function_start = instructions.iter().position(|i| i.is(Op::Function)).ok_or("chunk shader has no code")?;
    let functions = instructions.split_off(function_start);
    let mut lowered = Vec::with_capacity(functions.len());
    let mut derived = BTreeSet::new();
    for mut instruction in functions {
        if instruction.is(Op::AccessChain) || instruction.is(Op::InBoundsAccessChain) {
            let origin = instruction.operands[2];
            if origin == chunk_variable {
                let address_ref = next_id();
                let address_vec = next_id();
                let address_int = next_id();
                let block_ptr = next_id();
                lowered.extend([
                    Instruction::new(Op::AccessChain, [address_pointer_ty, address_ref, push_variable, zero, member]),
                    Instruction::new(Op::Load, [address_ty, address_vec, address_ref]),
                    Instruction::new(Op::Bitcast, [u64_ty, address_int, address_vec]),
                    Instruction::new(Op::ConvertUToPtr, [physical_block_ty, block_ptr, address_int]),
                ]);
                derived.insert(block_ptr);
                instruction.operands[2] = block_ptr;
            }
            if derived.contains(&instruction.operands[2]) {
                instruction.operands[0] = allocate_pointer(instruction.operands[0], &mut extra, &mut next_id)?;
                derived.insert(instruction.operands[1]);
            }
        } else if instruction.is(Op::Load) && derived.contains(&instruction.operands[2]) {
            if instruction.operands.len() != 3 {
                return Err("unexpected memory operands on chunk header load");
            }
            // Every member in the ChunkHeader ABI is at least word-aligned.
            instruction.operands.extend([MemoryAccess::ALIGNED.bits(), 4]);
        }
        lowered.push(instruction);
    }

    instructions.retain(|i| {
        !(i.is(Op::Variable) && i.operands[1] == chunk_variable
            || (i.is(Op::Decorate) || i.is(Op::Name)) && i.operands[0] == chunk_variable)
    });
    let capabilities_end = instructions.iter().position(|i| !i.is(Op::Capability)).unwrap_or(0);
    let extension = b"SPV_KHR_physical_storage_buffer\0"
        .chunks(4)
        .map(|bytes| {
            let mut word = [0; 4];
            word[..bytes.len()].copy_from_slice(bytes);
            u32::from_le_bytes(word)
        })
        .collect::<Vec<_>>();
    instructions.splice(
        capabilities_end..capabilities_end,
        [
            Instruction::new(Op::Capability, [Capability::Int64 as u32]),
            Instruction::new(Op::Capability, [Capability::PhysicalStorageBufferAddresses as u32]),
            Instruction::new(Op::Extension, extension),
        ],
    );
    let memory_model = instructions.iter_mut().find(|i| i.is(Op::MemoryModel)).ok_or("missing SPIR-V memory model")?;
    memory_model.operands[0] = AddressingModel::PhysicalStorageBuffer64 as u32;

    let mut output = words[..5].to_vec();
    output[3] = bound;
    for instruction in instructions.into_iter().chain(extra).chain(lowered) {
        instruction.write(&mut output);
    }
    Ok(output)
}
