//! Operators with the types in `std/vectors`. They call functions in there.

use cns_syntax::ast::{BinOp, Ident};
use cns_syntax::{Span, VECTORS};

use crate::check::{Checker, error};
use crate::hir::{Arg, Expr, ExprKind, FuncId, Type};
use crate::numbers::number_help;
use crate::types::Types;

/// The function for this, without the size at its end, then that size, and the type of the result.
pub fn operator(
    op: BinOp,
    left: Type,
    right: Type,
    types: &Types,
) -> Option<(&'static str, usize, Type)> {
    use BinOp::{Add, Div, Mul, Sub};
    let (name, ty) = match op {
        Add if left == right => ("add", left),
        Sub if left == right => ("sub", left),
        Mul if left == right => ("mul", left),
        Div if left == right => ("div", left),
        Mul if right == Type::Float => ("scale", left),
        Div if right == Type::Float => ("part", left),
        Mul if left == Type::Float => ("times", right),
        _ => return None,
    };
    Some((name, types.vector(ty)?, ty))
}

/// The functions for the operators.
const OPERATORS: [&str; 8] = ["add", "sub", "mul", "div", "scale", "times", "part", "neg"];

/// What to do instead of one that does not work, with another vector or a number. All else has a help of its own.
pub fn help(op: BinOp, left: &Expr, right: &Expr, types: &Types) -> Option<String> {
    use BinOp::{Add, Div, Eq, Ge, Gt, Le, Lt, Mul, Ne, Sub};
    let sizes = [left, right].map(|side| types.vector(side.ty));
    let number = match sizes {
        [None, None] => return None,
        [Some(a), Some(b)] if a != b => {
            return Some("both need the same number of Floats".to_string());
        }
        [Some(_), Some(_)] => None,
        [Some(_), None] => Some(right),
        [None, Some(_)] => Some(left),
    };
    // Gives nothing for what is no number.
    let as_float = match number {
        Some(number) if number.ty != Type::Float => Some(number_help(number, Type::Float)?),
        _ => None,
    };
    let help = match op {
        Lt | Le | Gt | Ge => "vectors have no order; compare what `length()` gives",
        Add | Sub | Eq | Ne => "this needs a vector on both sides",
        Div if sizes[0].is_none() => "a number cannot be divided by a vector",
        Mul | Div => return as_float,
        _ => "vectors have `+`, `-`, `*`, `/`, `==` and `!=`",
    };
    Some(help.to_string())
}

impl Checker<'_, '_> {
    /// Calls the function with this name for vectors of this size.
    pub fn call_vectors(
        &mut self,
        name: &str,
        size: usize,
        ty: Type,
        args: Vec<Expr>,
        span: Span,
    ) -> Expr {
        let name = Ident {
            name: format!("%vectors.{name}{size}"),
            span,
        };
        // It is there if the type is.
        let Some((index, _)) = self.signature(&name) else {
            return error(span);
        };
        let func = self.function_for(index, Vec::new(), &name, span);
        let args = args.into_iter().map(Arg::Value).collect();
        let kind = ExprKind::Call(func, args);
        Expr { kind, ty, span }
    }

    /// The name of this function, without a size at its end, if a constant can call it: one for an operator, or `new`.
    pub fn vector_function(&self, func: FuncId) -> Option<&'static str> {
        let is_it = |index: Option<usize>| index.is_some_and(|at| self.signatures[at].id == func);
        let module = self.types.vectors?;
        VECTORS.iter().find_map(|&(name, size)| {
            let ty = self.types.vector_type(name)?;
            if is_it(self.members.get(&(ty, "new")).copied()) {
                return Some("new");
            }
            OPERATORS.into_iter().find(|operator| {
                let name = format!("{operator}{size}");
                is_it(self.function_index(module, &name))
            })
        })
    }
}
