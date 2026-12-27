//! Finds the databases that a program opens, and what it asks them. See `docs/queries.md`.
//!
//! This only says what is written in the program. Whether it is right is for a database to say.

use std::collections::HashSet;

use cns_syntax::{Program as Source, STD_SQL, Span};

use crate::hir::*;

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
    /// Nothing if it depends on the run.
    pub text: Option<Text>,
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
    /// Whether one of them stands for a List, which can have more values.
    pub has_list: bool,
}

/// What a `${...}` in a query is, or a field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Int,
    Float,
    Bool,
    Decimal,
    Text,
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
    let finder = Finder {
        program,
        source,
        sql,
    };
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
        walk(&func.body, &mut |piece| {
            let Piece::Expr(expr) = piece else { return };
            // A generic function is here once for each type.
            if let Some(database) = finder.database(func, expr)
                && !found.databases.iter().any(|all| all.span == database.span)
            {
                found.databases.push(database);
            }
            if let Some(query) = finder.query(expr)
                && seen.insert((query.span.start, format!("{:?}", query.wants)))
            {
                found.queries.push(query);
            }
        });
    }
    found.databases.sort_by_key(|database| database.span.start);
    found.queries.sort_by_key(|query| query.span.start);
    found
}

/// Where a query without values is written that has this text.
pub fn written(text: &str, program: &Program, source: &Source) -> Option<Span> {
    let finder = Finder {
        program,
        source,
        sql: source.std_module(STD_SQL)?,
    };
    let mut found = None;
    for func in &program.funcs {
        walk(&func.body, &mut |piece| {
            if let Piece::Expr(expr) = piece
                && found.is_none()
                && let Some(query) = finder.text(expr)
                && query.values.is_empty()
                && query.texts[0] == text
            {
                found = Some(expr.span);
            }
        });
    }
    found
}

struct Finder<'a> {
    program: &'a Program,
    source: &'a Source,
    /// The module `std/sql`.
    sql: usize,
}

impl Finder<'_> {
    /// The module that a function is in. There is one for each file.
    fn module(&self, id: FuncId) -> usize {
        let span = self.program.funcs[id].name_span;
        self.source.sources.index(span)
    }

    /// The name of a function in `std/sql`, and the types that it was made for.
    fn in_sql(&self, id: FuncId) -> Option<(&str, &str)> {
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
    fn call<'e>(&self, expr: &'e Expr) -> Option<(&str, &str, &'e [Arg])> {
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
            body,
        })
    }

    /// Whether one of these functions can do something to the world outside, or see something of it. Then
    /// what it gives can be different each time.
    fn has_effects(&self, functions: Vec<FuncId>) -> bool {
        let needed = self.program.needed(functions);
        let mut found = false;
        for (func, _) in self.program.funcs.iter().zip(needed).filter(|(_, is)| *is) {
            walk(&func.body, &mut |piece| {
                if let Piece::Expr(expr) = piece
                    && let ExprKind::Native(native, _) = &expr.kind
                {
                    found |= !native.effects().is_empty();
                }
            });
        }
        found
    }

    fn query(&self, expr: &Expr) -> Option<Query> {
        let (name, types, args) = self.call(expr)?;
        let (of, name) = name.split_once('.')?;
        let is_asked = matches!(of, "Database" | "Transaction");
        let [_, Arg::Value(query)] = args else {
            return None;
        };
        let wants = match name {
            "run" => Wants::Nothing,
            "all" => Wants::Rows("all", self.row(expr.ty, types)?),
            "first" => Wants::Rows("first", self.row(expr.ty, types)?),
            _ => return None,
        };
        is_asked.then(|| Query {
            span: query.span,
            wants,
            text: self.text(query),
        })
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

    /// The query, if this is an `sql"..."` of which all is known.
    fn text(&self, expr: &Expr) -> Option<Text> {
        let ("new", _, [Arg::Value(texts), Arg::Value(parts)]) = self.call(expr)? else {
            return None;
        };
        let (ExprKind::List(texts), ExprKind::List(parts)) = (&texts.kind, &parts.kind) else {
            return None;
        };
        let texts = texts.iter().map(|text| match &text.kind {
            ExprKind::Str(text) => Some(text.clone()),
            _ => None,
        });
        let mut texts: Vec<String> = texts.collect::<Option<_>>()?;
        let mut values = Vec::new();
        let mut places: Vec<Option<&Place>> = Vec::new();
        let mut has_list = false;
        for (i, part) in parts.iter().enumerate() {
            let ExprKind::Call(to_sql, args) = &part.kind else {
                return None;
            };
            let Some(Arg::Value(value)) = args.first() else {
                return None;
            };
            let ty = match value.ty {
                Type::List(id) => {
                    has_list = true;
                    // As in `finished` of `std/sql`, a List has brackets around it.
                    let is_open = texts[i].trim().ends_with('(');
                    if !is_open || !texts[i + 1].trim().starts_with(')') {
                        texts[i].push('(');
                        texts[i + 1].insert(0, ')');
                    }
                    self.program.lists[id].item
                }
                ty => ty,
            };
            places.push(match &value.kind {
                ExprKind::Place(place) => Some(place),
                _ => None,
            });
            values.push(match self.field(ty)?.kind {
                Kind::Enum(_) => Kind::Enum(self.names(*to_sql)),
                kind => kind,
            });
        }
        let is_same = |a: &Place, b: &Place| a.local == b.local && a.path == b.path;
        let same = places.iter().enumerate().map(|(i, place)| {
            let mut before = places[..i].iter();
            let first =
                before.position(|other| other.zip(*place).is_some_and(|(a, b)| is_same(a, b)));
            first.unwrap_or(i)
        });
        let same = same.collect();
        Some(Text {
            texts,
            values,
            same,
            has_list,
        })
    }

    /// Nothing for a part of the query that is an `Sql` itself.
    fn field(&self, ty: Type) -> Option<Field> {
        let kind = match ty {
            Type::Int => Kind::Int,
            Type::Float => Kind::Float,
            Type::Bool => Kind::Bool,
            Type::Decimal => Kind::Decimal,
            Type::String => Kind::Text,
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
                if let Piece::Expr(expr) = piece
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
        | ExprKind::Str(_) => Vec::new(),
        ExprKind::List(values) | ExprKind::Variant(_, values) | ExprKind::Format(values) => {
            values.iter().collect()
        }
        ExprKind::Struct(fields) => fields.iter().map(|(_, value)| value).collect(),
        ExprKind::Copy(inner) | ExprKind::Field(inner, _) | ExprKind::Unary(_, inner) => {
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
        if let Piece::Stmt(stmt) = piece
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
