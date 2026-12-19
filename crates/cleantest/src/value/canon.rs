//! A `Report` written into the canonical value `Canon`; Pod bytes read as `Canon` and YAML encoded into Pod bytes; YAML as text.

use core::any::type_name;

use cleantest_contract::{Event, PodLayout, Report, Sink};
use serde_yaml_ng::Value as Y;

#[cfg(feature = "zerocopy")]
use crate::error::Error;
use crate::value::Canon;
#[cfg(feature = "zerocopy")]
use crate::value::parse_int;

/// Builds the canonical value of a `Report`.
pub(crate) fn of<T: Report + ?Sized>(r: &T) -> Canon {
    let mut b = Builder { stack: vec![Frame::Top(None)] };
    r.report(Sink::new(&mut |e| b.push(e)));
    match b.stack.pop() {
        Some(Frame::Top(Some(v))) => v,
        // A hand `Report` that dropped its sink unwritten: never equal to anything.
        _ => Canon::Unwritten(type_name::<T>()),
    }
}

pub(super) enum Frame {
    Top(Option<Canon>),
    List(Vec<Canon>),
    Map(Vec<(Canon, Canon)>, Option<Canon>),
}

pub(super) struct Builder {
    pub(super) stack: Vec<Frame>,
}
impl Builder {
    pub(super) fn put(&mut self, v: Canon) {
        match self.stack.last_mut() {
            Some(Frame::Top(slot)) => *slot = Some(v),
            Some(Frame::List(l)) => l.push(v),
            Some(Frame::Map(m, key)) => match key.take() {
                None => *key = Some(v),
                Some(k) => m.push((k, v)),
            },
            None => {}
        }
    }
    pub(super) fn push(&mut self, e: Event<'_>) {
        let v = match e {
            Event::Word(w) | Event::Str(w) => Canon::Str(w.to_owned()),
            Event::Uint(u) => Canon::uint(u),
            Event::Int(i) => Canon::Int(i),
            Event::Float(x) => Canon::Float(x),
            Event::Bool(b) => Canon::Bool(b),
            Event::Text(a) => Canon::Text(a.to_string(), ""),
            Event::Ordered { text, type_name, .. } => Canon::Text(text.to_string(), type_name),
            Event::Bytes(b) => Canon::Bytes(b.to_vec()),
            Event::Null => Canon::Null,
            Event::Duration(d) => Canon::Dur(d),
            Event::Slot { chart, ordinal } => Canon::Slot(chart, ordinal),
            Event::Pod { bytes, layout, .. } => pod(bytes, layout),
            Event::MapStart => return self.stack.push(Frame::Map(vec![], None)),
            Event::ListStart => return self.stack.push(Frame::List(vec![])),
            Event::MapEnd => match self.stack.pop() {
                Some(Frame::Map(m, _)) => Canon::Map(m),
                _ => return,
            },
            Event::ListEnd => match self.stack.pop() {
                Some(Frame::List(l)) => Canon::List(l),
                _ => return,
            },
            _ => return,
        };
        self.put(v);
    }
}

pub(super) fn le(bytes: &[u8]) -> u128 {
    bytes.iter().rev().fold(0, |a, &b| (a << 8) | u128::from(b))
}

