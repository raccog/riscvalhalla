//! Evaluate the locations in force at this PC, in the selected stack frame.
//! An absent location is common in optimized code. Never substitute a current
//! register for one that could not be unwound.
use gimli::{
    self as g, AttributeValue as Attr, EvaluationResult as Need, Reader as _, UnitOffset, Value,
};
use riscvalhalla::regs::REG_NAMES;

use super::DebugReader;
use super::stack::Frame;
use crate::ram::Reader;

type Unit<'a> = g::UnitRef<'a, DebugReader>;
type Attribute = Attr<DebugReader>;

#[derive(Clone, Copy)]
enum Place {
    Memory(u64),
    Register(usize),
    Constant(u64),
}

pub(super) struct Variable {
    pub name: String,
    pub kind: String,
    pub value: String,
    pub storage: String,
    pub argument: bool,
    pub children: Vec<Variable>,
}

pub(super) struct Scope<'a> {
    pub unit: Unit<'a>,
    pub frame: &'a Frame,
    pub memory: &'a Reader<'a>,
}

fn reference(unit: Unit, attr: Attribute) -> Option<UnitOffset> {
    match attr {
        Attr::UnitRef(offset) => Some(offset),
        Attr::DebugInfoRef(offset) => offset.to_unit_offset(&unit.header),
        _ => None,
    }
}

// Inlined code often has the location in one entry and the name and type
// in the abstract function from which the compiler made it.
fn attribute(unit: Unit, mut at: UnitOffset, key: g::DwAt) -> Option<Attribute> {
    for _ in 0..8 {
        let entry = unit.entry(at).ok()?;
        if let Some(value) = entry.attr_value(key).ok()? {
            return Some(value);
        }
        let origin = entry
            .attr_value(g::DW_AT_abstract_origin)
            .ok()?
            .or_else(|| entry.attr_value(g::DW_AT_specification).ok().flatten())?;
        at = reference(unit, origin)?;
    }
    None
}

fn name(unit: Unit, at: UnitOffset) -> Option<String> {
    let text = unit.attr_string(attribute(unit, at, g::DW_AT_name)?).ok()?;
    Some(text.to_string_lossy().ok()?.into_owned())
}

fn kind(unit: Unit, at: UnitOffset) -> Option<UnitOffset> {
    reference(unit, attribute(unit, at, g::DW_AT_type)?)
}

