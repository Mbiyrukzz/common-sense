//! The binary encoding of a module. Everything is little-endian, and lists
//! and strings are prefixed with a u32 length.

use std::fmt;

use crate::instr::Operand;
use crate::{
    Collection, CollectionIdx, Const, Files, FuncIdx, Function, Instr, Module, Pos, Table, Ty,
};

pub const MAGIC: [u8; 4] = *b"CSBC";
/// Changes whenever the encoding or an instruction's meaning changes.
pub const VERSION: u16 = 21;

#[derive(Debug, PartialEq, Eq)]
pub struct DecodeError {
    /// Byte offset of the problem.
    pub offset: usize,
    pub message: &'static str,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at byte {})", self.message, self.offset)
    }
}

impl std::error::Error for DecodeError {}

pub fn encode(module: &Module) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    VERSION.write(&mut out);
    write_list(&mut out, &module.sources, |out, name| write_str(out, name));
    write_list(&mut out, &module.collections, |out, collection| {
        match collection {
            Collection::List(_) => out.push(0),
            Collection::Map { key, .. } => {
                out.push(1);
                write_types(out, key);
            }
            Collection::Task(_) => out.push(2),
            Collection::Channel(_) => out.push(3),
            Collection::Link => return out.push(4),
        }
        write_types(out, collection.parts());
    });
    write_list(&mut out, &module.consts, |out, value| match value {
        Const::Int(n) => {
            out.push(0);
            out.extend_from_slice(&n.to_le_bytes());
        }
        Const::Float(f) => {
            out.push(1);
            out.extend_from_slice(&f.to_bits().to_le_bytes());
        }
        Const::Str(s) => {
            out.push(2);
            write_str(out, s);
        }
        Const::List(table) => {
            out.push(3);
            table.of.write(out);
            table.size.write(out);
            write_list(out, &table.words, |out, word| {
                out.extend_from_slice(&word.to_le_bytes());
            });
            write_list(out, &table.objects, |out, object| object.write(out));
        }
    });
    write_list(&mut out, &module.funcs, |out, func| {
        write_str(out, &func.name);
        func.source.write(out);
        func.params.words.write(out);
        func.params.objects.write(out);
        write_types(out, &func.results);
        write_types(out, &func.regs);
        write_list(out, &func.args, |out, reg| reg.write(out));
        write_list(out, &func.code, |out, instr| instr.write(out));
        write_list(out, &func.debug, |out, pos| {
            pos.line.write(out);
            pos.col.write(out);
        });
    });
    module.entry.write(&mut out);
    out
}

/// Reads a module from untrusted bytes. The result still has to be verified.
pub fn decode(bytes: &[u8]) -> Result<Module, DecodeError> {
    let mut r = Reader { bytes, pos: 0 };
    if !bytes.starts_with(&MAGIC) {
        return Err(r.error("not a CSBC file"));
    }
    r.pos = MAGIC.len();
    if u16::read(&mut r)? != VERSION {
        return Err(r.error("made by a different version of cns; rebuild it from source"));
    }
    let module = Module {
        sources: r.list(Reader::string)?,
        collections: r.list(|r| {
            Ok(match r.u8()? {
                0 => Collection::List(read_types(r)?),
                1 => Collection::Map {
                    key: read_types(r)?,
                    value: read_types(r)?,
                },
                2 => Collection::Task(read_types(r)?),
                3 => Collection::Channel(read_types(r)?),
                4 => Collection::Link,
                _ => return Err(r.error("unknown collection type")),
            })
        })?,
        consts: r.list(|r| {
            Ok(match r.u8()? {
                0 => Const::Int(i64::from_le_bytes(r.array()?)),
                1 => Const::Float(f64::from_bits(u64::from_le_bytes(r.array()?))),
                2 => Const::Str(r.string()?),
                3 => Const::List(Table {
                    of: Operand::read(r)?,
                    size: Operand::read(r)?,
                    words: r.list(|r| Ok(i64::from_le_bytes(r.array()?)))?,
                    objects: r.list(Operand::read)?,
                }),
                _ => return Err(r.error("unknown constant type")),
            })
        })?,
        funcs: r.list(|r| {
            Ok(Function {
                name: r.string()?,
                source: Operand::read(r)?,
                params: Files {
                    words: Operand::read(r)?,
                    objects: Operand::read(r)?,
                },
                results: read_types(r)?,
                regs: read_types(r)?,
                args: r.list(Operand::read)?,
                code: r.list(Instr::read)?,
                debug: r.list(|r| {
                    Ok(Pos {
                        line: Operand::read(r)?,
                        col: Operand::read(r)?,
                    })
                })?,
            })
        })?,
        entry: FuncIdx::read(&mut r)?,
    };
    if r.pos != bytes.len() {
        return Err(r.error("unexpected data after the module"));
    }
    Ok(module)
}

