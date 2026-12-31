//! URLs, which are only text.

use cns_vm::http;
use cns_vm::text::{MakeList, MakeText};

use crate::objects::{List, ListKind, New, NewList, Str, Text, for_c};
use crate::or_stop;

for_c! {
    fn cns_url_encode(text: Str) -> *mut Text {
        let text = text.str();
        or_stop(New.text(http::encoded_size(text), || http::encode(text)))
    }

    fn cns_url_fits(method: Str, url: Str, wanted: Str, path: Str) -> bool {
        or_stop(http::fits(method.str(), url.str(), wanted.str(), path.str()))
    }

    fn cns_url_parts(lists: *const ListKind, url: Str) -> *mut List {
        or_stop(New.check(url.str().len()));
        or_stop(NewList(lists).list(http::parts(url.str())))
    }

    fn cns_url_query(url: Str, name: Str, is_none: &mut i64, value: &mut *mut Text) {
        or_stop(New.check(url.str().len()));
        let found = http::query(url.str(), name.str());
        *is_none = found.is_none().into();
        *value = or_stop(New.copy(&found.unwrap_or_default()));
    }
}
