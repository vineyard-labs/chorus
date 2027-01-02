//! One reader from [`Value`] to a type, for everything in core that is not read straight from text.
//!
//! `serde_json::Value` is a complete deserializer: for each type it compiles the struct from an array beside the
//! struct from an object, and a case for every JSON kind. Most of that can only end in an error, and core has some
//! 200 types. Here a type compiles the one case it can use; the rest (which kind was it, what was expected, an array
//! of fields in order) is answered by functions that exist once. What is accepted is what `serde_json` accepts, and an
//! error says the same; of several faults in one value, it may name another one first (`tests.rs`).

use serde::de::{self, DeserializeOwned, DeserializeSeed, Error as _, Expected, Unexpected, Visitor};
use serde_json::{Error, Map, Number, Value, map};

/// `serde_json::from_value`, smaller. Everything in core reads through this (`choke_points.rs`).
pub fn from_value<T: DeserializeOwned>(v: Value) -> Result<T, Error> {
    T::deserialize(Json(v))
}

/// The deserializer behind [`from_value`]. It owns what it reads, so a type that borrows (`&str`) can never be read
/// from it: ask `from_value`, which takes only types that own, and not this.
pub(crate) struct Json(pub Value);

#[cold]
#[inline(never)]
pub(crate) fn wrong(v: &Value, want: &dyn Expected) -> Error {
    let got = match v {
        Value::Null => Unexpected::Unit,
        Value::Bool(b) => Unexpected::Bool(*b),
        Value::Number(n) => match (n.as_u64(), n.as_i64()) {
            (Some(n), _) => Unexpected::Unsigned(n),
            (_, Some(n)) => Unexpected::Signed(n),
            _ => Unexpected::Float(n.as_f64().unwrap_or_default()),
        },
        Value::String(s) => Unexpected::Str(s),
        Value::Array(_) => Unexpected::Seq,
        Value::Object(_) => Unexpected::Map,
    };
    Error::invalid_type(got, want)
}

#[inline(never)]
fn members(v: Value, want: &dyn Expected) -> Result<Members, Error> {
    match v {
        Value::Object(m) => Ok(Members { rest: m.into_iter(), value: None }),
        v => Err(wrong(&v, want)),
    }
}

/// A struct's members, in the order of its fields. serde also takes them as an array.
#[inline(never)]
fn fields(v: Value, name: &str, names: &'static [&'static str], want: &dyn Expected) -> Result<Fields, Error> {
    let listed = v.is_array();
    let held = match v {
        Value::Object(m) => m,
        Value::Array(a) if a.len() > names.len() => {
            return Err(Error::invalid_length(a.len(), &"fewer elements in array"));
        }
        Value::Array(a) => names.iter().map(|n| n.to_string()).zip(a).collect(),
        v => return Err(wrong(&v, want)),
    };
    if name == STRICT
        && let Some(k) = held.keys().find(|k| !names.contains(&k.as_str()))
    {
        return Err(Error::unknown_field(k, names));
    }
    Ok(Fields { held, listed, names: names.iter(), absent: None })
}

/// The name a type with `deny_unknown_fields` goes by (`#[serde(rename = "strict", deny_unknown_fields)]`): serde
/// refuses an unknown member only in the reader this module does without, so it is refused here. The type says so
/// itself: two types may share a Rust name, one strict and one not. `choke_points.rs` holds every type to it. A signed
/// op's body does without: it keeps serde's reader (`server_auth`).
const STRICT: &str = "strict";

/// A struct read member by member in the order of its fields. serde's derive makes two readers: a loop over an
/// object's names, and a straight line over an array. The second is the smaller, and asks for one element
/// for each field: here it gets the member of that name. An absent one reads as it does from an object: an `Option` is
/// `None`, and any other field gets nothing, which takes its default or is refused.
struct Fields {
    held: Map<String, Value>,
    listed: bool,
    names: std::slice::Iter<'static, &'static str>,
    absent: Option<&'static str>,
}

