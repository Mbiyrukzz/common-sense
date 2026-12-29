//! Raw memory as programs see it in the VM. Nothing of it is real: an address is only a number, and whatever is not
//! right with one stops the program. No address is used twice, so one that was freed is always noticed.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

use cns_bytecode::{Number, Ty, Whole};

use crate::TrapKind;
use crate::heap::Meter;

type Result<T> = std::result::Result<T, TrapKind>;

/// Where the first one is. No device is there, and no program calculates it by accident.
const FIRST: u64 = 1 << 40;
/// All start at a multiple of this.
const ALIGN: usize = 16;
/// How far around one an address still belongs to it. There is more between them than most mistakes go.
const AROUND: u64 = 1 << 20;
/// What each one costs besides its bytes.
const EACH: usize = 80;

/// What the program has allocated and not freed yet.
pub struct Memory {
    areas: RefCell<Areas>,
    next: Cell<u64>,
    meter: Rc<Meter>,
}

/// By where they start.
type Areas = BTreeMap<u64, Area>;

struct Area {
    bytes: Vec<u8>,
    /// For each of them, whether anybody has written it.
    written: Vec<bool>,
}

/// What the program did wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrongMemory {
    /// Nothing was ever there.
    Nothing { address: u64 },
    /// It was freed.
    Freed,
    /// The first and the last byte that it needs, of how many there are.
    Outside { first: i64, last: i64, size: usize },
    /// Nobody has written what it reads.
    NotWritten,
    /// Not the start of what was allocated.
    NotTheStart { at: i64 },
    /// A number of this many bytes cannot start here.
    NotAligned { address: u64, size: usize },
}

impl WrongMemory {
    pub fn code(&self) -> &'static str {
        match self {
            WrongMemory::Nothing { .. } | WrongMemory::Freed | WrongMemory::Outside { .. } => {
                "R0033"
            }
            WrongMemory::NotWritten => "R0034",
            WrongMemory::NotTheStart { .. } => "R0035",
            WrongMemory::NotAligned { .. } => "R0036",
        }
    }
}

impl fmt::Display for WrongMemory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            WrongMemory::Nothing { address } => write!(
                f,
                "nothing is at the address {address:#x}: in the VM, there is only what `raw.allocate` gave"
            ),
            WrongMemory::Freed => f.write_str("this memory was freed"),
            WrongMemory::Outside { first, last, size } => {
                match first == last {
                    true => write!(f, "this needs byte {first}")?,
                    false => write!(f, "this needs the bytes {first} to {last}")?,
                }
                match size {
                    0 => f.write_str(", but there are none"),
                    1 => f.write_str(", but there is only byte 0"),
                    _ => write!(f, ", but there are only 0 to {}", size - 1),
                }
            }
            WrongMemory::NotWritten => f.write_str("nobody has written anything here yet"),
            WrongMemory::NotTheStart { at } => write!(
                f,
                "only all that `raw.allocate` gave can be freed, and this is byte {at} of it"
            ),
            WrongMemory::NotAligned { address, size } => write!(
                f,
                "a number of {size} bytes starts at a multiple of {size}, which {address:#x} is not"
            ),
        }
    }
}

impl From<WrongMemory> for TrapKind {
    fn from(wrong: WrongMemory) -> Self {
        TrapKind::Memory(wrong)
    }
}

pub fn not_zero(address: i64) -> Result<()> {
    match address {
        0 => Err(TrapKind::NoAddress { is_zero: true }),
        _ => Ok(()),
    }
}

/// The address that is `count` elements after another one, or before it.
pub fn moved(address: i64, count: i64, size: i64) -> Result<i64> {
    let start = address as u64;
    let end = count
        .checked_mul(size)
        .and_then(|far| start.checked_add_signed(far));
    match end {
        Some(0) => Err(TrapKind::NoAddress { is_zero: true }),
        Some(end) => Ok(end as i64),
        None => Err(TrapKind::NoAddress { is_zero: false }),
    }
}

