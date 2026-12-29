//! Strings, lists, maps, tasks, channels and links: values that live outside the registers.
//!
//! Several registers may share one of these. A shared list or map is copied
//! when it is changed, so a program cannot tell. Values can never contain
//! themselves, so counting references is enough to free them. For channels, which
//! are not copied, verification makes sure of that.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

use cns_bytecode::{ConstIdx, Decimal, Files, Reg, Table, Ty};

use crate::TrapKind;
use crate::channel::Channel;
use crate::databases::Link;
use crate::decimal::compare;
use crate::schedule::TaskId;
use crate::text::Counted;
use crate::word::Word;

type Result<T> = std::result::Result<T, TrapKind>;

/// What a word takes up, and a reference to an object.
pub const SLOT: usize = 8;
/// Roughly what each string, list or map takes up besides its contents.
pub const OBJECT: usize = 64;
/// Roughly what a map takes up per entry to find it, besides its values.
const MAP_ENTRY: usize = 80;

/// Counts the bytes in use by strings, lists, maps and channels.
#[derive(Debug)]
pub struct Meter {
    used: Cell<usize>,
    limit: usize,
}

impl Meter {
    pub fn new(limit: usize) -> Rc<Self> {
        Rc::new(Meter {
            used: Cell::new(0),
            limit,
        })
    }

    /// Fails if there is not enough memory left. Called before allocating.
    pub fn check(&self, bytes: usize) -> Result<()> {
        if self.used.get().saturating_add(bytes) > self.limit {
            return Err(TrapKind::OutOfMemory);
        }
        Ok(())
    }

    pub fn charge(&self, bytes: usize) -> Result<()> {
        self.check(bytes)?;
        self.used.set(self.used.get() + bytes);
        Ok(())
    }

    pub fn used(&self) -> usize {
        self.used.get()
    }

    /// How many bytes can still be used.
    pub fn left(&self) -> usize {
        self.limit.saturating_sub(self.used.get())
    }

    pub fn refund(&self, bytes: usize) {
        self.used.set(self.used.get() - bytes);
    }
}

#[derive(Debug)]
pub enum Object {
    Text(Text),
    Bytes(Blob),
    List(List),
    /// Much larger than the others, which would have to be as large otherwise.
    Map(Box<Map>),
    Task(Box<Handle>),
    Channel(Box<Channel>),
    Link(Link),
}

/// The contents of an object register, or of an object in an element. Nothing
/// if it was never written, or if its collection was moved out.
pub type Slot = Option<Rc<Object>>;

#[cold]
#[inline(never)]
fn wrong_object() -> ! {
    unreachable!("verified bytecode used an object as another type")
}

/// The object in a register that was written.
#[inline(always)]
pub fn object(slot: &Slot) -> &Object {
    match slot {
        Some(object) => object,
        None => wrong_object(),
    }
}

/// Hands over an object. A list or map is moved out, so that its new owner can
/// change it without making a copy.
#[inline(always)]
pub fn give(slot: &mut Slot) -> Slot {
    match object(slot) {
        Object::Text(_) | Object::Bytes(_) => slot.clone(),
        _ => slot.take(),
    }
}

/// Memory that counts for a program, although none of its objects use it.
#[must_use]
pub struct Charge {
    bytes: usize,
    meter: Rc<Meter>,
}

impl Charge {
    pub fn new(bytes: usize, meter: &Rc<Meter>) -> Result<Self> {
        meter.charge(bytes)?;
        let meter = Rc::clone(meter);
        Ok(Charge { bytes, meter })
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.meter.refund(self.bytes);
    }
}

#[derive(Debug)]
pub struct Text {
    text: String,
    /// The number of characters, or `UNKNOWN` until somebody asks.
    len: Cell<usize>,
    meter: Rc<Meter>,
}

const UNKNOWN: usize = usize::MAX;

impl Text {
    pub fn new(text: String, meter: &Rc<Meter>) -> Result<Self> {
        meter.charge(OBJECT + text.len())?;
        Ok(Text {
            text,
            len: Cell::new(UNKNOWN),
            meter: Rc::clone(meter),
        })
    }

    pub fn str(&self) -> &str {
        &self.text
    }

    /// The same with the number of characters.
    pub fn counted(&self) -> Counted<'_> {
        if self.len.get() == UNKNOWN {
            self.len.set(self.text.chars().count());
        }
        Counted {
            text: &self.text,
            len: self.len.get(),
        }
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        self.meter.refund(OBJECT + self.text.len());
    }
}

/// Bytes, which never change either.
#[derive(Debug)]
pub struct Blob {
    bytes: Vec<u8>,
    meter: Rc<Meter>,
}

