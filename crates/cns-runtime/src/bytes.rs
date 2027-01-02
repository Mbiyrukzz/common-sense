//! The methods of Bytes. The C knows itself how many there are, and what is at a position.

use cns_vm::bytes::{self, MakeBytes};
use cns_vm::pack::Form;

use crate::objects::{Blob, Items, List, ListKind, New, Own, Str, Text, for_c};
use crate::or_stop;
use crate::text::give_option;

for_c! {
    fn cns_bytes_start_with(all: Blob, part: Blob) -> bool {
        all.bytes().starts_with(part.bytes())
    }

    fn cns_bytes_end_with(all: Blob, part: Blob) -> bool {
        all.bytes().ends_with(part.bytes())
    }

    fn cns_find_bytes(all: Blob, part: Blob, is_none: &mut i64, at: &mut i64) {
        give_option(bytes::find(all.bytes(), part.bytes()), is_none, at);
    }

    fn cns_slice_bytes(start: i64, end: i64, all: Blob) -> *mut Text {
        let part = or_stop(bytes::slice(all.bytes(), start, end));
        match part.len() == all.bytes().len() {
            true => all.share(),
            false => or_stop(New.bytes(&[part])),
        }
    }

    fn cns_add_bytes(first: Blob, second: Blob) -> *mut Text {
        match (first.bytes(), second.bytes()) {
            (_, []) => first.share(),
            ([], _) => second.share(),
            (first, second) => or_stop(New.bytes(&[first, second])),
        }
    }

    fn cns_string_to_bytes(text: Str) -> *mut Text {
        text.share()
    }

    fn cns_bytes_to_string(bytes: Blob, is_none: &mut i64, text: &mut *mut Text) {
        let is_text = str::from_utf8(bytes.bytes()).is_ok();
        *is_none = (!is_text).into();
        *text = match is_text {
            true => bytes.share(),
            false => or_stop(New.bytes(&[])),
        };
    }

    fn cns_bytes_to_list(kind: *const ListKind, bytes: Blob) -> *mut List {
        // SAFETY: C hands over the kind of such a List.
        let mut list = unsafe { Own::new_list(kind) };
        for &byte in bytes.bytes() {
            or_stop(list.add(|| Ok(byte)));
        }
        list.give()
    }

    /// These are always UInt8, and a List has them one behind the other.
    fn cns_list_to_bytes(bytes: Items<u8>) -> *mut Text {
        or_stop(New.bytes(&[bytes.slice()]))
    }

    fn cns_pack_numbers(form: Str, numbers: Items<i64>) -> *mut Text {
        let form = Form::read(form.str());
        or_stop(New.packed(&form, numbers.slice()))
    }
}