impl Fields {
    #[inline(never)]
    fn next(&mut self, option: bool) -> Option<Json> {
        let name = self.names.next()?;
        let v = self.held.remove(*name).or(if option && !self.listed { Some(Value::Null) } else { None });
        self.absent = if v.is_none() { Some(name) } else { None };
        v.map(Json)
    }

    /// To serde an absent field is an array that is too short: say it as an object's.
    #[cold]
    #[inline(never)]
    fn said(&self, e: Error) -> Error {
        self.absent.filter(|_| !self.listed).map_or(e, Error::missing_field)
    }
}

impl<'de> de::SeqAccess<'de> for Fields {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, Error> {
        match self.next(is_option::<T::Value>()) {
            Some(v) => seed.deserialize(v).map(Some),
            None => Ok(None),
        }
    }
}

/// Whether a field's type is an `Option`, which alone may be absent without a default. One read by a function of its own
/// (`deserialize_with`) has a type serde makes for it, so it takes its default: there absent and null can differ.
/// It is asked of the name's first 16 bytes as one number, which the compiler answers: compared as text, every type's name
/// was in the web core, 3 KB of them.
#[inline(always)]
fn is_option<T>() -> bool {
    const OPTION: u128 = u128::from_ne_bytes(*b"core::option::Op");
    std::any::type_name::<T>().as_bytes().first_chunk().is_some_and(|n| u128::from_ne_bytes(*n) == OPTION)
}

#[inline(never)]
fn items(v: Value, want: &dyn Expected) -> Result<Items, Error> {
    match v {
        Value::Array(a) => Ok(Items { len: a.len(), rest: a.into_iter() }),
        v => Err(wrong(&v, want)),
    }
}

#[inline(never)]
fn text(v: Value, want: &dyn Expected) -> Result<String, Error> {
    match v {
        Value::String(s) => Ok(s),
        v => Err(wrong(&v, want)),
    }
}

#[inline(never)]
fn number(v: Value, want: &dyn Expected) -> Result<Number, Error> {
    match v {
        Value::Number(n) => Ok(n),
        v => Err(wrong(&v, want)),
    }
}

/// An enum's variant name and what it holds.
#[inline(never)]
fn variant(v: Value) -> Result<(String, Option<Value>), Error> {
    match v {
        Value::String(s) => Ok((s, None)),
        Value::Object(m) => {
            let mut it = m.into_iter();
            match (it.next(), it.next()) {
                (Some((k, v)), None) => Ok((k, Some(v))),
                _ => Err(Error::invalid_value(Unexpected::Map, &"map with a single key")),
            }
        }
        v => Err(wrong(&v, &"string or map")),
    }
}

fn visit_number<'de, V: Visitor<'de>>(n: &Number, visitor: V) -> Result<V::Value, Error> {
    match (n.as_u64(), n.as_i64()) {
        (Some(n), _) => visitor.visit_u64(n),
        (_, Some(n)) => visitor.visit_i64(n),
        _ => visitor.visit_f64(n.as_f64().unwrap_or_default()),
    }
}

macro_rules! numbers {
    ($($f:ident)*) => {$(
        fn $f<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            let n = number(self.0, &visitor)?;
            visit_number(&n, visitor)
        }
    )*};
}

