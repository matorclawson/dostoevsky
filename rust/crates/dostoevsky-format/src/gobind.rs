//! Binding a JSON value to typed fields the way Go's `encoding/json` binds it to a struct: what `json.Unmarshal`
//! and a `json.Decoder` do once the text has been checked. Two places need it to match Go exactly: the conformance
//! driver, which must accept and refuse the requests the Go driver does, and the legacy journal, whose frames are
//! JSON that Go wrote and that Go would read back.
//!
//! The rules, as Go 1.27.0 applies them:
//! - a key matches a field by its exact name, else by its folded name ([`fold`]);
//! - `null` leaves a plain field as it is, and makes a slice, a map or a pointer nil;
//! - a key given twice is bound twice, onto what the first left ([`Slice`]);
//! - a value of the wrong type, a number outside the field's type, or an integer written with a fraction or an
//!   exponent is an error.
//!
//! Each caller decides what an unknown key means: the driver refuses it, the journal ignores it.

use crate::base64;
use crate::gojson::Value;
use std::collections::HashMap;

pub type Decoded<T> = Result<T, String>;

/// A Go slice as `encoding/json` of Go 1.27.0 leaves it. Go decodes an array into the slice the field already holds: element
/// by element over the old ones, without clearing them first, and it cuts the slice to the new length without
/// dropping what lay beyond. So a key given twice does not simply take its last value: a `null` element, or a
/// member an object leaves out, keeps what an earlier value put there. `spare` holds the elements beyond the
/// length, which a longer array brings back.
#[derive(Debug, Default, Clone)]
pub struct Slice<T> {
    live: Option<Vec<T>>,
    spare: Vec<T>,
}

impl<T> Slice<T> {
    /// The slice: `None` for Go's nil.
    pub fn get(&self) -> Option<&[T]> {
        self.live.as_deref()
    }

    /// Go's `null`: the field becomes nil and the old elements are gone.
    pub fn clear(&mut self) {
        self.live = None;
        self.spare.clear();
    }

    /// A new slice in place of the old one: the old elements are gone.
    pub fn set(&mut self, items: Vec<T>) {
        self.live = Some(items);
        self.spare.clear();
    }

    /// Go 1.27.0 decoding base64 text into a byte slice: the bytes are written over the start of the array the
    /// slice already has, and the slice is cut to their number. What lay beyond stays in the array, so a later
    /// array with `null` elements brings it back. (Go 1.24.7 made a new array here.)
    pub fn overwrite(&mut self, items: Vec<T>) {
        let mut all = self.live.take().unwrap_or_default();
        all.append(&mut self.spare);
        self.spare = all.split_off(items.len().min(all.len()));
        self.live = Some(items);
    }
}

impl Slice<u8> {
    /// Replace the complete logical value, retaining byte capacity. A recycled
    /// record must never expose the previous suffix through Go array decoding.
    pub fn replace_bytes(&mut self, bytes: &[u8]) {
        let v = self.live.get_or_insert_with(Vec::new);
        v.clear();
        v.extend_from_slice(bytes);
        self.spare.clear();
    }
}
#[test]
fn retained_bytes_replace_shorter_values() {
    let mut s = Slice::default();
    s.set(vec![1u8; 256]);
    let ptr = s.get().unwrap().as_ptr();
    s.replace_bytes(b"ok");
    assert_eq!(s.get(), Some(b"ok".as_slice()));
    assert_eq!(ptr, s.get().unwrap().as_ptr());
    s.replace_bytes(&[]);
    assert_eq!(s.get(), Some(b"".as_slice()));
}
impl<T: Default> Slice<T> {
    /// Go's `decodeState.array` for a slice.
    pub fn array(&mut self, values: &[Value], element: impl Fn(&mut T, &Value) -> Decoded<()>) -> Decoded<()> {
        if values.is_empty() {
            // Go replaces the slice with a new empty one.
            self.set(Vec::new());
            return Ok(());
        }
        let mut all = self.live.take().unwrap_or_default();
        all.append(&mut self.spare);
        for (i, v) in values.iter().enumerate() {
            if i == all.len() {
                all.push(T::default());
            }
            element(&mut all[i], v)?;
        }
        self.spare = all.split_off(values.len());
        self.live = Some(all);
        Ok(())
    }
}

