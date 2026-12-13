//! Save states: the machine's state as bytes, and back.
//!
//! Every type that holds console state derives serde's `Serialize` and `Deserialize`;
//! this module is the format they go through: little-endian fixed-width numbers, a
//! `u64` length before every sequence, map and string, a `u32` index for an enum's
//! variant, one byte for an `Option`'s presence and for a `bool`. It is not
//! self-describing: a state is read by the same build's types that wrote it, which the
//! header's [`VERSION`] and the build's fingerprint check.
//!
//! What a state holds is the console's: everything a program can see or that decides
//! when things happen. What the host made for the run (the display and recorders, the
//! disc image, the network, the render and sound threads, the fast core's generated
//! code) is not in it: a run that loads a state builds those from its flags as any run
//! does, and takes the console's state from the file ([`Machine`](crate::machine::Machine)'s
//! `save_state` and `load_state`). Loading a state and running on is the same, cycle
//! for cycle, as not having stopped.
//!
//! Arrays longer than 32, which serde does not do itself, go through [`arr`].

use serde::de::{self, DeserializeSeed, IntoDeserializer, SeqAccess, Visitor};
use serde::ser::{self, Serialize};
use std::fmt;

/// Bumped whenever what a state holds changes shape.
pub const VERSION: u32 = 6; // 2: the TA's YUV converter; 3: its macroblock count; 4: its time; 5: its FIFO; 6: its count's times

#[derive(Debug)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl ser::Error for Error {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Error(msg.to_string())
    }
}
impl de::Error for Error {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Error(msg.to_string())
    }
}

type Result<T> = std::result::Result<T, Error>;

/// `v` as bytes.
pub fn to_bytes<T: Serialize + ?Sized>(v: &T) -> Result<Vec<u8>> {
    let mut s = Ser { out: Vec::with_capacity(1 << 20), paths: None, nums: None };
    v.serialize(&mut s)?;
    Ok(s.out)
}

/// Where a number is in what [`to_bytes_nums`] wrote: its offset and its width in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Num {
    pub at: u32,
    pub width: u8,
}

