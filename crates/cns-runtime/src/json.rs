//! JSON. A Json is an enum of the language, and here consists of what the compiler makes of it:
//! which variant it is, and the values of all variants. Those of the other variants are zeros
//! and empty objects.

use cns_bytecode::Decimal;
use cns_vm::TrapKind;
use cns_vm::decimal;
use cns_vm::json::{self, ARRAY, BOOL, MakeJson, NULL, NUMBER, OBJECT, STRING, Shown, Value};
use cns_vm::text::MakeText;

use crate::objects::{Field, Fields, Item, Items, List, ListKind, Map, New, Own, Str, Text, for_c};
use crate::or_stop;
use crate::text::give_option;

/// The values that a Json consists of, as an element of a List and as a value in a Map.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Json {
    variant: i64,
    /// A Bool.
    yes: u8,
    high: i64,
    low: i64,
    text: *mut Text,
    list: *mut List,
    map: *mut Map,
}

// SAFETY: C has the same types in the same order, and they are numbers and pointers.
unsafe impl Item for Json {}

type Jsons<'a> = Items<'a, Json>;
type JsonFields<'a> = Fields<'a, Json>;

/// The elements of a list or an object that are left.
enum Elements<'a> {
    List(std::slice::Iter<'a, Json>),
    Object(std::slice::Iter<'a, Field<Json>>),
}

impl<'a> Iterator for Elements<'a> {
    type Item = (Option<&'a str>, Shown<'a, Self>);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Elements::List(rest) => Some((None, shown(rest.next()?))),
            Elements::Object(rest) => {
                let field = rest.find(|field| field.entry.there != 0)?;
                // SAFETY: C hands over the outermost Json, which holds all others.
                let name = unsafe { field.entry.name() };
                Some((Some(name), shown(&field.values)))
            }
        }
    }
}

fn shown<'a>(json: &'a Json) -> Shown<'a, Elements<'a>> {
    // SAFETY: as for the name of a field.
    unsafe {
        match json.variant {
            BOOL => Shown::Bool(json.yes != 0),
            NUMBER => Shown::Number(Decimal::from_words([json.high, json.low])),
            STRING => Shown::Text(Str::new(json.text).str()),
            ARRAY => Shown::List(Elements::List(Jsons::new(json.list).slice().iter())),
            OBJECT => Shown::Object(Elements::Object(JsonFields::new(json.map).slice().iter())),
            _ => Shown::Null,
        }
    }
}

/// Makes what `cns_vm::json` has read.
struct Maker {
    lists: *const ListKind,
    maps: *const ListKind,
    /// For the values of other variants. Many share them.
    text: Own<Text>,
    list: Own<List>,
    map: Own<Map>,
}

impl Maker {
    /// # Safety
    /// These have to be the kinds of a List of Json, and of a Map to them.
    unsafe fn new(lists: *const ListKind, maps: *const ListKind) -> Maker {
        // SAFETY: the caller promises this.
        let (list, map) = unsafe { (Own::new_list(lists), Own::new_map(maps)) };
        let text = own(or_stop(New.copy("")));
        Maker {
            lists,
            maps,
            text,
            list,
            map,
        }
    }

    /// The parts of a Json, with a reference to each object.
    fn json(&self, value: Value<Self>) -> Json {
        let mut json = Json {
            variant: NULL,
            yes: 0,
            high: 0,
            low: 0,
            text: std::ptr::null_mut(),
            list: std::ptr::null_mut(),
            map: std::ptr::null_mut(),
        };
        match value {
            Value::Null => {}
            Value::Bool(yes) => (json.variant, json.yes) = (BOOL, yes.into()),
            Value::Number(number) => {
                json.variant = NUMBER;
                [json.high, json.low] = number.words();
            }
            Value::Text(text) => (json.variant, json.text) = (STRING, text.give()),
            Value::List(list) => (json.variant, json.list) = (ARRAY, list.give()),
            Value::Object(map) => (json.variant, json.map) = (OBJECT, map.give()),
        }
        if json.text.is_null() {
            json.text = self.text.share();
        }
        if json.list.is_null() {
            json.list = self.list.share();
        }
        if json.map.is_null() {
            json.map = self.map.share();
        }
        json
    }
}

impl MakeText for Maker {
    type Text = Own<Text>;

    fn longest(&self) -> usize {
        New.longest()
    }

    fn check(&self, size: usize) -> Result<(), TrapKind> {
        New.check(size)
    }

    fn text(&self, size: usize, make: impl FnOnce() -> String) -> Result<Own<Text>, TrapKind> {
        New.text(size, make).map(own)
    }

    fn copy(&self, text: &str) -> Result<Own<Text>, TrapKind> {
        New.copy(text).map(own)
    }
}

/// A String that `New` has just made.
fn own(text: *mut Text) -> Own<Text> {
    // SAFETY: it has one reference, which nobody else knows of.
    unsafe { Own::new(text) }
}

impl MakeJson for Maker {
    type Items = Own<List>;
    type Fields = Own<Map>;

    fn items(&self) -> Result<Own<List>, TrapKind> {
        // SAFETY: `new` was promised that this is right.
        Ok(unsafe { Own::new_list(self.lists) })
    }

    fn add(&self, items: &mut Own<List>, value: Value<Self>) -> Result<(), TrapKind> {
        items.add(self.json(value));
        Ok(())
    }

    fn fields(&self) -> Result<Own<Map>, TrapKind> {
        // SAFETY: as in `items`.
        Ok(unsafe { Own::new_map(self.maps) })
    }

    fn has(&self, fields: &Own<Map>, name: &Own<Text>) -> bool {
        fields.has(name)
    }

