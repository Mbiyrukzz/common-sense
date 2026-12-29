//! Finds the databases that a program opens, and what it asks them. See `docs/queries.md`.
//!
//! This only says what is written in the program. Whether it is right is for a database to say.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cns_syntax::{Program as Source, STD_SQL, Span};

use crate::hir::{self, *};
use crate::ways::{self, Bit, Follower, Literal, What};

/// What a program does with databases. Functions of other packages only count if the project uses them.
#[derive(Debug, Default)]
pub struct Queries {
    pub databases: Vec<Database>,
    pub queries: Vec<Query>,
}

/// A call that opens a database.
#[derive(Debug)]
pub struct Database {
    pub from: From,
    pub span: Span,
    /// The steps that it is given.
    pub steps: Span,
    /// A function that only calls `sql.memory` with the same steps. Nothing if they can be others each
    /// time.
    pub maker: Option<Func>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    /// `sql.open`
    File,
    /// `sql.memory`
    Memory,
    /// `sql.connect`
    Server,
}

/// A call that asks a database or transaction something.
#[derive(Debug)]
pub struct Query {
    /// The query itself.
    pub span: Span,
    pub wants: Wants,
    /// MySQL can do some things only there, as each other query can go to another connection.
    pub in_transaction: bool,
    /// All queries that can get there, as the function can put them together in several ways. Nothing if they depend
    /// on the run, or if there are too many.
    pub texts: Option<Vec<Text>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wants {
    /// `run`, which is for queries without rows.
    Nothing,
    /// The name of `all` or `first`, and what it makes of each row.
    Rows(&'static str, Row),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// Only a value, from the only column.
    Value(Field),
    /// The name of a struct, and its fields. Each has the name of a column.
    Struct {
        name: String,
        fields: Vec<(String, Field)>,
    },
}

/// What a column has to fit into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub kind: Kind,
    /// Whether it can be `null`.
    pub is_option: bool,
}

/// A query as the database gets it. There is one more text than values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub texts: Vec<String>,
    pub values: Vec<Kind>,
    /// For each of them, the first one that is always the same, as it comes from the same variable.
    pub same: Vec<usize>,
    /// Whether there can be more of it, as one of the values is a List, or a part comes from a loop.
    pub can_be_longer: bool,
    /// Whether somebody can really ask this. If not, it only goes together as far as one can see.
    pub is_certain: bool,
    /// Where it is written, from its start to its end.
    pub pieces: Vec<Piece>,
}

/// A text or value in a query. Between two values, there can be several texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    /// The `sql"..."` that it is in.
    pub from: Span,
    /// Which one of the texts or values in there it is.
    pub at: usize,
    pub is_value: bool,
}

impl Text {
    /// Whether a database gets the same, and it is written in the same places.
    pub(crate) fn is_same(&self, other: &Text) -> bool {
        self.texts == other.texts
            && self.values == other.values
            && self.same == other.same
            && self.pieces == other.pieces
    }
}

/// What a `${...}` in a query is, or a field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Int(Whole),
    Float,
    Float32,
    Bool,
    Decimal,
    Text,
    Bytes,
    Date,
    Time,
    Json,
    /// With the names that its variants have in a database. They are only known for what is sent.
    Enum(Vec<String>),
}

/// Looks at all functions in the file that the program starts with, and at those that they need. With `whole`,
/// it is all files of the project. Of any other function, nobody knows for which database it is.
pub fn find(program: &Program, source: &Source, whole: bool) -> Queries {
    let Some(sql) = source.std_module(STD_SQL) else {
        return Queries::default();
    };
    let finder = Finder::new(program, source, sql);
    let mut found = Queries::default();
    let mut seen = HashSet::new();
    let ids = 0..program.funcs.len();
    let own = ids.filter(|&id| match finder.module(id) {
        0 => true,
        module => whole && source.modules[module].package == 0,
    });
    let needed = program.needed(own);
    for (id, func) in program.funcs.iter().enumerate() {
        // The library asks nothing by itself.
        if !needed[id] || finder.module(id) == sql {
            continue;
        }
        let mut asked = Vec::new();
        walk(&func.body, &mut |piece| {
            let hir::Piece::Expr(expr) = piece else {
                return;
            };
            // A generic function is here once for each type.
            if let Some(database) = finder.database(func, expr)
                && !found.databases.iter().any(|all| all.span == database.span)
            {
                found.databases.push(database);
            }
            if let Some((query, wants, in_transaction)) = finder.query(expr)
                && seen.insert((query.span.start, format!("{wants:?}")))
            {
                asked.push((query, wants, in_transaction));
            }
        });
        let mut follower = Follower::new(&finder, func);
        let alone = asked.iter().map(|(query, ..)| follower.alone(query));
        let alone: Vec<Option<Text>> = alone.collect();
        // Most queries are written where somebody asks them.
        let mut others = HashMap::new();
        if alone.iter().any(Option::is_none) {
            let places: Vec<&Expr> = asked.iter().map(|(query, ..)| *query).collect();
            others = follower.follow(&places).unwrap_or_default();
        }
        for ((query, wants, in_transaction), alone) in asked.into_iter().zip(alone) {
            found.queries.push(Query {
                span: query.span,
                wants,
                in_transaction,
                texts: match alone {
                    Some(text) => Some(vec![text]),
                    None => others.remove(&ways::id(query)),
                },
            });
        }
    }
    found.databases.sort_by_key(|database| database.span.start);
    found.queries.sort_by_key(|query| query.span.start);
    found
}