thread_local! {
    /// Whether what is being written is [`to_bytes_nums`]': memos ([`memo`]) are left out.
    static LEAN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// [`to_bytes`] into `out` (cleared first), with memos left out ([`memo`]), and where each
/// integer field is in it, into `nums`: everything else (lengths, `Option`s' and enums'
/// tags, `bool`s, floats) is the state's shape. For a state to be moved on as a whole
/// ([`crate::skip`]): the numbers by what they gain in a step, the shape kept. What it
/// writes is read back by [`from_bytes`] as ever, with the memos empty.
pub fn to_bytes_nums<T: Serialize + ?Sized>(v: &T, out: &mut Vec<u8>, nums: &mut Vec<Num>) -> Result<()> {
    out.clear();
    nums.clear();
    let mut s = Ser { out: std::mem::take(out), paths: None, nums: Some(std::mem::take(nums)) };
    LEAN.set(true);
    let r = v.serialize(&mut s);
    LEAN.set(false);
    (*out, *nums) = (s.out, s.nums.unwrap());
    r
}

/// `#[serde(serialize_with = "crate::state::memo")]` for a sequence that only remembers
/// what can be worked out again: written whole in a state, empty for [`to_bytes_nums`].
pub fn memo<S: ser::Serializer, T: Serialize>(v: &[T], s: S) -> std::result::Result<S::Ok, S::Error> {
    if LEAN.get() { (&[] as &[T]).serialize(s) } else { v.serialize(s) }
}

/// [`to_bytes`], and where each field starts in them: (offset, path such as
/// `bus.mem.mem.dc.spg.line`, with `[i]` for an element of a sequence of structures).
/// For finding what differs between two states.
pub fn to_bytes_with_paths<T: Serialize + ?Sized>(v: &T) -> Result<(Vec<u8>, Vec<(usize, String)>)> {
    let mut s = Ser { out: Vec::new(), paths: Some(Paths::default()), nums: None };
    v.serialize(&mut s)?;
    Ok((s.out, s.paths.unwrap().found))
}

/// [`to_bytes_with_paths`] as [`to_bytes_nums`] writes it (memos left out): for naming the
/// numbers it finds.
pub fn to_bytes_nums_paths<T: Serialize + ?Sized>(v: &T) -> Result<(Vec<u8>, Vec<(usize, String)>)> {
    LEAN.set(true);
    let r = to_bytes_with_paths(v);
    LEAN.set(false);
    r
}

#[derive(Default)]
struct Paths {
    stack: Vec<String>,
    /// The next element's index in each sequence being written.
    index: Vec<usize>,
    found: Vec<(usize, String)>,
}

impl Ser {
    fn enter(&mut self, name: String) {
        if let Some(p) = &mut self.paths {
            p.stack.push(name);
            p.found.push((self.out.len(), p.stack.join(".")));
        }
    }
    fn leave(&mut self) {
        if let Some(p) = &mut self.paths {
            p.stack.pop();
            let at = self.out.len();
            p.found.push((at, p.stack.join(".")));
        }
    }
}

/// A `T` from bytes [`to_bytes`] made; all of them must be used.
pub fn from_bytes<'a, T: serde::Deserialize<'a>>(b: &'a [u8]) -> Result<T> {
    let mut d = De { b };
    let v = T::deserialize(&mut d)?;
    if !d.b.is_empty() {
        return Err(Error(format!("{} bytes left over", d.b.len())));
    }
    Ok(v)
}

struct Ser {
    out: Vec<u8>,
    paths: Option<Paths>,
    nums: Option<Vec<Num>>,
}

impl Ser {
    fn len(&mut self, n: Option<usize>) -> Result<()> {
        let n = n.ok_or_else(|| Error("a sequence without a length".into()))?;
        self.out.extend((n as u64).to_le_bytes());
        Ok(())
    }
    /// An enum's variant: shape, not a number.
    fn tag(&mut self, i: u32) {
        self.out.extend(i.to_le_bytes());
    }
}

macro_rules! ser_num {
    ($($f:ident $t:ty),*) => {$(
        fn $f(self, v: $t) -> Result<()> {
            if let Some(n) = &mut self.nums {
                n.push(Num { at: self.out.len() as u32, width: size_of::<$t>() as u8 });
            }
            self.out.extend(v.to_le_bytes());
            Ok(())
        }
    )*};
}
macro_rules! ser_raw {
    ($($f:ident $t:ty),*) => {$(
        fn $f(self, v: $t) -> Result<()> {
            self.out.extend(v.to_le_bytes());
            Ok(())
        }
    )*};
}

impl<'a> ser::Serializer for &'a mut Ser {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    ser_num!(serialize_i8 i8, serialize_i16 i16, serialize_i32 i32, serialize_i64 i64,
             serialize_u8 u8, serialize_u16 u16, serialize_u32 u32, serialize_u64 u64);
    ser_raw!(serialize_i128 i128, serialize_u128 u128, serialize_f32 f32, serialize_f64 f64);

    fn serialize_bool(self, v: bool) -> Result<()> {
        self.out.push(v as u8);
        Ok(())
    }
    fn serialize_char(self, v: char) -> Result<()> {
        self.serialize_u32(v as u32)
    }
    fn serialize_str(self, v: &str) -> Result<()> {
        self.serialize_bytes(v.as_bytes())
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<()> {
        self.len(Some(v.len()))?;
        self.out.extend_from_slice(v);
        Ok(())
    }
    fn serialize_none(self) -> Result<()> {
        self.out.push(0);
        Ok(())
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<()> {
        self.out.push(1);
        v.serialize(self)
    }
    fn serialize_unit(self) -> Result<()> {
        Ok(())
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<()> {
        Ok(())
    }
    fn serialize_unit_variant(self, _: &'static str, i: u32, _: &'static str) -> Result<()> {
        self.tag(i);
        Ok(())
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, v: &T) -> Result<()> {
        v.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(self, _: &'static str, i: u32, _: &'static str, v: &T) -> Result<()> {
        self.tag(i);
        v.serialize(self)
    }
    fn serialize_seq(self, n: Option<usize>) -> Result<Self> {
        self.len(n)?;
        if let Some(p) = &mut self.paths {
            p.index.push(0);
        }
        Ok(self)
    }
    fn serialize_tuple(self, _: usize) -> Result<Self> {
        Ok(self)
    }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self> {
        Ok(self)
    }
    fn serialize_tuple_variant(self, _: &'static str, i: u32, _: &'static str, _: usize) -> Result<Self> {
        self.tag(i);
        Ok(self)
    }
    fn serialize_map(self, n: Option<usize>) -> Result<Self> {
        self.len(n)?;
        Ok(self)
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self> {
        Ok(self)
    }
    fn serialize_struct_variant(self, _: &'static str, i: u32, _: &'static str, _: usize) -> Result<Self> {
        self.tag(i);
        Ok(self)
    }
    fn is_human_readable(&self) -> bool {
        false
    }
}

macro_rules! ser_compound {
    ($tr:ident, $f:ident $(, $key:ident)?) => {
        impl<'a> ser::$tr for &'a mut Ser {
            type Ok = ();
            type Error = Error;
            fn $f<T: Serialize + ?Sized>(&mut self, $($key: &'static str,)? v: &T) -> Result<()> {
                $(let _ = $key;)?
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<()> {
                Ok(())
            }
        }
    };
}
ser_compound!(SerializeTuple, serialize_element);
ser_compound!(SerializeTupleStruct, serialize_field);
ser_compound!(SerializeTupleVariant, serialize_field);

impl<'a> ser::SerializeSeq for &'a mut Ser {
    type Ok = ();
    type Error = Error;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<()> {
        // Elements are numbered where paths are kept (each of a long run of plain
        // numbers too: the offset says which).
        let Some(i) = self.paths.as_mut().and_then(|p| p.index.last_mut()) else {
            return v.serialize(&mut **self);
        };
        *i += 1;
        let name = format!("[{}]", *i - 1);
        self.enter(name);
        v.serialize(&mut **self)?;
        self.leave();
        Ok(())
    }
    fn end(self) -> Result<()> {
        if let Some(p) = &mut self.paths {
            p.index.pop();
        }
        Ok(())
    }
}

macro_rules! ser_named {
    ($tr:ident) => {
        impl<'a> ser::$tr for &'a mut Ser {
            type Ok = ();
            type Error = Error;
            fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, v: &T) -> Result<()> {
                self.enter(key.to_string());
                v.serialize(&mut **self)?;
                self.leave();
                Ok(())
            }
            fn end(self) -> Result<()> {
                Ok(())
            }
        }
    };
}
ser_named!(SerializeStruct);
ser_named!(SerializeStructVariant);

impl<'a> ser::SerializeMap for &'a mut Ser {
    type Ok = ();
    type Error = Error;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, k: &T) -> Result<()> {
        k.serialize(&mut **self)
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<()> {
        v.serialize(&mut **self)
    }
    fn end(self) -> Result<()> {
        Ok(())
    }
}

struct De<'de> {
    b: &'de [u8],
}

impl<'de> De<'de> {
    fn take(&mut self, n: usize) -> Result<&'de [u8]> {
        if self.b.len() < n {
            return Err(Error("the state ends early".into()));
        }
        let (a, rest) = self.b.split_at(n);
        self.b = rest;
        Ok(a)
    }
    fn arr<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().unwrap())
    }
    fn len(&mut self) -> Result<usize> {
        let n = u64::from_le_bytes(self.arr()?);
        if n > self.b.len() as u64 * 8 + 64 {
            return Err(Error(format!("a length of {n} with {} bytes left", self.b.len())));
        }
        Ok(n as usize)
    }
}

macro_rules! de_num {
    ($($f:ident $visit:ident $t:ty),*) => {$(
        fn $f<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
            v.$visit(<$t>::from_le_bytes(self.arr()?))
        }
    )*};
}

impl<'de> de::Deserializer<'de> for &mut De<'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value> {
        Err(Error("the state format is not self-describing".into()))
    }

    de_num!(deserialize_i8 visit_i8 i8, deserialize_i16 visit_i16 i16, deserialize_i32 visit_i32 i32,
            deserialize_i64 visit_i64 i64, deserialize_i128 visit_i128 i128,
            deserialize_u8 visit_u8 u8, deserialize_u16 visit_u16 u16, deserialize_u32 visit_u32 u32,
            deserialize_u64 visit_u64 u64, deserialize_u128 visit_u128 u128,
            deserialize_f32 visit_f32 f32, deserialize_f64 visit_f64 f64);

    fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        match self.take(1)?[0] {
            0 => v.visit_bool(false),
            1 => v.visit_bool(true),
            b => Err(Error(format!("bool {b}"))),
        }
    }
    fn deserialize_char<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let c = u32::from_le_bytes(self.arr()?);
        v.visit_char(char::from_u32(c).ok_or_else(|| Error(format!("char {c:#x}")))?)
    }
    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let n = self.len()?;
        let s = std::str::from_utf8(self.take(n)?).map_err(|e| Error(e.to_string()))?;
        v.visit_borrowed_str(s)
    }
    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.deserialize_str(v)
    }
    fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let n = self.len()?;
        v.visit_borrowed_bytes(self.take(n)?)
    }
    fn deserialize_byte_buf<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.deserialize_bytes(v)
    }
    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        match self.take(1)?[0] {
            0 => v.visit_none(),
            1 => v.visit_some(self),
            b => Err(Error(format!("option tag {b}"))),
        }
    }
    fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_unit()
    }
    fn deserialize_unit_struct<V: Visitor<'de>>(self, _: &'static str, v: V) -> Result<V::Value> {
        v.visit_unit()
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _: &'static str, v: V) -> Result<V::Value> {
        v.visit_newtype_struct(self)
    }
    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let n = self.len()?;
        v.visit_seq(Counted { de: self, n })
    }
    fn deserialize_tuple<V: Visitor<'de>>(self, n: usize, v: V) -> Result<V::Value> {
        v.visit_seq(Counted { de: self, n })
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(self, _: &'static str, n: usize, v: V) -> Result<V::Value> {
        v.visit_seq(Counted { de: self, n })
    }
    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let n = self.len()?;
        v.visit_map(Counted { de: self, n })
    }
    fn deserialize_struct<V: Visitor<'de>>(self, _: &'static str, fields: &'static [&'static str], v: V) -> Result<V::Value> {
        v.visit_seq(Counted { de: self, n: fields.len() })
    }
    fn deserialize_enum<V: Visitor<'de>>(self, _: &'static str, _: &'static [&'static str], v: V) -> Result<V::Value> {
        v.visit_enum(self)
    }
    fn deserialize_identifier<V: Visitor<'de>>(self, _: V) -> Result<V::Value> {
        Err(Error("identifiers are not stored".into()))
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value> {
        Err(Error("the state format is not self-describing".into()))
    }
    fn is_human_readable(&self) -> bool {
        false
    }
}