impl<'de> de::Deserializer<'de> for Json {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.0 {
            Value::Null => visitor.visit_unit(),
            Value::Bool(b) => visitor.visit_bool(b),
            Value::Number(n) => visit_number(&n, visitor),
            Value::String(s) => visitor.visit_string(s),
            v @ Value::Array(_) => Json(v).deserialize_seq(visitor),
            v @ Value::Object(_) => Json(v).deserialize_map(visitor),
        }
    }

    numbers! { deserialize_i8 deserialize_i16 deserialize_i32 deserialize_i64 deserialize_i128 deserialize_u8
    deserialize_u16 deserialize_u32 deserialize_u64 deserialize_u128 deserialize_f32 deserialize_f64 }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.0 {
            Value::Bool(b) => visitor.visit_bool(b),
            v => Err(wrong(&v, &visitor)),
        }
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let s = text(self.0, &visitor)?;
        visitor.visit_string(s)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_str(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if self.0.is_null() { visitor.visit_none() } else { visitor.visit_some(self) }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _: &'static str, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let mut it = items(self.0, &visitor)?;
        let v = visitor.visit_seq(&mut it)?;
        it.all_read().map(|()| v)
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, _: usize, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(self, _: &'static str, _: usize, v: V) -> Result<V::Value, Error> {
        self.deserialize_seq(v)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let mut m = members(self.0, &visitor)?;
        visitor.visit_map(&mut m)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        names: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        let mut m = fields(self.0, name, names, &visitor)?;
        visitor.visit_seq(&mut m).map_err(|e| m.said(e))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        let (name, held) = variant(self.0)?;
        visitor.visit_enum(Variant { name, held })
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }

    serde::forward_to_deserialize_any! { char bytes byte_buf unit unit_struct identifier }
}

pub struct Members {
    rest: map::IntoIter,
    value: Option<Value>,
}

impl Members {
    #[inline(never)]
    fn key(&mut self) -> Option<Key> {
        let (k, v) = self.rest.next()?;
        self.value = Some(v);
        Some(Key(k))
    }

    #[inline(never)]
    fn value(&mut self) -> Json {
        Json(self.value.take().unwrap_or_default())
    }
}

impl<'de> de::MapAccess<'de> for Members {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Error> {
        match self.key() {
            Some(k) => seed.deserialize(k).map(Some),
            None => Ok(None),
        }
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        seed.deserialize(self.value())
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.rest.len())
    }
}

struct Items {
    len: usize,
    rest: std::vec::IntoIter<Value>,
}

impl Items {
    #[inline(never)]
    fn all_read(&self) -> Result<(), Error> {
        if self.rest.len() == 0 { Ok(()) } else { Err(Error::invalid_length(self.len, &"fewer elements in array")) }
    }
}

impl<'de> de::SeqAccess<'de> for Items {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, Error> {
        match self.rest.next() {
            Some(v) => seed.deserialize(Json(v)).map(Some),
            None => Ok(None),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.rest.len())
    }
}

/// An object's key: a field's name, a map's text or unit variant.
pub struct Key(String);

impl<'de> de::Deserializer<'de> for Key {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_string(self.0)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_str(&self.0)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_enum(Variant { name: self.0, held: None })
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _: &'static str, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        unit unit_struct seq tuple tuple_struct map struct ignored_any
    }
}

pub struct Variant {
    pub name: String,
    pub held: Option<Value>,
}

impl<'de> de::EnumAccess<'de> for Variant {
    type Error = Error;
    type Variant = Held;

    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Held), Error> {
        Ok((seed.deserialize(Key(self.name))?, Held(self.held)))
    }
}

pub struct Held(Option<Value>);

impl Held {
    #[inline(never)]
    fn some(self, want: &'static str) -> Result<Json, Error> {
        self.0.map(Json).ok_or_else(|| Error::invalid_type(Unexpected::UnitVariant, &want))
    }
}

impl<'de> de::VariantAccess<'de> for Held {
    type Error = Error;

    fn unit_variant(self) -> Result<(), Error> {
        match self.0 {
            None | Some(Value::Null) => Ok(()),
            Some(v) => Err(wrong(&v, &"unit")),
        }
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Error> {
        seed.deserialize(self.some("newtype variant")?)
    }

    fn tuple_variant<V: Visitor<'de>>(self, _: usize, visitor: V) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_seq(self.some("tuple variant")?, visitor)
    }

    fn struct_variant<V: Visitor<'de>>(self, names: &'static [&'static str], visitor: V) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_struct(self.some("struct variant")?, "", names, visitor)
    }
}

#[cfg(test)]
mod tests;
