//! Strings, Lists and Maps of native programs, as `cns.h` describes them, and how the functions
//! for C get to them.

use std::marker::PhantomData;
use std::sync::atomic::{AtomicI64, Ordering};

use cns_vm::TrapKind;
use cns_vm::bytes::MakeBytes;
use cns_vm::pack::Form;
use cns_vm::requests::Memory;
use cns_vm::text::{Counted, MakeList, MakeText};

use crate::hash;

/// The longest String, in bytes, as in the VM.
pub const MAX_TEXT: usize = 64 << 20;

/// The references of what is in the source: `CNS_FIXED` in `cns.h`.
const FIXED: i64 = i64::MIN / 2;

/// One more reference to an object, as `cns_count_up` there.
///
/// # Safety
/// These have to be the references of an object that is there.
unsafe fn count_up(refs: *mut i64) {
    // SAFETY: the caller promises that they are there. If they are less than 0, other tasks can
    // count at the same moment, and all do so like this. Otherwise there is only this one.
    unsafe {
        match *refs {
            FIXED => {}
            ..0 => {
                AtomicI64::from_ptr(refs).fetch_sub(1, Ordering::Relaxed);
            }
            _ => *refs += 1,
        }
    }
}

/// A String, or Bytes. The bytes come right after it.
#[repr(C)]
pub struct Text {
    refs: i64,
    size: i64,
    /// How many characters it has, or less than 0 until somebody asks.
    length: i64,
    bytes: [u8; 0],
}

/// A List. The elements come right after it.
#[repr(C)]
pub struct List {
    refs: i64,
    size: i64,
    room: i64,
    kind: *const ListKind,
}

/// A Map. The entries come right after it.
#[repr(C)]
pub struct Map {
    head: List,
    /// How many entries there are, with the gaps.
    used: i64,
    index: *mut u64,
}

/// What an entry of a Map starts with, if the keys are Strings. In C, there is room for an Int in the place of the key, also
/// where an address is shorter than that.
#[derive(Clone, Copy)]
#[repr(C, align(8))]
pub struct Entry {
    hash: u32,
    /// 0 in a gap.
    pub there: u8,
    key: *mut Text,
}

/// What a program has of a database or a transaction.
#[repr(C)]
pub struct Link {
    head: List,
    is_open: bool,
    id: u64,
}

/// What is the same for all Lists or Maps of a type.
#[repr(C)]
pub struct ListKind {
    /// The size of an element.
    item: usize,
    /// Only C knows what else is in it.
    _hidden: [u8; 0],
}

unsafe extern "C-unwind" {
    /// How many bytes this thread can still use.
    safe fn cns_unused() -> usize;
    /// How many of them are its own already.
    safe fn cns_purse() -> *mut usize;
    fn cns_new_text(size: usize) -> *mut Text;
    fn cns_new_list(kind: *const ListKind) -> *mut List;
    fn cns_new_map(kind: *const ListKind) -> *mut Map;
    fn cns_new_link(kind: *const ListKind, is_open: bool, id: u64) -> *mut Link;
    fn cns_room_for_item(list: *mut List) -> *mut List;
    fn cns_room_for_field(map: *mut Map) -> *mut Map;
    fn cns_add_item(list: *mut List, item: *const u8) -> *mut List;
    fn cns_add_field(map: *mut Map, key: *mut Text, hash: u32, values: *const u8) -> *mut Map;
    fn cns_field(map: *const Map, key: *const Text, hash: u32) -> *const Entry;
    fn cns_done_with_text(text: *mut Text);
    fn cns_done_with(object: *mut List);
}

/// An object that C can count and free.
pub trait Object {
    /// # Safety
    /// This gives back a reference, which has to be there.
    unsafe fn give_back(object: *mut Self);
}

impl Object for Text {
    unsafe fn give_back(text: *mut Text) {
        // SAFETY: the caller promises this.
        unsafe { cns_done_with_text(text) }
    }
}