struct Counted<'a, 'de> {
    de: &'a mut De<'de>,
    n: usize,
}

impl<'de> SeqAccess<'de> for Counted<'_, 'de> {
    type Error = Error;
    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        if self.n == 0 {
            return Ok(None);
        }
        self.n -= 1;
        seed.deserialize(&mut *self.de).map(Some)
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.n)
    }
}

impl<'de> de::MapAccess<'de> for Counted<'_, 'de> {
    type Error = Error;
    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        if self.n == 0 {
            return Ok(None);
        }
        self.n -= 1;
        seed.deserialize(&mut *self.de).map(Some)
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value> {
        seed.deserialize(&mut *self.de)
    }
}

impl<'de> de::EnumAccess<'de> for &mut De<'de> {
    type Error = Error;
    type Variant = Self;
    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self)> {
        let i = u32::from_le_bytes(self.arr()?);
        let v = seed.deserialize(i.into_deserializer())?;
        Ok((v, self))
    }
}

impl<'de> de::VariantAccess<'de> for &mut De<'de> {
    type Error = Error;
    fn unit_variant(self) -> Result<()> {
        Ok(())
    }
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        seed.deserialize(self)
    }
    fn tuple_variant<V: Visitor<'de>>(self, n: usize, v: V) -> Result<V::Value> {
        v.visit_seq(Counted { de: self, n })
    }
    fn struct_variant<V: Visitor<'de>>(self, fields: &'static [&'static str], v: V) -> Result<V::Value> {
        v.visit_seq(Counted { de: self, n: fields.len() })
    }
}

