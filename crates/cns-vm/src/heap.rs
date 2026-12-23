//! Strings, lists and maps: values that live outside the registers.
//!
//! Several registers may share one of these. A shared list or map is copied
//! when it is changed, so a program cannot tell. Values can never contain
//! themselves, so counting references is enough to free them.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::TrapKind;
use crate::value::{Value, wrong_type};

type Result<T> = std::result::Result<T, TrapKind>;

const VALUE: usize = size_of::<Value>();
/// Roughly what each string, list or map takes up besides its contents.
const OBJECT: usize = 64;
/// Roughly what the index of a map takes up per entry.
const INDEX_ENTRY: usize = 48;

/// Counts the bytes in use by strings, lists and maps.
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
    fn check(&self, bytes: usize) -> Result<()> {
        if self.used.get().saturating_add(bytes) > self.limit {
            return Err(TrapKind::OutOfMemory);
        }
        Ok(())
    }

    fn charge(&self, bytes: usize) -> Result<()> {
        self.check(bytes)?;
        self.used.set(self.used.get() + bytes);
        Ok(())
    }

    fn refund(&self, bytes: usize) {
        self.used.set(self.used.get() - bytes);
    }
}

#[derive(Debug)]
pub enum Object {
    Text(Text),
    List(List),
    Map(Map),
}

impl Object {
    pub fn is_collection(&self) -> bool {
        !matches!(self, Object::Text(_))
    }
}

#[derive(Debug)]
pub struct Text {
    text: String,
    meter: Rc<Meter>,
}

impl Text {
    pub fn new(text: String, meter: &Rc<Meter>) -> Result<Self> {
        meter.charge(OBJECT + text.len())?;
        Ok(Text {
            text,
            meter: Rc::clone(meter),
        })
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        self.meter.refund(OBJECT + self.text.len());
    }
}

#[derive(Debug)]
pub struct List {
    /// The elements one after another, each taking up `width` values.
    items: Vec<Value>,
    width: usize,
    charged: usize,
    meter: Rc<Meter>,
}

impl List {
    pub fn new(width: usize, items: Vec<Value>, meter: &Rc<Meter>) -> Result<Self> {
        let charged = OBJECT + items.capacity() * VALUE;
        meter.charge(charged)?;
        Ok(List {
            items,
            width,
            charged,
            meter: Rc::clone(meter),
        })
    }

    pub fn len(&self) -> usize {
        self.items.len() / self.width
    }

    /// Where a part of an element is, if there is such an element.
    #[inline(always)]
    fn index(&self, at: i64, part: usize) -> Option<usize> {
        let start = usize::try_from(at).ok()?.checked_mul(self.width)?;
        // `part` is below the width, so if the start exists, this does too.
        (start < self.items.len()).then_some(start + part)
    }

    /// Makes room for one more element.
    fn grow(&mut self) -> Result<()> {
        let needed = self.items.len() + self.width;
        let capacity = self.items.capacity();
        if needed > capacity {
            let wanted = needed.max(capacity * 2).max(4);
            let extra = (wanted - capacity) * VALUE;
            self.meter.charge(extra)?;
            self.charged += extra;
            self.items.reserve_exact(wanted - self.items.len());
        }
        Ok(())
    }

    pub fn push(&mut self, values: impl Iterator<Item = Value>) -> Result<()> {
        self.grow()?;
        self.items.extend(values);
        Ok(())
    }

    pub fn insert(&mut self, at: i64, values: impl Iterator<Item = Value>) -> Result<()> {
        // One past the last element is fine here: that adds it at the end.
        let len = self.len();
        let Some(at) = usize::try_from(at).ok().filter(|&at| at <= len) else {
            return Err(TrapKind::NoSuchPosition { at, len });
        };
        self.grow()?;
        let start = at * self.width;
        self.items.splice(start..start, values);
        Ok(())
    }
}

impl Drop for List {
    fn drop(&mut self) {
        self.meter.refund(self.charged);
        release(std::mem::take(&mut self.items));
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Int(i64),
    Bool(bool),
    Text(TextKey),
}

/// A string, compared by its contents.
#[derive(Clone, Debug)]
struct TextKey(Value);

impl PartialEq for TextKey {
    fn eq(&self, other: &Self) -> bool {
        self.0.str() == other.0.str()
    }
}

impl Eq for TextKey {}

impl std::hash::Hash for TextKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.str().hash(state);
    }
}

