//! Numbers: which type those in the source have, and how one of them becomes another.

use cns_syntax::ast::{self, BinOp, Ident};
use cns_syntax::{Diagnostic, Span};

use crate::check::{Checker, error};
use crate::functions::PASS_ON;
use crate::hir::*;

/// The function on each type of whole numbers that takes the lowest bits of another one.
const LOW: &str = "low";

/// The type that a built-in function such as `to_int` makes a number of.
pub fn conversion(name: &str) -> Option<Type> {
    Some(match name {
        "to_int" => Type::Int,
        "to_float" => Type::Float,
        "to_decimal" => Type::Decimal,
        "to_float32" => Type::Float32,
        "to_int8" => Type::Small(Whole::Int8),
        "to_int16" => Type::Small(Whole::Int16),
        "to_int32" => Type::Small(Whole::Int32),
        "to_uint8" => Type::Small(Whole::UInt8),
        "to_uint16" => Type::Small(Whole::UInt16),
        "to_uint32" => Type::Small(Whole::UInt32),
        "to_uint64" => Type::Small(Whole::UInt64),
        _ => return None,
    })
}

/// The name of the function that makes this from a number.
fn function_to(ty: Type) -> Option<String> {
    let name = match ty {
        Type::Int => "to_int".to_string(),
        Type::Float => "to_float".to_string(),
        Type::Decimal => "to_decimal".to_string(),
        Type::Float32 => "to_float32".to_string(),
        Type::Small(of) => format!("to_{}", of.name().to_lowercase()),
        _ => return None,
    };
    Some(name)
}

/// Whether the type of this follows from what is around it. That is so for numbers in the source, and for what is
/// calculated from them alone.
pub fn is_open(expr: &ast::Expr) -> bool {
    match &expr.kind {
        ast::ExprKind::Int(_) | ast::ExprKind::LargeInt(_) | ast::ExprKind::Float(_) => true,
        ast::ExprKind::Unary(UnOp::Neg | UnOp::BitNot, of) => is_open(of),
        ast::ExprKind::Binary(op, left, right) if !op.is_question() => {
            is_open(left) && (op.is_shift() || is_open(right))
        }
        _ => false,
    }
}

/// The lowest and the highest number of a type.
fn limits(of: Whole) -> (i128, i128) {
    match of {
        Whole::UInt64 => (0, u64::MAX.into()),
        _ => {
            let (lowest, highest) = of.limits();
            (lowest.into(), highest.into())
        }
    }
}

/// How to make a number of another type from this one.
pub fn number_help(expr: &Expr, want: Type) -> Option<String> {
    let to = function_to(want)?;
    let from = expr.ty;
    if from == Type::String && (want == Type::Float32 || want.whole().is_some()) {
        let (reads, own) = match want {
            Type::Float32 => ("parse_float", Type::Float),
            _ => ("parse_int", Type::Int),
        };
        let help = format!("`.{reads}()` reads a number, and gives an Option");
        return Some(match own == want {
            true => help,
            false => format!("{help}; `{to}(...)` converts what is in it"),
        });
    }
    function_to(from)?;
    let whole = from.whole();
    Some(match (want, &expr.kind) {
        (Type::Float | Type::Float32, ExprKind::Int(n)) if from == Type::Int => {
            format!("write `{n}.0`")
        }
        (Type::Decimal, ExprKind::Int(n)) if from == Type::Int => format!("write `{n}d`"),
        (Type::Decimal, ExprKind::Float(f)) if (1e-5..1e16).contains(f) => {
            format!("write `{f:?}d`")
        }
        (Type::Decimal, _) if whole.is_none() => {
            "a Float is not exact, so it is better to use Decimal from the start; \
             `to_string(...).parse_decimal()` takes the digits that `print` shows"
                .to_string()
        }
        (Type::Float, _) if from == Type::Decimal => {
            "`to_float(...)` gives the nearest Float, which is not exact".to_string()
        }
        (Type::Float32, _) if from == Type::Decimal => {
            "`to_float32(to_float(...))` gives the nearest Float32, which is not exact".to_string()
        }
        (Type::Float32, _) if from == Type::Float => {
            "`to_float32(...)` gives the nearest Float32, which has fewer digits".to_string()
        }
        (Type::Float | Type::Float32 | Type::Decimal, _) => format!("convert it with `{to}(...)`"),
        (Type::Int, _) if whole.is_none() => {
            "`to_int(...)` converts it, dropping the fraction".to_string()
        }
        (_, _) if from == Type::Decimal => {
            format!("`{to}(to_int(...))` converts it, dropping the fraction")
        }
        (_, _) if whole.is_none() => {
            format!(
                "`{to}(...)` converts it, dropping the fraction, and stops the program if the rest does not fit"
            )
        }
        _ if is_wider(from, want) => format!("convert it with `{to}(...)`"),
        _ => format!("`{to}(...)` converts it, and stops the program if it does not fit"),
    })
}

