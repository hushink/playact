//! A small, dependency-free expression engine for declarative conditions.
//!
//! Expressions are compiled once against a set of typed blackboard key
//! specifications, type-checked statically, and then evaluated repeatedly
//! against a [`Blackboard`]. Supported syntax:
//!
//! - literals: `true`, `false`, integers, floating-point numbers, and quoted
//!   strings (`"..."` or `'...'`);
//! - registered key references: identifiers such as `game::ai::hp` or
//!   `showcase.target_visible`;
//! - unary operators: `!` (logical not), `-` (numeric negation);
//! - binary arithmetic: `+`, `-`, `*`, `/`, `%` (integers use checked
//!   arithmetic);
//! - comparisons: `==`, `!=`, `<`, `<=`, `>`, `>=` (numbers may mix integer and
//!   float; strings compare lexicographically);
//! - logical operators: `&&`, `||` (short-circuiting);
//! - built-in numeric functions: `abs(x)`, `min(a, b, ...)`,
//!   `max(a, b, ...)`, `clamp(x, lower, upper)`, `floor(x)`, `ceil(x)`, and
//!   `round(x)`;
//! - grouping with parentheses.
//!
//! Missing blackboard keys and runtime errors (division by zero, integer
//! overflow) make evaluation fail; configuration conditions treat an evaluation
//! error as `false`.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::marker::PhantomData;

use crate::blackboard::{Blackboard, Key};
use crate::context::{Context, DEFAULT_STEP_BUDGET};
use crate::node::{Kind, Node};
use crate::status::Status;

/// Maximum expression source length in bytes.
const MAX_EXPR_LEN: usize = 4096;
/// Maximum script source length in bytes.
const MAX_SCRIPT_LEN: usize = MAX_EXPR_LEN * 4;
/// Maximum nesting depth during parsing.
const MAX_PARSE_DEPTH: usize = 64;

/// The dynamic value type of an expression.
#[derive(Debug, Clone, PartialEq)]
pub enum ExprValue {
    /// Boolean value.
    Bool(bool),
    /// Signed 64-bit integer value.
    Int(i64),
    /// Floating-point value.
    Float(f64),
    /// String value.
    Str(String),
}

/// The static type of an expression or blackboard key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExprType {
    /// Boolean.
    Bool,
    /// Integer.
    Int,
    /// Floating point.
    Float,
    /// String.
    Str,
}

impl ExprType {
    /// A stable lowercase name for the type.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int => "integer",
            Self::Float => "float",
            Self::Str => "string",
        }
    }
}

impl fmt::Display for ExprType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An expression compile or evaluation error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExprError {
    message: String,
    position: Option<usize>,
}

impl ExprError {
    /// Creates an error without a source position.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            position: None,
        }
    }

    /// Creates an error at a byte offset in the source expression.
    #[must_use]
    pub fn at(position: usize, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            position: Some(position),
        }
    }

    /// The error message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The byte offset in the source expression, when available.
    #[must_use]
    pub fn position(&self) -> Option<usize> {
        self.position
    }
}

impl fmt::Display for ExprError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.position {
            Some(position) => write!(f, "{} at byte {position}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl core::error::Error for ExprError {}

/// Conversion from a typed blackboard value into an expression value and back.
pub trait ExprConvert: Send + Sync + 'static {
    /// The expression type exposed for this value.
    fn expr_type() -> ExprType;

    /// Converts the value into its expression representation.
    fn to_expr_value(&self) -> ExprValue;

    /// Converts an expression value back into this type.
    ///
    /// Returns `None` when the value cannot be represented (for example a
    /// negative integer for an unsigned type or an out-of-range value).
    fn from_expr_value(_value: ExprValue) -> Option<Self>
    where
        Self: Sized,
    {
        None
    }

    /// Whether this type can be assigned from an expression.
    fn supports_set() -> bool
    where
        Self: Sized,
    {
        false
    }
}

macro_rules! impl_expr_convert_int {
    ($($ty:ty),* $(,)?) => {
        $(
            impl ExprConvert for $ty {
                fn expr_type() -> ExprType {
                    ExprType::Int
                }

                fn to_expr_value(&self) -> ExprValue {
                    ExprValue::Int(*self as i64)
                }

                fn from_expr_value(value: ExprValue) -> Option<Self> {
                    match value {
                        ExprValue::Int(value) => <$ty>::try_from(value).ok(),
                        _ => None,
                    }
                }

                fn supports_set() -> bool {
                    true
                }
            }
        )*
    };
}

impl_expr_convert_int!(i8, i16, i32, i64, isize, u8, u16, u32);

impl ExprConvert for u64 {
    fn expr_type() -> ExprType {
        ExprType::Float
    }

    fn to_expr_value(&self) -> ExprValue {
        ExprValue::Float(*self as f64)
    }

    fn from_expr_value(value: ExprValue) -> Option<Self> {
        let ExprValue::Float(value) = value else {
            return None;
        };
        if value.is_finite() && (0.0..18_446_744_073_709_551_616.0).contains(&value) {
            let converted = value as u64;
            if converted as f64 == value {
                Some(converted)
            } else {
                None
            }
        } else {
            None
        }
    }

    fn supports_set() -> bool {
        true
    }
}

impl ExprConvert for usize {
    fn expr_type() -> ExprType {
        ExprType::Float
    }

    fn to_expr_value(&self) -> ExprValue {
        ExprValue::Float(*self as f64)
    }

    fn from_expr_value(value: ExprValue) -> Option<Self> {
        let ExprValue::Float(value) = value else {
            return None;
        };
        if value.is_finite() && (0.0..(usize::MAX as f64)).contains(&value) {
            let converted = value as usize;
            if converted as f64 == value {
                Some(converted)
            } else {
                None
            }
        } else {
            None
        }
    }

    fn supports_set() -> bool {
        true
    }
}

impl ExprConvert for f32 {
    fn expr_type() -> ExprType {
        ExprType::Float
    }

    fn to_expr_value(&self) -> ExprValue {
        ExprValue::Float(f64::from(*self))
    }

    fn from_expr_value(value: ExprValue) -> Option<Self> {
        let ExprValue::Float(value) = value else {
            return None;
        };
        if value.is_finite() && value.abs() <= f64::from(f32::MAX) {
            Some(value as f32)
        } else {
            None
        }
    }

    fn supports_set() -> bool {
        true
    }
}

impl ExprConvert for f64 {
    fn expr_type() -> ExprType {
        ExprType::Float
    }

    fn to_expr_value(&self) -> ExprValue {
        ExprValue::Float(*self)
    }

    fn from_expr_value(value: ExprValue) -> Option<Self> {
        match value {
            ExprValue::Float(value) if value.is_finite() => Some(value),
            _ => None,
        }
    }

    fn supports_set() -> bool {
        true
    }
}

impl ExprConvert for bool {
    fn expr_type() -> ExprType {
        ExprType::Bool
    }

    fn to_expr_value(&self) -> ExprValue {
        ExprValue::Bool(*self)
    }

    fn from_expr_value(value: ExprValue) -> Option<Self> {
        match value {
            ExprValue::Bool(value) => Some(value),
            _ => None,
        }
    }

    fn supports_set() -> bool {
        true
    }
}

impl ExprConvert for String {
    fn expr_type() -> ExprType {
        ExprType::Str
    }

    fn to_expr_value(&self) -> ExprValue {
        ExprValue::Str(self.clone())
    }

    fn from_expr_value(value: ExprValue) -> Option<Self> {
        match value {
            ExprValue::Str(value) => Some(value),
            _ => None,
        }
    }

    fn supports_set() -> bool {
        true
    }
}

impl ExprConvert for &'static str {
    fn expr_type() -> ExprType {
        ExprType::Str
    }

    fn to_expr_value(&self) -> ExprValue {
        ExprValue::Str((*self).to_string())
    }
}

/// Type-erased description of a blackboard key usable from expressions.
pub trait ExprKeySpec: Send + Sync {
    /// The name used to reference the key in an expression.
    fn name(&self) -> &str;