impl Object for List {
    unsafe fn give_back(list: *mut List) {
        // SAFETY: the caller promises this.
        unsafe { cns_done_with(list) }
    }
}

impl Object for Link {
    unsafe fn give_back(link: *mut Link) {
        // SAFETY: the caller promises this. A link starts with a List.
        unsafe { cns_done_with(link.cast()) }
    }
}

impl Object for Map {
    unsafe fn give_back(map: *mut Map) {
        // SAFETY: the caller promises this. A Map starts with a List.
        unsafe { cns_done_with(map.cast()) }
    }
}

/// A reference to an object, which is given back in the end unless C gets it.
pub struct Own<T: Object>(*mut T);

impl<T: Object> Own<T> {
    /// # Safety
    /// There has to be a reference to this object that nobody else will give back.
    pub unsafe fn new(object: *mut T) -> Self {
        Own(object)
    }

    /// Hands over the reference.
    pub fn give(self) -> *mut T {
        std::mem::ManuallyDrop::new(self).0
    }

    /// Another reference to the same object.
    pub fn share(&self) -> *mut T {
        // SAFETY: the object is there as long as this is, and all of them start with the count.
        // There is one thread.
        unsafe { *self.0.cast::<i64>() += 1 };
        self.0
    }
}

impl<T: Object> Drop for Own<T> {
    fn drop(&mut self) {
        // SAFETY: this reference has not been given to anybody.
        unsafe { T::give_back(self.0) }
    }
}

/// A type that C hands over in another form.
///
/// # Safety
/// `Raw` has to be what the C has for it.
pub unsafe trait FromC {
    type Raw;

    /// # Safety
    /// The value has to be what `cns.h` says, and nobody may free it or change it as long as the
    /// result is used. For the time of a call from C, this is always so.
    unsafe fn from_c(raw: Self::Raw) -> Self;
}

macro_rules! same_in_c {
    ($($ty:ty),*) => { $(
        // SAFETY: C has the same type.
        unsafe impl FromC for $ty {
            type Raw = $ty;
            unsafe fn from_c(raw: $ty) -> $ty {
                raw
            }
        }
    )* };
}

same_in_c!(i64, f64, bool, *const ListKind);

// SAFETY: C hands over a pointer to a variable that has a value.
unsafe impl<T> FromC for &mut T {
    type Raw = Self;
    unsafe fn from_c(raw: Self) -> Self {
        raw
    }
}

/// Defines functions for C. Their arguments have the types that Rust would use, and are made
/// from what C hands over. The compiler of the language calls them according to the table in
/// `cns_bytecode::Native`, which has them under the same name.
macro_rules! for_c {
    ($( $(#[$doc:meta])*
        fn $name:ident($($param:ident: $ty:ty),* $(,)?) $(-> $result:ty)? $body:block )*) => { $(
        $(#[$doc])*
        ///
        /// # Safety
        /// Only the C that the compiler makes may call this.
        #[unsafe(no_mangle)]
        #[allow(clippy::too_many_arguments)]
        pub unsafe extern "C-unwind" fn $name(
            $($param: <$ty as $crate::objects::FromC>::Raw),*
        ) $(-> $result)? {
            // SAFETY: C hands over what the table says, and waits until this is done.
            $( let $param = unsafe { <$ty as $crate::objects::FromC>::from_c($param) }; )*
            $body
        }
    )* };
}
pub(crate) use for_c;

/// A String that C hands over.
#[derive(Clone, Copy)]
pub struct Str<'a> {
    text: *const Text,
    held: PhantomData<&'a Text>,
}

// SAFETY: C has a pointer to a `cns_text`.
unsafe impl FromC for Str<'_> {
    type Raw = *const Text;
    unsafe fn from_c(raw: *const Text) -> Self {
        // SAFETY: the caller promises the same.
        unsafe { Str::new(raw) }
    }
}

