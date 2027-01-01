//! Zero-dependency, `#![forbid(unsafe_code)]`, compiled mathematical & conditional formula
//! engine for driving dynamic HUD colors, multi-stop gradients, opacities, bar fills,
//! custom metrics, text templates, and visibility conditions from any combination of
//! telemetry, battle, squadron, zone, hangar, or cross-widget variables.

use std::collections::HashMap;
use std::fmt;
use std::hash::BuildHasher;

/// Maximum tokens accepted in a single user expression (guards against malformed input).
const MAX_TOKENS: usize = 256;
/// Maximum AST nesting depth accepted by the recursive-descent parser.
const MAX_DEPTH: usize = 32;
/// Maximum `{expr}` placeholders evaluated inside a single `CustomText` template (anti-DoS).
pub const MAX_TEMPLATE_PLACEHOLDERS: usize = 16;
/// Maximum rendered output characters emitted by `format_template_with` (anti-DoS).
pub const MAX_TEMPLATE_OUTPUT_CHARS: usize = 512;

/// Variable provider evaluated on the render thread without heap allocations.
pub trait FormulaVars {
    /// Returns the finite numeric value of variable `name` (case-insensitive) if currently available.
    fn get_var(&self, name: &str) -> Option<f64>;

    /// Returns the primary numeric value of another HUD widget by `widget_id` (`w("id")`), if available.
    fn get_widget_val(&self, _widget_id: &str) -> Option<f64> {
        None
    }

    /// Returns the current widget's own primary numeric value (`self`), if applicable.
    fn self_val(&self) -> Option<f64> {
        None
    }

    /// Wall-clock animation time in seconds (used by `pulse(hz)`, `blink(hz)`, `saw(hz)`).
    fn time_sec(&self) -> f64 {
        0.0
    }
}

/// Syntax or semantic compilation error with byte offset for inline editor feedback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormulaError {
    pub message: String,
    pub position: usize,
}

impl fmt::Display for FormulaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at char {})", self.message, self.position)
    }
}

impl std::error::Error for FormulaError {}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Number(f64),
    Ident(String),
    Str(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    Bang,
    EqEq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    AndAnd,
    OrOr,
    Question,
    Colon,
    Comma,
    LParen,
    RParen,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    pos: usize,
}

fn tokenize(input: &str) -> Result<Vec<Token>, FormulaError> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if tokens.len() >= MAX_TOKENS {
            return Err(FormulaError {
                message: "Formula is too long (max 256 tokens)".to_owned(),
                position: i,
            });
        }

        let start = i;
        match b {
            b'+' => {
                tokens.push(Token {
                    kind: TokenKind::Plus,
                    pos: start,
                });
                i += 1;
            }
            b'-' => {
                tokens.push(Token {
                    kind: TokenKind::Minus,
                    pos: start,
                });
                i += 1;
            }
            b'*' => {
                tokens.push(Token {
                    kind: TokenKind::Star,
                    pos: start,
                });
                i += 1;
            }
            b'/' => {
                tokens.push(Token {
                    kind: TokenKind::Slash,
                    pos: start,
                });
                i += 1;
            }
            b'%' => {
                tokens.push(Token {
                    kind: TokenKind::Percent,
                    pos: start,
                });
                i += 1;
            }
            b'^' => {
                tokens.push(Token {
                    kind: TokenKind::Caret,
                    pos: start,
                });
                i += 1;
            }
            b'?' => {
                tokens.push(Token {
                    kind: TokenKind::Question,
                    pos: start,
                });
                i += 1;
            }
            b':' => {
                tokens.push(Token {
                    kind: TokenKind::Colon,
                    pos: start,
                });
                i += 1;
            }
            b',' => {
                tokens.push(Token {
                    kind: TokenKind::Comma,
                    pos: start,
                });
                i += 1;
            }
            b'(' => {
                tokens.push(Token {
                    kind: TokenKind::LParen,
                    pos: start,
                });
                i += 1;
            }
            b')' => {
                tokens.push(Token {
                    kind: TokenKind::RParen,
                    pos: start,
                });
                i += 1;
            }
            b'=' if bytes.get(i + 1) == Some(&b'=') => {
                tokens.push(Token {
                    kind: TokenKind::EqEq,
                    pos: start,
                });
                i += 2;
            }
            b'!' if bytes.get(i + 1) == Some(&b'=') => {
                tokens.push(Token {
                    kind: TokenKind::NotEq,
                    pos: start,
                });
                i += 2;
            }
            b'!' => {
                tokens.push(Token {
                    kind: TokenKind::Bang,
                    pos: start,
                });
                i += 1;
            }
            b'<' if bytes.get(i + 1) == Some(&b'=') => {
                tokens.push(Token {
                    kind: TokenKind::LtEq,
                    pos: start,
                });
                i += 2;
            }
            b'<' => {
                tokens.push(Token {
                    kind: TokenKind::Lt,
                    pos: start,
                });
                i += 1;
            }
            b'>' if bytes.get(i + 1) == Some(&b'=') => {
                tokens.push(Token {
                    kind: TokenKind::GtEq,
                    pos: start,
                });
                i += 2;
            }
            b'>' => {
                tokens.push(Token {
                    kind: TokenKind::Gt,
                    pos: start,
                });
                i += 1;
            }
            b'&' if bytes.get(i + 1) == Some(&b'&') => {
                tokens.push(Token {
                    kind: TokenKind::AndAnd,
                    pos: start,
                });
                i += 2;
            }
            b'|' if bytes.get(i + 1) == Some(&b'|') => {
                tokens.push(Token {
                    kind: TokenKind::OrOr,
                    pos: start,
                });
                i += 2;
            }
            b'"' | b'\'' => {
                let quote = b as char;
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    let Some(ch) = input[i..].chars().next() else {
                        break;
                    };
                    if ch == quote {
                        i += ch.len_utf8();
                        closed = true;
                        break;
                    }
                    if ch == '\\' && i + 1 < bytes.len() {
                        i += 1;
                        if let Some(esc) = input[i..].chars().next() {
                            s.push(esc);
                            i += esc.len_utf8();
                            continue;
                        }
                    }
                    s.push(ch);
                    i += ch.len_utf8();
                }
                if !closed {
                    return Err(FormulaError {
                        message: "Unterminated string literal".to_owned(),
                        position: start,
                    });
                }
                tokens.push(Token {
                    kind: TokenKind::Str(s),
                    pos: start,
                });
            }
            b'0'..=b'9' | b'.'
                if b.is_ascii_digit() || bytes.get(i + 1).is_some_and(u8::is_ascii_digit) =>
            {
                let mut seen_dot = false;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c.is_ascii_digit() {
                        i += 1;
                    } else if c == b'.' && !seen_dot {
                        seen_dot = true;
                        i += 1;
                    } else if (c == b'e' || c == b'E') && i > start {
                        i += 1;
                        if bytes.get(i).is_some_and(|&s| s == b'+' || s == b'-') {
                            i += 1;
                        }
                    } else {
                        break;
                    }
                }
                let slice = &input[start..i];
                let num: f64 = slice.parse().map_err(|_| FormulaError {
                    message: format!("Invalid number '{slice}'"),
                    position: start,
                })?;
                if !num.is_finite() {
                    return Err(FormulaError {
                        message: format!("Non-finite number '{slice}'"),
                        position: start,
                    });
                }
                tokens.push(Token {
                    kind: TokenKind::Number(num),
                    pos: start,
                });
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'@' => {
                let is_widget_shorthand = bytes[i] == b'@';
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c.is_ascii_alphanumeric()
                        || c == b'_'
                        || c == b'.'
                        || (is_widget_shorthand && c == b'-')
                    {
                        i += 1;
                    } else {
                        break;
                    }
                }
                let raw = &input[start..i];
                let lower = raw.to_ascii_lowercase();
                if let Some(widget_ref) = lower.strip_prefix('@') {
                    if widget_ref.is_empty() {
                        return Err(FormulaError {
                            message: "Expected widget id after '@'".to_owned(),
                            position: start,
                        });
                    }
                    tokens.push(Token {
                        kind: TokenKind::Ident("w".to_owned()),
                        pos: start,
                    });
                    tokens.push(Token {
                        kind: TokenKind::LParen,
                        pos: start,
                    });
                    tokens.push(Token {
                        kind: TokenKind::Str(widget_ref.to_owned()),
                        pos: start + 1,
                    });
                    tokens.push(Token {
                        kind: TokenKind::RParen,
                        pos: i,
                    });
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Ident(lower),
                        pos: start,
                    });
                }
            }
            _ => {
                let ch = input[i..].chars().next().unwrap_or('?');
                return Err(FormulaError {
                    message: format!("Unexpected character '{ch}'"),
                    position: start,
                });
            }
        }
    }

    Ok(tokens)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Num(f64),
    Var(String),
    SelfVal,
    TimeSec,
    WidgetRef(String),
    Exists(Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Ternary {
        cond: Box<Expr>,
        then_br: Box<Expr>,
        else_br: Box<Expr>,
    },
    Call {
        name: String,
        args: Vec<Expr>,
    },
}