impl Blob {
    pub fn new(bytes: Vec<u8>, meter: &Rc<Meter>) -> Result<Self> {
        meter.charge(OBJECT + bytes.len())?;
        let meter = Rc::clone(meter);
        Ok(Blob { bytes, meter })
    }
}

impl Drop for Blob {
    fn drop(&mut self) {
        self.meter.refund(OBJECT + self.bytes.len());
    }
}

/// What a program has of a task: the way to its results.
#[derive(Debug)]
pub struct Handle {
    /// Missing if there is no such task, and never was.
    pub task: Option<TaskId>,
    /// There once the task is done, until somebody takes them.
    results: RefCell<Option<Results>>,
    charged: usize,
    meter: Rc<Meter>,
}

/// The values that a task gives.
#[derive(Debug)]
pub struct Results {
    pub words: Vec<Word>,
    pub objects: Vec<Slot>,
}

impl Handle {
    /// `width` is how many values the task will give.
    pub fn new(task: Option<TaskId>, width: Files<usize>, meter: &Rc<Meter>) -> Result<Self> {
        let charged = OBJECT + width.total() * SLOT;
        meter.charge(charged)?;
        Ok(Handle {
            task,
            results: RefCell::new(None),
            charged,
            meter: Rc::clone(meter),
        })
    }

    pub fn give(&self, results: Results) {
        self.results.replace(Some(results));
    }

    pub fn is_done(&self) -> bool {
        self.results.borrow().is_some()
    }

    pub fn take(&self) -> Option<Results> {
        self.results.take()
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.meter.refund(self.charged);
        if let Some(results) = self.take() {
            release(results.objects);
        }
    }
}

/// The registers that hold the values for an element.
pub struct Given<'a> {
    pub words: &'a [Word],
    pub objects: &'a mut [Slot],
    /// Which ones, the words first.
    pub regs: &'a [Reg],
}

/// The values of all elements in a collection, one element after another.
#[derive(Clone, Debug)]
struct Parts {
    words: Vec<Word>,
    objects: Vec<Slot>,
    /// How many of these each element consists of. `MAX_PARTS` at most.
    width: Files<u16>,
}

impl Parts {
    fn new(width: Files<usize>) -> Parts {
        Parts {
            words: Vec::new(),
            objects: Vec::new(),
            width: Files {
                words: width.words as u16,
                objects: width.objects as u16,
            },
        }
    }

    #[inline(always)]
    fn width(&self) -> Files<usize> {
        Files {
            words: self.width.words.into(),
            objects: self.width.objects.into(),
        }
    }

    /// Adds the values for one element.
    fn push(&mut self, given: Given) {
        let (words, objects) = given.regs.split_at(self.width().words);
        self.words
            .extend(words.iter().map(|reg| given.words[reg.w()]));
        let objects = objects.iter().map(|reg| give(&mut given.objects[reg.o()]));
        self.objects.extend(objects);
    }

    /// Replaces the values of an element.
    fn put(&mut self, at: usize, given: Given) {
        let (words, objects) = given.regs.split_at(self.width().words);
        let start = at * self.width().words;
        for (part, reg) in self.words[start..].iter_mut().zip(words) {
            *part = given.words[reg.w()];
        }
        let start = at * self.width().objects;
        for (part, reg) in self.objects[start..].iter_mut().zip(objects) {
            *part = give(&mut given.objects[reg.o()]);
        }
    }

    fn insert(&mut self, at: usize, given: Given) {
        let (words, objects) = given.regs.split_at(self.width().words);
        let start = at * self.width().words;
        let words = words.iter().map(|reg| given.words[reg.w()]);
        self.words.splice(start..start, words);
        let start = at * self.width().objects;
        let objects = objects.iter().map(|reg| give(&mut given.objects[reg.o()]));
        self.objects.splice(start..start, objects);
    }

    fn remove(&mut self, at: usize) {
        let (words, objects) = (self.width().words, self.width().objects);
        self.words.drain(at * words..(at + 1) * words);
        self.objects.drain(at * objects..(at + 1) * objects);
    }

    /// Copies an element of `from`.
    fn extend(&mut self, from: &Parts, at: usize) {
        let (words, objects) = (self.width().words, self.width().objects);
        self.words.extend(&from.words[at * words..][..words]);
        let objects = &from.objects[at * objects..][..objects];
        self.objects.extend_from_slice(objects);
    }

    fn size(&self) -> usize {
        (self.words.len() + self.objects.len()) * SLOT
    }

    /// The same, but with the room for more elements.
    fn reserved(&self) -> usize {
        (self.words.capacity() + self.objects.capacity()) * SLOT
    }
}