impl Key {
    fn new(value: &Value) -> Key {
        match value {
            Value::Int(n) => Key::Int(*n),
            Value::Bool(b) => Key::Bool(*b),
            text => Key::Text(TextKey(text.clone())),
        }
    }
}

/// Keeps its entries in the order they were added, so that programs do the same
/// thing every time they run.
#[derive(Debug)]
pub struct Map {
    /// Where to find the entry of each key.
    index: HashMap<Key, usize>,
    /// The entries one after another: the key, then `width` values. In the
    /// place of a removed entry, everything is `Empty`.
    entries: Vec<Value>,
    width: usize,
    charged: usize,
    meter: Rc<Meter>,
}

impl Map {
    pub fn new(width: usize, meter: &Rc<Meter>) -> Result<Self> {
        meter.charge(OBJECT)?;
        Ok(Map {
            index: HashMap::new(),
            entries: Vec::new(),
            width,
            charged: OBJECT,
            meter: Rc::clone(meter),
        })
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// How many values each entry takes up.
    fn stride(&self) -> usize {
        1 + self.width
    }

    pub fn find(&self, key: &Value) -> Option<usize> {
        self.index.get(&Key::new(key)).copied()
    }

    fn index(&self, at: i64, part: usize) -> Option<usize> {
        let start = usize::try_from(at).ok()?.checked_mul(self.stride())?;
        let key = self.entries.get(start)?;
        (!matches!(key, Value::Empty)).then_some(start + 1 + part)
    }

    fn entry_size(&self) -> usize {
        // Twice the entry itself, as vectors reserve room to grow.
        2 * self.stride() * VALUE + INDEX_ENTRY
    }

    pub fn put(&mut self, key: &Value, values: impl Iterator<Item = Value>) -> Result<()> {
        if let Some(at) = self.find(key) {
            let start = at * self.stride() + 1;
            for (slot, value) in self.entries[start..].iter_mut().zip(values) {
                *slot = value;
            }
            return Ok(());
        }
        let size = self.entry_size();
        self.meter.charge(size)?;
        self.charged += size;
        let at = self.entries.len() / self.stride();
        self.index.insert(Key::new(key), at);
        self.entries.push(key.clone());
        self.entries.extend(values);
        Ok(())
    }

    fn remove(&mut self, at: usize) {
        let start = at * self.stride();
        self.index.remove(&Key::new(&self.entries[start]));
        let end = start + self.stride();
        self.entries[start..end].fill_with(|| Value::Empty);
        // Closing the gap at once would take long for a large map. Waiting
        // until half of it is gaps keeps the average cost of removing low.
        if self.entries.len() > 2 * self.stride() * self.len() + 16 {
            self.close_gaps();
        }
    }

    fn close_gaps(&mut self) {
        let old = self.entries.len() / self.stride();
        let mut kept = Vec::with_capacity(self.len() * self.stride());
        for entry in self.entries.chunks_exact_mut(1 + self.width) {
            if matches!(entry[0], Value::Empty) {
                continue;
            }
            let at = kept.len() / (1 + self.width);
            if let Some(known) = self.index.get_mut(&Key::new(&entry[0])) {
                *known = at;
            }
            kept.extend(entry.iter_mut().map(std::mem::take));
        }
        self.entries = kept;
        let freed = (old - self.len()) * self.entry_size();
        self.charged -= freed;
        self.meter.refund(freed);
    }

    fn live(&self) -> impl Iterator<Item = &[Value]> {
        let entries = self.entries.chunks_exact(self.stride());
        entries.filter(|entry| !matches!(entry[0], Value::Empty))
    }

    pub fn keys(&self) -> Result<List> {
        self.list(1, |entry| &entry[..1])
    }

    pub fn values(&self) -> Result<List> {
        self.list(self.width, |entry| &entry[1..])
    }

    /// A list with some of the values of each entry.
    fn list(&self, width: usize, pick: impl Fn(&[Value]) -> &[Value]) -> Result<List> {
        let count = self.len() * width;
        self.meter.check(count * VALUE)?;
        let mut items = Vec::with_capacity(count);
        for entry in self.live() {
            items.extend_from_slice(pick(entry));
        }
        List::new(width, items, &self.meter)
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        self.meter.refund(self.charged);
        release(std::mem::take(&mut self.entries));
    }
}

/// Frees values without recursion: lists can be nested deeper than the native
/// stack can go.
fn release(mut values: Vec<Value>) {
    let nested = |value: &Value| matches!(value, Value::Object(o) if o.is_collection());
    if !values.iter().any(nested) {
        return;
    }
    while let Some(value) = values.pop() {
        // What is still in use elsewhere is only counted down. The rest gives
        // up its contents first, so that dropping it does not come back here
        // with anything left to do.
        if let Value::Object(object) = value
            && let Some(mut object) = Rc::into_inner(object)
        {
            match &mut object {
                Object::List(list) => values.append(&mut list.items),
                Object::Map(map) => values.append(&mut map.entries),
                Object::Text(_) => {}
            }
        }
    }
}

impl From<Object> for Value {
    fn from(object: Object) -> Self {
        Value::Object(Rc::new(object))
    }
}

/// What the instructions for strings, lists and maps do.
impl Value {
    fn object(&self) -> &Object {
        match self {
            Value::Object(object) => object,
            other => wrong_type(other),
        }
    }

