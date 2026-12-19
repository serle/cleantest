//! `Sink::serde`: a `Serialize` value written as events, enums in singleton-map form. This is
//! what `#[report(serde)]` uses; it is an ordinary method, not a blanket impl.

use alloc::string::{String, ToString};
use core::fmt::Display;

use serde::ser::{self, Serialize};
use thiserror::Error;

use crate::Event;

type F<'a> = &'a mut dyn FnMut(Event<'_>);

pub(crate) fn write<T: Serialize + ?Sized>(f: F<'_>, v: &T) {
    // A serializer error can only come from a user `Serialize` impl that calls `Error::custom`;
    // it is written as text so the comparison shows it rather than panicking here.
    let mut s = Ser { f: &mut *f };
    if let Err(Error(e)) = v.serialize(&mut s) {
        (f)(Event::Text(format_args!("<serialize error: {e}>")));
    }
}

/// A serializer error: a user `Serialize` impl's `Error::custom` message, kept.
#[derive(Debug, Error)]
#[error("{0}")]
pub(crate) struct Error(String);
impl ser::Error for Error {
    fn custom<T: Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

struct Ser<'f> {
    f: F<'f>,
}
impl Ser<'_> {
    fn e(&mut self, e: Event<'_>) -> Result<(), Error> {
        (self.f)(e);
        Ok(())
    }
}