/// `#[serde(with = "crate::state::arr")]` for an array of any length.
pub mod arr {
    use serde::de::{Deserialize, Deserializer, Error, SeqAccess, Visitor};
    use serde::ser::{Serialize, SerializeTuple, Serializer};
    use std::marker::PhantomData;

    pub fn serialize<S: Serializer, T: Serialize, const N: usize>(a: &[T; N], s: S) -> Result<S::Ok, S::Error> {
        let mut t = s.serialize_tuple(N)?;
        for x in a {
            t.serialize_element(x)?;
        }
        t.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>, const N: usize>(d: D) -> Result<[T; N], D::Error> {
        struct V<T, const N: usize>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for V<T, N> {
            type Value = [T; N];
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                write!(f, "an array of {N}")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<[T; N], A::Error> {
                let mut v = Vec::with_capacity(N);
                for i in 0..N {
                    v.push(seq.next_element()?.ok_or_else(|| A::Error::invalid_length(i, &self))?);
                }
                v.try_into().map_err(|_| A::Error::custom("array length"))
            }
        }
        d.deserialize_tuple(N, V::<T, N>(PhantomData))
    }
}

/// `#[serde(with = "crate::state::boxed_arr")]` for a `Box<[T; N]>` of any length.
pub mod boxed_arr {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer, T: Serialize, const N: usize>(a: &[T; N], s: S) -> Result<S::Ok, S::Error> {
        super::arr::serialize(a, s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>, const N: usize>(d: D) -> Result<Box<[T; N]>, D::Error> {
        // (Through a Vec: a large array built on the stack first would overflow it.)
        struct V<T, const N: usize>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>, const N: usize> serde::de::Visitor<'de> for V<T, N> {
            type Value = Box<[T; N]>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                write!(f, "an array of {N}")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Box<[T; N]>, A::Error> {
                use serde::de::Error;
                let mut v = Vec::with_capacity(N);
                for i in 0..N {
                    v.push(seq.next_element()?.ok_or_else(|| A::Error::invalid_length(i, &self))?);
                }
                v.into_boxed_slice().try_into().map_err(|_| A::Error::custom("array length"))
            }
        }
        d.deserialize_tuple(N, V::<T, N>(std::marker::PhantomData))
    }
}

/// `#[serde(with = "crate::state::static_str_opt")]`: an `Option<&'static str>`
/// diagnostic, leaked on load.
pub mod static_str_opt {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &Option<&'static str>, s: S) -> Result<S::Ok, S::Error> {
        v.serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<&'static str>, D::Error> {
        Ok(Option::<String>::deserialize(d)?.map(|s| &*Box::leak(s.into_boxed_str())))
    }
}

/// `#[serde(with = "crate::state::static_keys")]`: a map keyed by `&'static str`
/// diagnostics, the keys leaked on load.
pub mod static_keys {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    pub fn serialize<S: Serializer, V: Serialize>(m: &BTreeMap<&'static str, V>, s: S) -> Result<S::Ok, S::Error> {
        m.serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>, V: Deserialize<'de>>(d: D) -> Result<BTreeMap<&'static str, V>, D::Error> {
        let m = BTreeMap::<String, V>::deserialize(d)?;
        Ok(m.into_iter().map(|(k, v)| (&*Box::leak(k.into_boxed_str()), v)).collect())
    }
}

/// `#[serde(with = "crate::state::sorted_map")]` for a `HashMap`: written in key order,
/// so that the same contents make the same bytes whatever order they were put in (or
/// the hasher's seed).
pub mod sorted_map {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::HashMap;
    use std::hash::{BuildHasher, Hash};