    /// The list or map for changing it. If it is shared, it is replaced by a
    /// copy first.
    fn own(&mut self) -> Result<&mut Object> {
        let Value::Object(object) = self else {
            wrong_type(self);
        };
        if Rc::get_mut(object).is_none() {
            let copy = match &**object {
                Object::List(list) => {
                    list.meter.check(list.items.len() * VALUE)?;
                    Object::List(List::new(list.width, list.items.clone(), &list.meter)?)
                }
                Object::Map(map) => {
                    map.meter.charge(map.charged)?;
                    Object::Map(Map {
                        index: map.index.clone(),
                        entries: map.entries.clone(),
                        width: map.width,
                        charged: map.charged,
                        meter: Rc::clone(&map.meter),
                    })
                }
                Object::Text(_) => unreachable!("strings never change"),
            };
            *object = Rc::new(copy);
        }
        Ok(Rc::get_mut(object).expect("nothing else refers to it"))
    }

    pub fn str(&self) -> &str {
        match self.object() {
            Object::Text(text) => &text.text,
            _ => wrong_type(self),
        }
    }

    pub fn map(&self) -> &Map {
        match self.object() {
            Object::Map(map) => map,
            _ => wrong_type(self),
        }
    }

    pub fn list_mut(&mut self) -> Result<&mut List> {
        match self.own()? {
            Object::List(list) => Ok(list),
            _ => unreachable!("verified to be a list"),
        }
    }

    pub fn map_mut(&mut self) -> Result<&mut Map> {
        match self.own()? {
            Object::Map(map) => Ok(map),
            _ => unreachable!("verified to be a map"),
        }
    }

    /// How many values each element takes up. For a map that leaves out the key.
    pub fn width(&self) -> usize {
        match self.object() {
            Object::List(list) => list.width,
            Object::Map(map) => map.width,
            Object::Text(_) => wrong_type(self),
        }
    }

    pub fn len(&self) -> usize {
        match self.object() {
            Object::List(list) => list.len(),
            Object::Map(map) => map.len(),
            Object::Text(_) => wrong_type(self),
        }
    }