#[derive(Debug)]
pub struct List {
    parts: Parts,
    len: usize,
    meter: Rc<Meter>,
}

impl List {
    pub fn new(width: Files<usize>, meter: &Rc<Meter>) -> Result<Self> {
        List::with(Parts::new(width), 0, meter)
    }

    fn with(parts: Parts, len: usize, meter: &Rc<Meter>) -> Result<Self> {
        meter.charge(OBJECT + parts.reserved())?;
        Ok(List {
            parts,
            len,
            meter: Rc::clone(meter),
        })
    }

    /// One that a program starts with. `object` gives those that come before it.
    pub fn constant(
        table: &Table,
        types: &Files<Vec<Ty>>,
        object: impl Fn(&ConstIdx) -> Slot,
        meter: &Rc<Meter>,
    ) -> Result<Self> {
        let (width, len) = (types.count(), table.size as usize);
        meter.check(OBJECT.saturating_add(len.saturating_mul(width.total() * SLOT)))?;
        // If there is only one element, it stands for all.
        let word = |(word, ty): (&i64, &Ty)| Word::constant(*word, *ty);
        let words = table.words.iter().zip(types.words.iter().cycle());
        let words = words.map(word).cycle().take(len * width.words);
        let objects = table.objects.iter().cycle().take(len * width.objects);
        let mut parts = Parts::new(width);
        parts.words.reserve_exact(len * width.words);
        parts.words.extend(words);
        parts.objects.reserve_exact(len * width.objects);
        parts.objects.extend(objects.map(object));
        List::with(parts, len, meter)
    }

    /// One with this many elements that are all the same. Less than 0 are none.
    pub fn filled(
        count: i64,
        width: Files<usize>,
        given: Given,
        meter: &Rc<Meter>,
    ) -> Result<Self> {
        let len = usize::try_from(count).unwrap_or(0);
        meter.check(OBJECT.saturating_add(len.saturating_mul(width.total() * SLOT)))?;
        let mut one = Parts::new(width);
        one.push(given);
        let mut parts = Parts::new(width);
        parts.words = one.words.repeat(len);
        parts.objects.reserve_exact(len * width.objects);
        let objects = one.objects.iter().cycle().take(len * width.objects);
        parts.objects.extend(objects.cloned());
        List::with(parts, len, meter)
    }

    /// Makes room for one more element.
    #[inline(always)]
    fn grow(&mut self) -> Result<()> {
        let width = self.parts.width();
        room(&mut self.parts.words, width.words, &self.meter)?;
        room(&mut self.parts.objects, width.objects, &self.meter)
    }

    pub fn push(&mut self, given: Given) -> Result<()> {
        self.grow()?;
        self.parts.push(given);
        self.len += 1;
        Ok(())
    }

    /// Adds an element that consists of these objects.
    pub fn push_objects<const N: usize>(&mut self, objects: [Slot; N]) -> Result<()> {
        self.push_parts([], objects)
    }

    /// The same with words.
    pub fn push_parts<const W: usize, const O: usize>(
        &mut self,
        words: [Word; W],
        objects: [Slot; O],
    ) -> Result<()> {
        self.grow()?;
        self.parts.words.extend(words);
        self.parts.objects.extend(objects);
        self.len += 1;
        Ok(())
    }

    /// Puts elements in order that are one Int, Float, String or Decimal. The
    /// types are those of the values that make up an element. Only equal Decimals
    /// can be told apart, like 1.0 and 1.00, and those keep their order.
    pub fn sort(&mut self, types: &Files<Vec<Ty>>, unsigned: bool) {
        let Parts { words, objects, .. } = &mut self.parts;
        match types.words[..] {
            [] => objects.sort_unstable_by(|a, b| object(a).str().cmp(object(b).str())),
            [Ty::Float] => words.sort_unstable_by(|a, b| float_order(a.float(), b.float())),
            [_] if unsigned => words.sort_unstable_by_key(|word| word.int() as u64),
            [_] => words.sort_unstable_by_key(|word| word.int()),
            _ => {
                let decimal = |pair: &[Word; 2]| Decimal::from_words(pair.map(Word::int));
                let (pairs, _) = words.as_chunks_mut::<2>();
                pairs.sort_by(|a, b| compare(decimal(a), decimal(b)));
            }
        }
    }

    pub fn insert(&mut self, at: i64, given: Given) -> Result<()> {
        // One past the last element is fine here: that adds it at the end.
        let len = self.len;
        let Some(at) = usize::try_from(at).ok().filter(|&at| at <= len) else {
            return Err(TrapKind::NoSuchPosition { at, len });
        };
        self.grow()?;
        self.parts.insert(at, given);
        self.len += 1;
        Ok(())
    }
}

