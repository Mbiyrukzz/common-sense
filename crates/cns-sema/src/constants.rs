//! Constants, as in `const LIMIT = 10`. The compiler calculates each one once, and its value stands wherever its name does.
//! So nothing after the checker knows that there are any.
//!
//! What calculates here is the code of the VM, so a constant is the same as what a function would give.

use std::cmp::Ordering;
use std::collections::HashMap;

use cns_bytecode::Decimal;
use cns_bytecode::whole::{Calc, CalcOp, Convert, ConvertOp, Wrong, round};
use cns_syntax::ast::{self, Ident};
use cns_syntax::{Diagnostic, Program, Span};
use cns_vm::{append_float, append_float32, calendar, decimal, floats};

use crate::arrays::{fixed, fixed_element, fixed_size};
use crate::check::Checker;
use crate::hir::{
    Arg, BinOp, Element, Expr, ExprKind, FuncId, Method, Native, RawOp, Step, Type, UnOp, Whole,
    calculation, wrapping,
};
use crate::types::{Types, builtin_name, is_builtin};

/// The constants of all modules.
pub struct Constants<'p> {
    all: Vec<Constant<'p>>,
    /// Positions in `all`, by module and name.
    ids: HashMap<(usize, &'p str), usize>,
}

struct Constant<'p> {
    module: usize,
    declared: &'p ast::Constant,
    state: State,
}

enum State {
    Waiting,
    /// Somebody is just doing it. Whoever asks now asks for something that needs itself.
    Busy,
    /// Only consists of values that are written down.
    Known(Expr),
    /// The reason was reported.
    Wrong,
}

impl<'p> Constants<'p> {
    pub fn new(program: &'p Program) -> Self {
        let count = program.modules.iter().map(|m| m.file.constants.len());
        Constants {
            all: Vec::with_capacity(count.sum()),
            ids: HashMap::new(),
        }
    }

    /// Adds one, unless its name means something else already. `func` is where a function with this name is.
    pub fn declare(
        &mut self,
        module: usize,
        declared: &'p ast::Constant,
        func: Option<Span>,
        types: &Types,
        diags: &mut Vec<Diagnostic>,
    ) {
        let name = &declared.name;
        let twice = |first: Span| {
            let message = format!("`{}` is already defined in this file", name.name);
            Diagnostic::new("E0301", name.span, message, "defined again here")
                .note(first, "first definition")
        };
        let known = self.ids.get(&(module, name.name.as_str()));
        let known = known.map(|&id| self.all[id].declared.name.span);
        if is_builtin(&name.name) {
            diags.push(builtin_name(name));
        } else if crate::check::is_builtin_function(&name.name) {
            let message = format!("`{}` is built in", name.name);
            let label = "choose another name";
            diags.push(Diagnostic::new("E0301", name.span, message, label));
        } else if let Some(first) = known.or(func).or_else(|| types.declared_at(&name.name)) {
            diags.push(twice(first));
        } else if types.imported(&name.name).is_some() {
            let message = format!("`{}` is also the name of a module", name.name);
            let help = "give the module another name, as in `import shop/orders as o`";
            let diag = Diagnostic::new("E0301", name.span, message, "already imported");
            diags.push(diag.help(help));
        } else {
            self.ids.insert((module, &name.name), self.all.len());
        }
        if let Some(ty) = &declared.ty
            && declared.public
        {
            types.check_exposed(ty, name, diags);
        }
        // Even if it has no name, its value can have mistakes.
        self.all.push(Constant {
            module,
            declared,
            state: State::Waiting,
        });
    }

    pub fn find(&self, module: usize, name: &str) -> Option<&'p ast::Constant> {
        let id = *self.ids.get(&(module, name))?;
        Some(self.all[id].declared)
    }

    /// The names of those in a module, or only of those that others can use.
    pub fn names(&self, module: usize, only_public: bool) -> impl Iterator<Item = &'p str> + '_ {
        let ids = self.ids.iter().filter(move |((of, _), id)| {
            *of == module && (self.all[**id].declared.public || !only_public)
        });
        ids.map(|((_, name), _)| *name)
    }
}