    /// The expression type of the key's value.
    fn value_type(&self) -> ExprType;

    /// Reads the current value from the blackboard, if present.
    fn value(&self, board: &Blackboard) -> Option<ExprValue>;

    /// Whether [`ExprKeySpec::set_value`] can assign values to this key.
    fn supports_set(&self) -> bool {
        false
    }

    /// Converts and writes an expression value into this key.
    ///
    /// Returns `false` when the value cannot be converted or the key is not
    /// writable.
    fn set_value(&self, _board: &mut Blackboard, _value: ExprValue) -> bool {
        false
    }
}

impl<T: ExprConvert + Send + Sync + 'static> ExprKeySpec for Key<T> {
    fn name(&self) -> &str {
        Key::name(*self)
    }

    fn value_type(&self) -> ExprType {
        T::expr_type()
    }

    fn value(&self, board: &Blackboard) -> Option<ExprValue> {
        board.get(self).map(ExprConvert::to_expr_value)
    }

    fn supports_set(&self) -> bool {
        T::supports_set()
    }

    fn set_value(&self, board: &mut Blackboard, value: ExprValue) -> bool {
        let Some(converted) = T::from_expr_value(value) else {
            return false;
        };
        board.set(self, converted);
        true
    }
}

/// A key view that exposes an existing [`ExprKeySpec`] under another name.
pub struct AliasedExprKey {
    alias: String,
    inner: Arc<dyn ExprKeySpec>,
}

impl AliasedExprKey {
    /// Creates an alias view over `inner`.
    #[must_use]
    pub fn new(alias: impl Into<String>, inner: Arc<dyn ExprKeySpec>) -> Self {
        Self {
            alias: alias.into(),
            inner,
        }
    }
}

impl ExprKeySpec for AliasedExprKey {
    fn name(&self) -> &str {
        &self.alias
    }

    fn value_type(&self) -> ExprType {
        self.inner.value_type()
    }

    fn value(&self, board: &Blackboard) -> Option<ExprValue> {
        self.inner.value(board)
    }

    fn supports_set(&self) -> bool {
        self.inner.supports_set()
    }

    fn set_value(&self, board: &mut Blackboard, value: ExprValue) -> bool {
        self.inner.set_value(board, value)
    }
}

/// A compiled, type-checked expression bound to concrete blackboard keys.
pub struct CompiledExpr {
    ast: BoundAst,
    bindings: Vec<KeyBinding>,
    result_type: ExprType,
    source: String,
}

impl fmt::Debug for CompiledExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompiledExpr")
            .field("source", &self.source)
            .field("result_type", &self.result_type)
            .field("bindings", &self.bindings.len())
            .finish()
    }
}

struct KeyBinding {
    spec: Arc<dyn ExprKeySpec>,
    #[allow(dead_code)]
    ty: ExprType,
}

impl CompiledExpr {
    /// The static type of the expression's result.
    #[must_use]
    pub fn result_type(&self) -> ExprType {
        self.result_type
    }

    /// The source expression text.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Evaluates the expression against a blackboard.
    pub fn eval(&self, board: &Blackboard) -> Result<ExprValue, ExprError> {
        eval_node(&self.ast, &self.bindings, board)
    }

    /// Evaluates the expression and requires a boolean result.
    pub fn eval_condition(&self, board: &Blackboard) -> Result<bool, ExprError> {
        match self.eval(board)? {
            ExprValue::Bool(value) => Ok(value),
            other => Err(ExprError::new(format!(
                "expression returned {other:?}, expected bool"
            ))),
        }
    }
}

/// Parses, binds, and type-checks an expression.
///
/// `keys` supplies the blackboard key specifications that identifiers may
/// reference. Unknown identifiers, type errors, and syntax errors are returned
/// as [`ExprError`].
pub fn compile(source: &str, keys: &[Arc<dyn ExprKeySpec>]) -> Result<CompiledExpr, ExprError> {
    if source.len() > MAX_EXPR_LEN {
        return Err(ExprError::at(
            MAX_EXPR_LEN,
            format!("expression exceeds {MAX_EXPR_LEN} bytes"),
        ));
    }

    let tokens = lex(source)?;
    let parsed = Parser::new(tokens).parse()?;
    let mut bindings = Vec::new();
    let mut indexes: BTreeMap<String, usize> = BTreeMap::new();
    let bound = bind(&parsed, keys, &mut bindings, &mut indexes)?;
    let result_type = type_of(&bound, &bindings)?;
    Ok(CompiledExpr {
        ast: bound,
        bindings,
        result_type,
        source: String::from(source),
    })
}

/// Leaf that evaluates an expression and writes the result to a typed key.
///
/// Evaluation and assignment happen inside one blackboard write transaction, so
/// on a [`crate::SharedBlackboard`] the read-modify-write is atomic. Evaluation
/// errors and conversion failures are reported through the tracer and return
/// `Failure`.
pub struct ExprSetValue<W> {
    name: String,
    expr: CompiledExpr,
    target: Arc<dyn ExprKeySpec>,
    _marker: PhantomData<fn() -> W>,
}

impl<W> ExprSetValue<W> {
    /// Creates the node for a typed destination key.
    ///
    /// Returns an error when the expression result type does not match the key
    /// type or the key type cannot be assigned from expressions.
    pub fn new<T>(
        name: impl Into<String>,
        expr: CompiledExpr,
        key: &Key<T>,
    ) -> Result<Self, ExprError>
    where
        T: ExprConvert + Send + Sync + 'static,
    {
        let target: Arc<dyn ExprKeySpec> = Arc::new(*key);
        Self::from_spec(name, expr, target)
    }

    /// Creates the node for a type-erased registered key.
    pub fn from_spec(
        name: impl Into<String>,
        expr: CompiledExpr,
        target: Arc<dyn ExprKeySpec>,
    ) -> Result<Self, ExprError> {
        if !target.supports_set() {
            return Err(ExprError::new(format!(
                "key `{}` does not support expression assignment",
                target.name()
            )));
        }
        if expr.result_type() != target.value_type() {
            return Err(ExprError::new(format!(
                "expression returns {}, but key `{}` requires {}",
                expr.result_type(),
                target.name(),
                target.value_type()
            )));
        }
        Ok(Self {
            name: name.into(),
            expr,
            target,
            _marker: PhantomData,
        })
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The destination key name.
    #[must_use]
    pub fn key_name(&self) -> &str {
        self.target.name()
    }

    /// The compiled expression.
    #[must_use]
    pub fn expr(&self) -> &CompiledExpr {
        &self.expr
    }
}

impl<W> Node<W> for ExprSetValue<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let result = ctx.with_blackboard_mut(|board| {
            let value = self.expr.eval(board)?;
            if !self.target.set_value(board, value) {
                return Err(ExprError::new(format!(
                    "cannot assign expression result to key `{}`",
                    self.target.name()
                )));
            }
            Ok(())
        });
        match result {
            Ok(()) => Status::Success,
            Err(error) => {
                ctx.report_error(&self.name, Kind::ExprSetValue, &error);
                Status::Failure
            }
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::ExprSetValue
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (String::from("key"), String::from(self.target.name())),
            (String::from("expr"), String::from(self.expr.source())),
        ]
    }
}

enum ScriptOp {
    Assign {
        target: Arc<dyn ExprKeySpec>,
        expr: CompiledExpr,
    },
    If {
        condition: CompiledExpr,
        then_branch: Vec<ScriptOp>,
        else_branch: Vec<ScriptOp>,
    },
    While {
        condition: CompiledExpr,
        body: Vec<ScriptOp>,
    },
}

fn count_script_ops(ops: &[ScriptOp]) -> usize {
    ops.iter()
        .map(|op| match op {
            ScriptOp::Assign { .. } => 1,
            ScriptOp::If {
                then_branch,
                else_branch,
                ..
            } => 1 + count_script_ops(then_branch) + count_script_ops(else_branch),
            ScriptOp::While { body, .. } => 1 + count_script_ops(body),
        })
        .sum()
}