struct Parser {
    tokens: Vec<Token>,
    idx: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.idx)
    }

    fn advance(&mut self) -> Option<Token> {
        if self.idx < self.tokens.len() {
            let tok = self.tokens[self.idx].clone();
            self.idx += 1;
            Some(tok)
        } else {
            None
        }
    }

    fn pos(&self) -> usize {
        self.peek().map_or(0, |t| t.pos)
    }

    fn enter(&mut self) -> Result<(), FormulaError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(FormulaError {
                message: "Formula nesting too deep".to_owned(),
                position: self.pos(),
            });
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_ternary(&mut self) -> Result<Expr, FormulaError> {
        self.enter()?;
        let cond = self.parse_or()?;
        let out = if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Question)) {
            self.advance();
            let then_br = self.parse_ternary()?;
            if !matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Colon)) {
                self.leave();
                return Err(FormulaError {
                    message: "Expected ':' in ternary expression".to_owned(),
                    position: self.pos(),
                });
            }
            self.advance();
            let else_br = self.parse_ternary()?;
            Expr::Ternary {
                cond: Box::new(cond),
                then_br: Box::new(then_br),
                else_br: Box::new(else_br),
            }
        } else {
            cond
        };
        self.leave();
        Ok(out)
    }

    fn parse_or(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_and()?;
        while matches!(self.peek().map(|t| &t.kind), Some(TokenKind::OrOr)) {
            self.advance();
            let right = self.parse_and()?;
            left = Expr::Binary(BinOp::Or, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_equality()?;
        while matches!(self.peek().map(|t| &t.kind), Some(TokenKind::AndAnd)) {
            self.advance();
            let right = self.parse_equality()?;
            left = Expr::Binary(BinOp::And, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_comparison()?;
        while let Some(op) = match self.peek().map(|t| &t.kind) {
            Some(TokenKind::EqEq) => Some(BinOp::Eq),
            Some(TokenKind::NotEq) => Some(BinOp::NotEq),
            _ => None,
        } {
            self.advance();
            let right = self.parse_comparison()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_add()?;
        while let Some(op) = match self.peek().map(|t| &t.kind) {
            Some(TokenKind::Lt) => Some(BinOp::Lt),
            Some(TokenKind::LtEq) => Some(BinOp::LtEq),
            Some(TokenKind::Gt) => Some(BinOp::Gt),
            Some(TokenKind::GtEq) => Some(BinOp::GtEq),
            _ => None,
        } {
            self.advance();
            let right = self.parse_add()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_add(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_mul()?;
        while let Some(op) = match self.peek().map(|t| &t.kind) {
            Some(TokenKind::Plus) => Some(BinOp::Add),
            Some(TokenKind::Minus) => Some(BinOp::Sub),
            _ => None,
        } {
            self.advance();
            let right = self.parse_mul()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_mul(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_pow()?;
        while let Some(op) = match self.peek().map(|t| &t.kind) {
            Some(TokenKind::Star) => Some(BinOp::Mul),
            Some(TokenKind::Slash) => Some(BinOp::Div),
            Some(TokenKind::Percent) => Some(BinOp::Rem),
            _ => None,
        } {
            self.advance();
            let right = self.parse_pow()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_pow(&mut self) -> Result<Expr, FormulaError> {
        self.enter()?;
        let base = self.parse_unary()?;
        let out = if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Caret)) {
            self.advance();
            let exp = self.parse_pow()?;
            Expr::Binary(BinOp::Pow, Box::new(base), Box::new(exp))
        } else {
            base
        };
        self.leave();
        Ok(out)
    }

    fn parse_unary(&mut self) -> Result<Expr, FormulaError> {
        self.enter()?;
        let out = match self.peek().map(|t| &t.kind) {
            Some(TokenKind::Minus) => {
                self.advance();
                Expr::Unary(UnaryOp::Neg, Box::new(self.parse_unary()?))
            }
            Some(TokenKind::Plus) => {
                self.advance();
                self.parse_unary()?
            }
            Some(TokenKind::Bang) => {
                self.advance();
                Expr::Unary(UnaryOp::Not, Box::new(self.parse_unary()?))
            }
            _ => self.parse_primary()?,
        };
        self.leave();
        Ok(out)
    }

    fn parse_primary(&mut self) -> Result<Expr, FormulaError> {
        let Some(tok) = self.advance() else {
            return Err(FormulaError {
                message: "Unexpected end of formula".to_owned(),
                position: self.pos(),
            });
        };
        match tok.kind {
            TokenKind::Number(n) => Ok(Expr::Num(n)),
            TokenKind::LParen => {
                let inner = self.parse_ternary()?;
                if !matches!(self.peek().map(|t| &t.kind), Some(TokenKind::RParen)) {
                    return Err(FormulaError {
                        message: "Expected closing ')'".to_owned(),
                        position: self.pos(),
                    });
                }
                self.advance();
                Ok(inner)
            }
            TokenKind::Ident(name) => {
                if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::LParen)) {
                    self.advance();
                    // Special string-argument functions: w("widget_id") / val("widget_id")
                    if matches!(name.as_str(), "w" | "widget" | "val") {
                        let Some(Token {
                            kind: TokenKind::Str(id) | TokenKind::Ident(id),
                            ..
                        }) = self.advance()
                        else {
                            return Err(FormulaError {
                                message: "Expected widget id inside w(\"id\")".to_owned(),
                                position: tok.pos,
                            });
                        };
                        if !matches!(self.peek().map(|t| &t.kind), Some(TokenKind::RParen)) {
                            return Err(FormulaError {
                                message: "Expected ')' after widget id".to_owned(),
                                position: self.pos(),
                            });
                        }
                        self.advance();
                        return Ok(Expr::WidgetRef(id));
                    }

                    let mut args = Vec::new();
                    if !matches!(self.peek().map(|t| &t.kind), Some(TokenKind::RParen)) {
                        loop {
                            args.push(self.parse_ternary()?);
                            if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Comma)) {
                                self.advance();
                            } else {
                                break;
                            }
                        }
                    }
                    if !matches!(self.peek().map(|t| &t.kind), Some(TokenKind::RParen)) {
                        return Err(FormulaError {
                            message: format!("Expected ')' after arguments to {name}()"),
                            position: self.pos(),
                        });
                    }
                    self.advance();

                    if matches!(name.as_str(), "exists" | "valid") {
                        if args.len() != 1 {
                            return Err(FormulaError {
                                message: format!("{name}() takes exactly 1 argument"),
                                position: tok.pos,
                            });
                        }
                        return Ok(Expr::Exists(Box::new(args.remove(0))));
                    }
                    validate_call_arity(&name, args.len(), tok.pos)?;
                    Ok(Expr::Call { name, args })
                } else {
                    match name.as_str() {
                        "true" => Ok(Expr::Num(1.0)),
                        "false" => Ok(Expr::Num(0.0)),
                        "pi" => Ok(Expr::Num(std::f64::consts::PI)),
                        "tau" => Ok(Expr::Num(std::f64::consts::TAU)),
                        "e" => Ok(Expr::Num(std::f64::consts::E)),
                        "self" | "val" | "value" => Ok(Expr::SelfVal),
                        "time" | "sys.time" | "sys.time_sec" => Ok(Expr::TimeSec),
                        _ => Ok(Expr::Var(name)),
                    }
                }
            }
            TokenKind::Str(_) => Err(FormulaError {
                message: "Strings are only valid inside w(\"widget_id\")".to_owned(),
                position: tok.pos,
            }),
            _ => Err(FormulaError {
                message: "Expected number, variable, or '('".to_owned(),
                position: tok.pos,
            }),
        }
    }
}

fn validate_call_arity(name: &str, argc: usize, pos: usize) -> Result<(), FormulaError> {
    let expected = match name {
        "abs" | "round" | "floor" | "ceil" | "sqrt" | "sign" | "exp" | "ln" | "log10" | "sin"
        | "cos" | "tan" | "rad" | "deg" | "pulse" | "blink" | "saw" => (1, 1),
        "pow" | "mod" | "step" | "atan2" | "hypot" | "coalesce" | "nz" => (2, 2),
        "clamp" | "lerp" | "mix" | "invlerp" | "norm" | "smoothstep" | "if" => (3, 3),
        "remap" => (5, 5),
        "min" | "max" | "avg" | "sum" => (1, 16),
        _ => {
            return Err(FormulaError {
                message: format!("Unknown function '{name}()'"),
                position: pos,
            });
        }
    };
    if argc < expected.0 || argc > expected.1 {
        let msg = if expected.0 == expected.1 {
            format!("{name}() expects {} argument(s), got {argc}", expected.0)
        } else {
            format!(
                "{name}() expects {}..={} arguments, got {argc}",
                expected.0, expected.1
            )
        };
        return Err(FormulaError {
            message: msg,
            position: pos,
        });
    }
    Ok(())
}

/// Compiled mathematical expression ready for fast zero-allocation evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledExpr {
    source: String,
    root: Expr,
}

impl CompiledExpr {
    /// Parses and validates a formula string into a compiled AST.
    pub fn compile(input: &str) -> Result<Self, FormulaError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(FormulaError {
                message: "Formula is empty".to_owned(),
                position: 0,
            });
        }
        let tokens = tokenize(trimmed)?;
        let mut parser = Parser {
            tokens,
            idx: 0,
            depth: 0,
        };
        let root = parser.parse_ternary()?;
        if let Some(extra) = parser.peek() {
            return Err(FormulaError {
                message: "Unexpected trailing token".to_owned(),
                position: extra.pos,
            });
        }
        Ok(Self {
            source: trimmed.to_owned(),
            root,
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// Returns `true` if this expression depends on wall-clock animation time (`pulse`/`blink`/`saw`/`time`).
    pub fn is_time_animated(&self) -> bool {
        expr_uses_time(&self.root)
    }

    /// Evaluates the expression strictly: missing variables propagate `None` unless handled via
    /// `coalesce(x, fallback)`, `nz(x, fallback)`, or `exists(x)`.
    pub fn eval_strict(&self, vars: &dyn FormulaVars) -> Option<f64> {
        eval_expr(&self.root, vars, false).filter(|v| v.is_finite())
    }

    /// Evaluates the expression permissively: missing variables default to `0.0` (ideal for
    /// multi-field conditions like `lws || burns` or `max(oil_temp, water_temp)`).
    pub fn eval_lenient(&self, vars: &dyn FormulaVars) -> f64 {
        eval_expr(&self.root, vars, true)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
    }

    /// Evaluates the expression as a boolean strictly (`Some(v)` with `|v| > 1e-9` is `true`,
    /// while missing variables return `false` unless combined via Kleene `||` or `coalesce(...)`).
    pub fn eval_bool(&self, vars: &dyn FormulaVars) -> bool {
        self.eval_strict(vars).is_some_and(|v| v.abs() > 1e-9)
    }
}

fn expr_uses_time(expr: &Expr) -> bool {
    match expr {
        Expr::TimeSec => true,
        Expr::Num(_) | Expr::Var(_) | Expr::SelfVal | Expr::WidgetRef(_) => false,
        Expr::Exists(e) | Expr::Unary(_, e) => expr_uses_time(e),
        Expr::Binary(_, a, b) => expr_uses_time(a) || expr_uses_time(b),
        Expr::Ternary {
            cond,
            then_br,
            else_br,
        } => expr_uses_time(cond) || expr_uses_time(then_br) || expr_uses_time(else_br),
        Expr::Call { name, args } => {
            matches!(name.as_str(), "pulse" | "blink" | "saw") || args.iter().any(expr_uses_time)
        }
    }
}

fn truthy(v: f64) -> bool {
    v.is_finite() && v.abs() > 1e-9
}

fn eval_expr(expr: &Expr, vars: &dyn FormulaVars, missing_as_zero: bool) -> Option<f64> {
    match expr {
        Expr::Num(n) => Some(*n),
        Expr::Var(name) => vars
            .get_var(name)
            .filter(|v| v.is_finite())
            .or(missing_as_zero.then_some(0.0)),
        Expr::SelfVal => vars
            .self_val()
            .filter(|v| v.is_finite())
            .or(missing_as_zero.then_some(0.0)),
        Expr::TimeSec => Some(vars.time_sec()),
        Expr::WidgetRef(id) => vars
            .get_widget_val(id)
            .filter(|v| v.is_finite())
            .or(missing_as_zero.then_some(0.0)),
        Expr::Exists(inner) => {
            let ok = eval_expr(inner, vars, false).is_some_and(f64::is_finite);
            Some(if ok { 1.0 } else { 0.0 })
        }
        Expr::Unary(op, inner) => {
            let v = eval_expr(inner, vars, missing_as_zero)?;
            match op {
                UnaryOp::Neg => Some(-v),
                UnaryOp::Not => Some(if truthy(v) { 0.0 } else { 1.0 }),
            }
        }
        Expr::Binary(op, lhs, rhs) => match op {
            BinOp::And => {
                let a = eval_expr(lhs, vars, missing_as_zero);
                if a.is_some_and(|v| !truthy(v)) {
                    return Some(0.0);
                }
                let b = eval_expr(rhs, vars, missing_as_zero);
                if b.is_some_and(|v| !truthy(v)) {
                    return Some(0.0);
                }
                match (a, b) {
                    (Some(_), Some(_)) => Some(1.0),
                    _ => None,
                }
            }
            BinOp::Or => {
                let a = eval_expr(lhs, vars, missing_as_zero);
                if a.is_some_and(truthy) {
                    return Some(1.0);
                }
                let b = eval_expr(rhs, vars, missing_as_zero);
                if b.is_some_and(truthy) {
                    return Some(1.0);
                }
                match (a, b) {
                    (Some(_), Some(_)) => Some(0.0),
                    _ => None,
                }
            }
            _ => {
                let a = eval_expr(lhs, vars, missing_as_zero)?;
                let b = eval_expr(rhs, vars, missing_as_zero)?;
                let res = match op {
                    BinOp::Add => a + b,
                    BinOp::Sub => a - b,
                    BinOp::Mul => a * b,
                    BinOp::Div => {
                        if b.abs() < 1e-12 {
                            return None;
                        }
                        a / b
                    }
                    BinOp::Rem => {
                        if b.abs() < 1e-12 {
                            return None;
                        }
                        a % b
                    }
                    BinOp::Pow => a.powf(b.clamp(-64.0, 64.0)),
                    BinOp::Eq => {
                        if (a - b).abs() <= 1e-9 {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::NotEq => {
                        if (a - b).abs() > 1e-9 {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::Lt => {
                        if a < b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::LtEq => {
                        if a <= b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::Gt => {
                        if a > b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::GtEq => {
                        if a >= b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::And | BinOp::Or => unreachable!(),
                };
                res.is_finite().then_some(res)
            }
        },
        Expr::Ternary {
            cond,
            then_br,
            else_br,
        } => {
            if eval_expr(cond, vars, false).is_some_and(truthy) {
                eval_expr(then_br, vars, missing_as_zero)
            } else {
                eval_expr(else_br, vars, missing_as_zero)
            }
        }
        Expr::Call { name, args } => eval_call(name, args, vars, missing_as_zero),
    }
}

fn eval_call(
    name: &str,
    args: &[Expr],
    vars: &dyn FormulaVars,
    missing_as_zero: bool,
) -> Option<f64> {
    match name {
        "coalesce" | "nz" => eval_expr(&args[0], vars, false)
            .filter(|v| v.is_finite())
            .or_else(|| eval_expr(&args[1], vars, missing_as_zero)),
        "if" => {
            if eval_expr(&args[0], vars, false).is_some_and(truthy) {
                eval_expr(&args[1], vars, missing_as_zero)
            } else {
                eval_expr(&args[2], vars, missing_as_zero)
            }
        }
        "pulse" => {
            let hz = eval_expr(&args[0], vars, missing_as_zero)?.clamp(0.0, 30.0);
            let t = vars.time_sec();
            Some(0.5 + 0.5 * (t * hz * std::f64::consts::TAU).sin())
        }
        "blink" => {
            let hz = eval_expr(&args[0], vars, missing_as_zero)?.clamp(0.0, 30.0);
            let phase = (vars.time_sec() * hz).rem_euclid(1.0);
            Some(if phase < 0.5 { 1.0 } else { 0.0 })
        }
        "saw" => {
            let hz = eval_expr(&args[0], vars, missing_as_zero)?.clamp(0.0, 30.0);
            Some((vars.time_sec() * hz).rem_euclid(1.0))
        }
        "abs" => Some(eval_expr(&args[0], vars, missing_as_zero)?.abs()),
        "round" => Some(eval_expr(&args[0], vars, missing_as_zero)?.round()),
        "floor" => Some(eval_expr(&args[0], vars, missing_as_zero)?.floor()),
        "ceil" => Some(eval_expr(&args[0], vars, missing_as_zero)?.ceil()),
        "sqrt" => {
            let v = eval_expr(&args[0], vars, missing_as_zero)?;
            (v >= 0.0).then(|| v.sqrt())
        }
        "sign" => {
            let v = eval_expr(&args[0], vars, missing_as_zero)?;
            Some(if v > 1e-12 {
                1.0
            } else if v < -1e-12 {
                -1.0
            } else {
                0.0
            })
        }
        "exp" => {
            let v = eval_expr(&args[0], vars, missing_as_zero)?.clamp(-80.0, 80.0);
            Some(v.exp())
        }
        "ln" => {
            let v = eval_expr(&args[0], vars, missing_as_zero)?;
            (v > 0.0).then(|| v.ln())
        }
        "log10" => {
            let v = eval_expr(&args[0], vars, missing_as_zero)?;
            (v > 0.0).then(|| v.log10())
        }
        "sin" => Some(eval_expr(&args[0], vars, missing_as_zero)?.sin()),
        "cos" => Some(eval_expr(&args[0], vars, missing_as_zero)?.cos()),
        "tan" => {
            let r = eval_expr(&args[0], vars, missing_as_zero)?.tan();
            r.is_finite().then_some(r)
        }
        "rad" => Some(eval_expr(&args[0], vars, missing_as_zero)?.to_radians()),
        "deg" => Some(eval_expr(&args[0], vars, missing_as_zero)?.to_degrees()),
        "pow" => {
            let a = eval_expr(&args[0], vars, missing_as_zero)?;
            let b = eval_expr(&args[1], vars, missing_as_zero)?.clamp(-64.0, 64.0);
            let r = a.powf(b);
            r.is_finite().then_some(r)
        }
        "mod" => {
            let a = eval_expr(&args[0], vars, missing_as_zero)?;
            let b = eval_expr(&args[1], vars, missing_as_zero)?;
            (b.abs() >= 1e-12).then(|| a.rem_euclid(b))
        }
        "step" => {
            let edge = eval_expr(&args[0], vars, missing_as_zero)?;
            let x = eval_expr(&args[1], vars, missing_as_zero)?;
            Some(if x < edge { 0.0 } else { 1.0 })
        }
        "atan2" => {
            let y = eval_expr(&args[0], vars, missing_as_zero)?;
            let x = eval_expr(&args[1], vars, missing_as_zero)?;
            Some(y.atan2(x))
        }
        "hypot" => {
            let a = eval_expr(&args[0], vars, missing_as_zero)?;
            let b = eval_expr(&args[1], vars, missing_as_zero)?;
            Some(a.hypot(b))
        }
        "clamp" => {
            let x = eval_expr(&args[0], vars, missing_as_zero)?;
            let lo = eval_expr(&args[1], vars, missing_as_zero)?;
            let hi = eval_expr(&args[2], vars, missing_as_zero)?;
            Some(x.clamp(lo.min(hi), lo.max(hi)))
        }
        "lerp" | "mix" => {
            let a = eval_expr(&args[0], vars, missing_as_zero)?;
            let b = eval_expr(&args[1], vars, missing_as_zero)?;
            let t = eval_expr(&args[2], vars, missing_as_zero)?;
            Some(a + (b - a) * t)
        }
        "invlerp" | "norm" => {
            let a = eval_expr(&args[0], vars, missing_as_zero)?;
            let b = eval_expr(&args[1], vars, missing_as_zero)?;
            let x = eval_expr(&args[2], vars, missing_as_zero)?;
            let span = b - a;
            if span.abs() < 1e-12 {
                Some(0.0)
            } else {
                Some(((x - a) / span).clamp(0.0, 1.0))
            }
        }
        "smoothstep" => {
            let e0 = eval_expr(&args[0], vars, missing_as_zero)?;
            let e1 = eval_expr(&args[1], vars, missing_as_zero)?;
            let x = eval_expr(&args[2], vars, missing_as_zero)?;
            let span = e1 - e0;
            if span.abs() < 1e-12 {
                Some(if x < e0 { 0.0 } else { 1.0 })
            } else {
                let t = ((x - e0) / span).clamp(0.0, 1.0);
                Some(t * t * (3.0 - 2.0 * t))
            }
        }
        "remap" => {
            let x = eval_expr(&args[0], vars, missing_as_zero)?;
            let in_lo = eval_expr(&args[1], vars, missing_as_zero)?;
            let in_hi = eval_expr(&args[2], vars, missing_as_zero)?;
            let out_lo = eval_expr(&args[3], vars, missing_as_zero)?;
            let out_hi = eval_expr(&args[4], vars, missing_as_zero)?;
            let span = in_hi - in_lo;
            if span.abs() < 1e-12 {
                Some(out_lo)
            } else {
                let t = ((x - in_lo) / span).clamp(0.0, 1.0);
                Some(out_lo + (out_hi - out_lo) * t)
            }
        }
        "min" => {
            let mut best = f64::INFINITY;
            for arg in args {
                if let Some(v) = eval_expr(arg, vars, missing_as_zero) {
                    best = best.min(v);
                }
            }
            best.is_finite().then_some(best)
        }
        "max" => {
            let mut best = f64::NEG_INFINITY;
            for arg in args {
                if let Some(v) = eval_expr(arg, vars, missing_as_zero) {
                    best = best.max(v);
                }
            }
            best.is_finite().then_some(best)
        }
        "sum" => {
            let mut acc = 0.0;
            let mut any = false;
            for arg in args {
                if let Some(v) = eval_expr(arg, vars, missing_as_zero) {
                    acc += v;
                    any = true;
                }
            }
            any.then_some(acc)
        }
        "avg" => {
            let mut acc = 0.0;
            let mut cnt = 0_u32;
            for arg in args {
                if let Some(v) = eval_expr(arg, vars, missing_as_zero) {
                    acc += v;
                    cnt += 1;
                }
            }
            (cnt > 0).then(|| acc / f64::from(cnt))
        }
        _ => None,
    }
}

/// Formats a numeric value using compact HUD format specifiers (`""`, `".0"`, `".1"`, `".2"`,
/// `"+.0"`, `"+.1"`, `"mmss"`, `"compass"`, `"gear"`, `"pct"`).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn format_hud_number(val: f64, spec: &str) -> String {
    if !val.is_finite() {
        return "—".to_owned();
    }
    match spec.trim() {
        "" => {
            if (val - val.round()).abs() < 1e-4 && val.abs() < 1e9 {
                format!("{val:.0}")
            } else {
                format!("{val:.1}")
            }
        }
        ".0" | "0" => format!("{val:.0}"),
        ".1" | "1" => format!("{val:.1}"),
        ".2" | "2" => format!("{val:.2}"),
        ".3" | "3" => format!("{val:.3}"),
        "+.0" | "+0" => format!("{val:+.0}"),
        "+.1" | "+1" => format!("{val:+.1}"),
        "+.2" | "+2" => format!("{val:+.2}"),
        "+.3" | "+3" => format!("{val:+.3}"),
        "pct" => format!("{val:.0}%"),
        "mmss" => {
            let total = val.max(0.0).round() as u32;
            let m = total / 60;
            let s = total % 60;
            format!("{m}:{s:02}")
        }
        "compass" | "hdg" => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let deg = (val.rem_euclid(360.0).round() as u32) % 360;
            let norm = f64::from(deg);
            let card = match norm {
                d if !(22.5..337.5).contains(&d) => "N",
                d if d < 67.5 => "NE",
                d if d < 112.5 => "E",
                d if d < 157.5 => "SE",
                d if d < 202.5 => "S",
                d if d < 247.5 => "SW",
                d if d < 292.5 => "W",
                _ => "NW",
            };
            format!("{deg:03}° {card}")
        }
        "gear" => {
            let g = val.round() as i32;
            match g.cmp(&0) {
                std::cmp::Ordering::Equal => "N".to_owned(),
                std::cmp::Ordering::Less => format!("R{}", g.unsigned_abs()),
                std::cmp::Ordering::Greater => format!("{g}"),
            }
        }
        other => {
            // Support general `.N` / `+.N` precision specs (0..=6) and fall back to smart
            // formatting for unrecognized typos instead of silently forcing `.1`.
            let (signed, rest) = match other.strip_prefix('+') {
                Some(r) => (true, r),
                None => (false, other),
            };
            let digits = rest.strip_prefix('.').unwrap_or(rest);
            if let Ok(prec) = digits.parse::<usize>()
                && prec <= 6
            {
                if signed {
                    format!("{val:+.prec$}")
                } else {
                    format!("{val:.prec$}")
                }
            } else if (val - val.round()).abs() < 1e-4 && val.abs() < 1e9 {
                format!("{val:.0}")
            } else {
                format!("{val:.1}")
            }
        }
    }
}

/// Interpolates `{expr}` or `{expr:fmt}` placeholders inside custom HUD text templates
/// using caller-provided expression evaluation and number formatting hooks (e.g. an AST cache
/// + localized compass formatter). Supports escaped `{{` and `}}`.
///
/// Enforces [`MAX_TEMPLATE_PLACEHOLDERS`] and [`MAX_TEMPLATE_OUTPUT_CHARS`] so hostile imported
/// templates cannot stall the render thread.
pub fn format_template_with<E, F>(template: &str, mut eval_expr_fn: E, mut fmt_num_fn: F) -> String
where
    E: FnMut(&str) -> Result<Option<f64>, ()>,
    F: FnMut(f64, &str) -> String,
{
    let mut out = String::with_capacity(template.len().min(MAX_TEMPLATE_OUTPUT_CHARS) + 16);
    let mut out_chars = 0_usize;
    let mut placeholders = 0_usize;
    let chars: Vec<char> = template
        .chars()
        .take(MAX_TEMPLATE_OUTPUT_CHARS * 2)
        .collect();
    let mut i = 0;

    let push_capped = |dst: &mut String, count: &mut usize, s: &str| {
        for ch in s.chars() {
            if *count >= MAX_TEMPLATE_OUTPUT_CHARS {
                break;
            }
            dst.push(ch);
            *count += 1;
        }
    };

    while i < chars.len() && out_chars < MAX_TEMPLATE_OUTPUT_CHARS {
        if chars[i] == '{' {
            if chars.get(i + 1) == Some(&'{') {
                out.push('{');
                out_chars += 1;
                i += 2;
                continue;
            }
            let start = i + 1;
            let mut end = start;
            let mut depth = 0_usize;
            while end < chars.len() {
                match chars[end] {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    '}' if depth == 0 => break,
                    _ => {}
                }
                end += 1;
            }
            if end < chars.len() {
                if placeholders < MAX_TEMPLATE_PLACEHOLDERS {
                    placeholders += 1;
                    let inner: String = chars[start..end].iter().collect();
                    // Split last ':' outside parentheses/ternary only when suffix is a known format spec.
                    let (expr_str, fmt_spec) = split_template_format(&inner);
                    match eval_expr_fn(expr_str) {
                        Ok(Some(val)) => {
                            push_capped(&mut out, &mut out_chars, &fmt_num_fn(val, fmt_spec));
                        }
                        Ok(None) => {
                            push_capped(&mut out, &mut out_chars, "—");
                        }
                        Err(()) => {
                            push_capped(&mut out, &mut out_chars, "?");
                        }
                    }
                } else {
                    push_capped(&mut out, &mut out_chars, "…");
                }
                i = end + 1;
                continue;
            }
        } else if chars[i] == '}' && chars.get(i + 1) == Some(&'}') {
            out.push('}');
            out_chars += 1;
            i += 2;
            continue;
        }
        out.push(chars[i]);
        out_chars += 1;
        i += 1;
    }

    out
}

/// Rewrites cross-widget references (`@id`, `w("id")`, `val("id")`) inside a formula expression
/// according to `id_map` (used when pasting or duplicating HUD widget subtrees with remapped IDs).
#[must_use]
pub fn rewrite_widget_refs<S: BuildHasher>(
    expr: &str,
    id_map: &HashMap<String, String, S>,
) -> String {
    if id_map.is_empty() || expr.is_empty() {
        return expr.to_owned();
    }
    let bytes = expr.as_bytes();
    let mut out = String::with_capacity(expr.len());
    let mut i = 0_usize;

    while i < bytes.len() {
        let b = bytes[i];
        // Handle string literals cleanly (preserve unless immediately inside w("...") / val("...")).
        if b == b'"' || b == b'\'' {
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    let step = expr[i + 1..].chars().next().map_or(0, char::len_utf8);
                    i += 1 + step;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                let step = expr[i..].chars().next().map_or(1, char::len_utf8);
                i += step;
            }
            out.push_str(&expr[start..i]);
            continue;
        }
        // Handle `@widget_id` shorthand (consistent with tokenizer: alnum, `_`, `-`, `.`).
        if b == b'@' {
            let id_start = i + 1;
            let mut id_end = id_start;
            while id_end < bytes.len()
                && (bytes[id_end].is_ascii_alphanumeric()
                    || bytes[id_end] == b'_'
                    || bytes[id_end] == b'-'
                    || bytes[id_end] == b'.')
            {
                id_end += 1;
            }
            let raw_id = &expr[id_start..id_end];
            if !raw_id.is_empty() {
                let mapped = id_map
                    .get(raw_id)
                    .or_else(|| id_map.get(&raw_id.to_ascii_lowercase()));
                if let Some(new_id) = mapped {
                    out.push('@');
                    out.push_str(new_id);
                    i = id_end;
                    continue;
                }
            }
            out.push('@');
            i += 1;
            continue;
        }
        // Handle `w(...)` / `val(...)` / `widget(...)` calls (both quoted and unquoted forms).
        if b.is_ascii_alphabetic() || b == b'_' {
            let ident_start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &expr[ident_start..i];
            if ident.eq_ignore_ascii_case("w")
                || ident.eq_ignore_ascii_case("val")
                || ident.eq_ignore_ascii_case("widget")
            {
                let mut j = i;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                        let quote = bytes[j];
                        let str_start = j + 1;
                        let mut k = str_start;
                        while k < bytes.len() && bytes[k] != quote {
                            if bytes[k] == b'\\' && k + 1 < bytes.len() {
                                let step = expr[k + 1..].chars().next().map_or(0, char::len_utf8);
                                k += 1 + step;
                                continue;
                            }
                            let step = expr[k..].chars().next().map_or(1, char::len_utf8);
                            k += step;
                        }
                        if k < bytes.len() && bytes[k] == quote {
                            let raw_id = &expr[str_start..k];
                            let mapped = id_map
                                .get(raw_id)
                                .or_else(|| id_map.get(&raw_id.to_ascii_lowercase()));
                            if let Some(new_id) = mapped {
                                out.push_str(&expr[ident_start..str_start]);
                                out.push_str(new_id);
                                out.push(quote as char);
                                i = k + 1;
                                continue;
                            }
                        }
                    } else if j < bytes.len()
                        && (bytes[j].is_ascii_alphabetic() || bytes[j] == b'_')
                    {
                        let arg_start = j;
                        let mut k = j;
                        while k < bytes.len()
                            && (bytes[k].is_ascii_alphanumeric()
                                || bytes[k] == b'_'
                                || bytes[k] == b'.')
                        {
                            k += 1;
                        }
                        let mut close = k;
                        while close < bytes.len() && bytes[close].is_ascii_whitespace() {
                            close += 1;
                        }
                        if close < bytes.len() && bytes[close] == b')' {
                            let raw_id = &expr[arg_start..k];
                            let mapped = id_map
                                .get(raw_id)
                                .or_else(|| id_map.get(&raw_id.to_ascii_lowercase()));
                            if let Some(new_id) = mapped {
                                out.push_str(&expr[ident_start..arg_start]);
                                out.push_str(new_id);
                                out.push_str(&expr[k..=close]);
                                i = close + 1;
                                continue;
                            }
                        }
                    }
                }
            }
            out.push_str(ident);
            continue;
        }
        // Advance one UTF-8 scalar value.
        let ch = expr[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Rewrites cross-widget references inside `{expr}` placeholders of a `CustomText` template.
#[must_use]
pub fn rewrite_template_widget_refs<S: BuildHasher>(
    template: &str,
    id_map: &HashMap<String, String, S>,
) -> String {
    if id_map.is_empty() || template.is_empty() {
        return template.to_owned();
    }
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len());
    let mut i = 0_usize;
    while i < chars.len() {
        if chars[i] == '{' {
            if chars.get(i + 1) == Some(&'{') {
                out.push_str("{{");
                i += 2;
                continue;
            }
            let start = i + 1;
            let mut end = start;
            let mut depth = 0_usize;
            while end < chars.len() {
                match chars[end] {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    '}' if depth == 0 => break,
                    _ => {}
                }
                end += 1;
            }
            if end < chars.len() {
                let inner: String = chars[start..end].iter().collect();
                let (expr_str, fmt_spec) = split_template_format(&inner);
                let rewritten = rewrite_widget_refs(expr_str, id_map);
                out.push('{');
                out.push_str(&rewritten);
                if !fmt_spec.is_empty() {
                    out.push(':');
                    out.push_str(fmt_spec);
                }
                out.push('}');
                i = end + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Interpolates `{expr}` or `{expr:fmt}` placeholders inside custom HUD text templates.
/// Supports escaped `{{` and `}}`.
pub fn format_template(template: &str, vars: &dyn FormulaVars) -> String {
    format_template_with(
        template,
        |expr_str| {
            CompiledExpr::compile(expr_str)
                .map(|c| c.eval_strict(vars))
                .map_err(|_| ())
        },
        format_hud_number,
    )
}

fn is_known_template_format_spec(spec: &str) -> bool {
    if matches!(spec, "mmss" | "compass" | "hdg" | "gear" | "pct") {
        return true;
    }
    let rest = spec.strip_prefix('+').unwrap_or(spec);
    let digits = rest.strip_prefix('.').unwrap_or(rest);
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && digits.parse::<usize>().is_ok_and(|prec| prec <= 6)
}

fn split_template_format(inner: &str) -> (&str, &str) {
    let trimmed = inner.trim();
    if let Some((lhs, rhs)) = trimmed.rsplit_once(':') {
        let spec = rhs.trim();
        if is_known_template_format_spec(spec) && ternary_delimiters_balanced(lhs) {
            return (lhs.trim(), spec);
        }
    }
    (trimmed, "")
}

/// Returns `true` when every `?` outside quotes/parentheses in `expr` has a matching `:`.
fn ternary_delimiters_balanced(expr: &str) -> bool {
    let mut depth = 0_usize;
    let mut questions = 0_usize;
    let mut colons = 0_usize;
    let mut quote: Option<char> = None;
    let mut escape = false;
    for ch in expr.chars() {
        if escape {
            escape = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escape = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '?' if depth == 0 => questions += 1,
            ':' if depth == 0 => colons += 1,
            _ => {}
        }
    }
    questions == colons
}

/// Variable category for searchable pickers & formula autocomplete in HUD Studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarCategory {
    Flight,
    Engine,
    Controls,
    Ground,
    Battle,
    Zones,
    Scout,
    Hangar,
    System,
}

impl VarCategory {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Flight => "Flight & Speed",
            Self::Engine => "Engine & Fuel",
            Self::Controls => "Controls & Attitude",
            Self::Ground => "Ground & Alerts",
            Self::Battle => "Battle & Forces",
            Self::Zones => "Capture Zones",
            Self::Scout => "Enemy Intel",
            Self::Hangar => "Hangar & Setup",
            Self::System => "System & Time",
        }
    }
}

/// Metadata for one variable exposed to user formulas, gradient sources, and live simulator sliders.
#[derive(Debug, Clone, Copy)]
pub struct VariableDescriptor {
    pub name: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub category: VarCategory,
    pub sim_min: f32,
    pub sim_max: f32,
    pub sim_default: f32,
}

/// Complete catalog of documented live variables for UI pickers, autocomplete, and live simulation.
pub const VARIABLE_CATALOG: &[VariableDescriptor] = &[
    // Flight & Speed
    VariableDescriptor {
        name: "ias",
        label: "Indicated Airspeed (IAS)",
        unit: "km/h",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 1600.0,
        sim_default: 892.0,
    },
    VariableDescriptor {
        name: "tas",
        label: "True Airspeed (TAS)",
        unit: "km/h",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 2400.0,
        sim_default: 1040.0,
    },
    VariableDescriptor {
        name: "mach",
        label: "Mach Number",
        unit: "M",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 2.5,
        sim_default: 0.89,
    },
    VariableDescriptor {
        name: "speed",
        label: "Primary Speed (IAS/Ground)",
        unit: "km/h",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 1600.0,
        sim_default: 892.0,
    },
    VariableDescriptor {
        name: "alt",
        label: "Altitude",
        unit: "m",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 12000.0,
        sim_default: 3420.0,
    },
    VariableDescriptor {
        name: "vy",
        label: "Climb Rate (Vy)",
        unit: "m/s",
        category: VarCategory::Flight,
        sim_min: -120.0,
        sim_max: 160.0,
        sim_default: 24.0,
    },
    VariableDescriptor {
        name: "sep",
        label: "Specific Excess Power (Es)",
        unit: "m/s",
        category: VarCategory::Flight,
        sim_min: -150.0,
        sim_max: 220.0,
        sim_default: 31.0,
    },
    VariableDescriptor {
        name: "g",
        label: "G-Load (Ny)",
        unit: "G",
        category: VarCategory::Flight,
        sim_min: -5.0,
        sim_max: 14.0,
        sim_default: 6.4,
    },
    VariableDescriptor {
        name: "aoa",
        label: "Angle of Attack (AoA)",
        unit: "°",
        category: VarCategory::Flight,
        sim_min: -10.0,
        sim_max: 35.0,
        sim_default: 11.5,
    },
    VariableDescriptor {
        name: "aos",
        label: "Sideslip Angle (AoS)",
        unit: "°",
        category: VarCategory::Flight,
        sim_min: -25.0,
        sim_max: 25.0,
        sim_default: 1.2,
    },
    VariableDescriptor {
        name: "wx",
        label: "Roll Rate (Wx)",
        unit: "°/s",
        category: VarCategory::Flight,
        sim_min: -250.0,
        sim_max: 250.0,
        sim_default: 42.0,
    },
    VariableDescriptor {
        name: "accel",
        label: "Longitudinal Accel",
        unit: "m/s²",
        category: VarCategory::Flight,
        sim_min: -30.0,
        sim_max: 35.0,
        sim_default: 6.2,
    },
    VariableDescriptor {
        name: "turn_rate",
        label: "Turn Rate",
        unit: "°/s",
        category: VarCategory::Flight,
        sim_min: -45.0,
        sim_max: 45.0,
        sim_default: 14.5,
    },
    VariableDescriptor {
        name: "energy_m",
        label: "Specific Total Energy",
        unit: "m",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 20000.0,
        sim_default: 7680.0,
    },
    VariableDescriptor {
        name: "ttg",
        label: "Time To Ground (GPWS)",
        unit: "s",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 120.0,
        sim_default: 45.0,
    },
    VariableDescriptor {
        name: "speed_warn",
        label: "Overspeed Warning",
        unit: "0/1",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "fm_mass_kg",
        label: "FM Total Mass (Test Flight)",
        unit: "kg",
        category: VarCategory::Flight,
        sim_min: 500.0,
        sim_max: 50000.0,
        sim_default: 18400.0,
    },
    VariableDescriptor {
        name: "radio_alt",
        label: "Radar Altitude (AGL)",
        unit: "m",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 5000.0,
        sim_default: 310.0,
    },
    VariableDescriptor {
        name: "g_min",
        label: "Min G-Load Recorded",
        unit: "G",
        category: VarCategory::Flight,
        sim_min: -6.0,
        sim_max: 2.0,
        sim_default: -1.4,
    },
    VariableDescriptor {
        name: "g_max",
        label: "Max G-Load Recorded",
        unit: "G",
        category: VarCategory::Flight,
        sim_min: 1.0,
        sim_max: 15.0,
        sim_default: 9.2,
    },
    VariableDescriptor {
        name: "turn_radius",
        label: "Instantaneous Turn Radius",
        unit: "m",
        category: VarCategory::Flight,
        sim_min: 50.0,
        sim_max: 4000.0,
        sim_default: 420.0,
    },
    VariableDescriptor {
        name: "twr",
        label: "Thrust-to-Weight Ratio (TWR)",
        unit: "",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 2.5,
        sim_default: 0.88,
    },
    VariableDescriptor {
        name: "hp_per_ton",
        label: "Power-to-Weight (hp/t)",
        unit: "hp/t",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 800.0,
        sim_default: 420.0,
    },
    VariableDescriptor {
        name: "peak_ias",
        label: "Peak IAS (Sortie)",
        unit: "km/h",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 1600.0,
        sim_default: 1020.0,
    },
    VariableDescriptor {
        name: "peak_alt",
        label: "Peak Altitude (Sortie)",
        unit: "m",
        category: VarCategory::Flight,
        sim_min: 0.0,
        sim_max: 15000.0,
        sim_default: 4800.0,
    },
    // Engine & Fuel
    VariableDescriptor {
        name: "thr",
        label: "Throttle / Collective",
        unit: "%",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 110.0,
        sim_default: 108.0,
    },
    VariableDescriptor {
        name: "rpm",
        label: "Engine RPM",
        unit: "RPM",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 4500.0,
        sim_default: 2650.0,
    },
    VariableDescriptor {
        name: "water_temp",
        label: "Water Temperature",
        unit: "°C",
        category: VarCategory::Engine,
        sim_min: 30.0,
        sim_max: 145.0,
        sim_default: 98.0,
    },
    VariableDescriptor {
        name: "oil_temp",
        label: "Oil Temperature",
        unit: "°C",
        category: VarCategory::Engine,
        sim_min: 30.0,
        sim_max: 145.0,
        sim_default: 107.0,
    },
    VariableDescriptor {
        name: "max_temp",
        label: "Max Engine Temp (W/O)",
        unit: "°C",
        category: VarCategory::Engine,
        sim_min: 30.0,
        sim_max: 145.0,
        sim_default: 107.0,
    },
    VariableDescriptor {
        name: "fuel_pct",
        label: "Fuel Remaining %",
        unit: "%",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 37.0,
    },
    VariableDescriptor {
        name: "fuel_kg",
        label: "Fuel Mass",
        unit: "kg",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 8000.0,
        sim_default: 1420.0,
    },
    VariableDescriptor {
        name: "fuel_sec",
        label: "Fuel Time Remaining",
        unit: "s",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 1800.0,
        sim_default: 492.0,
    },
    VariableDescriptor {
        name: "fuel_burn",
        label: "Fuel Burn Rate",
        unit: "kg/s",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 25.0,
        sim_default: 2.9,
    },
    VariableDescriptor {
        name: "power_hp",
        label: "Engine Power",
        unit: "hp",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 5000.0,
        sim_default: 1850.0,
    },
    VariableDescriptor {
        name: "thrust_kgs",
        label: "Jet Thrust",
        unit: "kgf",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 30000.0,
        sim_default: 14200.0,
    },
    VariableDescriptor {
        name: "manifold_atm",
        label: "Manifold Pressure",
        unit: "atm",
        category: VarCategory::Engine,
        sim_min: 0.5,
        sim_max: 3.0,
        sim_default: 1.65,
    },
    VariableDescriptor {
        name: "eff_pct",
        label: "Propeller Efficiency",
        unit: "%",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 82.0,
    },
    VariableDescriptor {
        name: "prop_pitch",
        label: "Propeller Pitch",
        unit: "°",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 75.0,
    },
    VariableDescriptor {
        name: "radiator",
        label: "Water Radiator (MEC)",
        unit: "%",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 35.0,
    },
    VariableDescriptor {
        name: "oil_radiator",
        label: "Oil Radiator (MEC)",
        unit: "%",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 40.0,
    },
    VariableDescriptor {
        name: "mixture",
        label: "Fuel Mixture (MEC)",
        unit: "%",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 120.0,
        sim_default: 60.0,
    },
    VariableDescriptor {
        name: "comp_stage",
        label: "Compressor Stage",
        unit: "",
        category: VarCategory::Engine,
        sim_min: 1.0,
        sim_max: 3.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "magneto",
        label: "Ignition Magneto",
        unit: "",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 3.0,
        sim_default: 3.0,
    },
    VariableDescriptor {
        name: "nozzle",
        label: "Exhaust Nozzle",
        unit: "%",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 65.0,
    },
    VariableDescriptor {
        name: "engine_count",
        label: "Active Engines Count",
        unit: "",
        category: VarCategory::Engine,
        sim_min: 1.0,
        sim_max: 4.0,
        sim_default: 2.0,
    },
    VariableDescriptor {
        name: "head_temp",
        label: "Cylinder Head Temp",
        unit: "°C",
        category: VarCategory::Engine,
        sim_min: 40.0,
        sim_max: 280.0,
        sim_default: 185.0,
    },
    VariableDescriptor {
        name: "fuel_press",
        label: "Fuel Pressure",
        unit: "",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 5.0,
        sim_default: 1.4,
    },
    VariableDescriptor {
        name: "fuel_aux_kg",
        label: "Aux / External Fuel Tank",
        unit: "kg",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 4000.0,
        sim_default: 650.0,
    },
    VariableDescriptor {
        name: "rpm_throttle",
        label: "RPM Throttle / Governor (MEC)",
        unit: "%",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 92.0,
    },
    VariableDescriptor {
        name: "oil_press",
        label: "Oil Pressure",
        unit: "",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 12.0,
        sim_default: 5.2,
    },
    VariableDescriptor {
        name: "carb_temp",
        label: "Carburetor Temperature",
        unit: "°C",
        category: VarCategory::Engine,
        sim_min: -30.0,
        sim_max: 120.0,
        sim_default: 28.0,
    },
    VariableDescriptor {
        name: "fuel_consume",
        label: "Fuel Flow (Cockpit)",
        unit: "",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 25.0,
        sim_default: 2.4,
    },
    VariableDescriptor {
        name: "oxygen",
        label: "Cockpit Oxygen",
        unit: "%",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 96.0,
    },
    VariableDescriptor {
        name: "rotor_rpm",
        label: "Helicopter Rotor RPM",
        unit: "RPM",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 1000.0,
        sim_default: 310.0,
    },
    VariableDescriptor {
        name: "vtol_nozzle",
        label: "VTOL Nozzle Angle",
        unit: "°",
        category: VarCategory::Engine,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 0.0,
    },
    // Controls & Attitude
    VariableDescriptor {
        name: "hdg",
        label: "Compass Heading",
        unit: "°",
        category: VarCategory::Controls,
        sim_min: 0.0,
        sim_max: 360.0,
        sim_default: 284.0,
    },
    VariableDescriptor {
        name: "pitch",
        label: "Pitch Attitude",
        unit: "°",
        category: VarCategory::Controls,
        sim_min: -90.0,
        sim_max: 90.0,
        sim_default: 8.5,
    },
    VariableDescriptor {
        name: "roll",
        label: "Bank / Roll Angle",
        unit: "°",
        category: VarCategory::Controls,
        sim_min: -180.0,
        sim_max: 180.0,
        sim_default: -18.0,
    },
    VariableDescriptor {
        name: "flaps",
        label: "Flaps Deployment",
        unit: "%",
        category: VarCategory::Controls,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "airbrake",
        label: "Airbrake Deployment",
        unit: "%",
        category: VarCategory::Controls,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "gear_pct",
        label: "Landing Gear %",
        unit: "%",
        category: VarCategory::Controls,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "aileron",
        label: "Aileron Deflection",
        unit: "%",
        category: VarCategory::Controls,
        sim_min: -100.0,
        sim_max: 100.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "elevator",
        label: "Elevator Deflection",
        unit: "%",
        category: VarCategory::Controls,
        sim_min: -100.0,
        sim_max: 100.0,
        sim_default: 12.0,
    },
    VariableDescriptor {
        name: "rudder",
        label: "Rudder Deflection",
        unit: "%",
        category: VarCategory::Controls,
        sim_min: -100.0,
        sim_max: 100.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "wing_sweep",
        label: "Variable Wing Sweep",
        unit: "%",
        category: VarCategory::Controls,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 45.0,
    },
    VariableDescriptor {
        name: "blister",
        label: "Canopy / Blister Open",
        unit: "0..1",
        category: VarCategory::Controls,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "trimmer",
        label: "Elevator Trim",
        unit: "%",
        category: VarCategory::Controls,
        sim_min: -100.0,
        sim_max: 100.0,
        sim_default: 2.0,
    },
    VariableDescriptor {
        name: "stick_elv",
        label: "Cockpit Stick Pitch",
        unit: "",
        category: VarCategory::Controls,
        sim_min: -1.0,
        sim_max: 1.0,
        sim_default: 0.12,
    },
    VariableDescriptor {
        name: "stick_ail",
        label: "Cockpit Stick Roll",
        unit: "",
        category: VarCategory::Controls,
        sim_min: -1.0,
        sim_max: 1.0,
        sim_default: 0.05,
    },
    VariableDescriptor {
        name: "pedals",
        label: "Cockpit Rudder Pedals",
        unit: "",
        category: VarCategory::Controls,
        sim_min: -1.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    // Ground & Alerts
    VariableDescriptor {
        name: "spd",
        label: "Ground Speed",
        unit: "km/h",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 120.0,
        sim_default: 48.0,
    },
    VariableDescriptor {
        name: "gear",
        label: "Tank Gear (effective)",
        unit: "G",
        category: VarCategory::Ground,
        sim_min: -4.0,
        sim_max: 10.0,
        sim_default: 5.0,
    },
    VariableDescriptor {
        name: "cc",
        label: "Cruise Control",
        unit: "CC",
        category: VarCategory::Ground,
        sim_min: -2.0,
        sim_max: 3.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "crew",
        label: "Crew Alive",
        unit: "",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 2.0,
    },
    VariableDescriptor {
        name: "crew_total",
        label: "Crew Total",
        unit: "",
        category: VarCategory::Ground,
        sim_min: 1.0,
        sim_max: 8.0,
        sim_default: 3.0,
    },
    VariableDescriptor {
        name: "crew_ratio",
        label: "Crew Ratio (0..1)",
        unit: "",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.67,
    },
    VariableDescriptor {
        name: "ammo_1st",
        label: "1st-Stage Ammo",
        unit: "rds",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 30.0,
        sim_default: 14.0,
    },
    VariableDescriptor {
        name: "lws",
        label: "Laser Warning (LWS)",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "ircm",
        label: "IRCM Active",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "stab",
        label: "Stabilizer On",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "burns",
        label: "Vehicle On Fire",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "repairing",
        label: "Repair Active",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "repair_sec",
        label: "Repair Time Left",
        unit: "s",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 60.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "dmg_count",
        label: "Damaged Modules Count",
        unit: "",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "dmg_barrel",
        label: "Barrel Damaged",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "dmg_breech",
        label: "Breech Damaged",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "dmg_engine",
        label: "Engine Damaged",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "dmg_trans",
        label: "Transmission Damaged",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "dmg_track",
        label: "Track Broken",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "gunner_down",
        label: "Gunner Replacing",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "driver_down",
        label: "Driver Replacing",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "crew_dist",
        label: "Crew Replenish Factor",
        unit: "0..1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "gunner_heal",
        label: "Gunner Heal Timer",
        unit: "s",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 30.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "driver_heal",
        label: "Driver Heal Timer",
        unit: "s",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 30.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "crew_heal_sec",
        label: "Crew Heal Timer",
        unit: "s",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 30.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "gunner_sec",
        label: "Gunner Replace Timer",
        unit: "s",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 20.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "driver_sec",
        label: "Driver Replace Timer",
        unit: "s",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 20.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "repair_auto",
        label: "Auto-Repair Active",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "drive_mode",
        label: "Tank Drive Mode",
        unit: "",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 2.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "dmg_hdrive",
        label: "Horizontal Drive Damaged",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "dmg_vdrive",
        label: "Vertical Drive Damaged",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "dmg_rl",
        label: "Rocket Launcher Damaged",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "roll_angle",
        label: "Hull Tilt Angle",
        unit: "°",
        category: VarCategory::Ground,
        sim_min: -45.0,
        sim_max: 45.0,
        sim_default: 4.0,
    },
    VariableDescriptor {
        name: "roll_crit",
        label: "Hull Tilt Critical",
        unit: "0/1",
        category: VarCategory::Ground,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    // Battle & Forces
    VariableDescriptor {
        name: "battle.time",
        label: "Battle Elapsed Time",
        unit: "s",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 1500.0,
        sim_default: 258.0,
    },
    VariableDescriptor {
        name: "battle.gate",
        label: "Tactical Gate (1=A..4=D)",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 1.0,
        sim_max: 4.0,
        sim_default: 3.0,
    },
    VariableDescriptor {
        name: "battle.br",
        label: "Match BR Cap",
        unit: "BR",
        category: VarCategory::Battle,
        sim_min: 1.0,
        sim_max: 14.0,
        sim_default: 12.7,
    },
    VariableDescriptor {
        name: "allies.alive",
        label: "Allies Alive",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 6.0,
    },
    VariableDescriptor {
        name: "allies.reserve",
        label: "Allies Unspawned Reserve",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "allies.air",
        label: "Allies Alive Air",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 4.0,
        sim_default: 2.0,
    },
    VariableDescriptor {
        name: "allies.spaa",
        label: "Allies Alive SPAA",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "enemies.alive",
        label: "Enemies Alive",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 6.0,
    },
    VariableDescriptor {
        name: "enemies.dead",
        label: "Enemies KIA",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 2.0,
    },
    VariableDescriptor {
        name: "enemies.crit",
        label: "Enemies Critically Damaged",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "force_diff",
        label: "Force Advantage (Allies - Enemies)",
        unit: "",
        category: VarCategory::Battle,
        sim_min: -8.0,
        sim_max: 8.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "ally_ratio",
        label: "Allies Fraction (0..1)",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.85,
    },
    VariableDescriptor {
        name: "enemy_ratio",
        label: "Enemies Fraction (0..1)",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.72,
    },
    VariableDescriptor {
        name: "af_dist_km",
        label: "Nearest Friendly Airfield",
        unit: "km",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 60.0,
        sim_default: 6.4,
    },
    VariableDescriptor {
        name: "af_bearing",
        label: "Airfield RTB Bearing",
        unit: "°",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 360.0,
        sim_default: 245.0,
    },
    VariableDescriptor {
        name: "map_size_km",
        label: "Map World Width",
        unit: "km",
        category: VarCategory::Battle,
        sim_min: 1.0,
        sim_max: 128.0,
        sim_default: 4.0,
    },
    VariableDescriptor {
        name: "grid_step_m",
        label: "Map Grid Cell Size",
        unit: "m",
        category: VarCategory::Battle,
        sim_min: 50.0,
        sim_max: 5000.0,
        sim_default: 400.0,
    },
    VariableDescriptor {
        name: "map_x",
        label: "Player Map X (0..1)",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.48,
    },
    VariableDescriptor {
        name: "map_y",
        label: "Player Map Y (0..1)",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.56,
    },
    VariableDescriptor {
        name: "hud_type",
        label: "Map HUD Type (0/1/2)",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 2.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "mode.is_sre",
        label: "Squadron Battle Mode (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "mode.is_random",
        label: "Random Battle Mode (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "mode.is_custom",
        label: "Custom / Event Mode (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "mode.is_test_drive",
        label: "Test Drive / Flight (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "mode.is_replay",
        label: "Replay Playback (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "mode.is_ab",
        label: "Arcade Difficulty (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "mode.is_rb",
        label: "Realistic Difficulty (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "mode.is_sb",
        label: "Simulator Difficulty (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "mode.is_ground",
        label: "Ground Mode Domain (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "mode.is_air",
        label: "Air Mode Domain (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "mode.is_naval",
        label: "Naval Mode Domain (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "mode.no_respawn",
        label: "No-Respawn Ruleset (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "mode.team_size",
        label: "Expected Team Size (8 / 16)",
        unit: "",
        category: VarCategory::System,
        sim_min: 1.0,
        sim_max: 16.0,
        sim_default: 8.0,
    },
    VariableDescriptor {
        name: "mode.in_squad",
        label: "In Premade Squad (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "mode.squad_size",
        label: "Squad Member Count",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 8.0,
    },
    VariableDescriptor {
        name: "mode.is_squad_leader",
        label: "Is Squad Leader (0/1)",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "bomb_dist_km",
        label: "Nearest Bombing Base",
        unit: "km",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 60.0,
        sim_default: 9.2,
    },
    VariableDescriptor {
        name: "mission.done",
        label: "Mission Objectives Done",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "mission.total",
        label: "Mission Objectives Total",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 2.0,
    },
    VariableDescriptor {
        name: "chat_count",
        label: "Battle Chat Messages",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 50.0,
        sim_default: 3.0,
    },
    VariableDescriptor {
        name: "hud_alerts",
        label: "Personal Vehicle Alerts",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 20.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "hud_kills",
        label: "Battle Kills Logged (/hudmsg)",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 40.0,
        sim_default: 5.0,
    },
    VariableDescriptor {
        name: "hud_awards",
        label: "Battle Awards Logged (/hudmsg)",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 40.0,
        sim_default: 4.0,
    },
    VariableDescriptor {
        name: "replay_ver",
        label: "Client Replay Version",
        unit: "",
        category: VarCategory::Battle,
        sim_min: 0.0,
        sim_max: 200_000.0,
        sim_default: 101_431.0,
    },
    // Zones
    VariableDescriptor {
        name: "zone.a.progress",
        label: "Zone A Capture Progress",
        unit: "0..1",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "zone.a.owner",
        label: "Zone A Owner (-1/0/+1)",
        unit: "",
        category: VarCategory::Zones,
        sim_min: -1.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "zone.a.contested",
        label: "Zone A Contested",
        unit: "0/1",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "zone.b.progress",
        label: "Zone B Capture Progress",
        unit: "0..1",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.62,
    },
    VariableDescriptor {
        name: "zone.b.owner",
        label: "Zone B Owner (-1/0/+1)",
        unit: "",
        category: VarCategory::Zones,
        sim_min: -1.0,
        sim_max: 1.0,
        sim_default: -1.0,
    },
    VariableDescriptor {
        name: "zone.b.contested",
        label: "Zone B Contested",
        unit: "0/1",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "zone.c.progress",
        label: "Zone C Capture Progress",
        unit: "0..1",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "zones.friendly",
        label: "Friendly Owned Zones",
        unit: "",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 4.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "zones.enemy",
        label: "Enemy Owned Zones",
        unit: "",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 4.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "zones.contested",
        label: "Contested Zones Count",
        unit: "",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 4.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "bomb_points",
        label: "Bombing Targets Count",
        unit: "",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 3.0,
    },
    VariableDescriptor {
        name: "zone.a.dist_m",
        label: "Distance to Zone A",
        unit: "m",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 8000.0,
        sim_default: 620.0,
    },
    VariableDescriptor {
        name: "zone.b.dist_m",
        label: "Distance to Zone B",
        unit: "m",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 8000.0,
        sim_default: 410.0,
    },
    VariableDescriptor {
        name: "zone.c.dist_m",
        label: "Distance to Zone C",
        unit: "m",
        category: VarCategory::Zones,
        sim_min: 0.0,
        sim_max: 8000.0,
        sim_default: 980.0,
    },
    // Scout & Advice
    VariableDescriptor {
        name: "scout.ready",
        label: "Scout Report Ready",
        unit: "0/1",
        category: VarCategory::Scout,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "scout.air",
        label: "Expected Enemy Air",
        unit: "",
        category: VarCategory::Scout,
        sim_min: 0.0,
        sim_max: 4.0,
        sim_default: 3.1,
    },
    VariableDescriptor {
        name: "scout.spaa",
        label: "Expected Enemy SPAA",
        unit: "",
        category: VarCategory::Scout,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 1.2,
    },
    VariableDescriptor {
        name: "scout.tank",
        label: "Expected Enemy Tanks",
        unit: "",
        category: VarCategory::Scout,
        sim_min: 0.0,
        sim_max: 8.0,
        sim_default: 3.7,
    },
    VariableDescriptor {
        name: "advice.crit",
        label: "Critical Reports Active",
        unit: "",
        category: VarCategory::Scout,
        sim_min: 0.0,
        sim_max: 5.0,
        sim_default: 1.0,
    },
    // Hangar & Setup
    VariableDescriptor {
        name: "hangar.ready",
        label: "Hangar Lineup Ready",
        unit: "0/1",
        category: VarCategory::Hangar,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "hangar.queue",
        label: "SRE Players Queued",
        unit: "",
        category: VarCategory::Hangar,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 14.0,
    },
    VariableDescriptor {
        name: "setup.win_prob",
        label: "Expected Win Probability %",
        unit: "%",
        category: VarCategory::Hangar,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 68.4,
    },
    VariableDescriptor {
        name: "setup.psr_delta",
        label: "Expected PSR Delta",
        unit: "PSR",
        category: VarCategory::Hangar,
        sim_min: -40.0,
        sim_max: 40.0,
        sim_default: 14.2,
    },
    // System & Context
    VariableDescriptor {
        name: "self",
        label: "Current Widget Own Value",
        unit: "",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 100.0,
        sim_default: 50.0,
    },
    VariableDescriptor {
        name: "in_battle",
        label: "In Active Battle",
        unit: "0/1",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "is_air",
        label: "In Aircraft",
        unit: "0/1",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "is_heli",
        label: "In Helicopter",
        unit: "0/1",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "is_ground",
        label: "In Ground Vehicle",
        unit: "0/1",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "is_ship",
        label: "In Naval Vessel",
        unit: "0/1",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "is_alive",
        label: "Player Alive",
        unit: "0/1",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "time",
        label: "Animation Clock",
        unit: "s",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 60.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "cfg.ground_alerts_only",
        label: "Setting: Ground Alerts Only",
        unit: "0/1",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 1.0,
    },
    VariableDescriptor {
        name: "cfg.kill_feed",
        label: "Setting: Overlay Battle Log",
        unit: "0/1",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "cfg.battle_chat",
        label: "Setting: Overlay Battle Chat",
        unit: "0/1",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
    VariableDescriptor {
        name: "cfg.local_api_status",
        label: "Setting: Compact 8111 Status",
        unit: "0/1",
        category: VarCategory::System,
        sim_min: 0.0,
        sim_max: 1.0,
        sim_default: 0.0,
    },
];

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    struct MapVars {
        vars: HashMap<String, f64>,
        widgets: HashMap<String, f64>,
        self_val: Option<f64>,
        time: f64,
    }

    impl FormulaVars for MapVars {
        fn get_var(&self, name: &str) -> Option<f64> {
            self.vars.get(&name.to_ascii_lowercase()).copied()
        }

        fn get_widget_val(&self, widget_id: &str) -> Option<f64> {
            self.widgets.get(&widget_id.to_ascii_lowercase()).copied()
        }

        fn self_val(&self) -> Option<f64> {
            self.self_val
        }

        fn time_sec(&self) -> f64 {
            self.time
        }
    }

    #[test]
    fn evaluates_cross_field_arithmetic_logic_ternary_and_functions() {
        let mut vars = MapVars {
            vars: HashMap::new(),
            widgets: HashMap::new(),
            self_val: Some(892.0),
            time: 0.25,
        };
        vars.vars.insert("ias".to_owned(), 892.0);
        vars.vars.insert("tas".to_owned(), 1040.0);
        vars.vars.insert("aoa".to_owned(), 16.0);
        vars.vars.insert("g".to_owned(), -7.5);
        vars.vars.insert("water_temp".to_owned(), 104.0);
        vars.vars.insert("oil_temp".to_owned(), 118.0);
        vars.vars.insert("lws".to_owned(), 1.0);
        vars.widgets.insert("energy_idx".to_owned(), 0.72);

        // Multi-field normalized stress index combining AoA and G-load
        let expr = CompiledExpr::compile("max(norm(10, 22, aoa), norm(4, 10, abs(g)))").unwrap();
        let v = expr.eval_lenient(&vars);
        // abs(g)=7.5 -> (7.5-4)/6 = 0.5833, aoa=16 -> (16-10)/12 = 0.5
        assert!((v - 0.583_333_3).abs() < 1e-4, "got {v}");

        // Cross-widget reference via both w("id") and @id syntax
        let w_expr = CompiledExpr::compile("w(\"energy_idx\") * 100 + @energy_idx").unwrap();
        assert!((w_expr.eval_lenient(&vars) - 72.72).abs() < 1e-6);

        // Ternary + animation pulse
        let pulse_expr = CompiledExpr::compile("lws ? pulse(1) : 0").unwrap();
        assert!(pulse_expr.is_time_animated());
        assert!((pulse_expr.eval_lenient(&vars) - 1.0).abs() < 1e-6); // sin(pi/2)=1 -> 0.5+0.5=1

        // Strict missing vs coalesce / exists
        let missing = CompiledExpr::compile("missing_var + 1").unwrap();
        assert_eq!(missing.eval_strict(&vars), None);
        assert!((missing.eval_lenient(&vars) - 1.0).abs() < 1e-6);

        let coal =
            CompiledExpr::compile("coalesce(missing_var, max(water_temp, oil_temp))").unwrap();
        assert!((coal.eval_strict(&vars).unwrap() - 118.0).abs() < 1e-6);

        let ex =
            CompiledExpr::compile("exists(missing_var) == 0 && exists(oil_temp) == 1").unwrap();
        assert!(ex.eval_bool(&vars));
    }

    #[test]
    fn guards_division_by_zero_and_deep_nesting_without_panicking() {
        let vars = MapVars {
            vars: HashMap::new(),
            widgets: HashMap::new(),
            self_val: None,
            time: 0.0,
        };
        let div0 = CompiledExpr::compile("10 / (5 - 5)").unwrap();
        assert_eq!(div0.eval_strict(&vars), None);
        assert!((div0.eval_lenient(&vars) - 0.0).abs() < 1e-9);

        let deep = "(".repeat(40) + "1" + &")".repeat(40);
        assert!(CompiledExpr::compile(&deep).is_err());

        // Right-recursive exponentiation must also enforce MAX_DEPTH (M-17).
        let deep_pow = "2^".repeat(40) + "1";
        assert!(CompiledExpr::compile(&deep_pow).is_err());

        // Strict eval_bool with Kleene 3-valued logic (H-16): missing ammo_1st must NOT alert.
        let low_ammo = CompiledExpr::compile("ammo_1st <= 3").unwrap();
        assert!(!low_ammo.eval_bool(&vars));
        let or_with_missing = CompiledExpr::compile("missing_a || 1").unwrap();
        assert!(or_with_missing.eval_bool(&vars));

        // Compass wraps 359.8 -> 000° N (L-01).
        assert_eq!(format_hud_number(359.8, "compass"), "000° N");

        // Ternary inside template keeps ':' intact (M-17).
        let tpl = format_template("{1 ? 42 : 7:.0}", &vars);
        assert_eq!(tpl, "42");
    }

    #[test]
    fn formats_multi_variable_templates_with_precision_and_special_specs() {
        let mut vars = MapVars {
            vars: HashMap::new(),
            widgets: HashMap::new(),
            self_val: Some(892.0),
            time: 0.0,
        };
        vars.vars.insert("water_temp".to_owned(), 98.4);
        vars.vars.insert("oil_temp".to_owned(), 106.7);
        vars.vars.insert("fuel_sec".to_owned(), 492.0);
        vars.vars.insert("hdg".to_owned(), 284.0);
        vars.vars.insert("gear".to_owned(), -2.0);
        vars.vars.insert("climb".to_owned(), 18.42);

        let txt = format_template(
            "W{water_temp:.0}° O{oil_temp:.0}° · {fuel_sec:mmss} · {hdg:compass} · G{gear:gear} · {climb:+.1} · {climb:+.3}",
            &vars,
        );
        assert_eq!(txt, "W98° O107° · 8:12 · 284° W · GR2 · +18.4 · +18.420");

        // Regression: multi-byte UTF-8 escape inside string literals must not panic in rewrite_widget_refs.
        let mut id_map = HashMap::new();
        id_map.insert("old_id".to_owned(), "new_id".to_owned());
        let rewritten = rewrite_widget_refs("w(\"old_id\") + \"\\Ж\"", &id_map);
        assert_eq!(rewritten, "w(\"new_id\") + \"\\Ж\"");
        let rewritten_unterminated = rewrite_widget_refs("\"\\Ж", &id_map);
        assert_eq!(rewritten_unterminated, "\"\\Ж");
    }
}