/// Why there is no value.
enum Failed {
    /// This part is nothing that the compiler can calculate.
    Unknown(Span),
    /// This calculation has no result, as `1 / 0`.
    Nothing(Span, String),
}

type Calculated<T> = Result<T, Failed>;

/// The name of a function for vectors, as `Checker::vector_function` gives it.
type Vectors<'a> = &'a dyn Fn(FuncId) -> Option<&'static str>;

impl Checker<'_, '_> {
    /// Calculates all constants, whether somebody uses them or not.
    pub fn calculate_constants(&mut self) {
        for id in 0..self.constants.all.len() {
            if let State::Waiting = self.constants.all[id].state {
                self.calculate(id);
            }
        }
    }

    /// The value of a constant in this file, if `name` is one and no variable hides it.
    pub fn own_constant(&mut self, name: &Ident) -> Option<Expr> {
        if self.lookup(&name.name).is_some() {
            return None;
        }
        let key = (self.types.module, name.name.as_str());
        let id = *self.constants.ids.get(&key)?;
        Some(self.use_of(id, name.span))
    }

    /// The value of a constant that another module shares.
    pub fn shared_constant(&mut self, module: usize, name: &Ident, span: Span) -> Option<Expr> {
        let id = *self.constants.ids.get(&(module, name.name.as_str()))?;
        let is_public = self.constants.all[id].declared.public;
        is_public.then(|| self.use_of(id, span))
    }

    fn use_of(&mut self, id: usize, span: Span) -> Expr {
        let value = self.value_of(id, span);
        self.note_functions(&value);
        value
    }

    fn value_of(&mut self, id: usize, span: Span) -> Expr {
        if let State::Waiting = self.constants.all[id].state {
            self.calculate(id);
        }
        let constant = &mut self.constants.all[id];
        match &constant.state {
            State::Known(value) => return placed(value, span),
            State::Busy => {
                let name = &constant.declared.name;
                let message = format!("the value of `{}` needs itself", name.name);
                let diag = Diagnostic::new("E0362", span, message, "used here");
                self.diags.push(diag.note(name.span, "to calculate this"));
                constant.state = State::Wrong;
            }
            State::Wrong | State::Waiting => {}
        }
        crate::check::error(span)
    }

    fn calculate(&mut self, id: usize) {
        let Constant {
            module, declared, ..
        } = self.constants.all[id];
        self.constants.all[id].state = State::Busy;
        // This can be in the middle of another one, in another file.
        let outer = std::mem::replace(&mut self.types.module, module);
        let scopes = std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
        let names = std::mem::take(&mut self.types.scope);
        let before = self.diags.len();
        let value = self.constant(declared);
        self.types.module = outer;
        self.scopes = scopes;
        self.types.scope = names;
        let state = &mut self.constants.all[id].state;
        *state = match value {
            // One that needs itself was found on the way.
            Some(value) if before == self.diags.len() => State::Known(value),
            _ => State::Wrong,
        };
    }

    fn constant(&mut self, declared: &ast::Constant) -> Option<Expr> {
        let want = declared.ty.as_ref();
        let want = want.map(|ty| (self.types.resolve(ty, self.diags), ty.span));
        let before = self.diags.len();
        let value = self.value(&declared.value, want.map(|(ty, _)| ty));
        if let Some((ty, span)) = want {
            let name = format!("declared as {}", self.types.name(ty));
            self.expect_type(&value, ty, |diag| diag.note(span, name));
        }
        // What is wrong in it was reported.
        if value.ty == Type::Error || self.diags.len() > before {
            return None;
        }
        let ty = self.types.name(value.ty);
        let name = &declared.name;
        let func = format!(
            "write a function that gives it: `fn {}() -> {ty} {{ return ... }}`",
            name.name.to_lowercase()
        );
        if self.types.moves(value.ty) {
            let message = format!("a constant cannot be {ty}");
            let label = "only what is copied when it is used can be a constant";
            let diag = Diagnostic::new("E0360", value.span, message, label);
            self.diags.push(diag.help(func));
            return None;
        }
        if declared.public && want.is_none() {
            self.types.check_shared(value.ty, name, self.diags);
        }
        let ty = value.ty;
        match calculate(value, &|func| self.vector_function(func)) {
            Ok(value) => Some(Expr { ty, ..value }),
            Err(Failed::Unknown(span)) => {
                let message = "this cannot be in a constant";
                let label =
                    "the compiler only calculates with values, operators and other constants";
                let diag = Diagnostic::new("E0360", span, message, label);
                self.diags.push(diag.help(func));
                None
            }
            Err(Failed::Nothing(span, why)) => {
                let diag = Diagnostic::new("E0361", span, "this has no result", why);
                self.diags.push(diag);
                None
            }
        }
    }
}