/// A compiled script of expression assignments and control flow.
///
/// Assignments have the form `key = expression`. Statements are separated by
/// `;` (a trailing `;` is optional). `if (condition) { ... } else { ... }`
/// selects a branch (`else if` chains are supported) and
/// `while (condition) { ... }` repeats a block. All expressions are
/// type-checked at compile time. Execution runs inside one blackboard
/// transaction, so later statements observe earlier writes, and loop-heavy
/// scripts are bounded by a step budget.
pub struct CompiledScript {
    ops: Vec<ScriptOp>,
    statement_count: usize,
    source: String,
}

impl fmt::Debug for CompiledScript {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompiledScript")
            .field("source", &self.source)
            .field("statements", &self.statement_count)
            .finish()
    }
}

impl CompiledScript {
    /// The source script text.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Number of statements, including nested branch and loop statements.
    #[must_use]
    pub fn statement_count(&self) -> usize {
        self.statement_count
    }

    /// Executes every statement in order against one blackboard.
    ///
    /// Stops at the first evaluation, conversion, or step-budget error. Uses
    /// [`DEFAULT_STEP_BUDGET`] as the script step limit.
    pub fn execute(&self, board: &mut Blackboard) -> Result<(), ExprError> {
        let mut budget = DEFAULT_STEP_BUDGET;
        self.execute_with_budget(board, &mut budget)
    }

    /// Executes the script using a caller-provided remaining step budget.
    ///
    /// Each statement and each loop iteration consumes one step. When the
    /// budget reaches zero the script stops with an error and leaves the budget
    /// at zero.
    pub fn execute_with_budget(
        &self,
        board: &mut Blackboard,
        budget: &mut usize,
    ) -> Result<(), ExprError> {
        execute_ops(&self.ops, board, budget)
    }
}

fn take_script_step(budget: &mut usize) -> Result<(), ExprError> {
    if *budget == 0 {
        Err(ExprError::new("script step budget exceeded"))
    } else {
        *budget -= 1;
        Ok(())
    }
}

fn execute_ops(
    ops: &[ScriptOp],
    board: &mut Blackboard,
    budget: &mut usize,
) -> Result<(), ExprError> {
    for op in ops {
        take_script_step(budget)?;
        match op {
            ScriptOp::Assign { target, expr } => {
                let value = expr.eval(board)?;
                if !target.set_value(board, value) {
                    return Err(ExprError::new(format!(
                        "cannot assign expression result to key `{}`",
                        target.name()
                    )));
                }
            }
            ScriptOp::If {
                condition,
                then_branch,
                else_branch,
            } => {
                if condition.eval_condition(board)? {
                    execute_ops(then_branch, board, budget)?;
                } else {
                    execute_ops(else_branch, board, budget)?;
                }
            }
            ScriptOp::While { condition, body } => {
                while condition.eval_condition(board)? {
                    take_script_step(budget)?;
                    execute_ops(body, board, budget)?;
                }
            }
        }
    }
    Ok(())
}

struct RawStatement<'a> {
    text: &'a str,
    offset: usize,
}

fn valid_key_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' || ch == ':')
}

fn split_assignment<'a>(
    statement: &RawStatement<'a>,
) -> Result<(&'a str, usize, &'a str, usize), ExprError> {
    let bytes = statement.text.as_bytes();
    let mut in_string: Option<u8> = None;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(quote) = in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote {
                in_string = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' | b'\'' => in_string = Some(byte),
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'=' if depth == 0 => {
                let previous = index.checked_sub(1).and_then(|i| bytes.get(i).copied());
                let next = bytes.get(index + 1).copied();
                if next == Some(b'=') || matches!(previous, Some(b'=' | b'!' | b'<' | b'>')) {
                    index += 1;
                    continue;
                }
                let raw_lhs = &statement.text[..index];
                let lhs = raw_lhs.trim();
                let lhs_offset = statement.offset + (raw_lhs.len() - raw_lhs.trim_start().len());
                if !valid_key_name(lhs) {
                    return Err(ExprError::at(
                        lhs_offset,
                        format!("invalid assignment target `{lhs}`"),
                    ));
                }
                let raw_rhs = &statement.text[index + 1..];
                let rhs = raw_rhs.trim();
                let rhs_offset =
                    statement.offset + index + 1 + (raw_rhs.len() - raw_rhs.trim_start().len());
                if rhs.is_empty() {
                    return Err(ExprError::at(rhs_offset, "missing expression after `=`"));
                }
                return Ok((lhs, lhs_offset, rhs, rhs_offset));
            }
            _ => {}
        }
        index += 1;
    }
    Err(ExprError::at(
        statement.offset,
        "expected `key = expression` statement",
    ))
}

struct ScriptParser<'a> {
    source: &'a str,
    pos: usize,
    keys: &'a [Arc<dyn ExprKeySpec>],
}

impl<'a> ScriptParser<'a> {
    fn new(source: &'a str, keys: &'a [Arc<dyn ExprKeySpec>]) -> Self {
        Self {
            source,
            pos: 0,
            keys,
        }
    }