/// Where a query without values is written that has this text.
pub fn written(text: &str, program: &Program, source: &Source) -> Option<Span> {
    let finder = Finder::new(program, source, source.std_module(STD_SQL)?);
    let mut found = None;
    for func in &program.funcs {
        walk(&func.body, &mut |piece| {
            if let hir::Piece::Expr(expr) = piece
                && found.is_none()
                && let Some(literal) = finder.literal(expr)
                && literal.parts.is_empty()
                && *literal.texts[0] == *text
            {
                found = Some(expr.span);
            }
        });
    }
    found
}

pub(crate) struct Finder<'a> {
    program: &'a Program,
    source: &'a Source,
    /// The module `std/sql`.
    sql: usize,
    /// The type `Sql`, if the program has a query.
    query: Option<Type>,
}

impl<'a> Finder<'a> {
    fn new(program: &'a Program, source: &'a Source, sql: usize) -> Self {
        let mut finder = Finder {
            program,
            source,
            sql,
            query: None,
        };
        let mut ids = 0..program.funcs.len();
        let new = ids.find(|&id| finder.name_in_sql(id) == Some("new"));
        finder.query = new.map(|id| program.funcs[id].ret);
        finder
    }

    // For whoever follows the ways through a function.

    pub fn name_in_sql(&self, id: FuncId) -> Option<&'a str> {
        self.in_sql(id).map(|(name, _)| name)
    }

    pub fn query_type(&self) -> Option<Type> {
        self.query
    }

    /// Whether there can be an `Sql` in a value of this type.
    pub fn has_query(&self, ty: Type) -> bool {
        let mut left = vec![ty];
        let mut seen = HashSet::new();
        while let Some(ty) = left.pop() {
            if Some(ty) == self.query {
                return true;
            }
            if !seen.insert(ty) {
                continue;
            }
            match ty {
                Type::Struct(id) => {
                    left.extend(self.program.structs[id].fields.iter().map(|field| field.ty));
                }
                Type::Enum(id) => {
                    let variants = self.program.enums[id].variants.iter();
                    left.extend(variants.flat_map(|variant| &variant.payload));
                }
                Type::List(id) => left.push(self.program.lists[id].item),
                Type::Array(id) => left.push(self.program.arrays[id].item),
                Type::Map(id) => left.push(self.program.maps[id].value),
                Type::Task(id) => left.push(self.program.tasks[id].result),
                Type::Channel(id) => left.push(self.program.channels[id].item),
                _ => {}
            }
        }
        false
    }

    /// The types of the fields, if this is a struct.
    pub fn fields(&self, ty: Type) -> Option<Vec<Type>> {
        let Type::Struct(id) = ty else { return None };
        let fields = self.program.structs[id].fields.iter();
        Some(fields.map(|field| field.ty).collect())
    }

    /// How many variants there are, if this is an enum.
    pub fn variants(&self, ty: Type) -> usize {
        match ty {
            Type::Enum(id) => self.program.enums[id].variants.len(),
            _ => 1,
        }
    }

    /// How many elements an Array of this type has.
    pub fn size(&self, id: ArrayId) -> usize {
        self.program.arrays[id].size
    }

    pub fn type_at(&self, func: &Func, place: &Place) -> Type {
        let own = func.locals[place.local].ty;
        place.path.iter().fold(own, |ty, step| match (ty, step) {
            (Type::Struct(id), Step::Field(field)) => self.program.structs[id].fields[*field].ty,
            (Type::Enum(id), Step::Payload { variant, index }) => {
                self.program.enums[id].variants[*variant].payload[*index]
            }
            _ => Type::Error,
        })
    }

    /// Whether a function always gives the same for the same arguments.
    pub fn gives_the_same(&self, func: FuncId) -> bool {
        let needed = self.program.needed([func]);
        let mut is_same = true;
        for (func, _) in self.program.funcs.iter().zip(needed).filter(|(_, is)| *is) {
            is_same &= func.in_c.is_none();
            walk(&func.body, &mut |piece| {
                if let hir::Piece::Expr(expr) = piece
                    && let ExprKind::Native(native, _) = &expr.kind
                {
                    is_same &= ways::gives_the_same(*native);
                }
            });
        }
        is_same
    }

    /// If this is an `sql"..."`: its texts, and what is in `${...}`.
    pub fn literal<'e>(&self, expr: &'e Expr) -> Option<Literal<'e>> {
        let ("new", _, [Arg::Value(texts), Arg::Value(parts)]) = self.call(expr)? else {
            return None;
        };
        let (ExprKind::List(texts), ExprKind::List(parts)) = (&texts.kind, &parts.kind) else {
            return None;
        };
        let texts = texts.iter().map(|text| match &text.kind {
            ExprKind::Str(text) => Some(Rc::from(text.as_str())),
            _ => None,
        });
        let parts = parts.iter().map(|part| {
            let ExprKind::Call(to_sql, args) = &part.kind else {
                return None;
            };
            let Some(Arg::Value(value)) = args.first() else {
                return None;
            };
            if Some(value.ty) == self.query {
                return Some((value, None));
            }
            let (ty, is_list) = match value.ty {
                Type::List(id) => (self.program.lists[id].item, true),
                ty => (ty, false),
            };
            let kind = match self.field(ty)?.kind {
                Kind::Enum(_) => Kind::Enum(self.names(*to_sql)),
                kind => kind,
            };
            Some((value, Some((Rc::new(kind), is_list))))
        });
        Some(Literal {
            texts: texts.collect::<Option<_>>()?,
            parts: parts.collect::<Option<_>>()?,
        })
    }

    /// What a database gets for these.
    pub fn text(&self, bits: &[Bit]) -> Text {
        let mut texts = vec![String::new()];
        let mut values = Vec::new();
        let mut from = Vec::new();
        let mut lists = Vec::new();
        let mut pieces = Vec::new();
        for bit in bits {
            pieces.push(Piece {
                from: bit.from,
                at: bit.at,
                is_value: matches!(bit.what, What::Value { .. }),
            });
            match &bit.what {
                What::Text(text) => texts.last_mut().unwrap().push_str(text),
                What::Value {
                    kind,
                    is_list,
                    value,
                } => {
                    if *is_list {
                        lists.push(values.len());
                    }
                    values.push(Kind::clone(kind));
                    from.push(value);
                    texts.push(String::new());
                }
            }
        }
        for &i in &lists {
            // As in `finished` of `std/sql`, a List has brackets around it.
            let is_open = texts[i].trim().ends_with('(');
            if !is_open || !texts[i + 1].trim().starts_with(')') {
                texts[i].push('(');
                texts[i + 1].insert(0, ')');
            }
        }
        let first = |i: usize| from.iter().position(|other| *other == from[i]);
        Text {
            texts,
            same: (0..values.len()).map(|i| first(i).unwrap_or(i)).collect(),
            values,
            can_be_longer: !lists.is_empty(),
            is_certain: true,
            pieces,
        }
    }

    // The rest is for the search itself.

    /// The module that a function is in. There is one for each file.
    fn module(&self, id: FuncId) -> usize {
        let span = self.program.funcs[id].name_span;
        self.source.sources.index(span)
    }

    /// The name of a function in `std/sql`, and the types that it was made for.
    fn in_sql(&self, id: FuncId) -> Option<(&'a str, &'a str)> {
        if self.module(id) != self.sql {
            return None;
        }
        let name = self.program.funcs[id].name.as_str();
        let types = name.split_once('<');
        Some(types.map_or((name, ""), |(name, types)| {
            (name, types.strip_suffix('>').unwrap_or(types))
        }))
    }

    /// If this calls a function in `std/sql`: its name, the types it was made for, and the arguments.
    fn call<'e>(&self, expr: &'e Expr) -> Option<(&'a str, &'a str, &'e [Arg])> {
        let ExprKind::Call(func, args) = &expr.kind else {
            return None;
        };
        let (name, types) = self.in_sql(*func)?;
        Some((name, types, args))
    }

    fn database(&self, func: &Func, expr: &Expr) -> Option<Database> {
        let (name, _, args) = self.call(expr)?;
        let from = match name {
            "open" => From::File,
            "memory" => From::Memory,
            "connect" => From::Server,
            _ => return None,
        };
        let Some(Arg::Value(steps)) = args.last() else {
            return None;
        };
        Some(Database {
            from,
            span: expr.span,
            steps: steps.span,
            maker: self.maker(func, steps),
        })
    }

    /// A function that calls `sql.memory` with these steps, which are in `func`.
    fn maker(&self, func: &Func, steps: &Expr) -> Option<Func> {
        let mut before = Vec::new();
        if !is_fixed(steps, func, &mut before) {
            return None;
        }
        let mut ids = 0..self.program.funcs.len();
        let memory = ids.find(|&id| self.in_sql(id) == Some(("memory", "")))?;
        let mut functions = Vec::new();
        for value in before.iter().map(|(_, stmt)| *stmt) {
            walk(std::slice::from_ref(value), &mut |piece| {
                functions.extend(called(piece))
            });
        }
        steps.walk(&mut |piece| functions.extend(called(piece)));
        if self.has_effects(functions) {
            return None;
        }
        let call = Expr {
            kind: ExprKind::Call(memory, vec![Arg::Value(steps.clone())]),
            ty: self.program.funcs[memory].ret,
            span: steps.span,
        };
        let mut body: Vec<Stmt> = before.into_iter().map(|(_, stmt)| stmt.clone()).collect();
        body.push(Stmt {
            kind: StmtKind::Expr(call),
            span: steps.span,
        });
        // The others are not used, so it does not matter what they were.
        let locals = func.locals.iter().map(|local| Local {
            binding: Binding::Let,
            ..local.clone()
        });
        Some(Func {
            name: "steps".to_string(),
            is_instance: false,
            name_span: func.name_span,
            params: 0,
            locals: locals.collect(),
            aliases: Vec::new(),
            ret: Type::Unit,
            in_c: None,
            body,
        })
    }

    /// Whether one of these functions can do something to the world outside, or see something of it. Then
    /// what it gives can be different each time.
    fn has_effects(&self, functions: Vec<FuncId>) -> bool {
        let needed = self.program.needed(functions);
        let mut found = false;
        for (func, _) in self.program.funcs.iter().zip(needed).filter(|(_, is)| *is) {
            found |= func.in_c.is_some();
            walk(&func.body, &mut |piece| {
                if let hir::Piece::Expr(expr) = piece
                    && let ExprKind::Native(native, _) = &expr.kind
                {
                    found |= !native.effects().is_empty() || native.can_wait();
                }
            });
        }
        found
    }

    /// If this asks a database something, also in a new task: the query, what it is for, and whether this is in a
    /// transaction.
    fn query<'e>(&self, expr: &'e Expr) -> Option<(&'e Expr, Wants, bool)> {
        let (func, query) = match &expr.kind {
            ExprKind::Call(func, args) => match &args[..] {
                [_, Arg::Value(query)] => (*func, query),
                _ => return None,
            },
            ExprKind::Spawn(func, args) => match &args[..] {
                [_, query] => (*func, query),
                _ => return None,
            },
            _ => return None,
        };
        let (name, types) = self.in_sql(func)?;
        let (of, name) = name.split_once('.')?;
        if !matches!(of, "Database" | "Transaction") {
            return None;
        }
        let gives = self.program.funcs[func].ret;
        let wants = match name {
            "run" => Wants::Nothing,
            "all" => Wants::Rows("all", self.row(gives, types)?),
            "first" => Wants::Rows("first", self.row(gives, types)?),
            _ => return None,
        };
        Some((query, wants, of == "Transaction"))
    }

    /// What `all` and `first` make of a row, by what they give: a Result with a List or an Option.
    fn row(&self, given: Type, name: &str) -> Option<Row> {
        let inner = |ty| match ty {
            Type::Enum(id) => self.program.enums[id].variants[0].payload.first().copied(),
            Type::List(id) => Some(self.program.lists[id].item),
            _ => None,
        };
        Some(match inner(inner(given)?)? {
            Type::Struct(id) => {
                let fields = self.program.structs[id].fields.iter();
                // What is in front of it is the module.
                let end = name.find('<').unwrap_or(name.len());
                let start = name[..end].rfind('.').map_or(0, |at| at + 1);
                let fields = fields.map(|field| Some((field.name.clone(), self.field(field.ty)?)));
                Row::Struct {
                    name: name[start..].to_string(),
                    fields: fields.collect::<Option<_>>()?,
                }
            }
            ty => Row::Value(self.field(ty)?),
        })
    }

    /// Nothing for a part of the query that is an `Sql` itself.
    fn field(&self, ty: Type) -> Option<Field> {
        let kind = match ty {
            Type::Int => Kind::Int(Whole::Int),
            Type::Small(of) => Kind::Int(of),
            Type::Float => Kind::Float,
            Type::Float32 => Kind::Float32,
            Type::Bool => Kind::Bool,
            Type::Decimal => Kind::Decimal,
            Type::String => Kind::Text,
            Type::Bytes => Kind::Bytes,
            Type::Date => Kind::Date,
            Type::Time => Kind::Time,
            Type::Enum(id) => {
                let found = &self.program.enums[id];
                match found.kind {
                    EnumKind::Option => {
                        let inner = self.field(*found.variants[0].payload.first()?)?;
                        return Some(Field {
                            is_option: true,
                            ..inner
                        });
                    }
                    EnumKind::Json => Kind::Json,
                    _ => Kind::Enum(Vec::new()),
                }
            }
            _ => return None,
        };
        Some(Field {
            kind,
            is_option: false,
        })
    }

    /// The names that the variants of an enum have in a database, from the function that sends one. The compiler
    /// has written that, so there are no other texts in it.
    fn names(&self, to_sql: FuncId) -> Vec<String> {
        let mut names = Vec::new();
        for (id, is_needed) in self.program.needed([to_sql]).into_iter().enumerate() {
            if !is_needed || self.module(id) == self.sql {
                continue;
            }
            walk(&self.program.funcs[id].body, &mut |piece| {
                if let hir::Piece::Expr(expr) = piece
                    && let ExprKind::Str(name) = &expr.kind
                    && !names.contains(name)
                {
                    names.push(name.clone());
                }
            });
        }
        names
    }
}