    fn put(
        &self,
        fields: &mut Own<Map>,
        name: Own<Text>,
        value: Value<Self>,
    ) -> Result<(), TrapKind> {
        fields.add_field(name, self.json(value));
        Ok(())
    }
}

/// Where the values of a Json go.
struct To<'a> {
    variant: &'a mut i64,
    yes: &'a mut bool,
    high: &'a mut i64,
    low: &'a mut i64,
    text: &'a mut *mut Text,
    list: &'a mut *mut List,
    map: &'a mut *mut Map,
}

impl To<'_> {
    fn give(self, json: Json) {
        *self.variant = json.variant;
        *self.yes = json.yes != 0;
        [*self.high, *self.low] = [json.high, json.low];
        *self.text = json.text;
        *self.list = json.list;
        *self.map = json.map;
    }
}

/// The number that a Json is, if it is one.
fn number(variant: i64, high: i64, low: i64) -> Option<Decimal> {
    (variant == NUMBER).then(|| Decimal::from_words([high, low]))
}

for_c! {
    fn cns_parse_json(
        lists: *const ListKind, maps: *const ListKind, source: Str, is_error: &mut i64,
        variant: &mut i64, yes: &mut bool, high: &mut i64, low: &mut i64,
        text: &mut *mut Text, list: &mut *mut List, map: &mut *mut Map,
    ) {
        // SAFETY: C hands over the kinds of a Json.
        let maker = unsafe { Maker::new(lists, maps) };
        let found = or_stop(json::parse(source.str(), &maker));
        *is_error = found.is_err().into();
        let json = match found {
            Ok(value) => maker.json(value),
            // The place of a String is also that of the message.
            Err(message) => {
                let message = or_stop(maker.copy(&message));
                Json { variant: NULL, ..maker.json(Value::Text(message)) }
            }
        };
        To { variant, yes, high, low, text, list, map }.give(json);
    }

    fn cns_json_to_string(
        variant: i64, yes: bool, high: i64, low: i64, text: Str, list: Jsons, map: JsonFields,
    ) -> *mut Text {
        let json = match variant {
            BOOL => Shown::Bool(yes),
            NUMBER => Shown::Number(Decimal::from_words([high, low])),
            STRING => Shown::Text(text.str()),
            ARRAY => Shown::List(Elements::List(list.slice().iter())),
            OBJECT => Shown::Object(Elements::Object(map.slice().iter())),
            _ => Shown::Null,
        };
        or_stop(json::text(json, &New))
    }

    fn cns_json_get(
        lists: *const ListKind, maps: *const ListKind,
        _variant: i64, _yes: bool, _high: i64, _low: i64, _text: Str, _list: Jsons, map: JsonFields,
        name: Str, is_none: &mut i64,
        variant: &mut i64, yes: &mut bool, high: &mut i64, low: &mut i64,
        text: &mut *mut Text, list: &mut *mut List, map_: &mut *mut Map,
    ) {
        let found = map.get(name);
        *is_none = found.is_none().into();
        let json = match found {
            // SAFETY: the Map holds all of these.
            Some(json) => unsafe {
                Json {
                    text: Str::new(json.text).share(),
                    list: Jsons::new(json.list).share(),
                    map: JsonFields::new(json.map).share(),
                    ..*json
                }
            },
            // SAFETY: C hands over the kinds of a Json.
            None => unsafe { Maker::new(lists, maps) }.json(Value::Null),
        };
        To { variant, yes, high, low, text, list, map: map_ }.give(json);
    }

    fn cns_json_bool(
        variant: i64, yes: bool, _high: i64, _low: i64, _text: Str, _list: Jsons, _map: JsonFields,
        is_none: &mut i64, value: &mut bool,
    ) {
        give_option((variant == BOOL).then_some(yes), is_none, value);
    }

    fn cns_json_int(
        variant: i64, _yes: bool, high: i64, low: i64, _text: Str, _list: Jsons, _map: JsonFields,
        is_none: &mut i64, value: &mut i64,
    ) {
        give_option(number(variant, high, low).and_then(decimal::whole), is_none, value);
    }

    fn cns_json_float(
        variant: i64, _yes: bool, high: i64, low: i64, _text: Str, _list: Jsons, _map: JsonFields,
        is_none: &mut i64, value: &mut f64,
    ) {
        give_option(number(variant, high, low).map(decimal::to_float), is_none, value);
    }

    fn cns_json_decimal(
        variant: i64, _yes: bool, high: i64, low: i64, _text: Str, _list: Jsons, _map: JsonFields,
        is_none: &mut i64, value: &mut i64, rest: &mut i64,
    ) {
        *is_none = i64::from(variant != NUMBER);
        if variant == NUMBER {
            [*value, *rest] = [high, low];
        }
    }

    // The place of another variant is empty, as an Option should be.

    fn cns_json_string(
        variant: i64, _yes: bool, _high: i64, _low: i64, text: Str, _list: Jsons, _map: JsonFields,
        is_none: &mut i64, value: &mut *mut Text,
    ) {
        *is_none = i64::from(variant != STRING);
        *value = text.share();
    }

    fn cns_json_array(
        _lists: *const ListKind,
        variant: i64, _yes: bool, _high: i64, _low: i64, _text: Str, list: Jsons, _map: JsonFields,
        is_none: &mut i64, value: &mut *mut List,
    ) {
        *is_none = i64::from(variant != ARRAY);
        *value = list.share();
    }

    fn cns_json_object(
        _maps: *const ListKind,
        variant: i64, _yes: bool, _high: i64, _low: i64, _text: Str, _list: Jsons, map: JsonFields,
        is_none: &mut i64, value: &mut *mut Map,
    ) {
        *is_none = i64::from(variant != OBJECT);
        *value = map.share();
    }
}
