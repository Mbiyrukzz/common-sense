//! The sizes of arrays, such as `WIDTH` in `Array<UInt8, WIDTH>`.
//!
//! Types are looked at before anything else, and so before the checker calculates the constants. So those that are
//! made of whole numbers are calculated here for a start. What is wrong in them is reported by the checker.

use std::collections::HashMap;

use cns_syntax::ast::{self, BinOp, TypeExpr, UnOp};
use cns_syntax::{Diagnostic, Program, Span};

use super::{PRIMITIVES, Types, private};
use crate::hir::whole::{Calc, Convert, ConvertOp};
use crate::hir::{Type, Whole, calculation};
use crate::names::closest;
use crate::numbers::is_open;

/// The most elements that an Array can have.
const MAX_SIZE: usize = 1 << 24;

/// The constants of all modules, by module and name.
pub struct Sizes<'a> {
    ids: HashMap<(usize, &'a str), usize>,
    /// Each with its module.
    constants: Vec<(usize, &'a ast::Constant)>,
    /// Those that were calculated. While that is being done, it counts as wrong.
    known: HashMap<usize, Calculated>,
    /// Where a size is not known because something is wrong with a constant. The checker has to find that too.
    pub unknown: Option<Span>,
}

#[derive(Clone, Copy)]
enum Failed {
    /// Something in it is wrong.
    Wrong,
    /// It is no whole number, or nothing that is calculated here.
    Other,
}

/// A whole number and its type.
type Calculated = Result<(i64, Whole), Failed>;

impl<'a> Sizes<'a> {
    pub fn new(program: &'a Program) -> Self {
        let mut ids = HashMap::new();
        let mut constants = Vec::new();
        for (m, module) in program.modules.iter().enumerate() {
            for constant in &module.file.constants {
                let key = (m, constant.name.name.as_str());
                ids.entry(key).or_insert(constants.len());
                constants.push((m, constant));
            }
        }
        Sizes {
            ids,
            constants,
            known: HashMap::new(),
            unknown: None,
        }
    }
}

impl Types<'_> {
    /// The size that is written here. Gives nothing after reporting why, or if the checker will do that.
    pub fn size(&mut self, written: &TypeExpr, diags: &mut Vec<Diagnostic>) -> Option<usize> {
        let span = written.span;
        let number = match written.number {
            Some(number) => i128::from(number),
            None => self.named_size(written, diags)?,
        };
        let wrong = |message: &str, label: String| Diagnostic::new("E0363", span, message, label);
        let limit = i128::try_from(MAX_SIZE).unwrap_or(i128::MAX);
        if number < 1 {
            let diag = wrong(
                "an Array has at least one element",
                format!("this is {number}"),
            );
            diags.push(diag.help("a List can be empty"));
        } else if number > limit {
            let label = format!("an Array can have {limit} elements");
            diags.push(wrong("this Array is too large", label).help("a List can have more"));
        }
        usize::try_from(number)
            .ok()
            .filter(|size| (1..=MAX_SIZE).contains(size))
    }

    /// The value of the constant that is named here.
    fn named_size(&mut self, written: &TypeExpr, diags: &mut Vec<Diagnostic>) -> Option<i128> {
        let (path, span) = (&written.name, written.span);
        let name = path.name.name.as_str();
        let module = match &path.module {
            None => self.module,
            Some(module) => match self.imported(&module.name) {
                Some(index) => index,
                None => {
                    // As in `Header.SIZE`.
                    diags.push(match self.declared(&module.name) {
                        Some(_) => not_known(span).help("sizes come first; write the number"),
                        None => self.unknown_module(module),
                    });
                    return None;
                }
            },
        };
        let is_plain = written.args.is_empty() && written.func.is_none();
        let is_own = path.module.is_none();
        let is_left_open = is_own && self.scope.contains_key(name);
        let constant = self.sizes.ids.get(&(module, name)).copied();
        let constant = constant.filter(|_| is_plain && !is_left_open);
        let Some(id) = constant else {
            let names = self.sizes.ids.keys();
            let names = names.filter(|(of, _)| *of == module);
            let similar = closest(name, names.map(|(_, name)| *name));
            let help = match similar {
                _ if is_left_open => {
                    "the size is a part of the type, and nothing can leave it open; a List has any \
                     number of elements"
                        .to_string()
                }
                Some(similar) if is_plain => format!("did you mean `{similar}`?"),
                _ => "write a number, or a constant such as `const SIZE = 80`".to_string(),
            };
            let message = "the size of an Array is a number";
            let diag = Diagnostic::new("E0363", span, message, "this is no number");
            diags.push(diag.help(help));
            return None;
        };
        let (_, constant) = self.sizes.constants[id];
        if !is_own && !constant.public {
            let path = self.path(module);
            diags.push(private(
                &written.name.name,
                path,
                "const",
                constant.name.span,
            ));
            return None;
        }
        match self.number_of(id) {
            Ok((value, Whole::UInt64)) => Some(i128::from(value as u64)),
            Ok((value, _)) => Some(i128::from(value)),
            Err(Failed::Wrong) => {
                self.sizes.unknown.get_or_insert(span);
                None
            }
            Err(Failed::Other) => {
                diags.push(
                    not_known(span)
                        .note(constant.name.span, "this constant")
                        .help(
                            "sizes come before everything else: write the number, or a constant that is \
                             made of whole numbers and of other such constants",
                        ),
                );
                None
            }
        }
    }

    fn number_named(&mut self, module: usize, name: &str) -> Calculated {
        match self.sizes.ids.get(&(module, name)) {
            Some(&id) => self.number_of(id),
            None => Err(Failed::Wrong),
        }
    }

    fn number_of(&mut self, id: usize) -> Calculated {
        if let Some(&known) = self.sizes.known.get(&id) {
            return known;
        }
        self.sizes.known.insert(id, Err(Failed::Wrong));
        let (module, constant) = self.sizes.constants[id];
        let outer = std::mem::replace(&mut self.module, module);
        let wanted = constant.ty.as_ref().map(|ty| {
            let name = ty.name.to_string();
            let known = PRIMITIVES.iter().find(|(known, _)| *known == name);
            known.and_then(|(_, ty)| ty.whole()).ok_or(Failed::Other)
        });
        let found = match wanted.transpose() {
            Ok(want) => match self.calculated(&constant.value, want) {
                Ok((_, of)) if want.is_some_and(|want| want != of) => Err(Failed::Wrong),
                found => found,
            },
            Err(failed) => Err(failed),
        };
        self.module = outer;
        self.sizes.known.insert(id, found);
        found
    }

    /// Follows the same rules for the types of numbers as the checker.
    fn calculated(&mut self, expr: &ast::Expr, want: Option<Whole>) -> Calculated {
        let literal = |number: i128| {
            let of = want.unwrap_or(Whole::Int);
            let (lowest, highest) = of.limits();
            let highest = match of {
                Whole::UInt64 => u64::MAX.into(),
                _ => highest.into(),
            };
            match (lowest.into()..=highest).contains(&number) {
                true => Ok((number as i64, of)),
                false => Err(Failed::Wrong),
            }
        };
        match &expr.kind {
            ast::ExprKind::Int(number) => literal((*number).into()),
            ast::ExprKind::LargeInt(number) => literal((*number).into()),
            ast::ExprKind::Name(name) => self.number_named(self.module, name),
            ast::ExprKind::Field { base, name } => {
                let ast::ExprKind::Name(module) = &base.kind else {
                    return Err(Failed::Other);
                };
                match self.imported(module) {
                    Some(module) => self.number_named(module, &name.name),
                    None => Err(Failed::Other),
                }
            }
            ast::ExprKind::Unary(op @ (UnOp::Neg | UnOp::BitNot), operand) => {
                let (value, of) = self.calculated(operand, want.filter(|_| is_open(operand)))?;
                let op = match op {
                    UnOp::BitNot => ConvertOp::Not,
                    _ if !of.has_sign() => return Err(Failed::Wrong),
                    _ => ConvertOp::Neg,
                };
                let value = Convert::new(op, of).run(value);
                Ok((value.map_err(|_| Failed::Wrong)?, of))
            }
            ast::ExprKind::Binary(op, left, right) => {
                let Some(calc) = calculation(*op).filter(|_| !op.is_question()) else {
                    return Err(Failed::Other);
                };
                let ((a, of), (b, other)) = self.both(*op, left, right, want)?;
                if other != if op.is_shift() { Whole::Int } else { of } {
                    return Err(Failed::Wrong);
                }
                let value = Calc::new(calc, of).run(a, b);
                Ok((value.map_err(|_| Failed::Wrong)?, of))
            }
            _ => Err(Failed::Other),
        }
    }

    /// See `Checker::both_sides`.
    #[allow(clippy::type_complexity)]
    fn both(
        &mut self,
        op: BinOp,
        left: &ast::Expr,
        right: &ast::Expr,
        want: Option<Whole>,
    ) -> Result<((i64, Whole), (i64, Whole)), Failed> {
        let (left_want, right_want) = match (is_open(left), is_open(right)) {
            _ if op.is_shift() => (want.filter(|_| is_open(left)), None),
            (true, false) => {
                let right = self.calculated(right, None)?;
                return Ok((self.calculated(left, Some(right.1))?, right));
            }
            (false, true) => {
                let left = self.calculated(left, None)?;
                let right = self.calculated(right, Some(left.1))?;
                return Ok((left, right));
            }
            (true, true) => (want, want),
            (false, false) => (None, None),
        };
        Ok((
            self.calculated(left, left_want)?,
            self.calculated(right, right_want)?,
        ))
    }

    /// The type with these elements, of which there are `size`.
    pub fn array(
        &mut self,
        item: Type,
        size: usize,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> Type {
        self.apply(super::Generic::Array(size), vec![item], span, diags)
    }
}

pub fn not_known(span: Span) -> Diagnostic {
    let message = "the size of this Array is not known yet";
    Diagnostic::new("E0363", span, message, "no whole number is known for this")
}