/// Whether this has the same value in each run, as far as one can see without looking into other functions.
/// `before` gets the variables that it needs, each after those that it needs itself.
fn is_fixed<'f>(expr: &'f Expr, func: &'f Func, before: &mut Vec<(LocalId, &'f Stmt)>) -> bool {
    let parts: Vec<&Expr> = match &expr.kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Decimal(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Fixed(_) => Vec::new(),
        ExprKind::List(values) | ExprKind::Variant(_, values) | ExprKind::Format(values) => {
            values.iter().collect()
        }
        ExprKind::Struct(fields) => fields.iter().map(|(_, value)| value).collect(),
        ExprKind::Copy(inner)
        | ExprKind::Field(inner, _)
        | ExprKind::Filled(inner, _)
        | ExprKind::Unary(_, inner) => {
            vec![inner]
        }
        ExprKind::Binary(_, first, second) => vec![first, second],
        ExprKind::Call(_, args) => {
            let values = args.iter().map(|arg| match arg {
                Arg::Value(value) => Some(value),
                Arg::Mut(_) => None,
            });
            match values.collect() {
                Some(values) => values,
                None => return false,
            }
        }
        ExprKind::Place(place) | ExprKind::Move(place) => {
            return place.alias.is_none() && is_fixed_variable(place.local, func, before);
        }
        _ => return false,
    };
    parts.into_iter().all(|part| is_fixed(part, func, before))
}

fn is_fixed_variable<'f>(
    id: LocalId,
    func: &'f Func,
    before: &mut Vec<(LocalId, &'f Stmt)>,
) -> bool {
    if before.iter().any(|(known, _)| *known == id) {
        return true;
    }
    if func.locals[id].binding != Binding::Let {
        return false;
    }
    let mut given = Vec::new();
    walk(&func.body, &mut |piece| {
        if let hir::Piece::Stmt(stmt) = piece
            && let StmtKind::Set(place, value) = &stmt.kind
            && place.local == id
        {
            given.push((stmt, value));
        }
    });
    let [(stmt, value)] = given[..] else {
        return false;
    };
    let is_fixed = is_fixed(value, func, before);
    if is_fixed {
        before.push((id, stmt));
    }
    is_fixed
}