impl<T: PartialEq> PartialEq for Slice<T> {
    fn eq(&self, other: &Self) -> bool {
        self.live == other.live
    }
}

pub fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

pub fn wrong<T>(field: &str, v: &Value, want: &str) -> Decoded<T> {
    Err(format!(
        "json: cannot unmarshal {} into Go struct field {field} of type {want}",
        kind(v)
    ))
}

// Each setter leaves the field alone for null, as Go does.

pub fn set_string(to: &mut String, field: &str, v: &Value) -> Decoded<()> {
    match v {
        Value::Null => Ok(()),
        Value::String(s) => {
            *to = s.clone();
            Ok(())
        }
        _ => wrong(field, v, "string"),
    }
}

pub fn set_bool(to: &mut bool, field: &str, v: &Value) -> Decoded<()> {
    match v {
        Value::Null => Ok(()),
        Value::Bool(b) => {
            *to = *b;
            Ok(())
        }
        _ => wrong(field, v, "bool"),
    }
}

pub fn set_int(to: &mut i64, field: &str, v: &Value) -> Decoded<()> {
    set_int_of(to, field, "int", v)
}

/// The same for a field whose Go type has another name, which the error repeats: `int64`.
pub fn set_int_of(to: &mut i64, field: &str, go_type: &str, v: &Value) -> Decoded<()> {
    match v {
        Value::Null => Ok(()),
        // Go accepts only a literal that is an integer as written: no fraction and no exponent.
        Value::Number(n) => match n.parse::<i64>() {
            Ok(i) => {
                *to = i;
                Ok(())
            }
            Err(_) => Err(format!(
                "json: cannot unmarshal number {n} into Go struct field {field} of type {go_type}"
            )),
        },
        _ => wrong(field, v, go_type),
    }
}

/// An unsigned field of the given width. Go refuses a sign, so `-0` is refused here although it is zero.
pub fn set_unsigned(to: &mut u64, limit: u64, field: &str, v: &Value) -> Decoded<()> {
    match v {
        Value::Null => Ok(()),
        Value::Number(n) => match n.parse::<u64>() {
            Ok(i) if i <= limit => {
                *to = i;
                Ok(())
            }
            _ => Err(format!(
                "json: cannot unmarshal number {n} into Go struct field {field} of type uint"
            )),
        },
        _ => wrong(field, v, "uint"),
    }
}

/// A byte slice: base64 text, or an array of numbers from 0 to 255, which Go reads as it reads any slice.
pub fn set_bytes(to: &mut Slice<u8>, field: &str, v: &Value) -> Decoded<()> {
    match v {
        Value::Null => {
            to.clear();
            Ok(())
        }
        Value::String(s) => match base64::decode(s) {
            Some(b) => {
                to.overwrite(b);
                Ok(())
            }
            None => Err(format!("illegal base64 data in field {field}")),
        },
        Value::Array(values) => to.array(values, |byte, v| {
            let mut n = u64::from(*byte);
            set_unsigned(&mut n, 255, field, v)?;
            *byte = n as u8;
            Ok(())
        }),
        _ => wrong(field, v, "[]uint8"),
    }
}

pub fn set_list<T: Default>(
    to: &mut Slice<T>,
    field: &str,
    v: &Value,
    element: impl Fn(&mut T, &Value) -> Decoded<()>,
) -> Decoded<()> {
    match v {
        Value::Null => {
            to.clear();
            Ok(())
        }
        Value::Array(values) => to.array(values, element),
        _ => wrong(field, v, "slice"),
    }
}

/// `set_list` for a field whose error names its Go type, with the element's place given to `element`.
pub fn set_list_at<T: Default>(
    to: &mut Slice<T>,
    field: &str,
    go_type: &str,
    v: &Value,
    element: impl Fn(usize, &mut T, &Value) -> Decoded<()>,
) -> Decoded<()> {
    match v {
        Value::Null => {
            to.clear();
            Ok(())
        }
        Value::Array(values) => {
            let at = std::cell::Cell::new(0);
            to.array(values, |item, v| {
                let place = at.replace(at.get() + 1);
                element(place, item, v)
            })
        }
        _ => wrong(field, v, go_type),
    }
}

