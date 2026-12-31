//! The methods of String, and the text for a `FileError`.

use cns_vm::FileError;
use cns_vm::text::{self, MakeText};

use crate::objects::{List, ListKind, New, NewList, Str, Strs, Text, for_c};
use crate::or_stop;

/// Writes an Option: 0 and the value, or 1 and what is there anyway.
pub fn give_option<T>(found: Option<T>, is_none: &mut i64, value: &mut T) {
    *is_none = found.is_none().into();
    if let Some(found) = found {
        *value = found;
    }
}

for_c! {
    fn cns_length(text: Str) -> i64 {
        text.counted().len as i64
    }

    fn cns_contains(text: Str, part: Str) -> bool {
        text.str().contains(part.str())
    }

    fn cns_starts_with(text: Str, part: Str) -> bool {
        text.str().starts_with(part.str())
    }

    fn cns_ends_with(text: Str, part: Str) -> bool {
        text.str().ends_with(part.str())
    }

    fn cns_find(text: Str, part: Str, is_none: &mut i64, at: &mut i64) {
        give_option(text::find(text.counted(), part.str()), is_none, at);
    }

    fn cns_slice(start: i64, end: i64, text: Str) -> *mut Text {
        let part = text::slice(text.counted(), start, end);
        or_stop(part.and_then(|part| text.part(part)))
    }

    fn cns_split(kind: *const ListKind, text: Str, separator: Str) -> *mut List {
        or_stop(text::split(text.str(), separator.str(), &NewList(kind)))
    }

    fn cns_chars(kind: *const ListKind, text: Str) -> *mut List {
        or_stop(text::chars(text.str(), &NewList(kind)))
    }

    fn cns_join(texts: Strs, separator: Str) -> *mut Text {
        or_stop(text::join(texts.iter(), separator.str(), &New))
    }

    fn cns_trim(text: Str) -> *mut Text {
        or_stop(text.part(text.str().trim()))
    }

    fn cns_to_upper(text: Str) -> *mut Text {
        or_stop(text::upper(text.counted(), &New))
    }

    fn cns_to_lower(text: Str) -> *mut Text {
        or_stop(text::lower(text.counted(), &New))
    }

    fn cns_replace(text: Str, from: Str, to: Str) -> *mut Text {
        let new = text::replace(text.str(), from.str(), to.str(), &New);
        or_stop(new).unwrap_or_else(|| text.share())
    }

    fn cns_parse_int(text: Str, is_none: &mut i64, value: &mut i64) {
        give_option(text::parse_int(text.str()), is_none, value);
    }

    fn cns_parse_float(text: Str, is_none: &mut i64, value: &mut f64) {
        give_option(text::parse_float(text.str()), is_none, value);
    }

    fn cns_file_error_to_string(kind: i64, why: Str) -> *mut Text {
        let error = FileError::from_parts(kind, why.str());
        or_stop(New.copy(&error.to_string()))
    }
}