/// A Pod value read through its layout.
#[expect(clippy::cast_possible_wrap, clippy::cast_possible_truncation, reason = "bit-exact reads of little-endian fields")]
pub(crate) fn pod(bytes: &[u8], layout: &PodLayout) -> Canon {
    match *layout {
        PodLayout::Uint(n) => Canon::uint(le(&bytes[..n.into()])),
        PodLayout::Int(n) => {
            let n = usize::from(n);
            let raw = le(&bytes[..n]);
            let shift = 128 - 8 * n as u32;
            Canon::Int(((raw << shift) as i128) >> shift)
        }
        PodLayout::F32 => Canon::Float(f64::from(f32::from_le_bytes(bytes[..4].try_into().unwrap_or_default()))),
        PodLayout::F64 => Canon::Float(f64::from_le_bytes(bytes[..8].try_into().unwrap_or_default())),
        PodLayout::Bool => Canon::Bool(bytes[0] != 0),
        PodLayout::Hex(n) => Canon::Bytes(bytes[..n as usize].to_vec()),
        PodLayout::Slot(c) => Canon::Slot(c, le(&bytes[..4]) as u32),
        PodLayout::Enum { size, variants } => {
            let d = le(&bytes[..size.into()]) as u64;
            variants.iter().find(|v| v.1 == d).map_or(Canon::Int(d.into()), |v| Canon::Str(v.0.to_owned()))
        }
        PodLayout::Array(item, n) => {
            let w = size_of_layout(item);
            Canon::List((0..n as usize).map(|i| pod(&bytes[i * w..], item)).collect())
        }
        PodLayout::Struct(fields) => Canon::Map(
            fields
                .iter()
                .filter(|f| !matches!(f.layout, PodLayout::Reserved(_)))
                .map(|f| (Canon::Str(f.name.to_owned()), pod(&bytes[f.offset as usize..], &f.layout)))
                .collect(),
        ),
        PodLayout::Reserved(_) | _ => Canon::Null,
    }
}

pub(crate) fn size_of_layout(l: &PodLayout) -> usize {
    match *l {
        PodLayout::Uint(n) | PodLayout::Int(n) => n.into(),
        PodLayout::F32 | PodLayout::Slot(_) => 4,
        PodLayout::F64 => 8,
        PodLayout::Bool => 1,
        PodLayout::Hex(n) | PodLayout::Reserved(n) => n as usize,
        PodLayout::Enum { size, .. } => size.into(),
        PodLayout::Array(i, n) => size_of_layout(i) * n as usize,
        PodLayout::Struct(fs) => fs.iter().map(|f| f.offset as usize + size_of_layout(&f.layout)).max().unwrap_or(0),
        _ => 0,
    }
}

/// The Rust name of an integer field `n` bytes wide.
#[cfg(feature = "zerocopy")]
pub(super) fn int_type(signed: bool, n: u8) -> String {
    format!("{}{}", if signed { 'i' } else { 'u' }, u32::from(n) * 8)
}