/// The same value, as if it was written at another place.
fn placed(value: &Expr, span: Span) -> Expr {
    let kind = match &value.kind {
        ExprKind::Unary(op, of) => ExprKind::Unary(*op, Box::new(placed(of, span))),
        ExprKind::Struct(fields) => {
            let fields = fields.iter();
            ExprKind::Struct(fields.map(|(at, of)| (*at, placed(of, span))).collect())
        }
        ExprKind::Variant(which, values) => {
            let values = values.iter().map(|of| placed(of, span));
            ExprKind::Variant(*which, values.collect())
        }
        kind => kind.clone(),
    };
    Expr {
        kind,
        ty: value.ty,
        span,
    }
}

/// The whole number that this is, if the compiler can calculate it.
pub fn whole_value(expr: &Expr) -> Option<i64> {
    match calculate(expr.clone(), &|_| None).ok()?.kind {
        ExprKind::Int(value) => Some(value),
        _ => None,
    }
}

/// The field of a struct that is a value.
fn field(of: Expr, index: usize) -> Option<Expr> {
    match of.kind {
        ExprKind::Struct(fields) => {
            let mut fields = fields.into_iter();
            Some(fields.find(|(at, _)| *at == index)?.1)
        }
        _ => None,
    }
}

/// Turns this into a value without anything left to do.
fn calculate(expr: Expr, vectors: Vectors) -> Calculated<Expr> {
    let Expr { kind, ty, span } = expr;
    let calculate = |expr: Expr| calculate(expr, vectors);
    let all = |values: Vec<Expr>| values.into_iter().map(calculate).collect();
    let kind = match kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Decimal(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Fixed(_) => kind,
        ExprKind::List(values) if matches!(ty, Type::Array(_)) => {
            let values: Calculated<Vec<Expr>> = all(values);
            fixed(ExprKind::List(values?), ty, span)
        }
        ExprKind::Filled(value, size) => {
            let value = Box::new(calculate(*value)?);
            fixed(ExprKind::Filled(value, size), ty, span)
        }
        ExprKind::Element(element) => {
            let Element { of, key, path } = *element;
            let (of, key) = (calculate(of)?, calculate(key)?);
            let (Some(size), ExprKind::Int(at)) = (fixed_size(&of), &key.kind) else {
                return Err(Failed::Unknown(span));
            };
            let found = usize::try_from(*at).ok();
            let Some(mut found) = found.and_then(|at| fixed_element(&of, at)).cloned() else {
                let why = format!("there are only {size} elements");
                return Err(Failed::Nothing(span, why));
            };
            for step in path {
                let Step::Field(index) = step else {
                    return Err(Failed::Unknown(span));
                };
                found = field(found, index).ok_or(Failed::Unknown(span))?;
            }
            found.kind
        }
        ExprKind::Method { on, base, args } => {
            let base = calculate(*base)?;
            let size = fixed_size(&base).ok_or(Failed::Unknown(span))?;
            let args: Calculated<Vec<Expr>> = all(args);
            match (on, &args?[..]) {
                (Method::Len, _) => ExprKind::Int(size as i64),
                (Method::Get, [at]) => {
                    let ExprKind::Int(at) = at.kind else {
                        return Err(Failed::Unknown(span));
                    };
                    let found = usize::try_from(at).ok();
                    match found.and_then(|at| fixed_element(&base, at)) {
                        Some(found) => ExprKind::Variant(0, vec![found.clone()]),
                        None => ExprKind::Variant(1, Vec::new()),
                    }
                }
                _ => return Err(Failed::Unknown(span)),
            }
        }
        ExprKind::Struct(fields) => {
            let fields = fields.into_iter();
            let fields = fields.map(|(at, value)| Ok((at, calculate(value)?)));
            ExprKind::Struct(fields.collect::<Calculated<_>>()?)
        }
        ExprKind::Variant(which, values) => {
            let values: Calculated<Vec<Expr>> = all(values);
            ExprKind::Variant(which, values?)
        }
        ExprKind::Field(base, index) => {
            let found = field(calculate(*base)?, index);
            found.ok_or(Failed::Unknown(span))?.kind
        }
        ExprKind::Unary(op, of) => unary(op, calculate(*of)?, span)?,
        ExprKind::Low(of) => convert(ConvertOp::Low, ty, &calculate(*of)?, span)?,
        ExprKind::SwapBytes(of) => convert(ConvertOp::SwapBytes, ty, &calculate(*of)?, span)?,
        ExprKind::Wrapping(op, left, right) => whole(
            wrapping(op),
            ty,
            &calculate(*left)?,
            &calculate(*right)?,
            span,
        )?,
        // The right side only counts if it is needed, as in a program.
        ExprKind::Binary(op @ (BinOp::And | BinOp::Or), left, right) => {
            match calculate(*left)?.kind {
                ExprKind::Bool(is) if is == (op == BinOp::Or) => ExprKind::Bool(is),
                _ => calculate(*right)?.kind,
            }
        }
        ExprKind::Binary(op, left, right) => {
            binary(op, &calculate(*left)?, &calculate(*right)?, span)?
        }
        ExprKind::ToInt(of) => {
            let of = calculate(*of)?;
            let to = ty.whole().ok_or(Failed::Unknown(span))?;
            match of.kind {
                ExprKind::Int(_) => {
                    let from = of.ty.whole().unwrap_or(Whole::Int);
                    convert(ConvertOp::from_whole(from), ty, &of, span)?
                }
                ExprKind::Float(value) => {
                    ExprKind::Int(to.from_float(value).map_err(|wrong| failed(wrong, span))?)
                }
                _ => {
                    let value = decimal::to_int(number(&of).ok_or(Failed::Unknown(span))?);
                    ExprKind::Int(value.ok_or(failed(Wrong::Number(to), span))?)
                }
            }
        }
        ExprKind::ToFloat(of) => {
            let of = calculate(*of)?;
            ExprKind::Float(match of.kind {
                ExprKind::Int(value) => {
                    let from = of.ty.whole().unwrap_or(Whole::Int);
                    let op = ConvertOp::to_float(from, ty == Type::Float32);
                    op.map_or(value as f64, |op| {
                        Convert::new(op, Whole::Int).to_float(value)
                    })
                }
                ExprKind::Float(value) => rounded(value, ty),
                _ => decimal::to_float(number(&of).ok_or(Failed::Unknown(span))?),
            })
        }
        ExprKind::Format(parts) => {
            let mut text = String::new();
            for part in parts {
                let part = calculate(part)?;
                match (&part.kind, part.ty) {
                    (ExprKind::Str(part), _) => text.push_str(part),
                    (ExprKind::Int(value), Type::Int | Type::Small(_)) => {
                        text.push_str(&part.ty.whole().unwrap_or(Whole::Int).text(*value));
                    }
                    (ExprKind::Int(value), Type::Date) => {
                        text.push_str(&calendar::date_text(*value));
                    }
                    (ExprKind::Int(value), Type::Duration) => {
                        text.push_str(&calendar::duration_text(*value));
                    }
                    (ExprKind::Bool(value), _) => text.push_str(&value.to_string()),
                    (ExprKind::Float(value), Type::Float32) => {
                        append_float32(*value, &mut text);
                    }
                    (ExprKind::Float(value), _) => append_float(*value, &mut text),
                    _ => {
                        let value = number(&part).ok_or(Failed::Unknown(part.span))?;
                        text.push_str(&value.to_string());
                    }
                }
            }
            ExprKind::Str(text)
        }
        // Of what has one, the number is all that there is.
        ExprKind::Up(of) => calculate(*of)?.kind,
        // The same goes for a Pointer.
        ExprKind::Raw(op @ (RawOp::At | RawOp::Address), args) => {
            let args: Calculated<Vec<Expr>> = all(args);
            match args?.pop().map(|address| address.kind) {
                Some(ExprKind::Int(0)) if op == RawOp::At => {
                    let why = "a Pointer always refers to something, and 0 stands for nothing";
                    return Err(Failed::Nothing(span, why.to_string()));
                }
                Some(address @ ExprKind::Int(_)) => address,
                _ => return Err(Failed::Unknown(span)),
            }
        }
        ExprKind::Native(func, args) => {
            let args: Calculated<Vec<Expr>> = all(args);
            native(func, &args?, span)?
        }
        ExprKind::Call(func, args) => {
            let name = vectors(func).ok_or(Failed::Unknown(span))?;
            let args = args.into_iter().map(|arg| match arg {
                Arg::Value(value) => calculate(value),
                Arg::Mut(_) => Err(Failed::Unknown(span)),
            });
            let args: Calculated<Vec<Expr>> = args.collect();
            vector(name, &args?, span).ok_or(Failed::Unknown(span))?
        }
        _ => return Err(Failed::Unknown(span)),
    };
    Ok(Expr { kind, ty, span })
}