impl<'a> Str<'a> {
    /// # Safety
    /// This has to be a String that nobody frees as long as the result is used.
    pub unsafe fn new(text: *const Text) -> Str<'a> {
        let held = PhantomData;
        Str { text, held }
    }

    pub fn str(self) -> &'a str {
        // SAFETY: `new` was promised a String. The bytes of one are UTF-8, as they are from the
        // source, which is, or from a `str`, or from Bytes that were checked.
        unsafe { str::from_utf8_unchecked(content(self.text)) }
    }

    pub fn counted(self) -> Counted<'a> {
        let text = self.str();
        // SAFETY: `new` was promised a String. Nobody has a reference to the length. If several
        // tasks have the String, all of them find the same number.
        let length = unsafe { AtomicI64::from_ptr((&raw const (*self.text).length).cast_mut()) };
        let mut len = length.load(Ordering::Relaxed);
        if len < 0 {
            len = text.chars().count() as i64;
            length.store(len, Ordering::Relaxed);
        }
        let len = len as usize;
        Counted { text, len }
    }

    /// Another reference to the same String.
    pub fn share(self) -> *mut Text {
        let text = self.text.cast_mut();
        // SAFETY: `new` was promised a String.
        unsafe { count_up(&raw mut (*text).refs) };
        text
    }

    /// `part` of this String. If that is all of it, they share it.
    pub fn part(self, part: &str) -> Result<*mut Text, TrapKind> {
        match part.len() == self.str().len() {
            true => Ok(self.share()),
            false => New.copy(part),
        }
    }
}

/// What is in a String or in Bytes.
///
/// # Safety
/// It has to be there, and nobody may free it as long as the result is used.
unsafe fn content<'a>(text: *const Text) -> &'a [u8] {
    // SAFETY: the bytes come right after it, `size` says how many there are, and they never change.
    unsafe {
        let bytes = (&raw const (*text).bytes).cast::<u8>();
        std::slice::from_raw_parts(bytes, (*text).size as usize)
    }
}

/// Bytes that C hands over.
#[derive(Clone, Copy)]
pub struct Blob<'a> {
    bytes: *const Text,
    held: PhantomData<&'a Text>,
}

// SAFETY: C has a pointer to a `cns_text`.
unsafe impl FromC for Blob<'_> {
    type Raw = *const Text;
    unsafe fn from_c(raw: *const Text) -> Self {
        // SAFETY: the caller promises the same.
        unsafe { Blob::new(raw) }
    }
}

impl<'a> Blob<'a> {
    /// # Safety
    /// These have to be Bytes that nobody frees as long as the result is used.
    pub unsafe fn new(bytes: *const Text) -> Blob<'a> {
        let held = PhantomData;
        Blob { bytes, held }
    }

    pub fn bytes(self) -> &'a [u8] {
        // SAFETY: `new` was promised that they are there.
        unsafe { content(self.bytes) }
    }

    /// Another reference to the same Bytes. If they are UTF-8, it can be used as a String.
    pub fn share(self) -> *mut Text {
        let bytes = self.bytes.cast_mut();
        // SAFETY: `new` was promised that they are there.
        unsafe { count_up(&raw mut (*bytes).refs) };
        bytes
    }
}

// SAFETY: a List of Strings has one pointer for each. Nobody reads what it points to.
unsafe impl Item for *mut Text {}

/// A List of Strings that C hands over.
#[derive(Clone, Copy)]
pub struct Strs<'a> {
    texts: &'a [*const Text],
}

// SAFETY: C has a pointer to a `cns_list` for it.
unsafe impl FromC for Strs<'_> {
    type Raw = *const List;
    unsafe fn from_c(raw: *const List) -> Self {
        // SAFETY: the elements come right after the List, and `size` says how many there are.
        // Each of them is a pointer to a String and nothing else.
        let texts = unsafe {
            let items = raw.add(1).cast::<*const Text>();
            std::slice::from_raw_parts(items, (*raw).size as usize)
        };
        Strs { texts }
    }
}