impl Scope<'_> {
    fn bits(&self, place: Place, size: u64) -> Option<u64> {
        if !(1..=8).contains(&size) {
            return None;
        }
        let bits = match place {
            Place::Memory(address) => self.memory.word(address, size)?,
            Place::Register(i) => self.frame.regs.get(i).copied().flatten()?,
            Place::Constant(bits) => bits,
        };
        Some(bits & (u64::MAX >> (64 - 8 * size)))
    }

    fn evaluate(&self, attr: Attribute, base: Option<u64>) -> Option<Place> {
        let expression = if let Attr::Exprloc(expr) = attr {
            expr
        } else {
            let mut locations = self.unit.attr_locations(attr).ok()??;
            loop {
                let entry = locations.next().ok()??;
                if entry.range.begin <= self.frame.pc && self.frame.pc < entry.range.end {
                    break entry.data;
                }
            }
        };
        let mut eval = expression.evaluation(self.unit.encoding());
        eval.set_max_iterations(256);
        let mut state = eval.evaluate().ok()?;
        loop {
            state = match state {
                Need::Complete => break,
                Need::RequiresFrameBase => eval.resume_with_frame_base(base?),
                Need::RequiresCallFrameCfa => eval.resume_with_call_frame_cfa(self.frame.cfa?),
                Need::RequiresRegister { register, .. } => {
                    eval.resume_with_register(Value::Generic(
                        self.frame
                            .regs
                            .get(register.0 as usize)
                            .copied()
                            .flatten()?,
                    ))
                }
                Need::RequiresMemory {
                    address,
                    size,
                    space: None,
                    ..
                } => eval.resume_with_memory(Value::Generic(
                    self.memory.word(address, u64::from(size))?,
                )),
                Need::RequiresRelocatedAddress(addr) => eval.resume_with_relocated_address(addr),
                Need::RequiresIndexedAddress { index, .. } => {
                    eval.resume_with_indexed_address(self.unit.address(index).ok()?)
                }
                _ => return None,
            }
            .ok()?;
        }
        let pieces = eval.result();
        let [piece] = pieces.as_slice() else {
            return None;
        };
        if piece.bit_offset.unwrap_or(0) != 0 || piece.size_in_bits.is_some() {
            return None;
        }
        match piece.location {
            g::Location::Register { register } => Some(Place::Register(register.0 as usize)),
            g::Location::Address { address } => Some(Place::Memory(address)),
            g::Location::Value { value } => Some(Place::Constant(value.to_u64(u64::MAX).ok()?)),
            _ => None,
        }
    }

    fn frame_base(&self) -> Option<u64> {
        let attr = attribute(self.unit, self.frame.root?, g::DW_AT_frame_base)?;
        match self.evaluate(attr, None)? {
            Place::Memory(address) => Some(address),
            place => self.bits(place, 8),
        }
    }

    pub fn variables(&self) -> Vec<Variable> {
        let mut vars = Vec::new();
        let unit = self.unit;
        let Some(die) = self.frame.die else {
            return vars;
        };
        let Ok(mut cursor) = unit.entries_at_offset(die) else {
            return vars;
        };
        let _ = cursor.next_dfs();
        let base = self.frame_base();
        let mut depth = 0;
        let mut skip = None;
        while let Ok(Some((delta, entry))) = cursor.next_dfs() {
            depth += delta;
            if depth <= 0 || vars.len() == 128 {
                break;
            }
            if skip.is_some_and(|d| depth > d) {
                continue;
            }
            skip = None;
            match entry.tag() {
                g::DW_TAG_lexical_block => {
                    if let Ok(mut ranges) = unit.die_ranges(entry) {
                        let (mut any, mut here) = (false, false);
                        while let Ok(Some(range)) = ranges.next() {
                            any = true;
                            here |= range.begin <= self.frame.pc && self.frame.pc < range.end;
                        }
                        if any && !here {
                            skip = Some(depth);
                        }
                    }
                }
                g::DW_TAG_formal_parameter | g::DW_TAG_variable => {
                    let at = entry.offset();
                    let Some(label) = name(unit, at) else {
                        continue;
                    };
                    let location = attribute(unit, at, g::DW_AT_location);
                    let constant = attribute(unit, at, g::DW_AT_const_value);
                    let place = location
                        .and_then(|attr| self.evaluate(attr, base))
                        .or_else(|| {
                            let value = constant?;
                            Some(Place::Constant(
                                value
                                    .udata_value()
                                    .or_else(|| value.sdata_value().map(|n| n as u64))?,
                            ))
                        });
                    let mut var = self.describe(label, kind(unit, at), place, 2);
                    var.argument = entry.tag() == g::DW_TAG_formal_parameter;
                    vars.push(var);
                }
                // A nested inlined function has a stack frame of its own.
                _ => skip = Some(depth),
            }
        }
        vars
    }

    fn describe(
        &self,
        label_name: String,
        mut ty: Option<UnitOffset>,
        place: Option<Place>,
        depth: usize,
    ) -> Variable {
        let unit = self.unit;
        let mut label = ty.and_then(|t| name(unit, t));
        for _ in 0..8 {
            let Some(at) = ty else { break };
            let Some(entry) = unit.entry(at).ok() else {
                break;
            };
            if !matches!(
                entry.tag(),
                g::DW_TAG_typedef
                    | g::DW_TAG_const_type
                    | g::DW_TAG_volatile_type
                    | g::DW_TAG_restrict_type
            ) {
                break;
            }
            ty = kind(unit, at);
            if label.is_none() {
                label = ty.and_then(|t| name(unit, t));
            }
        }
        let tag = ty
            .and_then(|at| unit.entry(at).ok())
            .map(|entry| entry.tag());
        let pointer = matches!(
            tag,
            Some(
                g::DW_TAG_pointer_type | g::DW_TAG_reference_type | g::DW_TAG_rvalue_reference_type
            )
        );
        let mut size = ty
            .and_then(|at| attribute(unit, at, g::DW_AT_byte_size))
            .and_then(|v| v.udata_value());
        if pointer {
            size = Some(8);
            if label.is_none() {
                let target = ty.and_then(|at| kind(unit, at)).and_then(|t| name(unit, t));
                label = Some(format!("{} *", target.as_deref().unwrap_or("void")));
            }
        }
        let bits = place.and_then(|p| self.bits(p, size?));
        let storage = match place {
            Some(Place::Register(i)) if i < 32 => REG_NAMES[i].to_owned(),
            Some(Place::Register(i)) => format!("f{}", i - 32),
            Some(Place::Memory(addr)) => format!("0x{addr:x}"),
            Some(Place::Constant(_)) => "constant".into(),
            None => String::new(),
        };
        let mut children = Vec::new();
        let aggregate = matches!(
            tag,
            Some(g::DW_TAG_structure_type | g::DW_TAG_union_type | g::DW_TAG_class_type)
        );
        if depth != 0
            && let Some(at) = ty
        {
            if pointer
                && let Some(addr) = bits
                && addr != 0
                && let Some(target) = kind(unit, at)
            {
                children.push(self.describe(
                    format!("*{label_name}"),
                    Some(target),
                    Some(Place::Memory(addr)),
                    depth - 1,
                ));
            } else if aggregate
                && let Some(Place::Memory(address)) = place
                && let Ok(mut cursor) = unit.entries_at_offset(at)
            {
                let _ = cursor.next_dfs();
                let mut level = 0;
                while let Ok(Some((delta, member))) = cursor.next_dfs() {
                    level += delta;
                    if level <= 0 || children.len() == 32 {
                        break;
                    }
                    if level != 1 || member.tag() != g::DW_TAG_member {
                        continue;
                    }
                    let member = member.offset();
                    let Some(field) = name(unit, member) else {
                        continue;
                    };
                    let offset = attribute(unit, member, g::DW_AT_data_member_location)
                        .and_then(|v| v.udata_value())
                        .or_else(|| (tag == Some(g::DW_TAG_union_type)).then_some(0));
                    let addr = offset
                        .filter(|_| attribute(unit, member, g::DW_AT_bit_size).is_none())
                        .and_then(|n| address.checked_add(n))
                        .map(Place::Memory);
                    children.push(self.describe(field, kind(unit, member), addr, depth - 1));
                }
            }
        }
        let encoding = ty.and_then(|at| attribute(unit, at, g::DW_AT_encoding));
        let value = match (place, bits, encoding) {
            (None, _, _) => "optimized out / unavailable".into(),
            // A small wrapper held in one word (e.g. a Rust Cell) can show
            // its actual bits even at the last level of expansion.
            (_, Some(n), _) if aggregate && children.is_empty() => format!("0x{n:x}"),
            (Some(Place::Memory(addr)), _, _) if aggregate && !children.is_empty() => {
                format!("@ 0x{addr:x}")
            }
            (_, None, _) => "unavailable".into(),
            (_, Some(n), _) if pointer || aggregate => format!("0x{n:x}"),
            (_, Some(n), Some(Attr::Encoding(g::DW_ATE_boolean))) => (n != 0).to_string(),
            (_, Some(n), Some(Attr::Encoding(g::DW_ATE_signed | g::DW_ATE_signed_char))) => {
                let shift = 64 - size.unwrap() * 8;
                (((n << shift) as i64) >> shift).to_string()
            }
            (_, Some(n), Some(Attr::Encoding(g::DW_ATE_float))) if size == Some(4) => {
                f32::from_bits(n as u32).to_string()
            }
            (_, Some(n), Some(Attr::Encoding(g::DW_ATE_float))) => f64::from_bits(n).to_string(),
            (_, Some(n), _) => n.to_string(),
        };
        Variable {
            name: label_name,
            kind: label.unwrap_or_default(),
            value,
            storage,
            argument: false,
            children,
        }
    }
}