/// As it is kept in this type.
fn rounded(value: f64, ty: Type) -> f64 {
    match ty {
        Type::Float32 => round(value),
        _ => value,
    }
}

/// Why something with whole numbers has no result.
fn failed(wrong: Wrong, span: Span) -> Failed {
    let why = match wrong {
        Wrong::DividedByZero => BY_ZERO.to_string(),
        Wrong::Result(of) | Wrong::Number(of) => {
            format!("does not fit into {}", of.with_article())
        }
        Wrong::Moved { by, of } => {
            format!(
                "moves the bits by {by}, but they can only be moved by 0 to {}",
                of.bits()
            )
        }
    };
    Failed::Nothing(span, why)
}

/// Calculates with two whole numbers of a type. The result has it as well, unless it is a Bool.
fn whole(op: CalcOp, ty: Type, a: &Expr, b: &Expr, span: Span) -> Calculated<ExprKind> {
    let (Some(of), ExprKind::Int(a), ExprKind::Int(b)) = (ty.whole(), &a.kind, &b.kind) else {
        return Err(Failed::Unknown(span));
    };
    let calc = Calc::new(op, of);
    let value = calc.run(*a, *b).map_err(|wrong| failed(wrong, span))?;
    Ok(match calc.compares() {
        true => ExprKind::Bool(value != 0),
        false => ExprKind::Int(value),
    })
}