impl<'a, 'f> ser::Serializer for &'a mut Ser<'f> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Compound<'a, 'f>;
    type SerializeTuple = Compound<'a, 'f>;
    type SerializeTupleStruct = Compound<'a, 'f>;
    type SerializeTupleVariant = Compound<'a, 'f>;
    type SerializeMap = Compound<'a, 'f>;
    type SerializeStruct = Compound<'a, 'f>;
    type SerializeStructVariant = Compound<'a, 'f>;

    fn serialize_bool(self, v: bool) -> Result<(), Error> {
        self.e(Event::Bool(v))
    }
    fn serialize_i8(self, v: i8) -> Result<(), Error> {
        self.e(Event::Int(v.into()))
    }
    fn serialize_i16(self, v: i16) -> Result<(), Error> {
        self.e(Event::Int(v.into()))
    }
    fn serialize_i32(self, v: i32) -> Result<(), Error> {
        self.e(Event::Int(v.into()))
    }
    fn serialize_i64(self, v: i64) -> Result<(), Error> {
        self.e(Event::Int(v.into()))
    }
    fn serialize_i128(self, v: i128) -> Result<(), Error> {
        self.e(Event::Int(v))
    }
    fn serialize_u8(self, v: u8) -> Result<(), Error> {
        self.e(Event::Uint(v.into()))
    }
    fn serialize_u16(self, v: u16) -> Result<(), Error> {
        self.e(Event::Uint(v.into()))
    }
    fn serialize_u32(self, v: u32) -> Result<(), Error> {
        self.e(Event::Uint(v.into()))
    }
    fn serialize_u64(self, v: u64) -> Result<(), Error> {
        self.e(Event::Uint(v.into()))
    }
    fn serialize_u128(self, v: u128) -> Result<(), Error> {
        self.e(Event::Uint(v))
    }
    fn serialize_f32(self, v: f32) -> Result<(), Error> {
        self.e(Event::Float(v.into()))
    }
    fn serialize_f64(self, v: f64) -> Result<(), Error> {
        self.e(Event::Float(v))
    }
    fn serialize_char(self, v: char) -> Result<(), Error> {
        self.e(Event::Str(v.encode_utf8(&mut [0; 4])))
    }
    fn serialize_str(self, v: &str) -> Result<(), Error> {
        self.e(Event::Str(v))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<(), Error> {
        self.e(Event::Bytes(v))
    }
    fn serialize_none(self) -> Result<(), Error> {
        self.e(Event::Null)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<(), Error> {
        v.serialize(self)
    }
    fn serialize_unit(self) -> Result<(), Error> {
        self.e(Event::Null)
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), Error> {
        self.e(Event::Null)
    }
    fn serialize_unit_variant(self, _: &'static str, _: u32, variant: &'static str) -> Result<(), Error> {
        self.e(Event::Word(variant))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, v: &T) -> Result<(), Error> {
        v.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(self, _: &'static str, _: u32, variant: &'static str, v: &T) -> Result<(), Error> {
        self.e(Event::MapStart)?;
        self.e(Event::Str(variant))?;
        v.serialize(&mut *self)?;
        self.e(Event::MapEnd)
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Compound<'a, 'f>, Error> {
        self.e(Event::ListStart)?;
        Ok(Compound { s: self, close: 1, list: true })
    }
    fn serialize_tuple(self, len: usize) -> Result<Compound<'a, 'f>, Error> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_struct(self, _: &'static str, len: usize) -> Result<Compound<'a, 'f>, Error> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_variant(self, _: &'static str, _: u32, variant: &'static str, _: usize) -> Result<Compound<'a, 'f>, Error> {
        self.e(Event::MapStart)?;
        self.e(Event::Str(variant))?;
        self.e(Event::ListStart)?;
        Ok(Compound { s: self, close: 2, list: true })
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Compound<'a, 'f>, Error> {
        self.e(Event::MapStart)?;
        Ok(Compound { s: self, close: 1, list: false })
    }
    fn serialize_struct(self, _: &'static str, len: usize) -> Result<Compound<'a, 'f>, Error> {
        self.serialize_map(Some(len))
    }
    fn serialize_struct_variant(self, _: &'static str, _: u32, variant: &'static str, _: usize) -> Result<Compound<'a, 'f>, Error> {
        self.e(Event::MapStart)?;
        self.e(Event::Str(variant))?;
        self.e(Event::MapStart)?;
        Ok(Compound { s: self, close: 2, list: false })
    }
    fn collect_str<T: Display + ?Sized>(self, v: &T) -> Result<(), Error> {
        self.e(Event::Text(format_args!("{v}")))
    }
}

pub(crate) struct Compound<'a, 'f> {
    s: &'a mut Ser<'f>,
    close: u8,
    list: bool,
}
impl Compound<'_, '_> {
    fn end(self) -> Result<(), Error> {
        let inner = if self.list { Event::ListEnd } else { Event::MapEnd };
        self.s.e(inner)?;
        if self.close == 2 {
            self.s.e(Event::MapEnd)?;
        }
        Ok(())
    }
}
macro_rules! seq_like {
    ($tr:ident, $m:ident) => {
        impl ser::$tr for Compound<'_, '_> {
            type Ok = ();
            type Error = Error;
            fn $m<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), Error> {
                v.serialize(&mut *self.s)
            }
            fn end(self) -> Result<(), Error> {
                Compound::end(self)
            }
        }
    };
}
seq_like!(SerializeSeq, serialize_element);
seq_like!(SerializeTuple, serialize_element);
seq_like!(SerializeTupleStruct, serialize_field);
seq_like!(SerializeTupleVariant, serialize_field);
impl ser::SerializeMap for Compound<'_, '_> {
    type Ok = ();
    type Error = Error;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, k: &T) -> Result<(), Error> {
        k.serialize(&mut *self.s)
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), Error> {
        v.serialize(&mut *self.s)
    }
    fn end(self) -> Result<(), Error> {
        Compound::end(self)
    }
}
macro_rules! struct_like {
    ($tr:ident) => {
        impl ser::$tr for Compound<'_, '_> {
            type Ok = ();
            type Error = Error;
            fn serialize_field<T: Serialize + ?Sized>(&mut self, k: &'static str, v: &T) -> Result<(), Error> {
                self.s.e(Event::Str(k))?;
                v.serialize(&mut *self.s)
            }
            fn end(self) -> Result<(), Error> {
                Compound::end(self)
            }
        }
    };
}
struct_like!(SerializeStruct);
struct_like!(SerializeStructVariant);