/// How many elements are from `start` up to `end`, if a List with this many has these positions.
pub fn part_of_list(len: i64, start: i64, end: i64) -> Result<i64> {
    match 0 <= start && start <= end && end <= len {
        true => Ok(end - start),
        false => Err(TrapKind::NoSuchPart { start, end, len }),
    }
}

/// How `sort` puts Floats in order. NaN goes last.
pub fn float_order(a: f64, b: f64) -> Ordering {
    a.is_nan().cmp(&b.is_nan()).then(a.total_cmp(&b))
}

/// Makes room for `more` items, and pays for it.
#[inline(always)]
fn room<T>(items: &mut Vec<T>, more: usize, meter: &Meter) -> Result<()> {
    let needed = items.len() + more;
    let capacity = items.capacity();
    if needed > capacity {
        let wanted = needed.max(capacity * 2).max(4);
        meter.charge((wanted - capacity) * SLOT)?;
        items.reserve_exact(wanted - items.len());
    }
    Ok(())
}

impl Drop for List {
    fn drop(&mut self) {
        // Only `room` changes how much is reserved, and it pays for that.
        self.meter.refund(OBJECT + self.parts.reserved());
        release(std::mem::take(&mut self.parts.objects));
    }
}

/// The key of an entry. A string is compared by its contents.
#[derive(Clone, Debug)]
pub enum Key {
    Word(Word),
    /// A string or bytes.
    Text(Rc<Object>),
    /// The values in a struct, the words first.
    Several(Rc<Vec<Key>>),
}

impl Key {
    pub fn text(&self) -> Option<&str> {
        match self {
            Key::Text(text) => Some(text.str()),
            Key::Word(_) | Key::Several(_) => None,
        }
    }

    fn add_to(&self, parts: &mut Parts) {
        match self {
            Key::Word(word) => parts.words.push(*word),
            Key::Text(text) => parts.objects.push(Some(Rc::clone(text))),
            Key::Several(all) => all.iter().for_each(|key| key.add_to(parts)),
        }
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Key::Word(a), Key::Word(b)) => a == b,
            (Key::Text(a), Key::Text(b)) => a.bytes() == b.bytes(),
            (Key::Several(a), Key::Several(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Key {}

impl std::hash::Hash for Key {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            Key::Word(word) => word.hash(state),
            Key::Text(text) => text.bytes().hash(state),
            Key::Several(all) => all.iter().for_each(|key| key.hash(state)),
        }
    }
}

/// Keeps its entries in the order they were added, so that programs do the same
/// thing every time they run.
#[derive(Debug)]
pub struct Map {
    /// Where to find the entry of each key.
    index: HashMap<Key, usize>,
    /// The key of each entry. A removed entry leaves a gap, with no key.
    keys: Vec<Option<Key>>,
    /// The values of each entry. In a gap, these mean nothing.
    parts: Parts,
    /// How many values a key consists of.
    key_count: usize,
    charged: usize,
    meter: Rc<Meter>,
}

impl Map {
    pub fn new(width: Files<usize>, meter: &Rc<Meter>) -> Result<Self> {
        Map::with_keys(1, width, meter)
    }

    /// A Map whose keys consist of `count` values.
    pub fn with_keys(count: usize, width: Files<usize>, meter: &Rc<Meter>) -> Result<Self> {
        meter.charge(OBJECT)?;
        Ok(Map {
            key_count: count,
            index: HashMap::new(),
            keys: Vec::new(),
            parts: Parts::new(width),
            charged: OBJECT,
            meter: Rc::clone(meter),
        })
    }

    /// How many values a key consists of.
    pub fn key_count(&self) -> usize {
        self.key_count
    }

    pub fn find(&self, key: &Key) -> Option<usize> {
        self.index.get(key).copied()
    }

    fn entry_size(&self) -> usize {
        // Several values are together in memory of their own.
        let key = match self.key_count {
            1 => 0,
            count => OBJECT + count * size_of::<Key>(),
        };
        // Twice the entry itself, as vectors reserve room to grow.
        2 * self.parts.width().total() * SLOT + MAP_ENTRY + key
    }

    pub fn put(&mut self, key: Key, given: Given) -> Result<()> {
        if let Some(at) = self.find(&key) {
            self.parts.put(at, given);
            return Ok(());
        }
        let size = self.entry_size();
        self.meter.charge(size)?;
        self.charged += size;
        self.index.insert(key.clone(), self.keys.len());
        self.keys.push(Some(key));
        self.parts.push(given);
        Ok(())
    }