/// The number that a letter stands for. Only bytecode by hand has one that does not fit.
pub fn form(letter: i64, ty: Ty) -> Number {
    let known = u8::try_from(letter).ok().and_then(Number::from_letter);
    known.filter(|form| form.ty() == ty).unwrap_or(match ty {
        Ty::Float => Number::Float,
        _ => Number::Whole(Whole::Int),
    })
}

/// How many bytes these elements have.
fn total(count: i64, size: i64) -> Result<Option<usize>> {
    let known = usize::try_from(count).map_err(|_| TrapKind::NoSuchCount { count })?;
    let size = usize::try_from(size).unwrap_or(0);
    let all = known.checked_mul(size);
    Ok(all.filter(|&all| all <= isize::MAX as usize))
}

impl Memory {
    pub fn new(meter: &Rc<Meter>) -> Self {
        Memory {
            areas: RefCell::default(),
            next: Cell::new(FIRST),
            meter: Rc::clone(meter),
        }
    }

    pub fn allocate(&self, count: i64, size: i64) -> Result<i64> {
        let size = total(count, size)?.ok_or(TrapKind::OutOfMemory)?;
        self.meter.charge(cost(size))?;
        let start = self.next.get();
        let area = Area {
            bytes: vec![0; size],
            written: vec![false; size],
        };
        self.next.set(start + room(&area) + 2 * AROUND);
        self.areas.borrow_mut().insert(start, area);
        Ok(start as i64)
    }

    pub fn free(&self, address: i64) -> Result<()> {
        let address = address as u64;
        let mut areas = self.areas.borrow_mut();
        let (start, _) = self.near(&mut areas, address)?;
        if start != address {
            let at = address.wrapping_sub(start) as i64;
            return Err(WrongMemory::NotTheStart { at }.into());
        }
        if let Some(area) = areas.remove(&start) {
            self.meter.refund(cost(area.bytes.len()));
        }
        Ok(())
    }

    /// Frees what the program has not freed. It can do that at its end.
    pub fn forget(&self) {
        for (_, area) in std::mem::take(&mut *self.areas.borrow_mut()) {
            self.meter.refund(cost(area.bytes.len()));
        }
    }