fn write_list<T>(out: &mut Vec<u8>, items: &[T], write: impl Fn(&mut Vec<u8>, &T)) {
    (items.len() as u32).write(out);
    for item in items {
        write(out, item);
    }
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    (s.len() as u32).write(out);
    out.extend_from_slice(s.as_bytes());
}

fn write_ty(out: &mut Vec<u8>, ty: &Ty) {
    match ty {
        Ty::Int => out.push(1),
        Ty::Float => out.push(2),
        Ty::Bool => out.push(3),
        Ty::Str => out.push(4),
        Ty::Collection(idx) => {
            out.push(5);
            idx.write(out);
        }
        Ty::Bytes => out.push(6),
    }
}

fn read_ty(r: &mut Reader<'_>) -> Result<Ty, DecodeError> {
    Ok(match r.u8()? {
        1 => Ty::Int,
        2 => Ty::Float,
        3 => Ty::Bool,
        4 => Ty::Str,
        5 => Ty::Collection(CollectionIdx::read(r)?),
        6 => Ty::Bytes,
        _ => return Err(r.error("unknown type")),
    })
}

fn write_types(out: &mut Vec<u8>, types: &Files<Vec<Ty>>) {
    write_list(out, &types.words, write_ty);
    write_list(out, &types.objects, write_ty);
}

fn read_types(r: &mut Reader<'_>) -> Result<Files<Vec<Ty>>, DecodeError> {
    Ok(Files {
        words: r.list(read_ty)?,
        objects: r.list(read_ty)?,
    })
}

pub(crate) struct Reader<'b> {
    bytes: &'b [u8],
    pos: usize,
}

impl Reader<'_> {
    pub(crate) fn error(&self, message: &'static str) -> DecodeError {
        DecodeError {
            offset: self.pos,
            message,
        }
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let Some(chunk) = self.bytes[self.pos..].first_chunk() else {
            return Err(self.error("file is cut short"));
        };
        self.pos += N;
        Ok(*chunk)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, DecodeError> {
        self.array().map(|[byte]| byte)
    }

    fn string(&mut self) -> Result<String, DecodeError> {
        let len = u32::read(self)? as usize;
        let Some(bytes) = self.bytes[self.pos..].get(..len) else {
            return Err(self.error("file is cut short"));
        };
        let Ok(text) = std::str::from_utf8(bytes) else {
            return Err(self.error("text is not valid UTF-8"));
        };
        self.pos += len;
        Ok(text.to_string())
    }

    /// The length is not trusted: nothing is allocated for items up front, and
    /// every item takes at least one byte, so a false length fails quickly.
    fn list<T>(
        &mut self,
        read: impl Fn(&mut Self) -> Result<T, DecodeError>,
    ) -> Result<Vec<T>, DecodeError> {
        let len = u32::read(self)?;
        let mut items = Vec::new();
        for _ in 0..len {
            items.push(read(self)?);
        }
        Ok(items)
    }
}