/// Whether each whole number of one type is also one of the other.
fn is_wider(from: Type, to: Type) -> bool {
    from.whole()
        .zip(to.whole())
        .is_some_and(|(from, to)| to.holds(from))
}

/// The same for the two sides of an operator. This never says something that could lose digits, if there is
/// another way.
pub fn sides_help(left: &Expr, right: &Expr) -> Option<String> {
    let help = |from: &Expr, to: &Expr| {
        let is_exact = match to.ty {
            Type::Decimal => true,
            Type::Float => from.ty != Type::Decimal,
            Type::Float32 => from.ty.whole().is_some(),
            to => is_wider(from.ty, to),
        };
        is_exact
            .then(|| crate::check::conversion_help(from, to.ty))
            .flatten()
    };
    let exact = help(left, right).or_else(|| help(right, left));
    exact.or_else(|| {
        let both = left.ty.whole().is_some() && right.ty.whole().is_some();
        both.then(|| number_help(right, left.ty)).flatten()
    })
}

impl Checker<'_, '_> {
    /// A whole number in the source. If the surroundings want a certain type of them, it has that one.
    pub fn whole_number(&mut self, n: i128, want: Option<Type>, span: Span) -> Expr {
        let of = want.and_then(Type::whole).unwrap_or(Whole::Int);
        let (lowest, highest) = limits(of);
        if n < lowest || n > highest {
            // After another mistake, nobody knows which type this should have.
            if want == Some(Type::Error) {
                return error(span);
            }
            let (message, label) = match of {
                Whole::Int => (
                    "number is too large for Int".to_string(),
                    format!("the largest Int is {highest}"),
                ),
                _ => (
                    format!("{n} does not fit into {}", of.with_article()),
                    format!("this goes from {lowest} to {highest}"),
                ),
            };
            self.diags
                .push(Diagnostic::new("E0103", span, message, label));
            return error(span);
        }
        Expr {
            // For a UInt64, this is the one with the same bits.
            kind: ExprKind::Int(n as i64),
            ty: of.into(),
            span,
        }
    }

    /// The same for one with a point.
    pub fn float_number(&mut self, value: f64, want: Option<Type>, span: Span) -> Expr {
        let (value, ty) = match want {
            Some(Type::Float32) => (whole::round(value), Type::Float32),
            _ => (value, Type::Float),
        };
        if value.is_infinite() {
            let label = format!("the largest Float32 is {:e}", f32::MAX);
            let message = "number is too large for Float32";
            self.diags
                .push(Diagnostic::new("E0103", span, message, label));
            return error(span);
        }
        let kind = ExprKind::Float(value);
        Expr { kind, ty, span }
    }

    /// Both sides of an operator. A number in the source takes the type of the other side, and if that is one as
    /// well, the type that is wanted for the result.
    pub fn both_sides(
        &mut self,
        op: BinOp,
        left: &ast::Expr,
        right: &ast::Expr,
        want: Option<Type>,
    ) -> (Expr, Expr) {
        if op.is_shift() {
            // By how much is always an Int.
            let want = want.filter(|_| is_open(left));
            return (self.value(left, want), self.value(right, None));
        }
        // In a comparison, this also goes for an Array.
        let is_array = |expr: &ast::Expr| match &expr.kind {
            ast::ExprKind::List(_) => op.is_question(),
            ast::ExprKind::MethodCall { base, .. } => op.is_question() && self.names_array(base),
            _ => false,
        };
        let arrays = (is_array(left), is_array(right));
        // Any other type would only make a message about `[]` worse.
        let wanted = |of: Type, is_array: bool| {
            Some(of).filter(|ty| !is_array || matches!(ty, Type::Array(_)))
        };
        match (is_open(left) || arrays.0, is_open(right) || arrays.1) {
            (true, false) => {
                let right = self.value(right, None);
                (self.value(left, wanted(right.ty, arrays.0)), right)
            }
            (false, true) => {
                let left = self.value(left, None);
                let right = self.value(right, wanted(left.ty, arrays.1));
                (left, right)
            }
            (true, true) => {
                let want = want.filter(|_| !op.is_question());
                (self.value(left, want), self.value(right, want))
            }
            (false, false) => (self.value(left, None), self.value(right, None)),
        }
    }