    /// The position of a key. For a list, the key is the position.
    pub fn find(&self, key: &Value) -> Option<i64> {
        match self.object() {
            Object::List(list) => Some(key.int()).filter(|&at| list.index(at, 0).is_some()),
            // No collection comes close to that many elements.
            Object::Map(map) => map.find(key).map(|at| at as i64),
            Object::Text(_) => wrong_type(self),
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
    pub fn part(&self, at: i64, part: u8) -> Result<&Value> {
        let found = match self.object() {
            Object::List(list) => list.index(at, part.into()).map(|i| &list.items[i]),
            Object::Map(map) => map.index(at, part.into()).map(|i| &map.entries[i]),
            Object::Text(_) => wrong_type(self),
        };
        found.ok_or_else(|| self.no_position(at))
    }

    pub fn part_mut(&mut self, at: i64, part: u8) -> Result<&mut Value> {
        // Checked first, so that a mistake does not make a copy.
        self.part(at, part)?;
        Ok(match self.own()? {
            Object::List(list) => &mut list.items[at as usize * list.width + usize::from(part)],
            Object::Map(map) => {
                let start = at as usize * map.stride();
                &mut map.entries[start + 1 + usize::from(part)]
            }
            Object::Text(_) => unreachable!("strings never change"),
        })
    }

    pub fn remove(&mut self, at: i64) -> Result<()> {
        self.part(at, 0)?;
        match self.own()? {
            Object::List(list) => {
                let start = at as usize * list.width;
                list.items.drain(start..start + list.width);
            }
            Object::Map(map) => map.remove(at as usize),
            Object::Text(_) => unreachable!("strings never change"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str, meter: &Rc<Meter>) -> Value {
        Object::Text(Text::new(s.to_string(), meter).unwrap()).into()
    }

    fn list(items: Vec<Value>, meter: &Rc<Meter>) -> Value {
        Object::List(List::new(1, items, meter).unwrap()).into()
    }

    #[test]
    fn everything_is_paid_back() {
        let meter = Meter::new(1 << 20);
        {
            let mut a = list(vec![], &meter);
            for i in 0..100 {
                let item = text(&"x".repeat(i), &meter);
                a.list_mut().unwrap().push([item].into_iter()).unwrap();
            }
            let mut b = a.clone();
            b.remove(5).unwrap();
            assert_eq!((a.len(), b.len()), (100, 99));

            let mut map = Value::from(Object::Map(Map::new(1, &meter).unwrap()));
            for i in 0..100 {
                let entry = [a.clone()].into_iter();
                map.map_mut().unwrap().put(&Value::Int(i), entry).unwrap();
            }
            let shared = map.clone();
            for i in 0..90 {
                let at = map.find(&Value::Int(i)).unwrap();
                map.remove(at).unwrap();
            }
            assert_eq!((map.len(), shared.len()), (10, 100));
            assert!(meter.used.get() > 10_000);
        }
        assert_eq!(meter.used.get(), 0);
    }

    #[test]
    fn maps_keep_their_order_when_entries_are_removed() {
        let meter = Meter::new(1 << 20);
        let mut map = Map::new(1, &meter).unwrap();
        for i in 0..1_000 {
            map.put(&Value::Int(i), [Value::Int(-i)].into_iter())
                .unwrap();
        }
        for i in (0..1_000).filter(|i| i % 7 != 0) {
            map.remove(map.find(&Value::Int(i)).unwrap());
        }
        let numbers = |list: List| list.items.iter().map(Value::int).collect::<Vec<_>>();
        let expected: Vec<i64> = (0..1_000).step_by(7).collect();
        assert_eq!(numbers(map.keys().unwrap()), expected);
        let expected: Vec<i64> = expected.iter().map(|n| -n).collect();
        assert_eq!(numbers(map.values().unwrap()), expected);
        assert_eq!(map.find(&Value::Int(1)), None);
        for i in (0..1_000).step_by(7) {
            let at = map.find(&Value::Int(i)).unwrap();
            assert_eq!(map.entries[at * 2 + 1].int(), -i);
        }
    }

    #[test]
    fn deep_nesting_is_freed_without_recursion() {
        let meter = Meter::new(usize::MAX);
        let mut value = list(vec![], &meter);
        for i in 0..1_000_000 {
            value = if i % 2 == 0 {
                list(vec![value], &meter)
            } else {
                let mut map = Map::new(1, &meter).unwrap();
                map.put(&Value::Int(0), [value].into_iter()).unwrap();
                Object::Map(map).into()
            };
        }
        drop(value);
        assert_eq!(meter.used.get(), 0);
    }

    #[test]
    fn the_limit_holds() {
        let meter = Meter::new(1_000);
        let mut a = list(vec![], &meter);
        let error = loop {
            let pushed = a
                .list_mut()
                .and_then(|a| a.push([Value::Int(1)].into_iter()));
            if let Err(error) = pushed {
                break error;
            }
        };
        assert!(matches!(error, TrapKind::OutOfMemory));
        assert!(a.len() >= 16);
        assert!(Text::new("x".repeat(1_000), &meter).is_err());
    }
}