/// Where each key of a map is in the list that holds it. A map is a list in the order its keys first came; an
/// object of many members is bound to it by these places, not by a search of the list for each member.
fn places_of<T>(map: &[(String, T)]) -> HashMap<String, usize> {
    let mut places = HashMap::with_capacity(map.len());
    for (at, entry) in map.iter().enumerate() {
        places.insert(entry.0.clone(), at);
    }
    places
}

/// Gives `key` its value in a map: over the value the key has, or as a new entry at the end.
fn put<T>(map: &mut Vec<(String, T)>, places: &mut HashMap<String, usize>, key: &str, value: T) {
    match places.get(key) {
        Some(&at) => map[at].1 = value,
        None => {
            places.insert(key.to_string(), map.len());
            map.push((key.to_string(), value));
        }
    }
}

/// `set_map` for a field whose error names its Go type, with the member's key given to `element`.
pub fn set_map_at<T: Default>(
    to: &mut Option<Vec<(String, T)>>,
    field: &str,
    go_type: &str,
    v: &Value,
    element: impl Fn(&str, &mut T, &Value) -> Decoded<()>,
) -> Decoded<()> {
    match v {
        Value::Null => {
            *to = None;
            Ok(())
        }
        Value::Object(members) => {
            let map = to.get_or_insert_with(Vec::new);
            let mut places = places_of(map);
            for (key, v) in members {
                let mut value = T::default();
                element(key, &mut value, v)?;
                put(map, &mut places, key, value);
            }
            Ok(())
        }
        _ => wrong(field, v, go_type),
    }
}

/// A Go map. `null` makes it nil. An object adds to the map already there; each value starts from zero, so a key
/// given twice keeps one entry with the last value, and a `null` value leaves zero.
pub fn set_map<T: Default>(
    to: &mut Option<Vec<(String, T)>>,
    field: &str,
    v: &Value,
    element: impl Fn(&mut T, &Value) -> Decoded<()>,
) -> Decoded<()> {
    match v {
        Value::Null => {
            *to = None;
            Ok(())
        }
        Value::Object(members) => {
            let map = to.get_or_insert_with(Vec::new);
            let mut places = places_of(map);
            for (key, v) in members {
                let mut value = T::default();
                element(&mut value, v)?;
                put(map, &mut places, key, value);
            }
            Ok(())
        }
        _ => wrong(field, v, "map"),
    }
}

/// Go's `foldName`: ASCII letters to upper case, and every other character to the smallest character of its simple
/// case-folding orbit. Two characters outside ASCII share an orbit with an ASCII letter: U+017F (long s) with `S`
/// and U+212A (the kelvin sign) with `K`. No other character can be part of a match with an ASCII field name, so the
/// rest pass through unchanged.
pub fn fold(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '\u{17f}' => 'S',
            '\u{212a}' => 'K',
            c => c.to_ascii_uppercase(),
        })
        .collect()
}

/// Go matches a key to a field by its exact name first and otherwise by its folded name.
pub fn field_of<'a>(key: &str, names: &[&'a str]) -> Option<&'a str> {
    names.iter().find(|n| **n == key).copied().or_else(|| {
        let folded = fold(key);
        names.iter().find(|n| n.to_ascii_uppercase() == folded).copied()
    })
}

/// The members of the object a whole text is bound to: what `json.Unmarshal` is given a pointer to. `None` for
/// `null`. Go names the type, not a field, when the value is of another kind.
pub fn members_of_value<'a>(v: &'a Value, go_type: &str) -> Decoded<Option<&'a [(String, Value)]>> {
    match v {
        Value::Null => Ok(None),
        Value::Object(m) => Ok(Some(m)),
        _ => Err(format!(
            "json: cannot unmarshal {} into Go value of type {go_type}",
            kind(v)
        )),
    }
}

/// The members of an object that is bound to a struct. `None` for `null`, which leaves the struct as it is.
pub fn members<'a>(v: &'a Value, what: &str) -> Decoded<Option<&'a [(String, Value)]>> {
    match v {
        Value::Null => Ok(None),
        Value::Object(m) => Ok(Some(m)),
        _ => wrong(what, v, "struct"),
    }
}

impl Slice<u8> {
    /// Replace a binary record while retaining its allocation for the next batch.
    pub fn copy_bytes(&mut self, value: &[u8]) {
        self.spare.clear();
        let dst = self.live.get_or_insert_with(Vec::new);
        dst.clear();
        dst.extend_from_slice(value);
    }
}