    /// `to_int(arg)` and the others like it.
    pub fn number_as(&mut self, to: Type, arg: Expr, span: Span) -> Expr {
        let from = arg.ty;
        if from == to {
            let message = format!("this is already of type {}", self.types.name(to));
            let diag = Diagnostic::new("E0310", arg.span, message, "nothing to convert");
            self.diags.push(diag.help("leave out the function"));
            return error(span);
        }
        if let (Type::Int, Type::Named(_)) = (to, from) {
            return crate::godot::same_as(arg, Type::Int, span);
        }
        let is_float = matches!(from, Type::Float | Type::Float32);
        let is_whole = from.whole().is_some();
        let works = match to {
            Type::Decimal => is_whole,
            Type::Int | Type::Float => is_whole || is_float || from == Type::Decimal,
            _ => is_whole || is_float,
        };
        if !works {
            // What is usually converted to this.
            let wanted = match to {
                Type::Int => Type::Float,
                _ => Type::Int,
            };
            let help = number_help(&arg, to);
            self.expect_type(&arg, wanted, |diag| match help {
                Some(help) => diag.help(help),
                None => diag,
            });
            return error(span);
        }
        if let (Some(of), ExprKind::Int(n), Type::Int) = (to.whole(), &arg.kind, from) {
            // The same as without the function.
            return self.whole_number((*n).into(), Some(of.into()), span);
        }
        let kind = match (to, from) {
            (Type::Decimal, Type::Small(Whole::UInt64)) => {
                ExprKind::Native(Native::UIntToDecimal, vec![arg])
            }
            (Type::Decimal, _) => ExprKind::Native(Native::IntToDecimal, vec![arg]),
            (Type::Float | Type::Float32, _) => ExprKind::ToFloat(Box::new(arg)),
            _ => ExprKind::ToInt(Box::new(arg)),
        };
        Expr { kind, ty: to, span }
    }

    /// `UInt8.low(n)`, or `UInt8.low` if there are no `args`. Gives nothing if this is another function.
    pub fn low(
        &mut self,
        of: Whole,
        name: &Ident,
        args: Option<&[ast::Arg]>,
        span: Span,
    ) -> Option<Expr> {
        if name.name != LOW {
            return None;
        }
        let Some(args) = args else {
            self.not_a_value(of.name(), name, "low(...)");
            return Some(error(span));
        };
        let mut values = Vec::new();
        for arg in args {
            // One that is too large for an Int can only be this.
            let is_large = matches!(arg.expr.kind, ast::ExprKind::LargeInt(_));
            let want = is_large.then_some(Type::Small(Whole::UInt64));
            let value = self.value(&arg.expr, want);
            if arg.mutable {
                self.not_changed(name, value.span, None);
            }
            values.push(value);
        }
        if !self.check_arg_count(name, args.len(), 1, None) {
            return Some(error(span));
        }
        let value = values.remove(0);
        if value.ty.whole().is_none() {
            self.expect_type(&value, Type::Int, |diag| diag);
            return Some(error(span));
        }
        Some(Expr {
            kind: ExprKind::Low(Box::new(value)),
            ty: of.into(),
            span,
        })
    }

    /// Reports that `base.name` is only the name of a function, which is called as `call`.
    pub fn not_a_value(&mut self, base: &str, name: &Ident, call: &str) {
        let message = format!("`{base}.{}` is a function, not a value", name.name);
        self.diags.push(
            Diagnostic::new("E0311", name.span, message, "cannot be used here")
                .help(format!("to call it, write `{base}.{call}`; {PASS_ON}")),
        );
    }

    /// Reports that an operator is for the bits of whole numbers, and not for this.
    pub fn no_bits(&mut self, op: &str, of: &Expr) {
        if of.ty == Type::Error {
            return;
        }
        let message = format!("`{op}` works with the bits of a whole number");
        let label = format!("this is {}", self.types.name(of.ty));
        let mut diag = Diagnostic::new("E0313", of.span, message, label);
        let help = match (of.ty, op) {
            (Type::Bool, "&") => Some("for logical and, write `&&`"),
            (Type::Bool, "|") => Some("for logical or, write `||`"),
            (Type::Bool, "^") => Some("to find out whether two Bools differ, write `!=`"),
            (Type::Bool, "~") => Some("for the opposite of a Bool, write `!`"),
            (Type::Param(_), _) => Some("no trait allows this; write the function for one type"),
            _ => None,
        };
        if let Some(help) = help {
            diag = diag.help(help);
        }
        self.diags.push(diag);
    }
}
