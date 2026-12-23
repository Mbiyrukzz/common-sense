use cns_bytecode::Ty;
use cns_sema::hir::{self, BinOp, Expr, ExprKind, LocalId, Type, UnOp};
use cns_syntax::Span;

use crate::mir::*;

pub fn lower(func: &hir::Func) -> Body {
    let mut lower = Lower {
        locals: func.locals.iter().map(|local| ty(local.ty)).collect(),
        blocks: Vec::new(),
        current: 0,
        free_temps: Vec::new(),
        used_temps: Vec::new(),
        loops: Vec::new(),
    };
    lower.current = lower.new_block();
    lower.stmts(&func.body);
    if func.ret == Type::Unit {
        lower.end(Terminator::Return(None), func.name_span);
    }
    Body {
        name: func.name.clone(),
        name_span: func.name_span,
        params: func.params,
        ret: ty(func.ret),
        locals: lower.locals,
        blocks: lower.blocks,
    }
}

fn ty(ty: Type) -> Ty {
    match ty {
        Type::Int => Ty::Int,
        Type::Float => Ty::Float,
        Type::Bool => Ty::Bool,
        Type::String => Ty::Str,
        Type::Unit => Ty::Unit,
        Type::Error => unreachable!("a checked program has no unknown types"),
    }
}

struct Loop {
    on_continue: BlockId,
    on_break: BlockId,
}

struct Lower {
    locals: Vec<Ty>,
    blocks: Vec<Block>,
    current: BlockId,
    /// A temporary is reused once the instruction that reads it is emitted,
    /// or at the latest when its statement ends.
    free_temps: Vec<LocalId>,
    used_temps: Vec<LocalId>,
    loops: Vec<Loop>,
}

impl Lower {
    fn new_block(&mut self) -> BlockId {
        self.blocks.push(Block {
            stmts: Vec::new(),
            end: Terminator::Open,
            end_span: Span::default(),
        });
        self.blocks.len() - 1
    }

    fn emit(&mut self, kind: StmtKind, span: Span) {
        self.blocks[self.current].stmts.push(Stmt { kind, span });
    }

    fn assign(&mut self, dst: LocalId, value: Rvalue, span: Span) {
        self.emit(StmtKind::Assign(dst, value), span);
    }

    fn end(&mut self, end: Terminator, span: Span) {
        let block = &mut self.blocks[self.current];
        block.end = end;
        block.end_span = span;
    }

    /// Ends the current block with a jump to `next` and continues there.
    fn goto_and_enter(&mut self, next: BlockId, span: Span) {
        self.end(Terminator::Goto(next), span);
        self.current = next;
    }

    fn new_local(&mut self, ty: Ty) -> LocalId {
        self.locals.push(ty);
        self.locals.len() - 1
    }

    fn temp(&mut self, ty: Ty) -> LocalId {
        let reusable = self.free_temps.iter().position(|&t| self.locals[t] == ty);
        let temp = match reusable {
            Some(i) => self.free_temps.swap_remove(i),
            None => self.new_local(ty),
        };
        self.used_temps.push(temp);
        temp
    }

    fn release_temps(&mut self) {
        self.free_temps.append(&mut self.used_temps);
    }

    fn stmts(&mut self, stmts: &[hir::Stmt]) {
        for stmt in stmts {
            self.release_temps();
            self.stmt(stmt);
        }
        self.release_temps();
    }

    fn stmt(&mut self, stmt: &hir::Stmt) {
        let span = stmt.span;
        match &stmt.kind {
            hir::StmtKind::Set(local, value) => self.expr_into(value, *local),
            hir::StmtKind::Expr(expr) => {
                self.operand(expr);
            }
            hir::StmtKind::Return(value) => {
                let value = value.as_ref().map(|v| self.operand(v));
                self.end(Terminator::Return(value), span);
                // Whatever follows is unreachable, but still needs a block.
                self.current = self.new_block();
            }
            hir::StmtKind::If { arms, otherwise } => {
                let done = self.new_block();
                for (cond, body) in arms {
                    let yes = self.new_block();
                    let no = self.new_block();
                    self.branch(cond, yes, no);
                    self.current = yes;
                    self.stmts(body);
                    self.end(Terminator::Goto(done), span);
                    self.current = no;
                }
                self.stmts(otherwise);
                self.goto_and_enter(done, span);
            }
            hir::StmtKind::While { cond, body } => {
                let test = self.new_block();
                let inside = self.new_block();
                let done = self.new_block();
                self.goto_and_enter(test, span);
                self.branch(cond, inside, done);
                self.current = inside;
                self.loop_body(body, test, done);
                self.end(Terminator::Goto(test), span);
                self.current = done;
            }
            hir::StmtKind::For {
                local,
                start,
                end,
                body,
            } => {
                let test = self.new_block();
                let inside = self.new_block();
                let step = self.new_block();
                let done = self.new_block();
                // The end is evaluated once, and needs to outlive the
                // statement's temporaries.
                self.expr_into(start, *local);
                let limit = self.new_local(Ty::Int);
                self.expr_into(end, limit);
                self.goto_and_enter(test, span);
                let more = self.temp(Ty::Bool);
                self.assign(more, Rvalue::Binary(BinOp::Lt, *local, limit), span);
                self.end(
                    Terminator::Branch {
                        cond: more,
                        yes: inside,
                        no: done,
                    },
                    span,
                );
                self.current = inside;
                self.loop_body(body, step, done);
                self.goto_and_enter(step, span);
                // Cannot overflow: the variable is below the limit here.
                let one = self.temp(Ty::Int);
                self.assign(one, Rvalue::Int(1), span);
                self.assign(*local, Rvalue::Binary(BinOp::Add, *local, one), span);
                self.end(Terminator::Goto(test), span);
                self.current = done;
            }
            hir::StmtKind::Break | hir::StmtKind::Continue => {
                let target = self.loops.last().expect("checked to be inside a loop");
                let to = match stmt.kind {
                    hir::StmtKind::Break => target.on_break,
                    _ => target.on_continue,
                };
                self.end(Terminator::Goto(to), span);
                self.current = self.new_block();
            }
        }
    }