impl<'a> Strs<'a> {
    pub fn iter(self) -> impl ExactSizeIterator<Item = &'a str> + Clone {
        let texts = self.texts.iter().map(|&text| {
            // SAFETY: it is a String, and stays as long as the List does.
            unsafe { Str::new(text) }
        });
        texts.map(Str::str)
    }
}

/// An element of a List, or the values of an entry in a Map, as the C that the compiler makes has
/// it.
///
/// # Safety
/// The layout has to be the same as in C, and any bytes have to be fine for it.
pub unsafe trait Item: Copy {}

/// A List of these elements that C hands over.
pub struct Items<'a, T> {
    list: *const List,
    held: PhantomData<&'a [T]>,
}

// SAFETY: C has a pointer to a `cns_list` for it.
unsafe impl<T: Item> FromC for Items<'_, T> {
    type Raw = *const List;
    unsafe fn from_c(raw: *const List) -> Self {
        let held = PhantomData;
        Items { list: raw, held }
    }
}

impl<'a, T: Item> Items<'a, T> {
    /// # Safety
    /// This has to be a List with these elements that nobody frees or changes as long as the
    /// result is used.
    pub unsafe fn new(list: *const List) -> Self {
        // SAFETY: the caller promises this.
        unsafe { FromC::from_c(list) }
    }

    pub fn slice(&self) -> &'a [T] {
        // SAFETY: the elements come right after the List, and `size` says how many there are.
        unsafe {
            check_kind((*self.list).kind, size_of::<T>());
            std::slice::from_raw_parts(self.list.add(1).cast(), (*self.list).size as usize)
        }
    }

    /// Another reference to the same List.
    pub fn share(&self) -> *mut List {
        let list = self.list.cast_mut();
        // SAFETY: `new` was promised a List.
        unsafe { count_up(&raw mut (*list).refs) };
        list
    }
}

/// An entry with a String as its key, and its values.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Field<T> {
    pub entry: Entry,
    pub values: T,
}

/// A Map from Strings to these values that C hands over.
pub struct Fields<'a, T> {
    map: *const Map,
    held: PhantomData<&'a [T]>,
}

// SAFETY: C has a pointer to a `cns_map` for it.
unsafe impl<T: Item> FromC for Fields<'_, T> {
    type Raw = *const Map;
    unsafe fn from_c(raw: *const Map) -> Self {
        let held = PhantomData;
        Fields { map: raw, held }
    }
}

impl<'a, T: Item> Fields<'a, T> {
    /// # Safety
    /// As for `Items`.
    pub unsafe fn new(map: *const Map) -> Self {
        // SAFETY: the caller promises this.
        unsafe { FromC::from_c(map) }
    }

    /// All entries, and the gaps between them.
    pub fn slice(&self) -> &'a [Field<T>] {
        // SAFETY: the entries come right after the Map, and `used` says how many there are.
        unsafe {
            check_kind((*self.map).head.kind, size_of::<Field<T>>());
            std::slice::from_raw_parts(self.map.add(1).cast(), (*self.map).used as usize)
        }
    }

    pub fn get(&self, name: Str) -> Option<&'a T> {
        // SAFETY: both are there. What this gives is one of the entries, or 0.
        let found = unsafe {
            check_kind((*self.map).head.kind, size_of::<Field<T>>());
            let found = cns_field(self.map, name.text, hash(name.str()));
            found.cast::<Field<T>>().as_ref()
        };
        Some(&found?.values)
    }

    /// Another reference to the same Map.
    pub fn share(&self) -> *mut Map {
        let map = self.map.cast_mut();
        // SAFETY: `new` was promised a Map.
        unsafe { count_up(&raw mut (*map).head.refs) };
        map
    }
}

impl Entry {
    /// The key. This must not be a gap.
    ///
    /// # Safety
    /// Nobody may free the Map as long as the result is used.
    pub unsafe fn name<'a>(&self) -> &'a str {
        assert!(self.there != 0);
        // SAFETY: the key is a String, and stays as long as the Map does.
        unsafe { Str::new(self.key) }.str()
    }
}