    fn remove(&mut self, at: usize) {
        if let Some(key) = self.keys[at].take() {
            self.index.remove(&key);
        }
        let width = self.parts.width().objects;
        self.parts.objects[at * width..][..width].fill(None);
        // Closing the gap at once would take long for a large map. Waiting
        // until half of it is gaps keeps the average cost of removing low.
        if self.keys.len() > 2 * self.index.len() + 16 {
            self.close_gaps();
        }
    }

    fn close_gaps(&mut self) {
        let old = std::mem::take(&mut self.keys);
        let mut parts = Parts::new(self.parts.width());
        let freed = (old.len() - self.index.len()) * self.entry_size();
        for (at, key) in old.into_iter().enumerate() {
            let Some(key) = key else {
                continue;
            };
            if let Some(known) = self.index.get_mut(&key) {
                *known = self.keys.len();
            }
            self.keys.push(Some(key));
            parts.extend(&self.parts, at);
        }
        self.parts = parts;
        self.charged -= freed;
        self.meter.refund(freed);
    }

    /// The position and key of each entry.
    fn live(&self) -> impl Iterator<Item = (usize, &Key)> {
        let keys = self.keys.iter().enumerate();
        keys.filter_map(|(at, key)| Some((at, key.as_ref()?)))
    }

    /// Fails if there is no memory for a list with this many slots per entry.
    fn check_list(&self, width: usize) -> Result<()> {
        self.meter.check(self.index.len() * width * SLOT)
    }

    /// `width` is that of a list with keys.
    pub fn keys(&self, width: Files<usize>) -> Result<List> {
        self.check_list(width.total())?;
        let mut parts = Parts::new(width);
        for (_, key) in self.live() {
            key.add_to(&mut parts);
        }
        List::with(parts, self.index.len(), &self.meter)
    }

    pub fn values(&self) -> Result<List> {
        self.check_list(self.parts.width().total())?;
        let mut parts = Parts::new(self.parts.width());
        for (at, _) in self.live() {
            parts.extend(&self.parts, at);
        }
        List::with(parts, self.index.len(), &self.meter)
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        self.meter.refund(self.charged);
        release(std::mem::take(&mut self.parts.objects));
    }
}

/// Frees objects without recursion: lists can be nested deeper than the native
/// stack can go.
pub fn release(mut objects: Vec<Slot>) {
    let nested = |slot: &Slot| {
        !matches!(
            slot.as_deref(),
            Some(Object::Text(_) | Object::Bytes(_)) | None
        )
    };
    if !objects.iter().any(nested) {
        return;
    }
    while let Some(slot) = objects.pop() {
        // What is still in use elsewhere is only counted down. The rest gives
        // up its contents first, so that dropping it does not come back here
        // with anything left to do.
        match slot.and_then(Rc::into_inner) {
            Some(Object::List(mut list)) => objects.append(&mut list.parts.objects),
            Some(Object::Map(mut map)) => objects.append(&mut map.parts.objects),
            Some(Object::Task(task)) => {
                objects.extend(task.take().into_iter().flat_map(|given| given.objects));
            }
            Some(Object::Channel(mut channel)) => objects.extend(channel.take_objects()),
            Some(Object::Text(_) | Object::Bytes(_) | Object::Link(_)) | None => {}
        }
    }
}

impl From<Object> for Slot {
    fn from(object: Object) -> Self {
        Some(Rc::new(object))
    }
}

/// An element of a list or map.
pub struct Element<'a> {
    /// Only if it is in a map.
    pub key: Option<&'a Key>,
    pub words: &'a [Word],
    pub objects: &'a [Slot],
    /// The position after it.
    pub after: usize,
}