/// Makes a whole number of this type from another one.
fn convert(op: ConvertOp, ty: Type, from: &Expr, span: Span) -> Calculated<ExprKind> {
    let (Some(of), ExprKind::Int(value)) = (ty.whole(), &from.kind) else {
        return Err(Failed::Unknown(span));
    };
    let value = Convert::new(op, of).run(*value);
    Ok(ExprKind::Int(value.map_err(|wrong| failed(wrong, span))?))
}

/// A Decimal can have a minus in front of it.
fn number(expr: &Expr) -> Option<Decimal> {
    match &expr.kind {
        ExprKind::Decimal(value) => {
            Decimal::new(i128::try_from(value.coefficient).ok()?, value.scale)
        }
        ExprKind::Unary(UnOp::Neg, of) => number(of).map(decimal::neg),
        _ => None,
    }
}

/// The other way round.
fn written(value: Decimal, span: Span) -> ExprKind {
    let size = ExprKind::Decimal(ast::Decimal {
        coefficient: value.coefficient().unsigned_abs(),
        scale: value.scale(),
    });
    match value.coefficient() < 0 {
        true => ExprKind::Unary(
            UnOp::Neg,
            Box::new(Expr {
                kind: size,
                ty: Type::Decimal,
                span,
            }),
        ),
        false => size,
    }
}

const TOO_MANY_DIGITS: &str = "has too many digits for a Decimal";
const BY_ZERO: &str = "divides by zero";