/// Writes `v` (from YAML) into `buf` through `layout`. Reserved bytes stay zero. A value that
/// does not fit its field (too wide, a negative into an unsigned field, a float beyond `f32`)
/// is refused, naming the field and its range; nothing is truncated.
#[cfg(feature = "zerocopy")]
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "range-checked before the write")]
pub(crate) fn encode(y: &Y, layout: &PodLayout, buf: &mut [u8], at: &str) -> Result<(), Error> {
    let put = |buf: &mut [u8], n: usize, x: u128| buf[..n].copy_from_slice(&x.to_le_bytes()[..n]);
    let int = |y: &Y| -> Option<Canon> {
        match y {
            Y::Number(x) => x.as_i64().map(|v| Canon::Int(v.into())).or_else(|| x.as_u64().map(|v| Canon::Int(v.into()))),
            Y::String(s) => parse_int(s),
            _ => None,
        }
    };
    match (*layout, y) {
        (PodLayout::Uint(n) | PodLayout::Int(n), y) if int(y).is_some() => {
            let signed = matches!(layout, PodLayout::Int(_));
            let bits = u32::from(n) * 8;
            let (lo, hi): (i128, u128) = if signed {
                (-(1i128 << (bits - 1)), (1u128 << (bits - 1)) - 1)
            } else {
                (0, if bits == 128 { u128::MAX } else { (1u128 << bits) - 1 })
            };
            let v = int(y).unwrap_or(Canon::Null);
            let fits = match v {
                Canon::Int(i) => i >= lo && (i < 0 || (i as u128) <= hi),
                Canon::Big(u) => u <= hi,
                _ => false,
            };
            if !fits {
                let lo_s = if signed { lo.to_string() } else { "0".into() };
                return Err(Error::Pod(format!("types.{at}: {v} does not fit {} ({lo_s}..={hi})", int_type(signed, n))));
            }
            let raw = match v {
                Canon::Int(i) => i as u128,
                Canon::Big(u) => u,
                _ => 0,
            };
            put(buf, n.into(), raw);
        }
        (PodLayout::F64, Y::Number(x)) => buf[..8].copy_from_slice(&x.as_f64().unwrap_or_default().to_le_bytes()),
        (PodLayout::F32, Y::Number(x)) => {
            let f = x.as_f64().unwrap_or_default();
            if f.is_finite() && f.abs() > f64::from(f32::MAX) {
                return Err(Error::Pod(format!("types.{at}: {f:?} does not fit f32 (±{:e})", f32::MAX)));
            }
            buf[..4].copy_from_slice(&(f as f32).to_le_bytes());
        }
        (PodLayout::Bool, Y::Bool(b)) => buf[0] = u8::from(*b),
        (PodLayout::Enum { size, variants }, Y::String(s)) => {
            let d = variants.iter().find(|v| v.0 == s).ok_or_else(|| {
                Error::Pod(format!(
                    "types.{at}: `{s}` is not a variant; expected one of {}",
                    variants.iter().map(|v| v.0).collect::<Vec<_>>().join(", ")
                ))
            })?;
            let bits = u32::from(size) * 8;
            if bits < 64 && d.1 >> bits != 0 {
                return Err(Error::Pod(format!("types.{at}: `{s}`'s discriminant {} does not fit {} bytes", d.1, size)));
            }
            put(buf, size.into(), d.1.into());
        }
        (PodLayout::Array(item, n), Y::Sequence(s)) if s.len() == n as usize => {
            let w = size_of_layout(item);
            for (i, v) in s.iter().enumerate() {
                encode(v, item, &mut buf[i * w..], &format!("{at}[{i}]"))?;
            }
        }
        (PodLayout::Array(_, n), Y::Sequence(s)) => return Err(Error::Pod(format!("types.{at}: {} items, but the field holds {n}", s.len()))),
        (PodLayout::Struct(fields), Y::Mapping(m)) => {
            for (k, _) in m {
                let k = k.as_str().unwrap_or_default();
                if !fields.iter().any(|f| f.name == k && !matches!(f.layout, PodLayout::Reserved(_))) {
                    let names: Vec<_> = fields.iter().filter(|f| !matches!(f.layout, PodLayout::Reserved(_))).map(|f| f.name).collect();
                    return Err(Error::Pod(format!("types.{at}.{k}: no such field; expected one of {}", names.join(", "))));
                }
            }
            for f in fields.iter().filter(|f| !matches!(f.layout, PodLayout::Reserved(_))) {
                let v = m.get(f.name).ok_or_else(|| Error::Pod(format!("types.{at}.{}: missing", f.name)))?;
                encode(v, &f.layout, &mut buf[f.offset as usize..], &format!("{at}.{}", f.name))?;
            }
        }
        (PodLayout::Uint(n) | PodLayout::Int(n), y) => {
            return Err(Error::Pod(format!(
                "types.{at}: `{}` is not an integer ({})",
                yaml_text(y),
                int_type(matches!(layout, PodLayout::Int(_)), n)
            )));
        }
        (_, y) => return Err(Error::Pod(format!("types.{at}: `{}` does not fit this field", yaml_text(y)))),
    }
    Ok(())
}

/// YAML in flow style, on one line, as a report line quotes it: `[Put]`, `{ $lt: 1 }`,
/// `{ step: Lock, .. }` (the partial marker as written).
pub(crate) fn yaml_text(y: &Y) -> String {
    match y {
        Y::Sequence(s) => format!("[{}]", s.iter().map(yaml_text).collect::<Vec<_>>().join(", ")),
        Y::Mapping(m) if m.is_empty() => "{}".to_owned(),
        Y::Mapping(m) => format!(
            "{{ {} }}",
            m.iter()
                .map(|(k, v)| if k.as_str() == Some("..") && v.is_null() {
                    "..".to_owned()
                } else {
                    format!("{}: {}", yaml_text(k), yaml_text(v))
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Y::Tagged(t) => yaml_text(&t.value),
        Y::Null => "null".to_owned(),
        y => serde_yaml_ng::to_string(y).unwrap_or_default().trim_end().to_owned(),
    }
}