    pub fn serialize<S: Serializer, K: Serialize + Ord, V: Serialize, H>(m: &HashMap<K, V, H>, s: S) -> Result<S::Ok, S::Error> {
        let mut v: Vec<(&K, &V)> = m.iter().collect();
        v.sort_by(|a, b| a.0.cmp(b.0));
        v.serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>, K: Deserialize<'de> + Eq + Hash, V: Deserialize<'de>, H: BuildHasher + Default>(d: D) -> Result<HashMap<K, V, H>, D::Error> {
        Ok(Vec::<(K, V)>::deserialize(d)?.into_iter().collect())
    }
}

/// `#[serde(with = "crate::state::bytes")]` for a `Vec<u8>` or `Box<[u8]>` stored as one
/// run of bytes (megabytes of RAM one element at a time is slow).
pub mod bytes {
    use serde::de::{Deserializer, Error, Visitor};
    use serde::ser::Serializer;

    pub fn serialize<S: Serializer, B: AsRef<[u8]>>(b: &B, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(b.as_ref())
    }

    pub fn deserialize<'de, D: Deserializer<'de>, B: From<Vec<u8>>>(d: D) -> Result<B, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_bytes<E: Error>(self, b: &[u8]) -> Result<Vec<u8>, E> {
                Ok(b.to_vec())
            }
            fn visit_borrowed_bytes<E: Error>(self, b: &'de [u8]) -> Result<Vec<u8>, E> {
                Ok(b.to_vec())
            }
        }
        d.deserialize_bytes(V).map(B::from)
    }
}

/// `#[serde(with = "crate::state::static_str")]`: a `&'static str` diagnostic (what the
/// program did that is not modelled, a lock-up's reason), kept by leaking it on load.
pub mod static_str {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &&'static str, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(v)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<&'static str, D::Error> {
        Ok(Box::leak(String::deserialize(d)?.into_boxed_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    enum E {
        A,
        B(u16),
        C { x: i8, y: Option<u64> },
    }

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct S {
        a: u32,
        f: f64,
        v: Vec<E>,
        #[serde(with = "arr")]
        big: [u16; 40],
        #[serde(with = "bytes")]
        ram: Vec<u8>,
        t: (bool, char, String),
        m: std::collections::BTreeMap<u8, Vec<u32>>,
    }

    #[test]
    fn round_trip() {
        let s = S {
            a: 7,
            f: -0.5,
            v: vec![E::A, E::B(3), E::C { x: -2, y: Some(9) }, E::C { x: 1, y: None }],
            big: std::array::from_fn(|i| i as u16 * 3),
            ram: (0..1000).map(|i| i as u8).collect(),
            t: (true, 'é', "hi".into()),
            m: [(1, vec![2, 3]), (4, vec![])].into_iter().collect(),
        };
        let b = to_bytes(&s).unwrap();
        assert_eq!(from_bytes::<S>(&b).unwrap(), s);
        assert!(from_bytes::<S>(&b[..b.len() - 1]).is_err());
    }
}
