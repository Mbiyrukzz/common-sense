//! Strings and Lists of native programs, as `cns.h` describes them, and how the functions for C
//! get to them.

use std::marker::PhantomData;

use cns_vm::TrapKind;
use cns_vm::text::{Counted, MakeList, MakeText};

/// The longest String, in bytes, as in the VM.
pub const MAX_TEXT: usize = 64 << 20;

/// A String. The bytes come right after it.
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

/// What is the same for all Lists of a type. Only C knows what is in it.
#[repr(C)]
pub struct ListKind {
    _hidden: [u8; 0],
}

unsafe extern "C" {
    fn cns_new_text(size: usize) -> *mut Text;
    fn cns_new_list(kind: *const ListKind) -> *mut List;
    fn cns_add_text(list: *mut List, text: *mut Text) -> *mut List;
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
        pub unsafe extern "C" fn $name(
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
        // SAFETY: `new` was promised a String. Its bytes come right after it, `size` says how
        // many there are, and they never change. They are UTF-8, as they are from the source,
        // which is, or from a `str`.
        unsafe {
            let bytes = (&raw const (*self.text).bytes).cast::<u8>();
            str::from_utf8_unchecked(std::slice::from_raw_parts(
                bytes,
                (*self.text).size as usize,
            ))
        }
    }

    pub fn counted(self) -> Counted<'a> {
        let text = self.str();
        // SAFETY: `new` was promised a String. There is one thread, and nobody has a reference to
        // the length.
        let len = unsafe {
            let length = (&raw const (*self.text).length).cast_mut();
            if *length < 0 {
                *length = text.chars().count() as i64;
            }
            *length as usize
        };
        Counted { text, len }
    }

    /// Another reference to the same String.
    pub fn share(self) -> *mut Text {
        let text = self.text.cast_mut();
        // SAFETY: as for the length.
        unsafe { (*text).refs += 1 };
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

/// Makes Strings. The C allocates all objects, and counts them.
pub struct New;

impl New {
    /// A String of `size` bytes, which `write` puts there.
    fn with(self, size: usize, write: impl FnOnce(*mut u8)) -> Result<*mut Text, TrapKind> {
        if size > MAX_TEXT {
            return Err(TrapKind::StringTooLong);
        }
        // SAFETY: C makes room for this many bytes, or stops the program. Nobody else knows of
        // them yet.
        let made = unsafe { cns_new_text(size) };
        // SAFETY: the bytes come right after it.
        write(unsafe { (&raw mut (*made).bytes).cast::<u8>() });
        Ok(made)
    }
}

impl MakeText for New {
    type Text = *mut Text;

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
        // SAFETY: C hands over the kinds, and gives a List that nobody else knows of.
        let mut list = unsafe { cns_new_list(self.0) };
        for text in texts {
            let text = New.copy(text.as_ref())?;
            // SAFETY: the List and the String belong to nobody else. The List gets the String.
            list = unsafe { cns_add_text(list, text) };
        }
        Ok(list)
    }
}