/// Fails if C has another idea of the size of an element, which would be a mistake in the
/// compiler.
///
/// # Safety
/// This has to be the kind of an object.
unsafe fn check_kind(kind: *const ListKind, size: usize) {
    // SAFETY: the caller promises this.
    assert_eq!(unsafe { (*kind).item }, size);
}

impl Own<List> {
    /// An empty List whose elements will be of this kind.
    ///
    /// # Safety
    /// C has to have this kind.
    pub unsafe fn new_list(kind: *const ListKind) -> Self {
        // SAFETY: the caller promises this.
        Own(unsafe { cns_new_list(kind) })
    }

    /// Adds an element, with the references that it has. If it cannot be made, nothing changes. It is
    /// only made once there is room for it: nobody would free it if the program was stopped then.
    pub fn add<T: Item, E>(&mut self, make: impl FnOnce() -> Result<T, E>) -> Result<(), E> {
        // SAFETY: the List is there.
        unsafe {
            check_kind((*self.0).kind, size_of::<T>());
            self.0 = cns_room_for_item(self.0);
        }
        let item = make()?;
        // SAFETY: the size of its elements is this one, and there is room. C copies it.
        unsafe { self.0 = cns_add_item(self.0, (&raw const item).cast()) };
        Ok(())
    }
}

impl Own<Map> {
    /// An empty Map from Strings.
    ///
    /// # Safety
    /// C has to have this kind.
    pub unsafe fn new_map(kind: *const ListKind) -> Self {
        // SAFETY: the caller promises this.
        Own(unsafe { cns_new_map(kind) })
    }

    pub fn has(&self, name: &Own<Text>) -> bool {
        // SAFETY: both are there.
        unsafe { !cns_field(self.0, name.0, hash(Str::new(name.0).str())).is_null() }
    }

    /// Adds a field that is not there yet, with the references that its values have. As for `add`,
    /// they are made once there is room.
    pub fn add_field<T: Item>(&mut self, name: Own<Text>, make: impl FnOnce() -> T) {
        // SAFETY: the Map is there, and the size of its entries is this one. C copies the values.
        unsafe {
            check_kind((*self.0).head.kind, size_of::<Field<T>>());
            self.0 = cns_room_for_field(self.0);
            let values = make();
            let hash = hash(Str::new(name.0).str());
            self.0 = cns_add_field(self.0, name.give(), hash, (&raw const values).cast());
        }
    }
}

impl Own<Text> {
    pub fn text(text: &str) -> Result<Self, TrapKind> {
        // SAFETY: this String has one reference, which nobody else knows of.
        New.copy(text).map(|text| unsafe { Own::new(text) })
    }
}

impl Own<Link> {
    /// A link to something with this number, or one that does not lead anywhere.
    ///
    /// # Safety
    /// C has to have this kind.
    pub unsafe fn new_link(kind: *const ListKind, to: Option<u64>) -> Self {
        // SAFETY: the caller promises this.
        Own(unsafe { cns_new_link(kind, to.is_some(), to.unwrap_or(0)) })
    }
}

// SAFETY: C has a pointer to a `cns_link` for it, whose number never changes.
unsafe impl FromC for Option<u64> {
    type Raw = *const Link;
    unsafe fn from_c(raw: *const Link) -> Self {
        // SAFETY: the caller promises that it is there.
        unsafe { (*raw).is_open.then_some((*raw).id) }
    }
}

/// Memory that counts for the program, although none of its objects use it.
#[must_use]
pub struct Charge(usize);

impl Memory for New {
    type Charge = Charge;

    fn hold(&self, bytes: usize) -> Result<Charge, TrapKind> {
        self.check(bytes)?;
        // SAFETY: only this thread uses it, and the C does not change it as long as this runs. Only programs with one
        // thread hold something, and there it is all that is left.
        unsafe { *cns_purse() -= bytes };
        Ok(Charge(bytes))
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        // SAFETY: as in `hold`.
        unsafe { *cns_purse() += self.0 };
    }
}