    fn remaining(&self) -> &'a str {
        &self.source[self.pos..]
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.remaining().chars().next() {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn starts_with_keyword(&self, keyword: &str) -> bool {
        if !self.remaining().starts_with(keyword) {
            return false;
        }
        let after = self.remaining()[keyword.len()..].chars().next();
        !after.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' || ch == ':')
    }

    fn compile_expr_at(&self, text: &str, offset: usize) -> Result<CompiledExpr, ExprError> {
        compile(text, self.keys).map_err(|error| {
            let position = error.position.map_or(offset, |position| offset + position);
            ExprError {
                message: error.message,
                position: Some(position),
            }
        })
    }

    fn compile_condition_at(&self, text: &str, offset: usize) -> Result<CompiledExpr, ExprError> {
        let compiled = self.compile_expr_at(text, offset)?;
        if compiled.result_type() != ExprType::Bool {
            return Err(ExprError::at(
                offset,
                format!(
                    "condition must evaluate to a boolean, found {}",
                    compiled.result_type()
                ),
            ));
        }
        Ok(compiled)
    }

    fn parse(mut self) -> Result<Vec<ScriptOp>, ExprError> {
        let ops = self.parse_statements(false)?;
        self.skip_ws();
        if !self.remaining().is_empty() {
            return Err(ExprError::at(self.pos, "unexpected trailing tokens"));
        }
        if ops.is_empty() {
            return Err(ExprError::at(0, "script has no statements"));
        }
        Ok(ops)
    }

    fn parse_statements(&mut self, in_block: bool) -> Result<Vec<ScriptOp>, ExprError> {
        let mut ops = Vec::new();
        loop {
            self.skip_ws();
            match self.remaining().as_bytes().first().copied() {
                None => {
                    if in_block {
                        return Err(ExprError::at(self.pos, "expected `}`"));
                    }
                    break;
                }
                Some(b'}') => {
                    if in_block {
                        self.pos += 1;
                        break;
                    }
                    return Err(ExprError::at(self.pos, "unexpected `}`"));
                }
                Some(b';') => {
                    return Err(ExprError::at(self.pos, "empty statement"));
                }
                _ => {}
            }
            ops.push(self.parse_statement()?);
        }
        Ok(ops)
    }

    fn parse_block(&mut self) -> Result<Vec<ScriptOp>, ExprError> {
        self.skip_ws();
        if self.remaining().as_bytes().first() != Some(&b'{') {
            return Err(ExprError::at(self.pos, "expected `{`"));
        }
        self.pos += 1;
        self.parse_statements(true)
    }

    fn parse_statement(&mut self) -> Result<ScriptOp, ExprError> {
        self.skip_ws();
        if self.starts_with_keyword("if") {
            return self.parse_if();
        }
        if self.starts_with_keyword("while") {
            return self.parse_while();
        }
        if self.starts_with_keyword("else") {
            return Err(ExprError::at(self.pos, "unexpected `else`"));
        }
        self.parse_assignment()
    }

    fn parse_parenthesized(&mut self, keyword: &str) -> Result<(&'a str, usize), ExprError> {
        self.skip_ws();
        if self.remaining().as_bytes().first() != Some(&b'(') {
            return Err(ExprError::at(
                self.pos,
                format!("expected `(` after `{keyword}`"),
            ));
        }
        self.pos += 1;
        let start = self.pos;
        let bytes = self.source.as_bytes();
        let mut index = start;
        let mut depth = 1usize;
        let mut in_string: Option<u8> = None;
        let mut escaped = false;
        while index < bytes.len() {
            let byte = bytes[index];
            if let Some(quote) = in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == quote {
                    in_string = None;
                }
                index += 1;
                continue;
            }
            match byte {
                b'"' | b'\'' => in_string = Some(byte),
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        let raw = &self.source[start..index];
                        let text = raw.trim();
                        let offset = start + (raw.len() - raw.trim_start().len());
                        self.pos = index + 1;
                        if text.is_empty() {
                            return Err(ExprError::at(
                                offset,
                                format!("missing expression after `{keyword} (`"),
                            ));
                        }
                        return Ok((text, offset));
                    }
                }
                _ => {}
            }
            index += 1;
        }
        Err(ExprError::at(
            start.saturating_sub(1),
            format!("unterminated condition in `{keyword}`"),
        ))
    }

    fn parse_if(&mut self) -> Result<ScriptOp, ExprError> {
        self.pos += 2;
        let (condition_text, condition_offset) = self.parse_parenthesized("if")?;
        let condition = self.compile_condition_at(condition_text, condition_offset)?;
        let then_branch = self.parse_block()?;
        self.skip_ws();
        let else_branch = if self.starts_with_keyword("else") {
            self.pos += 4;
            self.skip_ws();
            if self.starts_with_keyword("if") {
                alloc::vec![self.parse_if()?]
            } else {
                self.parse_block()?
            }
        } else {
            Vec::new()
        };
        Ok(ScriptOp::If {
            condition,
            then_branch,
            else_branch,
        })
    }

    fn parse_while(&mut self) -> Result<ScriptOp, ExprError> {
        self.pos += 5;
        let (condition_text, condition_offset) = self.parse_parenthesized("while")?;
        let condition = self.compile_condition_at(condition_text, condition_offset)?;
        let body = self.parse_block()?;
        Ok(ScriptOp::While { condition, body })
    }

    fn parse_assignment(&mut self) -> Result<ScriptOp, ExprError> {
        let start = self.pos;
        let bytes = self.source.as_bytes();
        let mut index = start;
        let mut in_string: Option<u8> = None;
        let mut escaped = false;
        let mut depth = 0usize;
        let end;
        loop {
            if index >= bytes.len() {
                if in_string.is_some() {
                    return Err(ExprError::at(
                        self.source.len(),
                        "unterminated string literal",
                    ));
                }
                if depth != 0 {
                    return Err(ExprError::at(self.source.len(), "unterminated parenthesis"));
                }
                end = bytes.len();
                self.pos = bytes.len();
                break;
            }
            let byte = bytes[index];
            if let Some(quote) = in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == quote {
                    in_string = None;
                }
                index += 1;
                continue;
            }
            match byte {
                b'"' | b'\'' => in_string = Some(byte),
                b'(' => depth += 1,
                b')' => {
                    if depth == 0 {
                        return Err(ExprError::at(index, "unexpected `)`"));
                    }
                    depth -= 1;
                }
                b';' if depth == 0 => {
                    end = index;
                    self.pos = index + 1;
                    break;
                }
                b'}' if depth == 0 => {
                    end = index;
                    self.pos = index;
                    break;
                }
                b'{' if depth == 0 => {
                    return Err(ExprError::at(index, "unexpected `{`"));
                }
                _ => {}
            }
            index += 1;
        }
        self.compile_assignment_slice(start, end)
    }

    fn compile_assignment_slice(&self, start: usize, end: usize) -> Result<ScriptOp, ExprError> {
        let raw = &self.source[start..end];
        let trimmed = raw.trim();
        let offset = start + (raw.len() - raw.trim_start().len());
        if trimmed.is_empty() {
            return Err(ExprError::at(offset, "empty statement"));
        }
        let statement = RawStatement {
            text: trimmed,
            offset,
        };
        let (lhs, lhs_offset, rhs, rhs_offset) = split_assignment(&statement)?;
        let target = self
            .keys
            .iter()
            .find(|spec| spec.name() == lhs)
            .cloned()
            .ok_or_else(|| ExprError::at(lhs_offset, format!("unknown assignment key `{lhs}`")))?;
        if !target.supports_set() {
            return Err(ExprError::at(
                lhs_offset,
                format!("key `{lhs}` does not support expression assignment"),
            ));
        }
        let expr = self.compile_expr_at(rhs, rhs_offset)?;
        if expr.result_type() != target.value_type() {
            return Err(ExprError::at(
                rhs_offset,
                format!(
                    "expression returns {}, but key `{lhs}` requires {}",
                    expr.result_type(),
                    target.value_type()
                ),
            ));
        }
        Ok(ScriptOp::Assign { target, expr })
    }
}

/// Parses, binds, and type-checks a script of assignments and control flow.
///
/// Assignments use `key = expression;`. `if (condition) { ... } else { ... }`
/// and `while (condition) { ... }` accept boolean conditions; `else if` chains
/// are supported. `keys` supplies the blackboard key specifications used by
/// assignment targets and all expressions.
pub fn compile_script(
    source: &str,
    keys: &[Arc<dyn ExprKeySpec>],
) -> Result<CompiledScript, ExprError> {
    if source.len() > MAX_SCRIPT_LEN {
        return Err(ExprError::at(
            MAX_SCRIPT_LEN,
            format!("script exceeds {MAX_SCRIPT_LEN} bytes"),
        ));
    }
    let ops = ScriptParser::new(source, keys).parse()?;
    let statement_count = count_script_ops(&ops);
    Ok(CompiledScript {
        ops,
        statement_count,
        source: String::from(source),
    })
}

/// Leaf that executes a compiled expression script inside one transaction.
///
/// All statements run in order within a single blackboard write transaction, so
/// later statements observe writes from earlier ones and on a
/// [`crate::SharedBlackboard`] the whole script is atomic. Evaluation or
/// conversion errors are reported through the tracer and return `Failure`.
pub struct ExprScript<W> {
    name: String,
    script: CompiledScript,
    _marker: PhantomData<fn() -> W>,
}

impl<W> ExprScript<W> {
    /// Creates the leaf from a compiled script.
    #[must_use]
    pub fn new(name: impl Into<String>, script: CompiledScript) -> Self {
        Self {
            name: name.into(),
            script,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The compiled script executed by this leaf.
    #[must_use]
    pub fn script(&self) -> &CompiledScript {
        &self.script
    }

    /// The original script source text.
    #[must_use]
    pub fn source(&self) -> &str {
        self.script.source()
    }
}

impl<W> Node<W> for ExprScript<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let available = ctx.steps_remaining();
        let mut budget = available;
        let result =
            ctx.with_blackboard_mut(|board| self.script.execute_with_budget(board, &mut budget));
        let used = available.saturating_sub(budget);
        if used > 0 {
            let _ = ctx.consume_steps(used);
        }
        match result {
            Ok(()) => Status::Success,
            Err(error) => {
                ctx.report_error(&self.name, Kind::ExprScript, &error);
                Status::Failure
            }
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::ExprScript
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (
                String::from("statements"),
                alloc::format!("{}", self.script.statement_count())
            ),
            (String::from("script"), String::from(self.script.source())),
        ]
    }
}

// ---------- Lexer ----------

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Number(ExprValue),
    Str(String),
    Ident(String),
    Bool(bool),
    LParen,
    RParen,
    Not,
    Minus,
    Plus,
    Star,
    Slash,
    Percent,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Comma,
    End,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    pos: usize,
}