    /// The area that an address belongs to, or that it is only a little outside of.
    fn near<'a>(&self, areas: &'a mut Areas, address: u64) -> Result<(u64, &'a mut Area)> {
        let before = areas.range(..=address).next_back();
        let before = before.filter(|(start, area)| address - **start < room(area) + AROUND);
        let after = || areas.range(address..).next();
        let after = || after().filter(|(start, _)| **start - address <= AROUND);
        let start = before.or_else(after).map(|(start, _)| *start);
        if let Some(start) = start
            && let Some(area) = areas.get_mut(&start)
        {
            return Ok((start, area));
        }
        let was_there = (FIRST - AROUND..self.next.get() - AROUND).contains(&address);
        Err(match was_there && self.next.get() > FIRST {
            true => WrongMemory::Freed,
            false => WrongMemory::Nothing { address },
        }
        .into())
    }

    /// Hands over some bytes that are all there, and whether each was written.
    fn with<T>(
        &self,
        address: i64,
        size: usize,
        use_them: impl FnOnce(&mut [u8], &mut [bool]) -> Result<T>,
    ) -> Result<T> {
        if size == 0 {
            return use_them(&mut [], &mut []);
        }
        let mut areas = self.areas.borrow_mut();
        let (start, area) = self.near(&mut areas, address as u64)?;
        let first = (address as u64).wrapping_sub(start) as i64;
        let range = usize::try_from(first)
            .ok()
            .and_then(|first| Some(first..first.checked_add(size)?))
            .filter(|range| range.end <= area.bytes.len());
        let Some(range) = range else {
            let last = first.saturating_add(size as i64 - 1);
            let size = area.bytes.len();
            return Err(WrongMemory::Outside { first, last, size }.into());
        };
        use_them(&mut area.bytes[range.clone()], &mut area.written[range])
    }

    /// Reads a number: an Int, or the bits of a Float.
    pub fn load(&self, address: i64, form: Number) -> Result<i64> {
        aligned(address, form)?;
        self.with(address, form.size(), |bytes, written| {
            all_written(written)?;
            Ok(form.of_bytes(bytes))
        })
    }

    pub fn store(&self, address: i64, form: Number, value: i64) -> Result<()> {
        aligned(address, form)?;
        let mut bytes = Vec::with_capacity(8);
        form.to_bytes(value, &mut bytes);
        self.write(address, &bytes)
    }

    pub fn read(&self, address: i64, size: usize) -> Result<Vec<u8>> {
        self.with(address, size, |bytes, written| {
            all_written(written)?;
            Ok(bytes.to_vec())
        })
    }

    pub fn write(&self, address: i64, new: &[u8]) -> Result<()> {
        self.with(address, new.len(), |bytes, written| {
            bytes.copy_from_slice(new);
            written.fill(true);
            Ok(())
        })
    }

    /// Copies elements. What nobody has written is copied as well, and is still not written then.
    pub fn copy(&self, from: i64, to: i64, count: i64, size: i64) -> Result<()> {
        let all = total(count, size)?;
        moved(from, count, size)?;
        moved(to, count, size)?;
        let all = all.ok_or(TrapKind::NoAddress { is_zero: false })?;
        let found = self.with(from, all, |bytes, written| {
            Ok((bytes.to_vec(), written.to_vec()))
        });
        let (new, was_written) = found?;
        self.with(to, all, |bytes, written| {
            bytes.copy_from_slice(&new);
            written.copy_from_slice(&was_written);
            Ok(())
        })
    }

    /// Repeats the first element until there are `count` of them.
    pub fn repeat(&self, to: i64, count: i64, size: i64) -> Result<()> {
        let all = total(count, size)?;
        moved(to, count, size)?;
        let all = all.ok_or(TrapKind::NoAddress { is_zero: false })?;
        let size = usize::try_from(size).unwrap_or(0);
        self.with(to, all, |bytes, written| {
            for at in size..bytes.len() {
                bytes[at] = bytes[at - size];
                written[at] = written[at - size];
            }
            Ok(())
        })
    }
}

/// How far it is to where the next one could start.
fn room(area: &Area) -> u64 {
    area.bytes.len().next_multiple_of(ALIGN) as u64
}

fn cost(size: usize) -> usize {
    size.saturating_mul(2).saturating_add(EACH)
}

fn aligned(address: i64, form: Number) -> Result<()> {
    let (address, size) = (address as u64, form.size());
    match address.is_multiple_of(size as u64) {
        true => Ok(()),
        false => Err(WrongMemory::NotAligned { address, size }.into()),
    }
}