// SAFETY: a List of whole numbers has 64 bits for each, of whatever type they are.
unsafe impl Item for i64 {}

/// Makes Strings and Bytes. The C allocates all objects, and counts them.
pub struct New;

impl New {
    /// A String of `size` bytes, which `write` puts there.
    fn with(self, size: usize, write: impl FnOnce(*mut u8)) -> Result<*mut Text, TrapKind> {
        match size > MAX_TEXT {
            true => Err(TrapKind::StringTooLong),
            false => Ok(self.room_for(size, write)),
        }
    }

    fn room_for(self, size: usize, write: impl FnOnce(*mut u8)) -> *mut Text {
        // SAFETY: C makes room for this many bytes, or stops the program. Nobody else knows of
        // them yet.
        let made = unsafe { cns_new_text(size) };
        // SAFETY: the bytes come right after it.
        write(unsafe { (&raw mut (*made).bytes).cast::<u8>() });
        made
    }

    /// Bytes for each of these numbers, of which only the lowest bits count.
    pub fn of_numbers(self, numbers: &[i64]) -> Result<*mut Text, TrapKind> {
        if numbers.len() > MAX_TEXT {
            return Err(TrapKind::BytesTooLong);
        }
        Ok(self.room_for(numbers.len(), |bytes| {
            for (i, &number) in numbers.iter().enumerate() {
                // SAFETY: there is room for one for each.
                unsafe { bytes.add(i).write(number as u8) };
            }
        }))
    }
}

impl New {
    /// These numbers in this form.
    pub fn packed(self, form: &Form, numbers: &[i64]) -> Result<*mut Text, TrapKind> {
        if form.size() > MAX_TEXT {
            return Err(TrapKind::BytesTooLong);
        }
        // They are only made once there is enough memory for the result.
        Ok(self.room_for(form.size(), |to| {
            let bytes = form.pack(numbers.iter().copied());
            // SAFETY: there is room for all of them, which are as many as the form says.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, form.size()) };
        }))
    }
}

impl MakeBytes for New {
    type Bytes = *mut Text;

    fn bytes(&self, parts: &[&[u8]]) -> Result<*mut Text, TrapKind> {
        let sizes = parts.iter().map(|part| part.len());
        let size = sizes.fold(0, usize::saturating_add);
        if size > MAX_TEXT {
            return Err(TrapKind::BytesTooLong);
        }
        Ok(New.room_for(size, |mut to| {
            for part in parts {
                // SAFETY: there is room for all of them, one after the other.
                unsafe {
                    std::ptr::copy_nonoverlapping(part.as_ptr(), to, part.len());
                    to = to.add(part.len());
                }
            }
        }))
    }
}

impl MakeText for New {
    type Text = *mut Text;

    fn longest(&self) -> usize {
        MAX_TEXT
    }

    fn left(&self) -> usize {
        cns_unused()
    }

    fn text(&self, size: usize, make: impl FnOnce() -> String) -> Result<*mut Text, TrapKind> {
        New.with(size, |bytes| {
            let text = make();
            assert_eq!(text.len(), size);
            // SAFETY: there is room for this many.
            unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), bytes, size) };
        })
    }

    fn copy(&self, text: &str) -> Result<*mut Text, TrapKind> {
        // SAFETY: there is room for this many.
        New.with(text.len(), |bytes| unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), bytes, text.len());
        })
    }
}

/// Makes Lists of this type, which has Strings as its elements.
pub struct NewList(pub *const ListKind);

impl MakeList for NewList {
    type List = *mut List;

    fn list(&self, texts: impl Iterator<Item = impl AsRef<str>>) -> Result<*mut List, TrapKind> {
        // SAFETY: C hands over the kinds.
        let mut list = unsafe { Own::new_list(self.0) };
        for text in texts {
            list.add(|| New.copy(text.as_ref()))?;
        }
        Ok(list.give())
    }
}