fn lex(source: &str) -> Result<Vec<Token>, ExprError> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        let start = index;
        match byte {
            b' ' | b'\t' | b'\n' | b'\r' => index += 1,
            b'(' => {
                tokens.push(Token {
                    kind: TokenKind::LParen,
                    pos: start,
                });
                index += 1;
            }
            b')' => {
                tokens.push(Token {
                    kind: TokenKind::RParen,
                    pos: start,
                });
                index += 1;
            }
            b'+' => {
                tokens.push(Token {
                    kind: TokenKind::Plus,
                    pos: start,
                });
                index += 1;
            }
            b'-' => {
                tokens.push(Token {
                    kind: TokenKind::Minus,
                    pos: start,
                });
                index += 1;
            }
            b'*' => {
                tokens.push(Token {
                    kind: TokenKind::Star,
                    pos: start,
                });
                index += 1;
            }
            b'/' => {
                tokens.push(Token {
                    kind: TokenKind::Slash,
                    pos: start,
                });
                index += 1;
            }
            b'%' => {
                tokens.push(Token {
                    kind: TokenKind::Percent,
                    pos: start,
                });
                index += 1;
            }
            b'=' => {
                if bytes.get(index + 1) == Some(&b'=') {
                    tokens.push(Token {
                        kind: TokenKind::Eq,
                        pos: start,
                    });
                    index += 2;
                } else {
                    return Err(ExprError::at(start, "expected `==`"));
                }
            }
            b'!' => {
                if bytes.get(index + 1) == Some(&b'=') {
                    tokens.push(Token {
                        kind: TokenKind::Ne,
                        pos: start,
                    });
                    index += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Not,
                        pos: start,
                    });
                    index += 1;
                }
            }
            b'<' => {
                if bytes.get(index + 1) == Some(&b'=') {
                    tokens.push(Token {
                        kind: TokenKind::Le,
                        pos: start,
                    });
                    index += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Lt,
                        pos: start,
                    });
                    index += 1;
                }
            }
            b'>' => {
                if bytes.get(index + 1) == Some(&b'=') {
                    tokens.push(Token {
                        kind: TokenKind::Ge,
                        pos: start,
                    });
                    index += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Gt,
                        pos: start,
                    });
                    index += 1;
                }
            }
            b'&' => {
                if bytes.get(index + 1) == Some(&b'&') {
                    tokens.push(Token {
                        kind: TokenKind::And,
                        pos: start,
                    });
                    index += 2;
                } else {
                    return Err(ExprError::at(start, "expected `&&`"));
                }
            }
            b'|' => {
                if bytes.get(index + 1) == Some(&b'|') {
                    tokens.push(Token {
                        kind: TokenKind::Or,
                        pos: start,
                    });
                    index += 2;
                } else {
                    return Err(ExprError::at(start, "expected `||`"));
                }
            }
            b',' => {
                tokens.push(Token {
                    kind: TokenKind::Comma,
                    pos: start,
                });
                index += 1;
            }
            b'"' | b'\'' => {
                let (value, next) = lex_string(source, index)?;
                tokens.push(Token {
                    kind: TokenKind::Str(value),
                    pos: start,
                });
                index = next;
            }
            b'0'..=b'9' => {
                let (value, next) = lex_number(source, index)?;
                tokens.push(Token {
                    kind: TokenKind::Number(value),
                    pos: start,
                });
                index = next;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                index += 1;
                while index < bytes.len() {
                    let next = bytes[index];
                    if next.is_ascii_alphanumeric() || next == b'_' || next == b'.' || next == b':'
                    {
                        index += 1;
                    } else {
                        break;
                    }
                }
                let text = &source[start..index];
                let kind = match text {
                    "true" => TokenKind::Bool(true),
                    "false" => TokenKind::Bool(false),
                    _ => TokenKind::Ident(text.to_string()),
                };
                tokens.push(Token { kind, pos: start });
            }
            _ => {
                return Err(ExprError::at(
                    start,
                    format!(
                        "unexpected character `{}`",
                        source[start..].chars().next().unwrap_or('?')
                    ),
                ));
            }
        }
    }
    tokens.push(Token {
        kind: TokenKind::End,
        pos: source.len(),
    });
    Ok(tokens)
}

fn lex_string(source: &str, start: usize) -> Result<(String, usize), ExprError> {
    let quote = source.as_bytes()[start];
    let mut index = start + 1;
    let mut value = String::new();
    loop {
        let Some(ch) = source[index..].chars().next() else {
            return Err(ExprError::at(start, "unterminated string literal"));
        };
        let len = ch.len_utf8();
        if ch as u32 == u32::from(quote) {
            return Ok((value, index + len));
        }
        if ch == '\\' {
            index += len;
            let Some(escaped) = source[index..].chars().next() else {
                return Err(ExprError::at(start, "unterminated string literal"));
            };
            match escaped {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                'r' => value.push('\r'),
                '\\' => value.push('\\'),
                '"' => value.push('"'),
                '\'' => value.push('\''),
                other => {
                    return Err(ExprError::at(
                        index,
                        format!("unsupported escape `\\{other}`"),
                    ));
                }
            }
            index += escaped.len_utf8();
        } else {
            value.push(ch);
            index += len;
        }
    }
}

fn lex_number(source: &str, start: usize) -> Result<(ExprValue, usize), ExprError> {
    let bytes = source.as_bytes();
    let mut index = start;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    let mut is_float = false;
    if index + 1 < bytes.len() && bytes[index] == b'.' && bytes[index + 1].is_ascii_digit() {
        is_float = true;
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
    }
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        is_float = true;
        index += 1;
        if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
            index += 1;
        }
        let exponent_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == exponent_start {
            return Err(ExprError::at(start, "invalid exponent"));
        }
    }
    let text = &source[start..index];
    if is_float {
        let value: f64 = text
            .parse()
            .map_err(|_| ExprError::at(start, format!("invalid number `{text}`")))?;
        if !value.is_finite() {
            return Err(ExprError::at(
                start,
                format!("number `{text}` is not finite"),
            ));
        }
        Ok((ExprValue::Float(value), index))
    } else {
        let value: i64 = text
            .parse()
            .map_err(|_| ExprError::at(start, format!("invalid integer `{text}`")))?;
        Ok((ExprValue::Int(value), index))
    }
}

// ---------- Parser ----------