fn all_written(written: &[bool]) -> Result<()> {
    match written.iter().all(|is| *is) {
        true => Ok(()),
        false => Err(WrongMemory::NotWritten.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BYTE: Number = Number::Whole(Whole::UInt8);
    const SHORT: Number = Number::Whole(Whole::Int16);

    fn wrong<T: fmt::Debug>(result: Result<T>) -> String {
        let kind = result.unwrap_err();
        format!("{} {kind}", kind.code())
    }

    #[test]
    fn numbers_come_back() {
        let meter = Meter::new(10_000);
        let memory = Memory::new(&meter);
        let start = memory.allocate(4, 2).unwrap();
        memory.store(start + 2, SHORT, -2).unwrap();
        assert_eq!(memory.load(start + 2, SHORT).unwrap(), -2);
        assert_eq!(memory.load(start + 3, BYTE).unwrap(), 255);
        memory.copy(start + 2, start + 4, 1, 2).unwrap();
        assert_eq!(memory.read(start + 4, 2).unwrap(), [254, 255]);
        memory.store(start, SHORT, 7).unwrap();
        memory.repeat(start, 4, 2).unwrap();
        assert_eq!(memory.read(start, 8).unwrap(), [7, 0, 7, 0, 7, 0, 7, 0]);
        memory.write(start + 1, &[1, 2, 3]).unwrap();
        // They overlap.
        memory.copy(start, start + 1, 7, 1).unwrap();
        assert_eq!(memory.read(start, 8).unwrap(), [7, 7, 1, 2, 3, 7, 0, 7]);
        memory.free(start).unwrap();
        assert_eq!(meter.used(), 0);
    }

    #[test]
    fn mistakes_are_found() {
        let memory = Memory::new(&Meter::new(100_000));
        let nothing = "R0033 nothing is at the address 0xb8000: in the VM, there is only what `raw.allocate` gave";
        assert_eq!(wrong(memory.load(0xb8000, BYTE)), nothing);
        assert_eq!(wrong(memory.load(FIRST as i64, BYTE))[..13], nothing[..13]);
        let (first, second) = (memory.allocate(6, 1), memory.allocate(16, 1));
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_eq!(
            wrong(memory.load(first, BYTE)),
            "R0034 nobody has written anything here yet"
        );
        assert_eq!(
            wrong(memory.store(first + 6, SHORT, 1)),
            "R0033 this needs the bytes 6 to 7, but there are only 0 to 5"
        );
        assert_eq!(
            wrong(memory.write(second - 1, &[1])),
            "R0033 this needs byte -1, but there are only 0 to 15"
        );
        assert_eq!(
            wrong(memory.store(first + 1, SHORT, 1)),
            "R0036 a number of 2 bytes starts at a multiple of 2, which 0x10000000001 is not"
        );
        assert_eq!(
            wrong(memory.free(first + 4)),
            "R0035 only all that `raw.allocate` gave can be freed, and this is byte 4 of it"
        );
        // Nothing is needed, so nothing has to be there.
        memory.copy(5, 7, 0, 8).unwrap();
        memory.repeat(5, 0, 8).unwrap();
        memory.write(5, &[]).unwrap();
        for result in [
            memory.copy(first, second, -1, 4),
            memory.repeat(first, -1, 4),
            memory.allocate(-1, 4).map(|_| ()),
        ] {
            assert_eq!(wrong(result), "R0020 there cannot be -1 elements");
        }
        assert_eq!(
            wrong(memory.copy(first, second, i64::MAX, 4)),
            "R0032 there is no address this far away"
        );
        assert_eq!(
            wrong(memory.allocate(i64::MAX, 4)),
            "R0010 the program needs more memory than it may use"
        );
        // What nobody has written can be copied, and is still not written then.
        memory.store(first, BYTE, 1).unwrap();
        memory.copy(first, second, 2, 1).unwrap();
        assert_eq!(memory.load(second, BYTE).unwrap(), 1);
        assert_eq!(wrong(memory.load(second + 1, BYTE))[..5], *"R0034");
        memory.free(first).unwrap();
        for result in [memory.free(first), memory.store(first + 4, BYTE, 1)] {
            assert_eq!(wrong(result), "R0033 this memory was freed");
        }
        assert_eq!(memory.load(second, BYTE).unwrap(), 1);
    }

    #[test]
    fn no_address_is_zero() {
        assert_eq!(moved(16, 2, 8).unwrap(), 32);
        assert_eq!(moved(16, -1, 8).unwrap(), 8);
        assert_eq!(moved(-16, 1, 8).unwrap(), -8);
        assert_eq!(moved(8, i64::MAX, 1).unwrap(), i64::MIN + 7);
        let zero =
            "R0032 a Pointer always refers to something, and the address 0 stands for nothing";
        assert_eq!(wrong(moved(16, -2, 8)), zero);
        assert_eq!(wrong(not_zero(0)), zero);
        for (from, by, size) in [(16, -3, 8), (-16, 2, 8), (8, i64::MAX, 2), (8, i64::MIN, 1)] {
            assert_eq!(
                wrong(moved(from, by, size)),
                "R0032 there is no address this far away"
            );
        }
    }
}