/// What the instructions for strings, lists and maps read.
impl Object {
    /// The first element at this position or after it.
    pub fn next(&self, from: usize) -> Option<Element<'_>> {
        let (at, key) = match self {
            Object::List(list) => (from < list.len).then_some((from, None))?,
            Object::Map(map) => {
                let mut keys = map.keys.iter().enumerate().skip(from);
                keys.find_map(|(at, key)| Some((at, Some(key.as_ref()?))))?
            }
            _ => wrong_object(),
        };
        let parts = self.parts();
        let width = parts.width();
        Some(Element {
            key,
            words: &parts.words[at * width.words..][..width.words],
            objects: &parts.objects[at * width.objects..][..width.objects],
            after: at + 1,
        })
    }

    pub fn text(&self) -> &Text {
        match self {
            Object::Text(text) => text,
            _ => wrong_object(),
        }
    }

    pub fn str(&self) -> &str {
        &self.text().text
    }

    /// What is in Bytes, or in a string.
    pub fn bytes(&self) -> &[u8] {
        match self {
            Object::Text(text) => text.text.as_bytes(),
            Object::Bytes(blob) => &blob.bytes,
            _ => wrong_object(),
        }
    }

    /// The objects of all elements.
    pub fn objects(&self) -> &[Slot] {
        &self.parts().objects
    }

    /// The words of all elements.
    pub fn words(&self) -> &[Word] {
        &self.parts().words
    }

    pub fn link(&self) -> &Link {
        match self {
            Object::Link(link) => link,
            _ => wrong_object(),
        }
    }

    pub fn handle(&self) -> &Handle {
        match self {
            Object::Task(handle) => handle,
            _ => wrong_object(),
        }
    }

    pub fn channel(&self) -> &Channel {
        match self {
            Object::Channel(channel) => channel,
            _ => wrong_object(),
        }
    }

    pub fn map(&self) -> &Map {
        match self {
            Object::Map(map) => map,
            _ => wrong_object(),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Object::List(list) => list.len,
            Object::Map(map) => map.index.len(),
            _ => wrong_object(),
        }
    }

    /// How many values each element takes up. For a map that leaves out the key.
    pub fn width(&self) -> Files<usize> {
        self.parts().width()
    }

    /// True if there is an element at this position.
    #[inline(always)]
    pub fn has(&self, at: i64) -> bool {
        match self {
            // Below zero, this becomes larger than any length.
            Object::List(list) => (at as u64) < list.len as u64,
            Object::Map(map) => {
                let at = usize::try_from(at).ok();
                at.and_then(|at| map.keys.get(at))
                    .is_some_and(Option::is_some)
            }
            _ => wrong_object(),
        }
    }

    #[inline(always)]
    fn parts(&self) -> &Parts {
        match self {
            Object::List(list) => &list.parts,
            Object::Map(map) => &map.parts,
            _ => wrong_object(),
        }
    }

    /// Fails unless there is an element at this position.
    #[inline(always)]
    fn check(&self, at: i64) -> Result<usize> {
        match self.has(at) {
            true => Ok(at as usize),
            false => Err(self.no_position(at)),
        }
    }

    #[cold]
    fn no_position(&self, at: i64) -> TrapKind {
        TrapKind::NoSuchPosition {
            at,
            len: self.len(),
        }
    }

    #[inline(always)]
    pub fn word(&self, at: i64, part: u8) -> Result<Word> {
        let at = self.check(at)?;
        let parts = self.parts();
        Ok(parts.words[at * parts.width().words + usize::from(part)])
    }

    #[inline(always)]
    pub fn object(&self, at: i64, part: u8) -> Result<&Slot> {
        let at = self.check(at)?;
        let parts = self.parts();
        Ok(&parts.objects[at * parts.width().objects + usize::from(part)])
    }
}

/// The list or map in a register, for changing it. If it is shared, it is
/// replaced by a copy first.
#[inline(always)]
fn own(slot: &mut Slot) -> Result<&mut Object> {
    let Some(object) = slot else { wrong_object() };
    if Rc::get_mut(object).is_none() {
        *object = Rc::new(copy(object)?);
    }
    Ok(Rc::get_mut(object).expect("nothing else refers to it"))
}

#[cold]
#[inline(never)]
fn copy(object: &Object) -> Result<Object> {
    Ok(match object {
        Object::List(list) => {
            list.meter.check(list.parts.size())?;
            Object::List(List::with(list.parts.clone(), list.len, &list.meter)?)
        }
        Object::Map(map) => {
            map.meter.charge(map.charged)?;
            Object::Map(Box::new(Map {
                index: map.index.clone(),
                keys: map.keys.clone(),
                parts: map.parts.clone(),
                key_count: map.key_count,
                charged: map.charged,
                meter: Rc::clone(&map.meter),
            }))
        }
        Object::Text(_)
        | Object::Bytes(_)
        | Object::Task(_)
        | Object::Channel(_)
        | Object::Link(_) => {
            unreachable!("these are never changed as a copy")
        }
    })
}

pub fn list_mut(slot: &mut Slot) -> Result<&mut List> {
    match own(slot)? {
        Object::List(list) => Ok(list),
        _ => wrong_object(),
    }
}

pub fn map_mut(slot: &mut Slot) -> Result<&mut Map> {
    match own(slot)? {
        Object::Map(map) => Ok(map),
        _ => wrong_object(),
    }
}