fn unary(op: UnOp, of: Expr, span: Span) -> Calculated<ExprKind> {
    Ok(match (op, &of.kind) {
        (UnOp::Neg, ExprKind::Int(value)) if of.ty == Type::Duration => {
            let value = value.checked_neg();
            ExprKind::Int(value.ok_or(failed(Wrong::Result(Whole::Int), span))?)
        }
        (UnOp::Neg, ExprKind::Int(_)) => convert(ConvertOp::Neg, of.ty, &of, span)?,
        (UnOp::BitNot, _) => convert(ConvertOp::Not, of.ty, &of, span)?,
        (UnOp::Neg, ExprKind::Float(value)) => ExprKind::Float(-value),
        (UnOp::Not, ExprKind::Bool(value)) => ExprKind::Bool(!value),
        (UnOp::Neg, _) => {
            let value = number(&of).ok_or(Failed::Unknown(span))?;
            written(decimal::neg(value), span)
        }
        _ => return Err(Failed::Unknown(span)),
    })
}

fn binary(op: BinOp, a: &Expr, b: &Expr, span: Span) -> Calculated<ExprKind> {
    use BinOp::*;
    if let Some(is) = match op {
        Eq => same(a, b),
        Ne => same(a, b).map(|is| !is),
        // With a Float that is no number, each of these is false.
        Lt | Le | Gt | Ge => {
            let order = order(a, b).ok_or(Failed::Unknown(span))?;
            Some(order.is_some_and(|order| match op {
                Lt => order.is_lt(),
                Le => order.is_le(),
                Gt => order.is_gt(),
                _ => order.is_ge(),
            }))
        }
        _ => None,
    } {
        return Ok(ExprKind::Bool(is));
    }
    let nothing = |why: &str| Failed::Nothing(span, why.to_string());
    if let (ExprKind::Int(_), ExprKind::Int(_)) = (&a.kind, &b.kind) {
        let calc = calculation(op).ok_or(Failed::Unknown(span))?;
        // Durations and what they are multiplied with are kept in the same way.
        let ty = a.ty.whole().map_or(Type::Int, Type::from);
        return whole(calc, ty, a, b, span);
    }
    if let (ExprKind::Float(one), ExprKind::Float(other)) = (&a.kind, &b.kind) {
        let value = match op {
            Add => one + other,
            Sub => one - other,
            Mul => one * other,
            Div => one / other,
            Rem => one % other,
            _ => return Err(Failed::Unknown(span)),
        };
        return Ok(ExprKind::Float(rounded(value, a.ty)));
    }
    let (Some(a), Some(b)) = (number(a), number(b)) else {
        return Err(Failed::Unknown(span));
    };
    let value = match op {
        Div | Rem if b.coefficient() == 0 => return Err(nothing(BY_ZERO)),
        Add => decimal::add(a, b),
        Sub => decimal::sub(a, b),
        Mul => decimal::mul(a, b),
        Div => decimal::div(a, b),
        Rem => decimal::rem(a, b),
        _ => return Err(Failed::Unknown(span)),
    };
    Ok(written(value.ok_or(nothing(TOO_MANY_DIGITS))?, span))
}

/// Which of two values comes first. Inside is nothing if a Float is no number.
fn order(a: &Expr, b: &Expr) -> Option<Option<Ordering>> {
    Some(match (&a.kind, &b.kind) {
        (ExprKind::Int(one), ExprKind::Int(other)) => Some(match a.ty {
            Type::Small(Whole::UInt64) => (*one as u64).cmp(&(*other as u64)),
            _ => one.cmp(other),
        }),
        (ExprKind::Float(a), ExprKind::Float(b)) => a.partial_cmp(b),
        (ExprKind::Str(a), ExprKind::Str(b)) => Some(a.cmp(b)),
        _ => Some(decimal::compare(number(a)?, number(b)?)),
    })
}