    fn loop_body(&mut self, body: &[hir::Stmt], on_continue: BlockId, on_break: BlockId) {
        self.loops.push(Loop {
            on_continue,
            on_break,
        });
        self.stmts(body);
        self.loops.pop();
    }

    /// Evaluates a condition and goes to `yes` or `no`.
    fn branch(&mut self, cond: &Expr, yes: BlockId, no: BlockId) {
        match &cond.kind {
            ExprKind::Bool(value) => {
                let to = if *value { yes } else { no };
                self.end(Terminator::Goto(to), cond.span);
            }
            ExprKind::Unary(UnOp::Not, inner) => self.branch(inner, no, yes),
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), a, b) => {
                let second = self.new_block();
                match op {
                    BinOp::And => self.branch(a, second, no),
                    _ => self.branch(a, yes, second),
                }
                self.current = second;
                self.branch(b, yes, no);
            }
            ExprKind::Binary(BinOp::Ne, a, b) => {
                let (a, b) = (self.operand(a), self.operand(b));
                let equal = self.temp(Ty::Bool);
                self.assign(equal, Rvalue::Binary(BinOp::Eq, a, b), cond.span);
                self.end(
                    Terminator::Branch {
                        cond: equal,
                        yes: no,
                        no: yes,
                    },
                    cond.span,
                );
            }
            _ => {
                let value = self.operand(cond);
                self.end(
                    Terminator::Branch {
                        cond: value,
                        yes,
                        no,
                    },
                    cond.span,
                );
            }
        }
    }

    /// Evaluates `expr` and returns the local that holds it. Variables are
    /// used in place, which is sound because expressions cannot assign.
    fn operand(&mut self, expr: &Expr) -> LocalId {
        if let ExprKind::Local(id) = expr.kind {
            return id;
        }
        let temp = self.temp(ty(expr.ty));
        self.expr_into(expr, temp);
        temp
    }

    fn operands(&mut self, exprs: &[Expr]) -> Vec<LocalId> {
        exprs.iter().map(|e| self.operand(e)).collect()
    }

    /// Evaluates `expr` into `dst`. `dst` may be a variable that `expr` reads,
    /// so it must not be written until all reads are done.
    fn expr_into(&mut self, expr: &Expr, dst: LocalId) {
        let span = expr.span;
        let outer_temps = self.used_temps.len();
        let value = match &expr.kind {
            ExprKind::Int(n) => Rvalue::Int(*n),
            ExprKind::Float(f) => Rvalue::Float(*f),
            ExprKind::Bool(b) => Rvalue::Bool(*b),
            ExprKind::Str(s) => Rvalue::Str(s.clone()),
            ExprKind::Local(id) => Rvalue::Copy(*id),
            ExprKind::Unary(op, operand) => Rvalue::Unary(*op, self.operand(operand)),
            ExprKind::Binary(BinOp::And | BinOp::Or, ..) => {
                let (yes, no, done) = (self.new_block(), self.new_block(), self.new_block());
                self.branch(expr, yes, no);
                for (block, value) in [(yes, true), (no, false)] {
                    self.current = block;
                    self.assign(dst, Rvalue::Bool(value), span);
                    self.end(Terminator::Goto(done), span);
                }
                self.current = done;
                return;
            }
            ExprKind::Binary(op, a, b) => {
                let (a, b) = (self.operand(a), self.operand(b));
                match op {
                    BinOp::Ne => {
                        self.assign(dst, Rvalue::Binary(BinOp::Eq, a, b), span);
                        Rvalue::Unary(UnOp::Not, dst)
                    }
                    BinOp::Gt => Rvalue::Binary(BinOp::Lt, b, a),
                    BinOp::Ge => Rvalue::Binary(BinOp::Le, b, a),
                    _ => Rvalue::Binary(*op, a, b),
                }
            }
            ExprKind::Call(func, args) => Rvalue::Call(*func, self.operands(args)),
            ExprKind::Print(value) => {
                let value = self.operand(value);
                return self.emit(StmtKind::Print(value), span);
            }
            ExprKind::ToInt(value) => Rvalue::FloatToInt(self.operand(value)),
            ExprKind::ToFloat(value) => Rvalue::IntToFloat(self.operand(value)),
            ExprKind::Format(parts) => Rvalue::Format(self.operands(parts)),
        };
        self.assign(dst, value, span);
        // The operands have been read, so their temporaries are free again.
        self.free_temps.extend(self.used_temps.drain(outer_temps..));
    }
}