/// The parts of a collection for changing the element at a position.
#[inline(always)]
fn parts_mut(slot: &mut Slot, at: i64) -> Result<(&mut Parts, usize)> {
    // Checked first, so that a mistake does not make a copy.
    let at = object(slot).check(at)?;
    let parts = match own(slot)? {
        Object::List(list) => &mut list.parts,
        Object::Map(map) => &mut map.parts,
        _ => wrong_object(),
    };
    Ok((parts, at))
}

#[inline(always)]
pub fn word_mut(slot: &mut Slot, at: i64, part: u8) -> Result<&mut Word> {
    let (parts, at) = parts_mut(slot, at)?;
    let start = at * parts.width().words;
    Ok(&mut parts.words[start + usize::from(part)])
}

#[inline(always)]
pub fn object_mut(slot: &mut Slot, at: i64, part: u8) -> Result<&mut Slot> {
    let (parts, at) = parts_mut(slot, at)?;
    let start = at * parts.width().objects;
    Ok(&mut parts.objects[start + usize::from(part)])
}

pub fn remove(slot: &mut Slot, at: i64) -> Result<()> {
    let at = object(slot).check(at)?;
    match own(slot)? {
        Object::List(list) => {
            list.parts.remove(at);
            list.len -= 1;
        }
        Object::Map(map) => map.remove(at),
        _ => wrong_object(),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORD: Files<usize> = Files {
        words: 1,
        objects: 0,
    };
    const OBJECT: Files<usize> = Files {
        words: 0,
        objects: 1,
    };

    const FIRST_WORD: &[Reg] = &[Reg::word(0)];
    const FIRST_OBJECT: &[Reg] = &[Reg::object(0)];

    fn word(word: impl Into<Word>) -> [Word; 1] {
        [word.into()]
    }

    fn words(words: &[Word]) -> Given<'_> {
        Given {
            words,
            objects: &mut [],
            regs: FIRST_WORD,
        }
    }

    fn objects(objects: &mut [Slot; 1]) -> Given<'_> {
        Given {
            words: &[],
            objects,
            regs: FIRST_OBJECT,
        }
    }

    fn key(n: i64) -> Key {
        Key::Word(n.into())
    }

    fn find(map: &Slot, n: i64) -> Option<usize> {
        object(map).map().find(&key(n))
    }

    #[test]
    fn everything_is_paid_back() {
        let meter = Meter::new(1 << 20);
        {
            let mut a: Slot = Object::List(List::new(OBJECT, &meter).unwrap()).into();
            for i in 0..100 {
                let text = Object::Text(Text::new("x".repeat(i), &meter).unwrap());
                let given = &mut [text.into()];
                list_mut(&mut a).unwrap().push(objects(given)).unwrap();
            }
            let mut b = a.clone();
            remove(&mut b, 5).unwrap();
            assert_eq!((object(&a).len(), object(&b).len()), (100, 99));

            let mut map: Slot = Object::Map(Box::new(Map::new(OBJECT, &meter).unwrap())).into();
            for i in 0..100 {
                let given = &mut [a.clone()];
                let map = map_mut(&mut map).unwrap();
                map.put(key(i), objects(given)).unwrap();
            }
            let shared = map.clone();
            for i in 0..90 {
                let at = find(&map, i).unwrap();
                remove(&mut map, at as i64).unwrap();
            }
            assert_eq!((object(&map).len(), object(&shared).len()), (10, 100));
            assert!(meter.used.get() > 10_000);
        }
        assert_eq!(meter.used.get(), 0);
    }

    #[test]
    fn maps_keep_their_order_when_entries_are_removed() {
        let meter = Meter::new(1 << 20);
        let mut map = Map::new(WORD, &meter).unwrap();
        for i in 0..1_000 {
            map.put(key(i), words(&word(-i))).unwrap();
        }
        for i in (0..1_000).filter(|i| i % 7 != 0) {
            map.remove(map.find(&key(i)).unwrap());
        }
        let numbers = |list: List| -> Vec<i64> {
            assert_eq!(list.len, list.parts.words.len());
            list.parts.words.iter().map(|word| word.int()).collect()
        };
        let expected: Vec<i64> = (0..1_000).step_by(7).collect();
        assert_eq!(numbers(map.keys(WORD).unwrap()), expected);
        let expected: Vec<i64> = expected.iter().map(|n| -n).collect();
        assert_eq!(numbers(map.values().unwrap()), expected);
        assert_eq!(map.find(&key(1)), None);
        let map = Object::Map(Box::new(map));
        for i in (0..1_000).step_by(7) {
            let at = map.map().find(&key(i)).unwrap();
            assert_eq!(map.word(at as i64, 0).unwrap().int(), -i);
        }
    }

    #[test]
    fn keys_can_consist_of_several_values() {
        let meter = Meter::new(1 << 20);
        {
            let text = |text: &str| -> Key {
                let text = Object::Text(Text::new(text.to_string(), &meter).unwrap());
                Key::Text(Rc::new(text))
            };
            let pair = |n: i64, name: &str| Key::Several(Rc::new(vec![key(n), text(name)]));
            let mut map = Map::with_keys(2, WORD, &meter).unwrap();
            for (at, (n, name)) in [(1, "a"), (1, "b"), (2, "a"), (1, "a")].iter().enumerate() {
                let value = word(at as i64);
                map.put(pair(*n, name), words(&value)).unwrap();
            }
            assert_eq!(map.index.len(), 3);
            assert_eq!(map.find(&pair(1, "a")), Some(0));
            assert_eq!(map.find(&pair(2, "b")), None);
            assert_ne!(pair(1, "a"), key(1));
            map.remove(1);
            let width = Files {
                words: 1,
                objects: 1,
            };
            let keys = map.keys(width).unwrap();
            let numbers: Vec<i64> = keys.parts.words.iter().map(|word| word.int()).collect();
            assert_eq!((keys.len, numbers), (2, vec![1, 2]));
            assert_eq!(keys.parts.objects.len(), 2);
        }
        assert_eq!(meter.used.get(), 0);
    }

    #[test]
    fn elements_with_words_and_objects_stay_together() {
        let meter = Meter::new(1 << 20);
        let width = Files {
            words: 2,
            objects: 1,
        };
        let regs = [Reg::word(1), Reg::word(0), Reg::object(0)];
        let mut list: Slot = Object::List(List::new(width, &meter).unwrap()).into();
        let mut map: Slot = Object::Map(Box::new(Map::new(width, &meter).unwrap())).into();
        for i in 0..10_i64 {
            let text = Object::Text(Text::new(i.to_string(), &meter).unwrap());
            let given = |change: &mut dyn FnMut(Given)| {
                change(Given {
                    words: &[(i * 2).into(), i.into()],
                    objects: &mut [text_of(&text, &meter)],
                    regs: &regs,
                });
            };
            // The last one ends up first.
            given(&mut |given| list_mut(&mut list).unwrap().insert(0, given).unwrap());
            given(&mut |given| map_mut(&mut map).unwrap().put(key(i), given).unwrap());
        }
        remove(&mut list, 3).unwrap();
        remove(&mut map, 3).unwrap();
        let values = Object::List(object(&map).map().values().unwrap());
        for (from, expected) in [
            (object(&list), [9, 8, 7, 5, 4, 3, 2, 1, 0]),
            (&values, [0, 1, 2, 4, 5, 6, 7, 8, 9]),
        ] {
            assert_eq!(from.len(), 9);
            assert!(!from.has(9) && !from.has(-1));
            for (at, n) in (0..).zip(expected) {
                assert_eq!(from.word(at, 0).unwrap().int(), n);
                assert_eq!(from.word(at, 1).unwrap().int(), n * 2);
                let text = object(from.object(at, 0).unwrap());
                assert_eq!(text.str(), n.to_string());
            }
        }
        assert!(!object(&map).has(3) && object(&map).has(9));
    }

    fn text_of(text: &Object, meter: &Rc<Meter>) -> Slot {
        Object::Text(Text::new(text.str().to_string(), meter).unwrap()).into()
    }

    /// Each string takes up as much as the largest of these.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn objects_stay_small() {
        assert!(size_of::<Object>() <= 72);
    }

    #[test]
    fn deep_nesting_is_freed_without_recursion() {
        let meter = Meter::new(usize::MAX);
        let mut value: Slot = Object::List(List::new(OBJECT, &meter).unwrap()).into();
        for i in 0..1_000_000 {
            let given = &mut [value];
            value = if i % 2 == 0 {
                let mut list = List::new(OBJECT, &meter).unwrap();
                list.push(objects(given)).unwrap();
                Object::List(list).into()
            } else {
                let mut map = Map::new(OBJECT, &meter).unwrap();
                map.put(key(0), objects(given)).unwrap();
                Object::Map(Box::new(map)).into()
            };
        }
        drop(value);
        assert_eq!(meter.used.get(), 0);
    }

    #[test]
    fn the_limit_holds() {
        let meter = Meter::new(1_000);
        let mut list = List::new(WORD, &meter).unwrap();
        let error = loop {
            if let Err(error) = list.push(words(&word(1))) {
                break error;
            }
        };
        assert!(matches!(error, TrapKind::OutOfMemory));
        assert!(list.len >= 32);
        assert!(Text::new("x".repeat(1_000), &meter).is_err());
    }
}