fn same(a: &Expr, b: &Expr) -> Option<bool> {
    let all = |pairs: Vec<(&Expr, &Expr)>| {
        let mut each = pairs.into_iter().map(|(a, b)| same(a, b));
        each.try_fold(true, |all, is| Some(all & is?))
    };
    match (&a.kind, &b.kind) {
        (ExprKind::Bool(a), ExprKind::Bool(b)) => Some(a == b),
        (ExprKind::Variant(a, one), ExprKind::Variant(b, other)) => match a == b {
            true => all(one.iter().zip(other).collect()),
            false => Some(false),
        },
        (ExprKind::Struct(one), ExprKind::Struct(other)) => {
            // Each lists its fields in an order of its own.
            let field = |index| other.iter().find(|(at, _)| *at == index);
            let pairs = one.iter().map(|(at, a)| Some((a, &field(*at)?.1)));
            all(pairs.collect::<Option<Vec<_>>>()?)
        }
        (ExprKind::Fixed(one), ExprKind::Fixed(other)) => {
            if let (ExprKind::Filled(a, _), ExprKind::Filled(b, _)) = (&one.kind, &other.kind) {
                return same(a, b);
            }
            let pair = |at| Some((fixed_element(one, at)?, fixed_element(other, at)?));
            all((0..fixed_size(one)?).map(pair).collect::<Option<_>>()?)
        }
        _ => order(a, b).map(|order| order == Some(Ordering::Equal)),
    }
}

/// What a function in `std/vectors` gives.
fn vector(name: &str, args: &[Expr], span: Span) -> Option<ExprKind> {
    let numbers = |arg: &Expr| match &arg.kind {
        ExprKind::Float(value) => Some(vec![*value]),
        ExprKind::Struct(fields) => {
            let of = |(at, field): &(usize, Expr)| match field.kind {
                ExprKind::Float(value) => Some((*at, value)),
                _ => None,
            };
            let mut all = fields.iter().map(of).collect::<Option<Vec<_>>>()?;
            all.sort_by_key(|(at, _)| *at);
            Some(all.into_iter().map(|(_, value)| value).collect())
        }
        _ => None,
    };
    let args = args.iter().map(numbers).collect::<Option<Vec<_>>>()?;
    let all: Vec<f64> = match (name, &args[..]) {
        ("new", values) => values.concat(),
        ("neg", [a]) => a.iter().map(|a| -a).collect(),
        // If one of both is a Float, it is for all numbers of the other one.
        (_, [a, b]) => {
            let both = a.iter().cycle().zip(b.iter().cycle());
            let results = both.take(a.len().max(b.len())).map(|(a, b)| match name {
                "add" => a + b,
                "sub" => a - b,
                "div" | "part" => a / b,
                _ => a * b,
            });
            results.collect()
        }
        _ => return None,
    };
    let fields = all.into_iter().map(|value| Expr {
        kind: ExprKind::Float(value),
        ty: Type::Float,
        span,
    });
    Some(ExprKind::Struct(fields.enumerate().collect()))
}

/// The few built-in functions that make a value.
fn native(func: Native, args: &[Expr], span: Span) -> Calculated<ExprKind> {
    if func.calculates() {
        let float = |arg: Option<&Expr>| match arg.map(|arg| &arg.kind) {
            Some(ExprKind::Float(value)) => *value,
            _ => 0.0,
        };
        let value = floats::calculate(func, float(args.first()), float(args.get(1)));
        return Ok(ExprKind::Float(value));
    }
    if let (Native::FloatBits, Some(ExprKind::Float(value))) =
        (func, args.first().map(|arg| &arg.kind))
    {
        return Ok(ExprKind::Int(floats::bits(*value)));
    }
    let ints: Vec<i64> = args
        .iter()
        .filter_map(|arg| match arg.kind {
            ExprKind::Int(value) => Some(value),
            _ => None,
        })
        .collect();
    Ok(match (func, &ints[..]) {
        (Native::IntToDecimal, &[value]) => written(Decimal::from(value), span),
        (Native::UIntToDecimal, &[value]) => written(Decimal::from(value as u64), span),
        (Native::FloatFromBits, &[bits]) => ExprKind::Float(f64::from_bits(bits as u64)),
        (Native::NewDate, &[year, month, day]) => {
            let date = calendar::new_date(year, month, day);
            ExprKind::Int(
                date.map_err(|_| Failed::Nothing(span, "there is no such date".to_string()))?,
            )
        }
        _ => return Err(Failed::Unknown(span)),
    })
}