#[derive(Debug)]
enum ParsedAst {
    Lit(ExprValue),
    Key(String, usize),
    Unary(UnaryOp, Box<ParsedAst>, usize),
    Binary(BinaryOp, Box<ParsedAst>, Box<ParsedAst>, usize),
    Call {
        name: String,
        args: Vec<ParsedAst>,
        pos: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Builtin {
    Abs,
    Min,
    Max,
    Clamp,
    Floor,
    Ceil,
    Round,
}

impl Builtin {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "abs" => Self::Abs,
            "min" => Self::Min,
            "max" => Self::Max,
            "clamp" => Self::Clamp,
            "floor" => Self::Floor,
            "ceil" => Self::Ceil,
            "round" => Self::Round,
            _ => return None,
        })
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Abs => "abs",
            Self::Min => "min",
            Self::Max => "max",
            Self::Clamp => "clamp",
            Self::Floor => "floor",
            Self::Ceil => "ceil",
            Self::Round => "round",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnaryOp {
    Not,
    Neg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinaryOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    depth: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            index: 0,
            depth: 0,
        }
    }

    fn parse(mut self) -> Result<ParsedAst, ExprError> {
        let ast = self.parse_or()?;
        if self.peek().kind != TokenKind::End {
            let token = self.peek();
            return Err(ExprError::at(token.pos, "unexpected trailing tokens"));
        }
        Ok(ast)
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.index]
    }

    fn bump(&mut self) -> &Token {
        let token = &self.tokens[self.index];
        if self.index + 1 < self.tokens.len() {
            self.index += 1;
        }
        token
    }

    fn enter(&mut self, pos: usize) -> Result<(), ExprError> {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            return Err(ExprError::at(pos, "expression nesting is too deep"));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    fn parse_or(&mut self) -> Result<ParsedAst, ExprError> {
        let mut left = self.parse_and()?;
        while self.peek().kind == TokenKind::Or {
            let pos = self.bump().pos;
            let right = self.parse_and()?;
            left = ParsedAst::Binary(BinaryOp::Or, Box::new(left), Box::new(right), pos);
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<ParsedAst, ExprError> {
        let mut left = self.parse_comparison()?;
        while self.peek().kind == TokenKind::And {
            let pos = self.bump().pos;
            let right = self.parse_comparison()?;
            left = ParsedAst::Binary(BinaryOp::And, Box::new(left), Box::new(right), pos);
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<ParsedAst, ExprError> {
        let mut left = self.parse_additive()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Eq => BinaryOp::Eq,
                TokenKind::Ne => BinaryOp::Ne,
                TokenKind::Lt => BinaryOp::Lt,
                TokenKind::Le => BinaryOp::Le,
                TokenKind::Gt => BinaryOp::Gt,
                TokenKind::Ge => BinaryOp::Ge,
                _ => break,
            };
            let pos = self.bump().pos;
            let right = self.parse_additive()?;
            left = ParsedAst::Binary(op, Box::new(left), Box::new(right), pos);
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<ParsedAst, ExprError> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Plus => BinaryOp::Add,
                TokenKind::Minus => BinaryOp::Sub,
                _ => break,
            };
            let pos = self.bump().pos;
            let right = self.parse_multiplicative()?;
            left = ParsedAst::Binary(op, Box::new(left), Box::new(right), pos);
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<ParsedAst, ExprError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Star => BinaryOp::Mul,
                TokenKind::Slash => BinaryOp::Div,
                TokenKind::Percent => BinaryOp::Mod,
                _ => break,
            };
            let pos = self.bump().pos;
            let right = self.parse_unary()?;
            left = ParsedAst::Binary(op, Box::new(left), Box::new(right), pos);
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<ParsedAst, ExprError> {
        let pos = self.peek().pos;
        match self.peek().kind {
            TokenKind::Not => {
                self.bump();
                self.enter(pos)?;
                let operand = self.parse_unary()?;
                self.leave();
                Ok(ParsedAst::Unary(UnaryOp::Not, Box::new(operand), pos))
            }
            TokenKind::Minus => {
                self.bump();
                self.enter(pos)?;
                let operand = self.parse_unary()?;
                self.leave();
                Ok(ParsedAst::Unary(UnaryOp::Neg, Box::new(operand), pos))
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<ParsedAst, ExprError> {
        let token = self.peek().clone();
        match token.kind {
            TokenKind::Number(value) => {
                self.bump();
                Ok(ParsedAst::Lit(value))
            }
            TokenKind::Str(value) => {
                self.bump();
                Ok(ParsedAst::Lit(ExprValue::Str(value)))
            }
            TokenKind::Bool(value) => {
                self.bump();
                Ok(ParsedAst::Lit(ExprValue::Bool(value)))
            }
            TokenKind::Ident(name) => {
                self.bump();
                if self.peek().kind != TokenKind::LParen {
                    return Ok(ParsedAst::Key(name, token.pos));
                }
                self.bump();
                self.enter(token.pos)?;
                let mut args = Vec::new();
                if self.peek().kind == TokenKind::RParen {
                    self.bump();
                } else {
                    loop {
                        args.push(self.parse_or()?);
                        match self.peek().kind {
                            TokenKind::Comma => {
                                self.bump();
                            }
                            TokenKind::RParen => {
                                self.bump();
                                break;
                            }
                            _ => {
                                let pos = self.peek().pos;
                                return Err(ExprError::at(
                                    pos,
                                    format!("expected `,` or `)` in call to `{name}`"),
                                ));
                            }
                        }
                    }
                }
                self.leave();
                Ok(ParsedAst::Call {
                    name,
                    args,
                    pos: token.pos,
                })
            }
            TokenKind::LParen => {
                self.bump();
                self.enter(token.pos)?;
                let inner = self.parse_or()?;
                if self.peek().kind != TokenKind::RParen {
                    return Err(ExprError::at(self.peek().pos, "expected `)`"));
                }
                self.bump();
                self.leave();
                Ok(inner)
            }
            TokenKind::End => Err(ExprError::at(token.pos, "unexpected end of expression")),
            _ => Err(ExprError::at(token.pos, "expected a value")),
        }
    }
}

// ---------- Binding and type checking ----------

#[derive(Debug)]
enum BoundAst {
    Lit(ExprValue),
    Key(usize, usize),
    Unary(UnaryOp, Box<BoundAst>, usize),
    Binary(BinaryOp, Box<BoundAst>, Box<BoundAst>, usize),
    Call {
        func: Builtin,
        args: Vec<BoundAst>,
        pos: usize,
    },
}

fn bind(
    ast: &ParsedAst,
    keys: &[Arc<dyn ExprKeySpec>],
    bindings: &mut Vec<KeyBinding>,
    indexes: &mut BTreeMap<String, usize>,
) -> Result<BoundAst, ExprError> {
    match ast {
        ParsedAst::Lit(value) => Ok(BoundAst::Lit(value.clone())),
        ParsedAst::Key(name, pos) => {
            let index = match indexes.get(name) {
                Some(index) => *index,
                None => {
                    let Some(spec) = keys.iter().find(|spec| spec.name() == name.as_str()) else {
                        return Err(ExprError::at(
                            *pos,
                            format!("unknown blackboard key `{name}`"),
                        ));
                    };
                    let index = bindings.len();
                    bindings.push(KeyBinding {
                        ty: spec.value_type(),
                        spec: Arc::clone(spec),
                    });
                    indexes.insert(String::from(spec.name()), index);
                    index
                }
            };
            Ok(BoundAst::Key(index, *pos))
        }
        ParsedAst::Unary(op, operand, pos) => Ok(BoundAst::Unary(
            *op,
            Box::new(bind(operand, keys, bindings, indexes)?),
            *pos,
        )),
        ParsedAst::Binary(op, left, right, pos) => Ok(BoundAst::Binary(
            *op,
            Box::new(bind(left, keys, bindings, indexes)?),
            Box::new(bind(right, keys, bindings, indexes)?),
            *pos,
        )),
        ParsedAst::Call { name, args, pos } => {
            let func = Builtin::from_name(name)
                .ok_or_else(|| ExprError::at(*pos, format!("unknown function `{name}`")))?;
            let mut bound_args = Vec::with_capacity(args.len());
            for arg in args {
                bound_args.push(bind(arg, keys, bindings, indexes)?);
            }
            Ok(BoundAst::Call {
                func,
                args: bound_args,
                pos: *pos,
            })
        }
    }
}

fn type_of(node: &BoundAst, bindings: &[KeyBinding]) -> Result<ExprType, ExprError> {
    match node {
        BoundAst::Lit(value) => Ok(match value {
            ExprValue::Bool(_) => ExprType::Bool,
            ExprValue::Int(_) => ExprType::Int,
            ExprValue::Float(_) => ExprType::Float,
            ExprValue::Str(_) => ExprType::Str,
        }),
        BoundAst::Key(index, _) => Ok(bindings[*index].ty),
        BoundAst::Unary(op, operand, pos) => {
            let operand_type = type_of(operand, bindings)?;
            match op {
                UnaryOp::Not => {
                    if operand_type == ExprType::Bool {
                        Ok(ExprType::Bool)
                    } else {
                        Err(ExprError::at(
                            *pos,
                            format!("`!` requires a boolean, found {operand_type}"),
                        ))
                    }
                }
                UnaryOp::Neg => match operand_type {
                    ExprType::Int | ExprType::Float => Ok(operand_type),
                    other => Err(ExprError::at(
                        *pos,
                        format!("unary `-` requires a number, found {other}"),
                    )),
                },
            }
        }
        BoundAst::Binary(op, left, right, pos) => {
            let left_type = type_of(left, bindings)?;
            let right_type = type_of(right, bindings)?;
            type_of_binary(*op, left_type, right_type, *pos)
        }
        BoundAst::Call { func, args, pos } => {
            let mut arg_types = Vec::with_capacity(args.len());
            for arg in args {
                arg_types.push(type_of(arg, bindings)?);
            }
            type_of_builtin(*func, &arg_types, *pos)
        }
    }
}

fn is_numeric(ty: ExprType) -> bool {
    matches!(ty, ExprType::Int | ExprType::Float)
}

fn numeric_builtin_type(name: &str, types: &[ExprType], pos: usize) -> Result<ExprType, ExprError> {
    if types.iter().any(|ty| !is_numeric(*ty)) {
        return Err(ExprError::at(pos, format!("`{name}` requires numbers")));
    }
    if types.contains(&ExprType::Float) {
        Ok(ExprType::Float)
    } else {
        Ok(ExprType::Int)
    }
}

fn type_of_builtin(func: Builtin, args: &[ExprType], pos: usize) -> Result<ExprType, ExprError> {
    let name = func.name();
    match func {
        Builtin::Abs | Builtin::Floor | Builtin::Ceil | Builtin::Round => {
            if args.len() != 1 {
                return Err(ExprError::at(
                    pos,
                    format!("`{name}` expects 1 argument, found {}", args.len()),
                ));
            }
            if !is_numeric(args[0]) {
                return Err(ExprError::at(
                    pos,
                    format!("`{name}` requires a number, found {}", args[0]),
                ));
            }
            Ok(args[0])
        }
        Builtin::Min | Builtin::Max => {
            if args.len() < 2 {
                return Err(ExprError::at(
                    pos,
                    format!(
                        "`{name}` expects at least 2 arguments, found {}",
                        args.len()
                    ),
                ));
            }
            numeric_builtin_type(name, args, pos)
        }
        Builtin::Clamp => {
            if args.len() != 3 {
                return Err(ExprError::at(
                    pos,
                    format!("`clamp` expects 3 arguments, found {}", args.len()),
                ));
            }
            numeric_builtin_type(name, args, pos)
        }
    }
}

fn type_of_binary(
    op: BinaryOp,
    left: ExprType,
    right: ExprType,
    pos: usize,
) -> Result<ExprType, ExprError> {
    let numeric = |ty: ExprType| matches!(ty, ExprType::Int | ExprType::Float);
    match op {
        BinaryOp::And | BinaryOp::Or => {
            if left == ExprType::Bool && right == ExprType::Bool {
                Ok(ExprType::Bool)
            } else {
                Err(ExprError::at(
                    pos,
                    format!("logical operator requires booleans, found {left} and {right}"),
                ))
            }
        }
        BinaryOp::Eq | BinaryOp::Ne => {
            if left == right || (numeric(left) && numeric(right)) {
                Ok(ExprType::Bool)
            } else {
                Err(ExprError::at(
                    pos,
                    format!("cannot compare {left} with {right}"),
                ))
            }
        }
        BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
            if (numeric(left) && numeric(right))
                || (left == ExprType::Str && right == ExprType::Str)
            {
                Ok(ExprType::Bool)
            } else {
                Err(ExprError::at(
                    pos,
                    format!("cannot order {left} and {right}"),
                ))
            }
        }
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
            if numeric(left) && numeric(right) {
                if left == ExprType::Float || right == ExprType::Float {
                    Ok(ExprType::Float)
                } else {
                    Ok(ExprType::Int)
                }
            } else {
                Err(ExprError::at(
                    pos,
                    format!("arithmetic operator requires numbers, found {left} and {right}"),
                ))
            }
        }
    }
}

// ---------- Evaluation ----------

fn eval_node(
    node: &BoundAst,
    bindings: &[KeyBinding],
    board: &Blackboard,
) -> Result<ExprValue, ExprError> {
    match node {
        BoundAst::Lit(value) => Ok(value.clone()),
        BoundAst::Key(index, pos) => {
            let binding = &bindings[*index];
            binding.spec.value(board).ok_or_else(|| {
                ExprError::at(
                    *pos,
                    format!("missing blackboard key `{}`", binding.spec.name()),
                )
            })
        }
        BoundAst::Unary(op, operand, pos) => {
            let value = eval_node(operand, bindings, board)?;
            match (op, value) {
                (UnaryOp::Not, ExprValue::Bool(value)) => Ok(ExprValue::Bool(!value)),
                (UnaryOp::Neg, ExprValue::Int(value)) => value
                    .checked_neg()
                    .map(ExprValue::Int)
                    .ok_or_else(|| ExprError::at(*pos, "integer overflow")),
                (UnaryOp::Neg, ExprValue::Float(value)) => Ok(ExprValue::Float(-value)),
                (op, value) => Err(ExprError::at(
                    *pos,
                    format!("invalid operand {value:?} for {op:?}"),
                )),
            }
        }
        BoundAst::Binary(op, left, right, pos) => {
            if matches!(op, BinaryOp::And | BinaryOp::Or) {
                let ExprValue::Bool(left_value) = eval_node(left, bindings, board)? else {
                    return Err(ExprError::at(*pos, "logical operand is not boolean"));
                };
                if *op == BinaryOp::And && !left_value {
                    return Ok(ExprValue::Bool(false));
                }
                if *op == BinaryOp::Or && left_value {
                    return Ok(ExprValue::Bool(true));
                }
                let ExprValue::Bool(right_value) = eval_node(right, bindings, board)? else {
                    return Err(ExprError::at(*pos, "logical operand is not boolean"));
                };
                return Ok(ExprValue::Bool(right_value));
            }

            let left = eval_node(left, bindings, board)?;
            let right = eval_node(right, bindings, board)?;
            eval_binary(*op, left, right, *pos)
        }
        BoundAst::Call { func, args, pos } => {
            let mut values = Vec::with_capacity(args.len());
            for arg in args {
                values.push(eval_node(arg, bindings, board)?);
            }
            eval_builtin(*func, values, *pos)
        }
    }
}

fn as_f64(value: &ExprValue) -> Option<f64> {
    match value {
        ExprValue::Int(value) => Some(*value as f64),
        ExprValue::Float(value) => Some(*value),
        _ => None,
    }
}

fn eval_binary(
    op: BinaryOp,
    left: ExprValue,
    right: ExprValue,
    pos: usize,
) -> Result<ExprValue, ExprError> {
    match op {
        BinaryOp::Eq | BinaryOp::Ne => {
            let equal = match (&left, &right) {
                (ExprValue::Bool(a), ExprValue::Bool(b)) => a == b,
                (ExprValue::Str(a), ExprValue::Str(b)) => a == b,
                (ExprValue::Int(a), ExprValue::Int(b)) => a == b,
                (ExprValue::Float(a), ExprValue::Float(b)) => a == b,
                _ => match (as_f64(&left), as_f64(&right)) {
                    (Some(a), Some(b)) => a == b,
                    _ => {
                        return Err(ExprError::at(
                            pos,
                            format!("cannot compare {left:?} with {right:?}"),
                        ));
                    }
                },
            };
            Ok(ExprValue::Bool(if op == BinaryOp::Eq {
                equal
            } else {
                !equal
            }))
        }
        BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
            let ordering = match (&left, &right) {
                (ExprValue::Str(a), ExprValue::Str(b)) => a.cmp(b),
                _ => match (as_f64(&left), as_f64(&right)) {
                    (Some(a), Some(b)) => a
                        .partial_cmp(&b)
                        .ok_or_else(|| ExprError::at(pos, "numbers are not comparable"))?,
                    _ => {
                        return Err(ExprError::at(
                            pos,
                            format!("cannot order {left:?} and {right:?}"),
                        ));
                    }
                },
            };
            let result = match op {
                BinaryOp::Lt => ordering.is_lt(),
                BinaryOp::Le => ordering.is_le(),
                BinaryOp::Gt => ordering.is_gt(),
                BinaryOp::Ge => ordering.is_ge(),
                _ => unreachable!(),
            };
            Ok(ExprValue::Bool(result))
        }
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
            eval_arithmetic(op, left, right, pos)
        }
        BinaryOp::And | BinaryOp::Or => unreachable!("handled before evaluating operands"),
    }
}

fn eval_arithmetic(
    op: BinaryOp,
    left: ExprValue,
    right: ExprValue,
    pos: usize,
) -> Result<ExprValue, ExprError> {
    match (left, right) {
        (ExprValue::Int(a), ExprValue::Int(b)) => {
            let value = match op {
                BinaryOp::Add => a.checked_add(b),
                BinaryOp::Sub => a.checked_sub(b),
                BinaryOp::Mul => a.checked_mul(b),
                BinaryOp::Div => {
                    if b == 0 {
                        return Err(ExprError::at(pos, "division by zero"));
                    }
                    a.checked_div(b)
                }
                BinaryOp::Mod => {
                    if b == 0 {
                        return Err(ExprError::at(pos, "division by zero"));
                    }
                    a.checked_rem(b)
                }
                _ => unreachable!(),
            };
            value
                .map(ExprValue::Int)
                .ok_or_else(|| ExprError::at(pos, "integer overflow"))
        }
        (a, b) => {
            let (Some(a), Some(b)) = (as_f64(&a), as_f64(&b)) else {
                return Err(ExprError::at(pos, "arithmetic requires numbers"));
            };
            if matches!(op, BinaryOp::Div | BinaryOp::Mod) && b == 0.0 {
                return Err(ExprError::at(pos, "division by zero"));
            }
            let value = match op {
                BinaryOp::Add => a + b,
                BinaryOp::Sub => a - b,
                BinaryOp::Mul => a * b,
                BinaryOp::Div => a / b,
                BinaryOp::Mod => a % b,
                _ => unreachable!(),
            };
            if value.is_finite() {
                Ok(ExprValue::Float(value))
            } else {
                Err(ExprError::at(pos, "arithmetic result is not finite"))
            }
        }
    }
}

fn abs_f64(value: f64) -> f64 {
    if value < 0.0 { -value } else { value }
}

fn floor_f64(value: f64) -> f64 {
    const INTEGER_LIMIT: f64 = 4_503_599_627_370_496.0;
    if value >= INTEGER_LIMIT || value <= -INTEGER_LIMIT {
        return value;
    }
    let truncated = value as i64 as f64;
    if truncated > value {
        truncated - 1.0
    } else {
        truncated
    }
}

fn ceil_f64(value: f64) -> f64 {
    -floor_f64(-value)
}

fn round_f64(value: f64) -> f64 {
    let floored = floor_f64(value);
    let fraction = value - floored;
    if fraction > 0.5 || (fraction == 0.5 && value >= 0.0) {
        floored + 1.0
    } else {
        floored
    }
}

fn eval_builtin(func: Builtin, args: Vec<ExprValue>, pos: usize) -> Result<ExprValue, ExprError> {
    match func {
        Builtin::Abs => match args.into_iter().next() {
            Some(ExprValue::Int(value)) => value
                .checked_abs()
                .map(ExprValue::Int)
                .ok_or_else(|| ExprError::at(pos, "integer overflow")),
            Some(ExprValue::Float(value)) => {
                if !value.is_finite() {
                    return Err(ExprError::at(pos, "`abs` requires finite numbers"));
                }
                Ok(ExprValue::Float(abs_f64(value)))
            }
            _ => Err(ExprError::at(pos, "`abs` requires a number")),
        },
        Builtin::Floor | Builtin::Ceil | Builtin::Round => match args.into_iter().next() {
            Some(ExprValue::Int(value)) => Ok(ExprValue::Int(value)),
            Some(ExprValue::Float(value)) => {
                if !value.is_finite() {
                    return Err(ExprError::at(
                        pos,
                        format!("`{}` requires finite numbers", func.name()),
                    ));
                }
                let result = match func {
                    Builtin::Floor => floor_f64(value),
                    Builtin::Ceil => ceil_f64(value),
                    Builtin::Round => round_f64(value),
                    _ => unreachable!(),
                };
                if result.is_finite() {
                    Ok(ExprValue::Float(result))
                } else {
                    Err(ExprError::at(pos, "arithmetic result is not finite"))
                }
            }
            _ => Err(ExprError::at(
                pos,
                format!("`{}` requires a number", func.name()),
            )),
        },
        Builtin::Min | Builtin::Max => {
            if args.iter().all(|value| matches!(value, ExprValue::Int(_))) {
                let mut values = args.into_iter().map(|value| match value {
                    ExprValue::Int(value) => value,
                    _ => unreachable!(),
                });
                let Some(mut result) = values.next() else {
                    return Err(ExprError::at(pos, "numeric function requires arguments"));
                };
                for value in values {
                    result = if func == Builtin::Min {
                        result.min(value)
                    } else {
                        result.max(value)
                    };
                }
                return Ok(ExprValue::Int(result));
            }
            let mut result: Option<f64> = None;
            for value in &args {
                let Some(number) = as_f64(value) else {
                    return Err(ExprError::at(pos, "numeric function requires numbers"));
                };
                if !number.is_finite() {
                    return Err(ExprError::at(
                        pos,
                        "numeric function requires finite numbers",
                    ));
                }
                result = Some(match result {
                    Some(current) if func == Builtin::Min => current.min(number),
                    Some(current) => current.max(number),
                    None => number,
                });
            }
            let Some(result) = result else {
                return Err(ExprError::at(pos, "numeric function requires arguments"));
            };
            if result.is_finite() {
                Ok(ExprValue::Float(result))
            } else {
                Err(ExprError::at(pos, "arithmetic result is not finite"))
            }
        }
        Builtin::Clamp => {
            let mut args = args.into_iter();
            let (Some(value), Some(lower), Some(upper)) = (args.next(), args.next(), args.next())
            else {
                return Err(ExprError::at(pos, "`clamp` expects 3 arguments"));
            };
            if let (ExprValue::Int(value), ExprValue::Int(lower), ExprValue::Int(upper)) =
                (&value, &lower, &upper)
            {
                if lower > upper {
                    return Err(ExprError::at(
                        pos,
                        "`clamp` lower bound exceeds upper bound",
                    ));
                }
                return Ok(ExprValue::Int((*value).clamp(*lower, *upper)));
            }
            let (Some(value), Some(lower), Some(upper)) =
                (as_f64(&value), as_f64(&lower), as_f64(&upper))
            else {
                return Err(ExprError::at(pos, "`clamp` requires numbers"));
            };
            if !value.is_finite() || !lower.is_finite() || !upper.is_finite() {
                return Err(ExprError::at(pos, "`clamp` requires finite numbers"));
            }
            if lower > upper {
                return Err(ExprError::at(
                    pos,
                    "`clamp` lower bound exceeds upper bound",
                ));
            }
            let result = if value < lower {
                lower
            } else if value > upper {
                upper
            } else {
                value
            };
            if result.is_finite() {
                Ok(ExprValue::Float(result))
            } else {
                Err(ExprError::at(pos, "arithmetic result is not finite"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_includes_position_when_present() {
        let error = ExprError::at(3, "bad token");
        assert_eq!(error.message(), "bad token");
        assert_eq!(error.position(), Some(3));
        assert_eq!(error.to_string(), "bad token at byte 3");
        assert_eq!(ExprError::new("plain").to_string(), "plain");
    }

    #[test]
    fn type_display_is_stable() {
        assert_eq!(ExprType::Bool.to_string(), "bool");
        assert_eq!(ExprType::Int.to_string(), "integer");
        assert_eq!(ExprType::Float.to_string(), "float");
        assert_eq!(ExprType::Str.to_string(), "string");
    }

    #[test]
    fn aliased_key_view_keeps_the_value_type() {
        static KEY: Key<i32> = Key::new("test.expr.alias_inner");
        let mut board = Blackboard::new();
        board.set(&KEY, 4_i32);
        let inner: Arc<dyn ExprKeySpec> = Arc::new(KEY);
        let alias: Arc<dyn ExprKeySpec> = Arc::new(AliasedExprKey::new("short", inner));
        assert_eq!(alias.name(), "short");
        assert_eq!(alias.value_type(), ExprType::Int);
        assert_eq!(alias.value(&board), Some(ExprValue::Int(4)));
        let compiled = compile("short == 4", &[alias]).expect("compile");
        assert_eq!(compiled.eval_condition(&board), Ok(true));
    }
}
