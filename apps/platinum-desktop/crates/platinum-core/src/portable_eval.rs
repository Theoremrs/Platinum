//! Deterministic, step-bounded pure-Rust JavaScript subset evaluator for
//! portable `CustomizeArtifactBundle` execution on native Platinum (`V2-01`,
//! `V2-08`, `BS-018`).
//!
//! Executes authored JavaScript `entryPoint` / `exportFunction` code directly
//! from fetched bundles without external JS engines, subprocesses, host
//! privileges, or hardcoded grouping presets.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Default maximum interpreter execution steps before aborting.
pub const DEFAULT_MAX_STEPS: usize = 100_000;
/// Default maximum nested function call depth.
pub const DEFAULT_MAX_DEPTH: usize = 64;

/// Globals explicitly denied inside untrusted guest bundle execution.
const DENIED_GLOBALS: &[&str] = &[
    "fetch",
    "XMLHttpRequest",
    "WebSocket",
    "process",
    "require",
    "Deno",
    "Bun",
    "window",
    "document",
    "globalThis",
    "eval",
    "Function",
    "importScripts",
    "localStorage",
    "sessionStorage",
    "fs",
    "child_process",
];

/// Execution resource limits for bounded guest evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalLimits {
    pub max_steps: usize,
    pub max_depth: usize,
}

impl Default for EvalLimits {
    fn default() -> Self {
        Self {
            max_steps: DEFAULT_MAX_STEPS,
            max_depth: DEFAULT_MAX_DEPTH,
        }
    }
}

/// One typed setting field declared by a portable `CustomizeArtifactBundle`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableSettingField {
    pub name: String,
    pub label: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
}

/// Portable artifact bundle contract mirroring Theorem's `CustomizeArtifactBundle`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableBundleSpec {
    pub artifact_digest: String,
    pub source_digest: String,
    pub module_id: String,
    pub version: String,
    pub role_id: String,
    pub role_version: String,
    pub entry_point: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_function: Option<String>,
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub settings_schema: Vec<PortableSettingField>,
    #[serde(default)]
    pub requested_capabilities: Vec<String>,
    #[serde(default)]
    pub declared_operations: Vec<String>,
}

/// One changed review file projected into a portable grouping function.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableReviewFile {
    pub path: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub additions: usize,
    #[serde(default)]
    pub deletions: usize,
    #[serde(default)]
    pub lines: Vec<String>,
    #[serde(default)]
    pub metadata: Value,
}

impl PortableReviewFile {
    /// Construct a review file record with default zero counts.
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            status: "modified".to_string(),
            additions: 0,
            deletions: 0,
            lines: Vec::new(),
            metadata: Value::Null,
        }
    }
}

/// One normalized group emitted by a portable review grouping bundle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableReviewGroup {
    pub key: String,
    pub label: String,
    pub files: Vec<PortableReviewFile>,
}

/// Normalized result from executing a review grouping bundle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableGroupingOutput {
    pub groups: Vec<PortableReviewGroup>,
    pub effective_settings: BTreeMap<String, Value>,
    pub steps_used: usize,
}

/// Errors produced by [`evaluate_review_grouping_bundle`] or [`evaluate_bundle_export`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PortableEvalError {
    #[error("bundle entry point `{0}` is missing or empty")]
    EntryPointMissing(String),
    #[error("exported function `{0}` not found in bundle")]
    ExportNotFound(String),
    #[error("JavaScript parse error at line {line}: {message}")]
    ParseError { line: usize, message: String },
    #[error("JavaScript runtime error: {0}")]
    RuntimeError(String),
    #[error("ambient capability `{0}` is denied in isolated portable evaluator")]
    CapabilityDenied(String),
    #[error("execution step budget exceeded (limit: {limit})")]
    StepBudgetExceeded { limit: usize },
    #[error("maximum call depth exceeded (limit: {limit})")]
    CallDepthExceeded { limit: usize },
    #[error("invalid grouping output: {0}")]
    InvalidOutput(String),
}

/// Merge `settings_schema` defaults with caller-supplied setting values while preserving
/// unknown keys verbatim (never discarding user settings on compatible upgrades).
pub fn merge_bundle_settings(
    schema: &[PortableSettingField],
    user_settings: &Value,
) -> BTreeMap<String, Value> {
    let mut merged = BTreeMap::new();
    for field in schema {
        if let Some(ref default_val) = field.default {
            merged.insert(field.name.clone(), default_val.clone());
        }
    }
    if let Some(obj) = user_settings.as_object() {
        for (k, v) in obj {
            if !v.is_null() {
                merged.insert(k.clone(), v.clone());
            }
        }
    }
    merged
}

/// Execute an exported function from a [`PortableBundleSpec`] with arbitrary JSON arguments.
pub fn evaluate_bundle_export(
    bundle: &PortableBundleSpec,
    args: &[Value],
    limits: EvalLimits,
) -> Result<(Value, usize), PortableEvalError> {
    let source = bundle
        .files
        .get(&bundle.entry_point)
        .map(String::as_str)
        .unwrap_or("");
    if source.trim().is_empty() {
        return Err(PortableEvalError::EntryPointMissing(
            bundle.entry_point.clone(),
        ));
    }

    let tokens = tokenize(source)?;
    let stmts = Parser::new(tokens).parse_program()?;
    let mut vm = Vm::new(limits);
    vm.exec_module(&stmts)?;

    let export_fn = vm.resolve_export(bundle.export_function.as_deref())?;
    let js_args: Vec<JsVal> = args.iter().map(JsVal::from_json).collect();
    let result = vm.call_value(&export_fn, JsVal::Undefined, &js_args)?;
    let json_val = result.to_json();
    Ok((json_val, vm.steps))
}

/// Execute a Review grouping `CustomizeArtifactBundle` against `files` and `settings`,
/// returning normalized [`PortableGroupingOutput`].
///
/// Supports both `(files, settings)` and `(projection, settings)` / `({ files, settings })`
/// calling conventions and normalizes `{ groups: [...] }`, `[{ key, label, files }]`,
/// and `{ groupName: [...] }` return shapes.
pub fn evaluate_review_grouping_bundle(
    bundle: &PortableBundleSpec,
    files: &[PortableReviewFile],
    settings: &Value,
) -> Result<PortableGroupingOutput, PortableEvalError> {
    evaluate_review_grouping_bundle_with_limits(bundle, files, settings, EvalLimits::default())
}

/// Same as [`evaluate_review_grouping_bundle`] with custom [`EvalLimits`].
pub fn evaluate_review_grouping_bundle_with_limits(
    bundle: &PortableBundleSpec,
    files: &[PortableReviewFile],
    settings: &Value,
    limits: EvalLimits,
) -> Result<PortableGroupingOutput, PortableEvalError> {
    let source = bundle
        .files
        .get(&bundle.entry_point)
        .map(String::as_str)
        .unwrap_or("");
    if source.trim().is_empty() {
        return Err(PortableEvalError::EntryPointMissing(
            bundle.entry_point.clone(),
        ));
    }

    let effective_settings = merge_bundle_settings(&bundle.settings_schema, settings);
    let settings_json = Value::Object(
        effective_settings
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    );
    let files_json =
        serde_json::to_value(files).map_err(|e| PortableEvalError::RuntimeError(e.to_string()))?;

    let tokens = tokenize(source)?;
    let stmts = Parser::new(tokens).parse_program()?;
    let mut vm = Vm::new(limits);
    vm.exec_module(&stmts)?;

    let export_fn = vm.resolve_export(bundle.export_function.as_deref())?;
    let call_style = detect_grouping_call_style(&export_fn, source);

    let js_args = match call_style {
        GroupingCallStyle::DestructuredInput => {
            let mut input = Map::new();
            input.insert("files".to_string(), files_json);
            input.insert(
                "changes".to_string(),
                serde_json::to_value(files).unwrap_or(Value::Null),
            );
            input.insert("settings".to_string(), settings_json);
            vec![JsVal::from_json(&Value::Object(input))]
        }
        GroupingCallStyle::ProjectionAndSettings => {
            let mut proj = Map::new();
            proj.insert("files".to_string(), files_json);
            proj.insert(
                "changes".to_string(),
                serde_json::to_value(files).unwrap_or(Value::Null),
            );
            vec![
                JsVal::from_json(&Value::Object(proj)),
                JsVal::from_json(&settings_json),
            ]
        }
        GroupingCallStyle::FilesAndSettings => {
            vec![
                JsVal::from_json(&files_json),
                JsVal::from_json(&settings_json),
            ]
        }
    };

    let result = vm.call_value(&export_fn, JsVal::Undefined, &js_args)?;
    let raw_json = result.to_json();
    let groups = normalize_grouping_output(&raw_json, files)?;
    Ok(PortableGroupingOutput {
        groups,
        effective_settings,
        steps_used: vm.steps,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupingCallStyle {
    FilesAndSettings,
    ProjectionAndSettings,
    DestructuredInput,
}

fn detect_grouping_call_style(func: &JsVal, source: &str) -> GroupingCallStyle {
    if let JsVal::Function(f) = func
        && let Some(first) = f.params.first()
    {
        match &first.pattern {
            Pattern::Object(fields) => {
                let wants_files = fields
                    .iter()
                    .any(|p| p.key == "files" || p.key == "changes" || p.key == "settings");
                if wants_files && f.params.len() == 1 {
                    return GroupingCallStyle::DestructuredInput;
                }
                if wants_files {
                    return GroupingCallStyle::ProjectionAndSettings;
                }
            }
            Pattern::Ident(name) => {
                let reads_files_prop = source.contains(&format!("{name}.files"))
                    || source.contains(&format!("{name}?.files"))
                    || source.contains(&format!("{name}.changes"))
                    || source.contains(&format!("{name}?.changes"));
                let checks_is_array = source.contains(&format!("Array.isArray({name})"));
                if reads_files_prop && !checks_is_array {
                    return GroupingCallStyle::ProjectionAndSettings;
                }
            }
            Pattern::Array(_) => {}
        }
    }
    GroupingCallStyle::FilesAndSettings
}

fn normalize_grouping_output(
    raw: &Value,
    original_files: &[PortableReviewFile],
) -> Result<Vec<PortableReviewGroup>, PortableEvalError> {
    if raw.is_null() {
        return Err(PortableEvalError::InvalidOutput(
            "grouping function returned null/undefined".to_string(),
        ));
    }

    let by_path: BTreeMap<&str, &PortableReviewFile> = original_files
        .iter()
        .map(|f| (f.path.as_str(), f))
        .collect();

    if let Some(arr) = raw.as_array() {
        return normalize_group_array(arr, &by_path);
    }

    if let Some(obj) = raw.as_object() {
        if let Some(groups_val) = obj.get("groups") {
            if let Some(arr) = groups_val.as_array() {
                return normalize_group_array(arr, &by_path);
            }
            if let Some(map_obj) = groups_val.as_object() {
                return normalize_group_record(map_obj, &by_path);
            }
        }
        return normalize_group_record(obj, &by_path);
    }

    Err(PortableEvalError::InvalidOutput(format!(
        "expected groups array or object, got {raw}"
    )))
}

fn normalize_group_array(
    arr: &[Value],
    by_path: &BTreeMap<&str, &PortableReviewFile>,
) -> Result<Vec<PortableReviewGroup>, PortableEvalError> {
    let mut out = Vec::with_capacity(arr.len());
    for (ix, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(PortableEvalError::InvalidOutput(format!(
                "group entry at index {ix} is not an object"
            )));
        };
        let label = obj
            .get("label")
            .or_else(|| obj.get("title"))
            .or_else(|| obj.get("name"))
            .or_else(|| obj.get("key"))
            .or_else(|| obj.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("Group")
            .to_string();
        let key = obj
            .get("key")
            .or_else(|| obj.get("id"))
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| label.clone());
        let files_val = obj
            .get("files")
            .or_else(|| obj.get("items"))
            .or_else(|| obj.get("entries"))
            .or_else(|| obj.get("changes"))
            .and_then(Value::as_array)
            .ok_or_else(|| {
                PortableEvalError::InvalidOutput(format!(
                    "group `{key}` is missing a `files` array"
                ))
            })?;
        let files = normalize_file_list(files_val, by_path)?;
        out.push(PortableReviewGroup { key, label, files });
    }
    Ok(out)
}

fn normalize_group_record(
    obj: &Map<String, Value>,
    by_path: &BTreeMap<&str, &PortableReviewFile>,
) -> Result<Vec<PortableReviewGroup>, PortableEvalError> {
    let mut out = Vec::with_capacity(obj.len());
    for (k, v) in obj {
        let Some(arr) = v.as_array() else {
            return Err(PortableEvalError::InvalidOutput(format!(
                "record group `{k}` value is not an array of files"
            )));
        };
        let files = normalize_file_list(arr, by_path)?;
        out.push(PortableReviewGroup {
            key: k.clone(),
            label: k.clone(),
            files,
        });
    }
    Ok(out)
}

fn normalize_file_list(
    arr: &[Value],
    by_path: &BTreeMap<&str, &PortableReviewFile>,
) -> Result<Vec<PortableReviewFile>, PortableEvalError> {
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(path) = item.as_str() {
            if let Some(orig) = by_path.get(path) {
                out.push((*orig).clone());
            } else {
                out.push(PortableReviewFile::new(path));
            }
        } else if let Some(obj) = item.as_object() {
            let path = obj
                .get("path")
                .or_else(|| obj.get("filePath"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    PortableEvalError::InvalidOutput("file item is missing `path`".to_string())
                })?;
            if let Some(orig) = by_path.get(path) {
                out.push((*orig).clone());
            } else {
                let status = obj
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("modified")
                    .to_string();
                let additions = obj.get("additions").and_then(Value::as_u64).unwrap_or(0) as usize;
                let deletions = obj.get("deletions").and_then(Value::as_u64).unwrap_or(0) as usize;
                let lines = obj
                    .get("lines")
                    .and_then(Value::as_array)
                    .map(|l| {
                        l.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let metadata = obj.get("metadata").cloned().unwrap_or(Value::Null);
                out.push(PortableReviewFile {
                    path: path.to_string(),
                    status,
                    additions,
                    deletions,
                    lines,
                    metadata,
                });
            }
        } else {
            return Err(PortableEvalError::InvalidOutput(format!(
                "unsupported file entry in group: {item}"
            )));
        }
    }
    Ok(out)
}

// ============================================================================
// Lexer
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
enum TemplatePart {
    Literal(String),
    Expr(Vec<Token>),
}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Ident(String),
    Number(f64),
    Str(String),
    Template(Vec<TemplatePart>),
    Regex { pattern: String, flags: String },

    // Keywords
    Export,
    Default,
    Function,
    Const,
    Let,
    Var,
    Return,
    If,
    Else,
    For,
    Of,
    In,
    While,
    Break,
    Continue,
    True,
    False,
    Null,
    Undefined,
    New,
    Typeof,
    Throw,
    Try,
    Catch,
    Finally,
    Switch,
    Case,

    // Operators & punctuation
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Dot,
    QuestionDot,
    Spread,
    Comma,
    Colon,
    Semi,
    Question,
    Arrow,
    Assign,
    PlusAssign,
    MinusAssign,
    StarAssign,
    SlashAssign,
    PlusPlus,
    MinusMinus,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    StrictEq,
    StrictNe,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Nullish,
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
struct Token {
    kind: TokenKind,
    line: usize,
}

fn can_precede_regex(prev: Option<&TokenKind>) -> bool {
    match prev {
        None => true,
        Some(k) => matches!(
            k,
            TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::Comma
                | TokenKind::Colon
                | TokenKind::Semi
                | TokenKind::Question
                | TokenKind::Arrow
                | TokenKind::Assign
                | TokenKind::PlusAssign
                | TokenKind::MinusAssign
                | TokenKind::StarAssign
                | TokenKind::SlashAssign
                | TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Star
                | TokenKind::Slash
                | TokenKind::Percent
                | TokenKind::Bang
                | TokenKind::StrictEq
                | TokenKind::StrictNe
                | TokenKind::Eq
                | TokenKind::Ne
                | TokenKind::Lt
                | TokenKind::Le
                | TokenKind::Gt
                | TokenKind::Ge
                | TokenKind::AndAnd
                | TokenKind::OrOr
                | TokenKind::Nullish
                | TokenKind::Return
                | TokenKind::Throw
                | TokenKind::Case
                | TokenKind::In
                | TokenKind::Of
                | TokenKind::Typeof
        ),
    }
}

fn tokenize(src: &str) -> Result<Vec<Token>, PortableEvalError> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut line = 1usize;
    let mut tokens: Vec<Token> = Vec::new();

    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            if ch == '\n' {
                line += 1;
            }
            i += 1;
            continue;
        }

        // Line comment
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Block comment
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                if chars[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            if i + 1 < chars.len() {
                i += 2;
            }
            continue;
        }

        // Regex literal when `/` appears in expression-start position
        if ch == '/' && can_precede_regex(tokens.last().map(|t| &t.kind)) {
            let start_line = line;
            i += 1;
            let mut pattern = String::new();
            let mut in_class = false;
            let mut closed = false;
            while i < chars.len() {
                let c = chars[i];
                if c == '\n' {
                    return Err(PortableEvalError::ParseError {
                        line: start_line,
                        message: "unterminated regex literal".to_string(),
                    });
                }
                if c == '\\' && i + 1 < chars.len() {
                    pattern.push(c);
                    pattern.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                if c == '[' {
                    in_class = true;
                } else if c == ']' {
                    in_class = false;
                } else if c == '/' && !in_class {
                    i += 1;
                    closed = true;
                    break;
                }
                pattern.push(c);
                i += 1;
            }
            if !closed {
                return Err(PortableEvalError::ParseError {
                    line: start_line,
                    message: "unterminated regex literal".to_string(),
                });
            }
            let mut flags = String::new();
            while i < chars.len() && chars[i].is_ascii_alphabetic() {
                flags.push(chars[i]);
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Regex { pattern, flags },
                line: start_line,
            });
            continue;
        }

        // String literal
        if ch == '\'' || ch == '"' {
            let quote = ch;
            let start_line = line;
            i += 1;
            let s = lex_quoted_string(&chars, &mut i, &mut line, quote, start_line)?;
            tokens.push(Token {
                kind: TokenKind::Str(s),
                line: start_line,
            });
            continue;
        }

        // Template literal
        if ch == '`' {
            let start_line = line;
            i += 1;
            let parts = lex_template_literal(&chars, &mut i, &mut line, start_line)?;
            tokens.push(Token {
                kind: TokenKind::Template(parts),
                line: start_line,
            });
            continue;
        }

        // Number literal
        if ch.is_ascii_digit()
            || (ch == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit())
        {
            let start = i;
            if ch == '0' && i + 1 < chars.len() && (chars[i + 1] == 'x' || chars[i + 1] == 'X') {
                i += 2;
                while i < chars.len() && chars[i].is_ascii_hexdigit() {
                    i += 1;
                }
                let hex_str: String = chars[start + 2..i].iter().collect();
                let n = i64::from_str_radix(&hex_str, 16).map_err(|_| {
                    PortableEvalError::ParseError {
                        line,
                        message: format!("invalid hex literal `0x{hex_str}`"),
                    }
                })? as f64;
                tokens.push(Token {
                    kind: TokenKind::Number(n),
                    line,
                });
                continue;
            }
            let mut seen_dot = false;
            while i < chars.len() {
                let c = chars[i];
                if c.is_ascii_digit() || c == '_' {
                    i += 1;
                } else if c == '.' && !seen_dot {
                    seen_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            let num_str: String = chars[start..i].iter().filter(|&&c| c != '_').collect();
            let n: f64 = num_str.parse().map_err(|_| PortableEvalError::ParseError {
                line,
                message: format!("invalid number literal `{num_str}`"),
            })?;
            tokens.push(Token {
                kind: TokenKind::Number(n),
                line,
            });
            continue;
        }

        // Identifier / keyword
        if is_ident_start(ch) {
            let start = i;
            i += 1;
            while i < chars.len() && is_ident_continue(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let kind = match word.as_str() {
                "export" => TokenKind::Export,
                "default" => TokenKind::Default,
                "function" => TokenKind::Function,
                "const" => TokenKind::Const,
                "let" => TokenKind::Let,
                "var" => TokenKind::Var,
                "return" => TokenKind::Return,
                "if" => TokenKind::If,
                "else" => TokenKind::Else,
                "for" => TokenKind::For,
                "of" => TokenKind::Of,
                "in" => TokenKind::In,
                "while" => TokenKind::While,
                "break" => TokenKind::Break,
                "continue" => TokenKind::Continue,
                "true" => TokenKind::True,
                "false" => TokenKind::False,
                "null" => TokenKind::Null,
                "undefined" => TokenKind::Undefined,
                "new" => TokenKind::New,
                "typeof" => TokenKind::Typeof,
                "throw" => TokenKind::Throw,
                "try" => TokenKind::Try,
                "catch" => TokenKind::Catch,
                "finally" => TokenKind::Finally,
                "switch" => TokenKind::Switch,
                "case" => TokenKind::Case,
                _ => TokenKind::Ident(word),
            };
            tokens.push(Token { kind, line });
            continue;
        }

        // Multi-char operators
        let next = chars.get(i + 1).copied();
        let next2 = chars.get(i + 2).copied();
        let (kind, advance) = match (ch, next, next2) {
            ('=', Some('='), Some('=')) => (TokenKind::StrictEq, 3),
            ('!', Some('='), Some('=')) => (TokenKind::StrictNe, 3),
            ('.', Some('.'), Some('.')) => (TokenKind::Spread, 3),
            ('=', Some('>'), _) => (TokenKind::Arrow, 2),
            ('=', Some('='), _) => (TokenKind::Eq, 2),
            ('!', Some('='), _) => (TokenKind::Ne, 2),
            ('<', Some('='), _) => (TokenKind::Le, 2),
            ('>', Some('='), _) => (TokenKind::Ge, 2),
            ('&', Some('&'), _) => (TokenKind::AndAnd, 2),
            ('|', Some('|'), _) => (TokenKind::OrOr, 2),
            ('?', Some('?'), _) => (TokenKind::Nullish, 2),
            ('?', Some('.'), _) => (TokenKind::QuestionDot, 2),
            ('+', Some('+'), _) => (TokenKind::PlusPlus, 2),
            ('-', Some('-'), _) => (TokenKind::MinusMinus, 2),
            ('+', Some('='), _) => (TokenKind::PlusAssign, 2),
            ('-', Some('='), _) => (TokenKind::MinusAssign, 2),
            ('*', Some('='), _) => (TokenKind::StarAssign, 2),
            ('/', Some('='), _) => (TokenKind::SlashAssign, 2),
            ('(', _, _) => (TokenKind::LParen, 1),
            (')', _, _) => (TokenKind::RParen, 1),
            ('{', _, _) => (TokenKind::LBrace, 1),
            ('}', _, _) => (TokenKind::RBrace, 1),
            ('[', _, _) => (TokenKind::LBracket, 1),
            (']', _, _) => (TokenKind::RBracket, 1),
            ('.', _, _) => (TokenKind::Dot, 1),
            (',', _, _) => (TokenKind::Comma, 1),
            (':', _, _) => (TokenKind::Colon, 1),
            (';', _, _) => (TokenKind::Semi, 1),
            ('?', _, _) => (TokenKind::Question, 1),
            ('=', _, _) => (TokenKind::Assign, 1),
            ('+', _, _) => (TokenKind::Plus, 1),
            ('-', _, _) => (TokenKind::Minus, 1),
            ('*', _, _) => (TokenKind::Star, 1),
            ('/', _, _) => (TokenKind::Slash, 1),
            ('%', _, _) => (TokenKind::Percent, 1),
            ('!', _, _) => (TokenKind::Bang, 1),
            ('<', _, _) => (TokenKind::Lt, 1),
            ('>', _, _) => (TokenKind::Gt, 1),
            _ => {
                return Err(PortableEvalError::ParseError {
                    line,
                    message: format!("unexpected character `{ch}`"),
                });
            }
        };
        tokens.push(Token { kind, line });
        i += advance;
    }

    tokens.push(Token {
        kind: TokenKind::Eof,
        line,
    });
    Ok(tokens)
}

fn is_ident_start(c: char) -> bool {
    c == '_' || c == '$' || c.is_alphabetic()
}

fn is_ident_continue(c: char) -> bool {
    c == '_' || c == '$' || c.is_alphanumeric()
}

fn lex_escape(chars: &[char], i: &mut usize, line: usize) -> Result<char, PortableEvalError> {
    if *i >= chars.len() {
        return Err(PortableEvalError::ParseError {
            line,
            message: "unterminated escape sequence".to_string(),
        });
    }
    let c = chars[*i];
    *i += 1;
    match c {
        'n' => Ok('\n'),
        'r' => Ok('\r'),
        't' => Ok('\t'),
        '\\' => Ok('\\'),
        '\'' => Ok('\''),
        '"' => Ok('"'),
        '`' => Ok('`'),
        '0' => Ok('\0'),
        'u' => {
            if *i < chars.len() && chars[*i] == '{' {
                *i += 1;
                let start = *i;
                while *i < chars.len() && chars[*i] != '}' {
                    *i += 1;
                }
                let hex: String = chars[start..*i].iter().collect();
                if *i < chars.len() {
                    *i += 1;
                }
                let code =
                    u32::from_str_radix(&hex, 16).map_err(|_| PortableEvalError::ParseError {
                        line,
                        message: format!("invalid unicode escape `\\u{{{hex}}}`"),
                    })?;
                char::from_u32(code).ok_or_else(|| PortableEvalError::ParseError {
                    line,
                    message: format!("invalid unicode code point `{code}`"),
                })
            } else if *i + 4 <= chars.len() {
                let hex: String = chars[*i..*i + 4].iter().collect();
                *i += 4;
                let code =
                    u32::from_str_radix(&hex, 16).map_err(|_| PortableEvalError::ParseError {
                        line,
                        message: format!("invalid unicode escape `\\u{hex}`"),
                    })?;
                char::from_u32(code).ok_or_else(|| PortableEvalError::ParseError {
                    line,
                    message: format!("invalid unicode code point `{code}`"),
                })
            } else {
                Err(PortableEvalError::ParseError {
                    line,
                    message: "short \\u escape".to_string(),
                })
            }
        }
        other => Ok(other),
    }
}

fn lex_quoted_string(
    chars: &[char],
    i: &mut usize,
    line: &mut usize,
    quote: char,
    start_line: usize,
) -> Result<String, PortableEvalError> {
    let mut out = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        if c == quote {
            *i += 1;
            return Ok(out);
        }
        if c == '\\' {
            *i += 1;
            out.push(lex_escape(chars, i, *line)?);
            continue;
        }
        if c == '\n' {
            *line += 1;
        }
        out.push(c);
        *i += 1;
    }
    Err(PortableEvalError::ParseError {
        line: start_line,
        message: "unterminated string literal".to_string(),
    })
}

fn lex_template_literal(
    chars: &[char],
    i: &mut usize,
    line: &mut usize,
    start_line: usize,
) -> Result<Vec<TemplatePart>, PortableEvalError> {
    let mut parts = Vec::new();
    let mut lit = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        if c == '`' {
            *i += 1;
            if !lit.is_empty() {
                parts.push(TemplatePart::Literal(lit));
            }
            return Ok(parts);
        }
        if c == '\\' {
            *i += 1;
            lit.push(lex_escape(chars, i, *line)?);
            continue;
        }
        if c == '$' && *i + 1 < chars.len() && chars[*i + 1] == '{' {
            if !lit.is_empty() {
                parts.push(TemplatePart::Literal(std::mem::take(&mut lit)));
            }
            *i += 2;
            let expr_start = *i;
            let mut depth = 1usize;
            while *i < chars.len() && depth > 0 {
                let ec = chars[*i];
                if ec == '\'' || ec == '"' {
                    let q = ec;
                    *i += 1;
                    let _ = lex_quoted_string(chars, i, line, q, *line)?;
                    continue;
                }
                if ec == '{' {
                    depth += 1;
                } else if ec == '}' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                } else if ec == '\n' {
                    *line += 1;
                }
                *i += 1;
            }
            if depth != 0 {
                return Err(PortableEvalError::ParseError {
                    line: start_line,
                    message: "unterminated template interpolation".to_string(),
                });
            }
            let expr_src: String = chars[expr_start..*i].iter().collect();
            *i += 1; // skip closing '}'
            let sub_tokens = tokenize(&expr_src)?;
            parts.push(TemplatePart::Expr(sub_tokens));
            continue;
        }
        if c == '\n' {
            *line += 1;
        }
        lit.push(c);
        *i += 1;
    }
    Err(PortableEvalError::ParseError {
        line: start_line,
        message: "unterminated template literal".to_string(),
    })
}

// ============================================================================
// AST
// ============================================================================

#[derive(Debug, Clone)]
struct ObjectPatField {
    key: String,
    pattern: Pattern,
    default: Option<Expr>,
}

#[derive(Debug, Clone)]
enum Pattern {
    Ident(String),
    Object(Vec<ObjectPatField>),
    Array(Vec<ArrayPatElem>),
}

#[derive(Debug, Clone)]
enum ArrayPatElem {
    Elem {
        pattern: Pattern,
        default: Option<Expr>,
    },
    Rest(String),
    Hole,
}

#[derive(Debug, Clone)]
struct Param {
    pattern: Pattern,
    default: Option<Expr>,
    is_rest: bool,
}

#[derive(Debug, Clone)]
struct VarDecl {
    pattern: Pattern,
    init: Option<Expr>,
}

#[derive(Debug, Clone)]
enum Stmt {
    VarDecl {
        decls: Vec<VarDecl>,
    },
    FuncDecl {
        name: String,
        params: Vec<Param>,
        body: Vec<Stmt>,
    },
    ExportNamed(Box<Stmt>),
    ExportDefault(Expr),
    Block(Vec<Stmt>),
    If {
        cond: Expr,
        then_branch: Box<Stmt>,
        else_branch: Option<Box<Stmt>>,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
    },
    For {
        init: Option<Box<Stmt>>,
        cond: Option<Expr>,
        update: Option<Expr>,
        body: Box<Stmt>,
    },
    ForOf {
        pattern: Pattern,
        iterable: Expr,
        body: Box<Stmt>,
    },
    ForIn {
        pattern: Pattern,
        object: Expr,
        body: Box<Stmt>,
    },
    Switch {
        discriminant: Expr,
        cases: Vec<(Option<Expr>, Vec<Stmt>)>,
    },
    Try {
        try_block: Vec<Stmt>,
        catch_param: Option<String>,
        catch_block: Option<Vec<Stmt>>,
        finally_block: Option<Vec<Stmt>>,
    },
    Throw(Expr),
    Return(Option<Expr>),
    Break,
    Continue,
    Expr(Expr),
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnaryOp {
    Not,
    Neg,
    Pos,
    Typeof,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    StrictEq,
    StrictNe,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Nullish,
    In,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
}

#[derive(Debug, Clone)]
enum ArrayElem {
    Expr(Expr),
    Spread(Expr),
}

#[derive(Debug, Clone)]
enum ObjProp {
    Prop { key: PropKey, value: Expr },
    Spread(Expr),
}

#[derive(Debug, Clone)]
enum PropKey {
    Static(String),
    Computed(Expr),
}

#[derive(Debug, Clone)]
enum FuncBody {
    Block(Vec<Stmt>),
    Expr(Box<Expr>),
}

#[derive(Debug, Clone)]
enum TemplateAstPart {
    Literal(String),
    Expr(Expr),
}

#[derive(Debug, Clone)]
enum Expr {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Regex {
        pattern: String,
        flags: String,
    },
    Template(Vec<TemplateAstPart>),
    Ident(String),
    Array(Vec<ArrayElem>),
    Object(Vec<ObjProp>),
    Function {
        name: Option<String>,
        params: Vec<Param>,
        body: FuncBody,
    },
    Unary {
        op: UnaryOp,
        arg: Box<Expr>,
    },
    Update {
        target: Box<Expr>,
        increment: bool,
        prefix: bool,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Ternary {
        cond: Box<Expr>,
        then_expr: Box<Expr>,
        else_expr: Box<Expr>,
    },
    Assign {
        op: AssignOp,
        target: Box<Expr>,
        value: Box<Expr>,
    },
    Member {
        object: Box<Expr>,
        property: String,
        optional: bool,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
        optional: bool,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<ArrayElem>,
        optional: bool,
    },
    New {
        callee: Box<Expr>,
        args: Vec<ArrayElem>,
    },
}

// ============================================================================
// Parser
// ============================================================================

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, pos: 0 }
    }

    fn peek(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("eof token"))
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    fn peek_at(&self, offset: usize) -> &TokenKind {
        self.tokens
            .get(self.pos + offset)
            .map(|t| &t.kind)
            .unwrap_or(&TokenKind::Eof)
    }

    fn line(&self) -> usize {
        self.peek().line
    }

    fn advance(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn check(&self, kind: &TokenKind) -> bool {
        self.peek_kind() == kind
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.check(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind) -> Result<Token, PortableEvalError> {
        if self.check(kind) {
            Ok(self.advance())
        } else {
            Err(PortableEvalError::ParseError {
                line: self.line(),
                message: format!("expected `{kind:?}`, found `{:?}`", self.peek_kind()),
            })
        }
    }

    fn parse_program(&mut self) -> Result<Vec<Stmt>, PortableEvalError> {
        let mut stmts = Vec::new();
        while !self.check(&TokenKind::Eof) {
            stmts.push(self.parse_stmt()?);
        }
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, PortableEvalError> {
        match self.peek_kind() {
            TokenKind::Semi => {
                self.advance();
                Ok(Stmt::Empty)
            }
            TokenKind::Export => self.parse_export(),
            TokenKind::Function => self.parse_func_decl(),
            TokenKind::Const | TokenKind::Let | TokenKind::Var => {
                let s = self.parse_var_decl()?;
                self.eat(&TokenKind::Semi);
                Ok(s)
            }
            TokenKind::LBrace => Ok(Stmt::Block(self.parse_block()?)),
            TokenKind::If => self.parse_if(),
            TokenKind::While => self.parse_while(),
            TokenKind::For => self.parse_for(),
            TokenKind::Switch => self.parse_switch(),
            TokenKind::Try => self.parse_try(),
            TokenKind::Throw => {
                self.advance();
                let expr = self.parse_expr()?;
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Throw(expr))
            }
            TokenKind::Return => {
                let ret_line = self.line();
                self.advance();
                if self.check(&TokenKind::Semi)
                    || self.check(&TokenKind::RBrace)
                    || self.check(&TokenKind::Eof)
                    || self.line() > ret_line
                {
                    self.eat(&TokenKind::Semi);
                    Ok(Stmt::Return(None))
                } else {
                    let expr = self.parse_expr()?;
                    self.eat(&TokenKind::Semi);
                    Ok(Stmt::Return(Some(expr)))
                }
            }
            TokenKind::Break => {
                self.advance();
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Break)
            }
            TokenKind::Continue => {
                self.advance();
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Continue)
            }
            _ => {
                let expr = self.parse_expr()?;
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Expr(expr))
            }
        }
    }

    fn parse_export(&mut self) -> Result<Stmt, PortableEvalError> {
        self.expect(&TokenKind::Export)?;
        if self.eat(&TokenKind::Default) {
            let expr = self.parse_expr()?;
            self.eat(&TokenKind::Semi);
            return Ok(Stmt::ExportDefault(expr));
        }
        let inner = match self.peek_kind() {
            TokenKind::Function => self.parse_func_decl()?,
            TokenKind::Const | TokenKind::Let | TokenKind::Var => {
                let decl = self.parse_var_decl()?;
                self.eat(&TokenKind::Semi);
                decl
            }
            other => {
                return Err(PortableEvalError::ParseError {
                    line: self.line(),
                    message: format!("unsupported export syntax starting with `{other:?}`"),
                });
            }
        };
        Ok(Stmt::ExportNamed(Box::new(inner)))
    }

    fn parse_func_decl(&mut self) -> Result<Stmt, PortableEvalError> {
        self.expect(&TokenKind::Function)?;
        let name = self.parse_ident_name()?;
        let params = self.parse_params()?;
        let body = self.parse_block()?;
        Ok(Stmt::FuncDecl { name, params, body })
    }

    fn parse_var_decl(&mut self) -> Result<Stmt, PortableEvalError> {
        self.advance(); // const / let / var
        let mut decls = Vec::new();
        loop {
            let pattern = self.parse_pattern()?;
            let init = if self.eat(&TokenKind::Assign) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            decls.push(VarDecl { pattern, init });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(Stmt::VarDecl { decls })
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, PortableEvalError> {
        self.expect(&TokenKind::LBrace)?;
        let mut stmts = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            stmts.push(self.parse_stmt()?);
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(stmts)
    }

    fn parse_if(&mut self) -> Result<Stmt, PortableEvalError> {
        self.expect(&TokenKind::If)?;
        self.expect(&TokenKind::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&TokenKind::RParen)?;
        let then_branch = Box::new(self.parse_stmt()?);
        let else_branch = if self.eat(&TokenKind::Else) {
            Some(Box::new(self.parse_stmt()?))
        } else {
            None
        };
        Ok(Stmt::If {
            cond,
            then_branch,
            else_branch,
        })
    }

    fn parse_while(&mut self) -> Result<Stmt, PortableEvalError> {
        self.expect(&TokenKind::While)?;
        self.expect(&TokenKind::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&TokenKind::RParen)?;
        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::While { cond, body })
    }

    fn parse_for(&mut self) -> Result<Stmt, PortableEvalError> {
        self.expect(&TokenKind::For)?;
        self.expect(&TokenKind::LParen)?;

        if matches!(
            self.peek_kind(),
            TokenKind::Const | TokenKind::Let | TokenKind::Var
        ) {
            let saved = self.pos;
            self.advance();
            let pattern = self.parse_pattern()?;
            if self.eat(&TokenKind::Of) {
                let iterable = self.parse_expr()?;
                self.expect(&TokenKind::RParen)?;
                let body = Box::new(self.parse_stmt()?);
                return Ok(Stmt::ForOf {
                    pattern,
                    iterable,
                    body,
                });
            }
            if self.eat(&TokenKind::In) {
                let object = self.parse_expr()?;
                self.expect(&TokenKind::RParen)?;
                let body = Box::new(self.parse_stmt()?);
                return Ok(Stmt::ForIn {
                    pattern,
                    object,
                    body,
                });
            }
            // Fall back to C-style for loop
            self.pos = saved;
            let init = Some(Box::new(self.parse_var_decl()?));
            self.expect(&TokenKind::Semi)?;
            let cond = if self.check(&TokenKind::Semi) {
                None
            } else {
                Some(self.parse_expr()?)
            };
            self.expect(&TokenKind::Semi)?;
            let update = if self.check(&TokenKind::RParen) {
                None
            } else {
                Some(self.parse_expr()?)
            };
            self.expect(&TokenKind::RParen)?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::For {
                init,
                cond,
                update,
                body,
            });
        }

        let init = if self.check(&TokenKind::Semi) {
            None
        } else {
            Some(Box::new(Stmt::Expr(self.parse_expr()?)))
        };
        self.expect(&TokenKind::Semi)?;
        let cond = if self.check(&TokenKind::Semi) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        self.expect(&TokenKind::Semi)?;
        let update = if self.check(&TokenKind::RParen) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        self.expect(&TokenKind::RParen)?;
        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::For {
            init,
            cond,
            update,
            body,
        })
    }

    fn parse_switch(&mut self) -> Result<Stmt, PortableEvalError> {
        self.expect(&TokenKind::Switch)?;
        self.expect(&TokenKind::LParen)?;
        let discriminant = self.parse_expr()?;
        self.expect(&TokenKind::RParen)?;
        self.expect(&TokenKind::LBrace)?;
        let mut cases = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let test = if self.eat(&TokenKind::Case) {
                let expr = self.parse_expr()?;
                self.expect(&TokenKind::Colon)?;
                Some(expr)
            } else if self.eat(&TokenKind::Default) {
                self.expect(&TokenKind::Colon)?;
                None
            } else {
                return Err(PortableEvalError::ParseError {
                    line: self.line(),
                    message: "expected `case` or `default` inside switch".to_string(),
                });
            };
            let mut stmts = Vec::new();
            while !self.check(&TokenKind::Case)
                && !self.check(&TokenKind::Default)
                && !self.check(&TokenKind::RBrace)
                && !self.check(&TokenKind::Eof)
            {
                stmts.push(self.parse_stmt()?);
            }
            cases.push((test, stmts));
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(Stmt::Switch {
            discriminant,
            cases,
        })
    }

    fn parse_try(&mut self) -> Result<Stmt, PortableEvalError> {
        self.expect(&TokenKind::Try)?;
        let try_block = self.parse_block()?;
        let (catch_param, catch_block) = if self.eat(&TokenKind::Catch) {
            let param = if self.eat(&TokenKind::LParen) {
                let p = self.parse_ident_name()?;
                self.expect(&TokenKind::RParen)?;
                Some(p)
            } else {
                None
            };
            (param, Some(self.parse_block()?))
        } else {
            (None, None)
        };
        let finally_block = if self.eat(&TokenKind::Finally) {
            Some(self.parse_block()?)
        } else {
            None
        };
        Ok(Stmt::Try {
            try_block,
            catch_param,
            catch_block,
            finally_block,
        })
    }

    fn parse_pattern(&mut self) -> Result<Pattern, PortableEvalError> {
        match self.peek_kind() {
            TokenKind::LBrace => {
                self.advance();
                let mut fields = Vec::new();
                while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                    let key = self.parse_prop_name()?;
                    let pattern = if self.eat(&TokenKind::Colon) {
                        self.parse_pattern()?
                    } else {
                        Pattern::Ident(key.clone())
                    };
                    let default = if self.eat(&TokenKind::Assign) {
                        Some(self.parse_expr()?)
                    } else {
                        None
                    };
                    fields.push(ObjectPatField {
                        key,
                        pattern,
                        default,
                    });
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBrace)?;
                Ok(Pattern::Object(fields))
            }
            TokenKind::LBracket => {
                self.advance();
                let mut elems = Vec::new();
                while !self.check(&TokenKind::RBracket) && !self.check(&TokenKind::Eof) {
                    if self.eat(&TokenKind::Comma) {
                        elems.push(ArrayPatElem::Hole);
                        continue;
                    }
                    if self.eat(&TokenKind::Spread) {
                        let name = self.parse_ident_name()?;
                        elems.push(ArrayPatElem::Rest(name));
                        self.eat(&TokenKind::Comma);
                        break;
                    }
                    let pattern = self.parse_pattern()?;
                    let default = if self.eat(&TokenKind::Assign) {
                        Some(self.parse_expr()?)
                    } else {
                        None
                    };
                    elems.push(ArrayPatElem::Elem { pattern, default });
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket)?;
                Ok(Pattern::Array(elems))
            }
            _ => Ok(Pattern::Ident(self.parse_ident_name()?)),
        }
    }

    fn parse_params(&mut self) -> Result<Vec<Param>, PortableEvalError> {
        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            let is_rest = self.eat(&TokenKind::Spread);
            let pattern = self.parse_pattern()?;
            let default = if !is_rest && self.eat(&TokenKind::Assign) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            params.push(Param {
                pattern,
                default,
                is_rest,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        Ok(params)
    }

    fn parse_ident_name(&mut self) -> Result<String, PortableEvalError> {
        let tok = self.advance();
        match tok.kind {
            TokenKind::Ident(s) => Ok(s),
            TokenKind::Of => Ok("of".to_string()),
            TokenKind::Default => Ok("default".to_string()),
            other => Err(PortableEvalError::ParseError {
                line: tok.line,
                message: format!("expected identifier, found `{other:?}`"),
            }),
        }
    }

    fn parse_prop_name(&mut self) -> Result<String, PortableEvalError> {
        let tok = self.advance();
        match tok.kind {
            TokenKind::Ident(s) | TokenKind::Str(s) => Ok(s),
            TokenKind::Number(n) => Ok(format_js_number(n)),
            TokenKind::Default => Ok("default".to_string()),
            TokenKind::Function => Ok("function".to_string()),
            TokenKind::In => Ok("in".to_string()),
            TokenKind::Of => Ok("of".to_string()),
            TokenKind::New => Ok("new".to_string()),
            TokenKind::Return => Ok("return".to_string()),
            TokenKind::For => Ok("for".to_string()),
            TokenKind::If => Ok("if".to_string()),
            TokenKind::Else => Ok("else".to_string()),
            TokenKind::Case => Ok("case".to_string()),
            TokenKind::Switch => Ok("switch".to_string()),
            TokenKind::Try => Ok("try".to_string()),
            TokenKind::Catch => Ok("catch".to_string()),
            TokenKind::Finally => Ok("finally".to_string()),
            TokenKind::True => Ok("true".to_string()),
            TokenKind::False => Ok("false".to_string()),
            TokenKind::Null => Ok("null".to_string()),
            TokenKind::Undefined => Ok("undefined".to_string()),
            TokenKind::Typeof => Ok("typeof".to_string()),
            other => Err(PortableEvalError::ParseError {
                line: tok.line,
                message: format!("expected property name, found `{other:?}`"),
            }),
        }
    }

    fn parse_expr(&mut self) -> Result<Expr, PortableEvalError> {
        self.parse_assignment()
    }

    fn parse_assignment(&mut self) -> Result<Expr, PortableEvalError> {
        let left = self.parse_ternary()?;
        let op = match self.peek_kind() {
            TokenKind::Assign => Some(AssignOp::Assign),
            TokenKind::PlusAssign => Some(AssignOp::AddAssign),
            TokenKind::MinusAssign => Some(AssignOp::SubAssign),
            TokenKind::StarAssign => Some(AssignOp::MulAssign),
            TokenKind::SlashAssign => Some(AssignOp::DivAssign),
            _ => None,
        };
        if let Some(op) = op {
            self.advance();
            let value = self.parse_assignment()?;
            return Ok(Expr::Assign {
                op,
                target: Box::new(left),
                value: Box::new(value),
            });
        }
        Ok(left)
    }

    fn parse_ternary(&mut self) -> Result<Expr, PortableEvalError> {
        let cond = self.parse_nullish()?;
        if self.eat(&TokenKind::Question) {
            let then_expr = self.parse_assignment()?;
            self.expect(&TokenKind::Colon)?;
            let else_expr = self.parse_assignment()?;
            return Ok(Expr::Ternary {
                cond: Box::new(cond),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            });
        }
        Ok(cond)
    }

    fn parse_nullish(&mut self) -> Result<Expr, PortableEvalError> {
        let mut left = self.parse_or()?;
        while self.eat(&TokenKind::Nullish) {
            let right = self.parse_or()?;
            left = Expr::Binary {
                op: BinOp::Nullish,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_or(&mut self) -> Result<Expr, PortableEvalError> {
        let mut left = self.parse_and()?;
        while self.eat(&TokenKind::OrOr) {
            let right = self.parse_and()?;
            left = Expr::Binary {
                op: BinOp::Or,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, PortableEvalError> {
        let mut left = self.parse_equality()?;
        while self.eat(&TokenKind::AndAnd) {
            let right = self.parse_equality()?;
            left = Expr::Binary {
                op: BinOp::And,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr, PortableEvalError> {
        let mut left = self.parse_relational()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::StrictEq => BinOp::StrictEq,
                TokenKind::StrictNe => BinOp::StrictNe,
                TokenKind::Eq => BinOp::Eq,
                TokenKind::Ne => BinOp::Ne,
                _ => break,
            };
            self.advance();
            let right = self.parse_relational()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_relational(&mut self) -> Result<Expr, PortableEvalError> {
        let mut left = self.parse_additive()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Lt => BinOp::Lt,
                TokenKind::Le => BinOp::Le,
                TokenKind::Gt => BinOp::Gt,
                TokenKind::Ge => BinOp::Ge,
                TokenKind::In => BinOp::In,
                _ => break,
            };
            self.advance();
            let right = self.parse_additive()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<Expr, PortableEvalError> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                _ => break,
            };
            self.advance();
            let right = self.parse_multiplicative()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, PortableEvalError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::Percent => BinOp::Rem,
                _ => break,
            };
            self.advance();
            let right = self.parse_unary()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, PortableEvalError> {
        match self.peek_kind() {
            TokenKind::Bang => {
                self.advance();
                Ok(Expr::Unary {
                    op: UnaryOp::Not,
                    arg: Box::new(self.parse_unary()?),
                })
            }
            TokenKind::Minus => {
                self.advance();
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    arg: Box::new(self.parse_unary()?),
                })
            }
            TokenKind::Plus => {
                self.advance();
                Ok(Expr::Unary {
                    op: UnaryOp::Pos,
                    arg: Box::new(self.parse_unary()?),
                })
            }
            TokenKind::Typeof => {
                self.advance();
                Ok(Expr::Unary {
                    op: UnaryOp::Typeof,
                    arg: Box::new(self.parse_unary()?),
                })
            }
            TokenKind::PlusPlus => {
                self.advance();
                Ok(Expr::Update {
                    target: Box::new(self.parse_unary()?),
                    increment: true,
                    prefix: true,
                })
            }
            TokenKind::MinusMinus => {
                self.advance();
                Ok(Expr::Update {
                    target: Box::new(self.parse_unary()?),
                    increment: false,
                    prefix: true,
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, PortableEvalError> {
        let mut expr = self.parse_call_member()?;
        if self.eat(&TokenKind::PlusPlus) {
            expr = Expr::Update {
                target: Box::new(expr),
                increment: true,
                prefix: false,
            };
        } else if self.eat(&TokenKind::MinusMinus) {
            expr = Expr::Update {
                target: Box::new(expr),
                increment: false,
                prefix: false,
            };
        }
        Ok(expr)
    }

    fn parse_call_member(&mut self) -> Result<Expr, PortableEvalError> {
        let mut expr = if self.eat(&TokenKind::New) {
            let callee = self.parse_primary()?;
            let args = if self.check(&TokenKind::LParen) {
                self.parse_call_args()?
            } else {
                Vec::new()
            };
            Expr::New {
                callee: Box::new(callee),
                args,
            }
        } else {
            self.parse_primary()?
        };

        loop {
            if self.eat(&TokenKind::Dot) {
                let prop = self.parse_prop_name()?;
                expr = Expr::Member {
                    object: Box::new(expr),
                    property: prop,
                    optional: false,
                };
            } else if self.eat(&TokenKind::QuestionDot) {
                if self.check(&TokenKind::LBracket) {
                    self.advance();
                    let idx = self.parse_expr()?;
                    self.expect(&TokenKind::RBracket)?;
                    expr = Expr::Index {
                        object: Box::new(expr),
                        index: Box::new(idx),
                        optional: true,
                    };
                } else if self.check(&TokenKind::LParen) {
                    let args = self.parse_call_args()?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                        optional: true,
                    };
                } else {
                    let prop = self.parse_prop_name()?;
                    expr = Expr::Member {
                        object: Box::new(expr),
                        property: prop,
                        optional: true,
                    };
                }
            } else if self.eat(&TokenKind::LBracket) {
                let idx = self.parse_expr()?;
                self.expect(&TokenKind::RBracket)?;
                expr = Expr::Index {
                    object: Box::new(expr),
                    index: Box::new(idx),
                    optional: false,
                };
            } else if self.check(&TokenKind::LParen) {
                let args = self.parse_call_args()?;
                expr = Expr::Call {
                    callee: Box::new(expr),
                    args,
                    optional: false,
                };
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_call_args(&mut self) -> Result<Vec<ArrayElem>, PortableEvalError> {
        self.expect(&TokenKind::LParen)?;
        let mut args = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            if self.eat(&TokenKind::Spread) {
                args.push(ArrayElem::Spread(self.parse_expr()?));
            } else {
                args.push(ArrayElem::Expr(self.parse_expr()?));
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        Ok(args)
    }

    fn is_paren_arrow(&self) -> bool {
        if !self.check(&TokenKind::LParen) {
            return false;
        }
        let mut depth = 0usize;
        let mut idx = self.pos;
        while idx < self.tokens.len() {
            match self.tokens[idx].kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return matches!(
                            self.tokens.get(idx + 1).map(|t| &t.kind),
                            Some(TokenKind::Arrow)
                        );
                    }
                }
                TokenKind::Eof => return false,
                _ => {}
            }
            idx += 1;
        }
        false
    }

    fn parse_arrow_body(&mut self) -> Result<FuncBody, PortableEvalError> {
        self.expect(&TokenKind::Arrow)?;
        if self.check(&TokenKind::LBrace) {
            Ok(FuncBody::Block(self.parse_block()?))
        } else {
            Ok(FuncBody::Expr(Box::new(self.parse_assignment()?)))
        }
    }

    fn parse_primary(&mut self) -> Result<Expr, PortableEvalError> {
        // Single-param arrow function: `x => ...`
        if matches!(self.peek_kind(), TokenKind::Ident(_))
            && matches!(self.peek_at(1), TokenKind::Arrow)
        {
            let name = self.parse_ident_name()?;
            let body = self.parse_arrow_body()?;
            return Ok(Expr::Function {
                name: None,
                params: vec![Param {
                    pattern: Pattern::Ident(name),
                    default: None,
                    is_rest: false,
                }],
                body,
            });
        }

        // Parenthesized arrow function: `(a, b) => ...`
        if self.is_paren_arrow() {
            let params = self.parse_params()?;
            let body = self.parse_arrow_body()?;
            return Ok(Expr::Function {
                name: None,
                params,
                body,
            });
        }

        let tok = self.advance();
        match tok.kind {
            TokenKind::Undefined => Ok(Expr::Undefined),
            TokenKind::Null => Ok(Expr::Null),
            TokenKind::True => Ok(Expr::Bool(true)),
            TokenKind::False => Ok(Expr::Bool(false)),
            TokenKind::Number(n) => Ok(Expr::Number(n)),
            TokenKind::Str(s) => Ok(Expr::Str(s)),
            TokenKind::Regex { pattern, flags } => Ok(Expr::Regex { pattern, flags }),
            TokenKind::Template(parts) => {
                let mut ast_parts = Vec::with_capacity(parts.len());
                for part in parts {
                    match part {
                        TemplatePart::Literal(s) => ast_parts.push(TemplateAstPart::Literal(s)),
                        TemplatePart::Expr(sub_tokens) => {
                            let mut sub_parser = Parser::new(sub_tokens);
                            let expr = sub_parser.parse_expr()?;
                            ast_parts.push(TemplateAstPart::Expr(expr));
                        }
                    }
                }
                Ok(Expr::Template(ast_parts))
            }
            TokenKind::Ident(s) => Ok(Expr::Ident(s)),
            TokenKind::LParen => {
                let expr = self.parse_expr()?;
                self.expect(&TokenKind::RParen)?;
                Ok(expr)
            }
            TokenKind::LBracket => {
                let mut elems = Vec::new();
                while !self.check(&TokenKind::RBracket) && !self.check(&TokenKind::Eof) {
                    if self.eat(&TokenKind::Spread) {
                        elems.push(ArrayElem::Spread(self.parse_expr()?));
                    } else {
                        elems.push(ArrayElem::Expr(self.parse_expr()?));
                    }
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket)?;
                Ok(Expr::Array(elems))
            }
            TokenKind::LBrace => {
                let mut props = Vec::new();
                while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                    if self.eat(&TokenKind::Spread) {
                        props.push(ObjProp::Spread(self.parse_expr()?));
                    } else if self.eat(&TokenKind::LBracket) {
                        let key_expr = self.parse_expr()?;
                        self.expect(&TokenKind::RBracket)?;
                        self.expect(&TokenKind::Colon)?;
                        let value = self.parse_expr()?;
                        props.push(ObjProp::Prop {
                            key: PropKey::Computed(key_expr),
                            value,
                        });
                    } else {
                        let key_str = self.parse_prop_name()?;
                        if self.eat(&TokenKind::Colon) {
                            let value = self.parse_expr()?;
                            props.push(ObjProp::Prop {
                                key: PropKey::Static(key_str),
                                value,
                            });
                        } else if self.check(&TokenKind::LParen) {
                            // Method shorthand `{ foo(a) { ... } }`
                            let params = self.parse_params()?;
                            let body = self.parse_block()?;
                            props.push(ObjProp::Prop {
                                key: PropKey::Static(key_str.clone()),
                                value: Expr::Function {
                                    name: Some(key_str),
                                    params,
                                    body: FuncBody::Block(body),
                                },
                            });
                        } else {
                            // Shorthand property `{ key }`
                            props.push(ObjProp::Prop {
                                key: PropKey::Static(key_str.clone()),
                                value: Expr::Ident(key_str),
                            });
                        }
                    }
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBrace)?;
                Ok(Expr::Object(props))
            }
            TokenKind::Function => {
                let name = if matches!(self.peek_kind(), TokenKind::Ident(_)) {
                    Some(self.parse_ident_name()?)
                } else {
                    None
                };
                let params = self.parse_params()?;
                let body = self.parse_block()?;
                Ok(Expr::Function {
                    name,
                    params,
                    body: FuncBody::Block(body),
                })
            }
            other => Err(PortableEvalError::ParseError {
                line: tok.line,
                message: format!("unexpected token `{other:?}` in expression"),
            }),
        }
    }
}

// ============================================================================
// Runtime Values & Environment
// ============================================================================

#[derive(Clone)]
struct EnvFrame {
    vars: Vec<(String, JsVal)>,
    parent: Option<Env>,
}

type Env = Rc<RefCell<EnvFrame>>;

fn env_new(parent: Option<Env>) -> Env {
    Rc::new(RefCell::new(EnvFrame {
        vars: Vec::new(),
        parent,
    }))
}

fn env_define(env: &Env, name: String, value: JsVal) {
    let mut frame = env.borrow_mut();
    if let Some((_, slot)) = frame.vars.iter_mut().find(|(k, _)| *k == name) {
        *slot = value;
    } else {
        frame.vars.push((name, value));
    }
}

fn env_get(env: &Env, name: &str) -> Option<JsVal> {
    let frame = env.borrow();
    if let Some((_, val)) = frame.vars.iter().find(|(k, _)| k == name) {
        return Some(val.clone());
    }
    frame.parent.as_ref().and_then(|p| env_get(p, name))
}

fn env_set(env: &Env, name: &str, value: JsVal) -> bool {
    let mut frame = env.borrow_mut();
    if let Some((_, slot)) = frame.vars.iter_mut().find(|(k, _)| k == name) {
        *slot = value;
        return true;
    }
    let parent = frame.parent.clone();
    drop(frame);
    parent.is_some_and(|p| env_set(&p, name, value))
}

#[derive(Clone)]
struct JsFunc {
    name: Option<String>,
    params: Vec<Param>,
    body: FuncBody,
    closure: Env,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BuiltinId {
    ArrayGlobal,
    ObjectGlobal,
    MathGlobal,
    JsonGlobal,
    NumberFn,
    StringFn,
    BooleanFn,
    ParseIntFn,
    ParseFloatFn,
    MapCtor,
    SetCtor,
    ErrorCtor,
    // Static methods
    ArrayIsArray,
    ArrayFrom,
    ObjectKeys,
    ObjectValues,
    ObjectEntries,
    ObjectFromEntries,
    ObjectAssign,
    MathMin,
    MathMax,
    MathFloor,
    MathCeil,
    MathRound,
    MathAbs,
    JsonStringify,
    JsonParse,
    NumberIsNaN,
    NumberIsFinite,
    NumberIsInteger,
}

#[derive(Clone)]
enum JsVal {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Regex { pattern: String, flags: String },
    Array(Rc<RefCell<Vec<JsVal>>>),
    Object(Rc<RefCell<Vec<(String, JsVal)>>>),
    Map(Rc<RefCell<Vec<(JsVal, JsVal)>>>),
    Set(Rc<RefCell<Vec<JsVal>>>),
    Function(Rc<JsFunc>),
    Builtin(BuiltinId),
}

impl JsVal {
    fn from_json(v: &Value) -> Self {
        match v {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Bool(*b),
            Value::Number(n) => Self::Number(n.as_f64().unwrap_or(0.0)),
            Value::String(s) => Self::Str(s.clone()),
            Value::Array(arr) => Self::Array(Rc::new(RefCell::new(
                arr.iter().map(Self::from_json).collect(),
            ))),
            Value::Object(map) => Self::Object(Rc::new(RefCell::new(
                map.iter()
                    .map(|(k, v)| (k.clone(), Self::from_json(v)))
                    .collect(),
            ))),
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Undefined | Self::Null | Self::Function(_) | Self::Builtin(_) => Value::Null,
            Self::Bool(b) => Value::Bool(*b),
            Self::Number(n) => serde_json::Number::from_f64(*n)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            Self::Str(s) => Value::String(s.clone()),
            Self::Regex { pattern, flags } => Value::String(format!("/{pattern}/{flags}")),
            Self::Array(arr) => Value::Array(arr.borrow().iter().map(Self::to_json).collect()),
            Self::Object(obj) => {
                let mut map = Map::new();
                for (k, v) in obj.borrow().iter() {
                    if !matches!(v, Self::Undefined) {
                        map.insert(k.clone(), v.to_json());
                    }
                }
                Value::Object(map)
            }
            Self::Map(entries) => {
                let mut map = Map::new();
                for (k, v) in entries.borrow().iter() {
                    map.insert(k.to_js_string(), v.to_json());
                }
                Value::Object(map)
            }
            Self::Set(items) => Value::Array(items.borrow().iter().map(Self::to_json).collect()),
        }
    }

    fn is_truthy(&self) -> bool {
        match self {
            Self::Undefined | Self::Null => false,
            Self::Bool(b) => *b,
            Self::Number(n) => *n != 0.0 && !n.is_nan(),
            Self::Str(s) => !s.is_empty(),
            _ => true,
        }
    }

    fn is_nullish(&self) -> bool {
        matches!(self, Self::Undefined | Self::Null)
    }

    fn to_number(&self) -> f64 {
        match self {
            Self::Undefined => f64::NAN,
            Self::Null => 0.0,
            Self::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Number(n) => *n,
            Self::Str(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    0.0
                } else {
                    trimmed.parse::<f64>().unwrap_or(f64::NAN)
                }
            }
            _ => f64::NAN,
        }
    }

    fn to_js_string(&self) -> String {
        match self {
            Self::Undefined => "undefined".to_string(),
            Self::Null => "null".to_string(),
            Self::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            Self::Number(n) => format_js_number(*n),
            Self::Str(s) => s.clone(),
            Self::Regex { pattern, flags } => format!("/{pattern}/{flags}"),
            Self::Array(arr) => arr
                .borrow()
                .iter()
                .map(|v| {
                    if v.is_nullish() {
                        String::new()
                    } else {
                        v.to_js_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(","),
            Self::Object(_) => "[object Object]".to_string(),
            Self::Map(_) => "[object Map]".to_string(),
            Self::Set(_) => "[object Set]".to_string(),
            Self::Function(_) | Self::Builtin(_) => "[Function]".to_string(),
        }
    }

    fn typeof_str(&self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::Null => "object",
            Self::Bool(_) => "boolean",
            Self::Number(_) => "number",
            Self::Str(_) => "string",
            Self::Function(_) | Self::Builtin(_) => "function",
            Self::Array(_) | Self::Object(_) | Self::Map(_) | Self::Set(_) | Self::Regex { .. } => {
                "object"
            }
        }
    }

    fn strict_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Undefined, Self::Undefined) | (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a == b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Array(a), Self::Array(b)) => Rc::ptr_eq(a, b),
            (Self::Object(a), Self::Object(b)) => Rc::ptr_eq(a, b),
            (Self::Map(a), Self::Map(b)) => Rc::ptr_eq(a, b),
            (Self::Set(a), Self::Set(b)) => Rc::ptr_eq(a, b),
            (Self::Function(a), Self::Function(b)) => Rc::ptr_eq(a, b),
            (Self::Builtin(a), Self::Builtin(b)) => a == b,
            _ => false,
        }
    }

    fn loose_eq(&self, other: &Self) -> bool {
        if self.strict_eq(other) {
            return true;
        }
        match (self, other) {
            (Self::Null, Self::Undefined) | (Self::Undefined, Self::Null) => true,
            (Self::Number(_), Self::Str(_)) | (Self::Str(_), Self::Number(_)) => {
                self.to_number() == other.to_number()
            }
            (Self::Bool(_), _) | (_, Self::Bool(_)) => self.to_number() == other.to_number(),
            _ => false,
        }
    }
}

fn format_js_number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n.is_infinite() {
        return if n.is_sign_positive() {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    if n == 0.0 {
        return "0".to_string();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        n.to_string()
    }
}

fn obj_get(obj: &Rc<RefCell<Vec<(String, JsVal)>>>, key: &str) -> JsVal {
    obj.borrow()
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .unwrap_or(JsVal::Undefined)
}

fn obj_set(obj: &Rc<RefCell<Vec<(String, JsVal)>>>, key: String, value: JsVal) {
    let mut guard = obj.borrow_mut();
    if let Some((_, slot)) = guard.iter_mut().find(|(k, _)| *k == key) {
        *slot = value;
    } else {
        guard.push((key, value));
    }
}

// ============================================================================
// Interpreter VM
// ============================================================================

enum Flow {
    Normal(JsVal),
    Return(JsVal),
    Break,
    Continue,
    Throw(JsVal),
}

struct Vm {
    limits: EvalLimits,
    steps: usize,
    depth: usize,
    global: Env,
    exports: Vec<(String, JsVal)>,
    default_export: Option<JsVal>,
    module_obj: Rc<RefCell<Vec<(String, JsVal)>>>,
}

impl Vm {
    fn new(limits: EvalLimits) -> Self {
        let global = env_new(None);
        env_define(
            &global,
            "Array".into(),
            JsVal::Builtin(BuiltinId::ArrayGlobal),
        );
        env_define(
            &global,
            "Object".into(),
            JsVal::Builtin(BuiltinId::ObjectGlobal),
        );
        env_define(
            &global,
            "Math".into(),
            JsVal::Builtin(BuiltinId::MathGlobal),
        );
        env_define(
            &global,
            "JSON".into(),
            JsVal::Builtin(BuiltinId::JsonGlobal),
        );
        env_define(
            &global,
            "Number".into(),
            JsVal::Builtin(BuiltinId::NumberFn),
        );
        env_define(
            &global,
            "String".into(),
            JsVal::Builtin(BuiltinId::StringFn),
        );
        env_define(
            &global,
            "Boolean".into(),
            JsVal::Builtin(BuiltinId::BooleanFn),
        );
        env_define(
            &global,
            "parseInt".into(),
            JsVal::Builtin(BuiltinId::ParseIntFn),
        );
        env_define(
            &global,
            "parseFloat".into(),
            JsVal::Builtin(BuiltinId::ParseFloatFn),
        );
        env_define(&global, "Map".into(), JsVal::Builtin(BuiltinId::MapCtor));
        env_define(&global, "Set".into(), JsVal::Builtin(BuiltinId::SetCtor));
        env_define(
            &global,
            "Error".into(),
            JsVal::Builtin(BuiltinId::ErrorCtor),
        );
        env_define(&global, "NaN".into(), JsVal::Number(f64::NAN));
        env_define(&global, "Infinity".into(), JsVal::Number(f64::INFINITY));

        let exports_obj = Rc::new(RefCell::new(Vec::new()));
        let module_obj = Rc::new(RefCell::new(vec![(
            "exports".to_string(),
            JsVal::Object(Rc::clone(&exports_obj)),
        )]));
        env_define(&global, "exports".into(), JsVal::Object(exports_obj));
        env_define(
            &global,
            "module".into(),
            JsVal::Object(Rc::clone(&module_obj)),
        );

        Self {
            limits,
            steps: 0,
            depth: 0,
            global,
            exports: Vec::new(),
            default_export: None,
            module_obj,
        }
    }

    fn tick(&mut self) -> Result<(), PortableEvalError> {
        self.steps += 1;
        if self.steps > self.limits.max_steps {
            return Err(PortableEvalError::StepBudgetExceeded {
                limit: self.limits.max_steps,
            });
        }
        Ok(())
    }

    fn exec_module(&mut self, stmts: &[Stmt]) -> Result<(), PortableEvalError> {
        let env = Rc::clone(&self.global);
        // Hoist top-level function declarations.
        for stmt in stmts {
            match stmt {
                Stmt::FuncDecl { name, params, body } => {
                    let f = JsVal::Function(Rc::new(JsFunc {
                        name: Some(name.clone()),
                        params: params.clone(),
                        body: FuncBody::Block(body.clone()),
                        closure: Rc::clone(&env),
                    }));
                    env_define(&env, name.clone(), f);
                }
                Stmt::ExportNamed(inner) => {
                    if let Stmt::FuncDecl { name, params, body } = inner.as_ref() {
                        let f = JsVal::Function(Rc::new(JsFunc {
                            name: Some(name.clone()),
                            params: params.clone(),
                            body: FuncBody::Block(body.clone()),
                            closure: Rc::clone(&env),
                        }));
                        env_define(&env, name.clone(), f.clone());
                        self.record_export(name.clone(), f);
                    }
                }
                _ => {}
            }
        }
        for stmt in stmts {
            match self.exec_stmt(stmt, &env)? {
                Flow::Normal(_) => {}
                Flow::Throw(val) => {
                    return Err(PortableEvalError::RuntimeError(val.to_js_string()));
                }
                Flow::Return(_) | Flow::Break | Flow::Continue => {}
            }
        }
        Ok(())
    }

    fn record_export(&mut self, name: String, value: JsVal) {
        if let Some((_, slot)) = self.exports.iter_mut().find(|(k, _)| *k == name) {
            *slot = value;
        } else {
            self.exports.push((name, value));
        }
    }

    fn resolve_export(&self, requested: Option<&str>) -> Result<JsVal, PortableEvalError> {
        let module_exports = obj_get(&self.module_obj, "exports");

        if let Some(name) = requested {
            if let Some((_, v)) = self.exports.iter().find(|(k, _)| k == name)
                && matches!(v, JsVal::Function(_))
            {
                return Ok(v.clone());
            }
            if let JsVal::Object(ref obj) = module_exports {
                let v = obj_get(obj, name);
                if matches!(v, JsVal::Function(_)) {
                    return Ok(v);
                }
            }
            if name == "default" {
                if let Some(ref v) = self.default_export
                    && matches!(v, JsVal::Function(_))
                {
                    return Ok(v.clone());
                }
                if matches!(module_exports, JsVal::Function(_)) {
                    return Ok(module_exports);
                }
            }
            if let Some(v) = env_get(&self.global, name)
                && matches!(v, JsVal::Function(_))
            {
                return Ok(v);
            }
            return Err(PortableEvalError::ExportNotFound(name.to_string()));
        }

        for candidate in ["groupChanges", "groupFiles", "groupReviewFiles", "group"] {
            if let Some((_, v)) = self.exports.iter().find(|(k, _)| k == candidate)
                && matches!(v, JsVal::Function(_))
            {
                return Ok(v.clone());
            }
            if let JsVal::Object(ref obj) = module_exports {
                let v = obj_get(obj, candidate);
                if matches!(v, JsVal::Function(_)) {
                    return Ok(v);
                }
            }
        }
        if let Some(ref v) = self.default_export
            && matches!(v, JsVal::Function(_))
        {
            return Ok(v.clone());
        }
        if matches!(module_exports, JsVal::Function(_)) {
            return Ok(module_exports);
        }
        if let Some((_, v)) = self
            .exports
            .iter()
            .find(|(_, v)| matches!(v, JsVal::Function(_)))
        {
            return Ok(v.clone());
        }
        if let JsVal::Object(ref obj) = module_exports
            && let Some((_, v)) = obj
                .borrow()
                .iter()
                .find(|(_, v)| matches!(v, JsVal::Function(_)))
        {
            return Ok(v.clone());
        }
        Err(PortableEvalError::ExportNotFound("default".to_string()))
    }

    fn exec_block(&mut self, stmts: &[Stmt], parent: &Env) -> Result<Flow, PortableEvalError> {
        let block_env = env_new(Some(Rc::clone(parent)));
        for stmt in stmts {
            if let Stmt::FuncDecl { name, params, body } = stmt {
                let f = JsVal::Function(Rc::new(JsFunc {
                    name: Some(name.clone()),
                    params: params.clone(),
                    body: FuncBody::Block(body.clone()),
                    closure: Rc::clone(&block_env),
                }));
                env_define(&block_env, name.clone(), f);
            }
        }
        let mut last = JsVal::Undefined;
        for stmt in stmts {
            match self.exec_stmt(stmt, &block_env)? {
                Flow::Normal(v) => last = v,
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal(last))
    }

    fn exec_stmt(&mut self, stmt: &Stmt, env: &Env) -> Result<Flow, PortableEvalError> {
        self.tick()?;
        match stmt {
            Stmt::Empty => Ok(Flow::Normal(JsVal::Undefined)),
            Stmt::Expr(expr) => Ok(Flow::Normal(self.eval_expr(expr, env)?)),
            Stmt::Block(stmts) => self.exec_block(stmts, env),
            Stmt::FuncDecl { name, params, body } => {
                let f = JsVal::Function(Rc::new(JsFunc {
                    name: Some(name.clone()),
                    params: params.clone(),
                    body: FuncBody::Block(body.clone()),
                    closure: Rc::clone(env),
                }));
                env_define(env, name.clone(), f);
                Ok(Flow::Normal(JsVal::Undefined))
            }
            Stmt::VarDecl { decls } => {
                for decl in decls {
                    let val = match &decl.init {
                        Some(expr) => self.eval_expr(expr, env)?,
                        None => JsVal::Undefined,
                    };
                    self.bind_pattern(&decl.pattern, val, env)?;
                }
                Ok(Flow::Normal(JsVal::Undefined))
            }
            Stmt::ExportNamed(inner) => {
                let flow = self.exec_stmt(inner, env)?;
                match inner.as_ref() {
                    Stmt::FuncDecl { name, .. } => {
                        if let Some(v) = env_get(env, name) {
                            self.record_export(name.clone(), v);
                        }
                    }
                    Stmt::VarDecl { decls } => {
                        for decl in decls {
                            for name in pattern_bound_names(&decl.pattern) {
                                if let Some(v) = env_get(env, &name) {
                                    self.record_export(name, v);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                Ok(flow)
            }
            Stmt::ExportDefault(expr) => {
                let val = self.eval_expr(expr, env)?;
                self.default_export = Some(val);
                Ok(Flow::Normal(JsVal::Undefined))
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if self.eval_expr(cond, env)?.is_truthy() {
                    self.exec_stmt(then_branch, env)
                } else if let Some(eb) = else_branch {
                    self.exec_stmt(eb, env)
                } else {
                    Ok(Flow::Normal(JsVal::Undefined))
                }
            }
            Stmt::While { cond, body } => {
                loop {
                    self.tick()?;
                    if !self.eval_expr(cond, env)?.is_truthy() {
                        break;
                    }
                    match self.exec_stmt(body, env)? {
                        Flow::Normal(_) | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(JsVal::Undefined))
            }
            Stmt::For {
                init,
                cond,
                update,
                body,
            } => {
                let loop_env = env_new(Some(Rc::clone(env)));
                if let Some(init_stmt) = init {
                    self.exec_stmt(init_stmt, &loop_env)?;
                }
                loop {
                    self.tick()?;
                    if let Some(cond_expr) = cond
                        && !self.eval_expr(cond_expr, &loop_env)?.is_truthy()
                    {
                        break;
                    }
                    match self.exec_stmt(body, &loop_env)? {
                        Flow::Normal(_) | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                    if let Some(upd) = update {
                        let _ = self.eval_expr(upd, &loop_env)?;
                    }
                }
                Ok(Flow::Normal(JsVal::Undefined))
            }
            Stmt::ForOf {
                pattern,
                iterable,
                body,
            } => {
                let iter_val = self.eval_expr(iterable, env)?;
                let items = self.collect_iterable(&iter_val)?;
                for item in items {
                    self.tick()?;
                    let iter_env = env_new(Some(Rc::clone(env)));
                    self.bind_pattern(pattern, item, &iter_env)?;
                    match self.exec_stmt(body, &iter_env)? {
                        Flow::Normal(_) | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(JsVal::Undefined))
            }
            Stmt::ForIn {
                pattern,
                object,
                body,
            } => {
                let obj_val = self.eval_expr(object, env)?;
                let keys: Vec<String> = match obj_val {
                    JsVal::Object(ref o) => o.borrow().iter().map(|(k, _)| k.clone()).collect(),
                    JsVal::Array(ref a) => (0..a.borrow().len()).map(|i| i.to_string()).collect(),
                    _ => Vec::new(),
                };
                for key in keys {
                    self.tick()?;
                    let iter_env = env_new(Some(Rc::clone(env)));
                    self.bind_pattern(pattern, JsVal::Str(key), &iter_env)?;
                    match self.exec_stmt(body, &iter_env)? {
                        Flow::Normal(_) | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(JsVal::Undefined))
            }
            Stmt::Switch {
                discriminant,
                cases,
            } => {
                let disc = self.eval_expr(discriminant, env)?;
                let mut matched = false;
                let mut default_idx = None;
                for (ix, (test, _)) in cases.iter().enumerate() {
                    if let Some(t) = test {
                        if self.eval_expr(t, env)?.strict_eq(&disc) {
                            matched = true;
                            for (_, stmts) in &cases[ix..] {
                                for s in stmts {
                                    match self.exec_stmt(s, env)? {
                                        Flow::Normal(_) => {}
                                        Flow::Break => return Ok(Flow::Normal(JsVal::Undefined)),
                                        other => return Ok(other),
                                    }
                                }
                            }
                            break;
                        }
                    } else {
                        default_idx = Some(ix);
                    }
                }
                if !matched && let Some(ix) = default_idx {
                    for (_, stmts) in &cases[ix..] {
                        for s in stmts {
                            match self.exec_stmt(s, env)? {
                                Flow::Normal(_) => {}
                                Flow::Break => return Ok(Flow::Normal(JsVal::Undefined)),
                                other => return Ok(other),
                            }
                        }
                    }
                }
                Ok(Flow::Normal(JsVal::Undefined))
            }
            Stmt::Try {
                try_block,
                catch_param,
                catch_block,
                finally_block,
            } => {
                let mut flow = match self.exec_block(try_block, env) {
                    Ok(Flow::Throw(err_val)) => {
                        if let Some(cb) = catch_block {
                            let catch_env = env_new(Some(Rc::clone(env)));
                            if let Some(param) = catch_param {
                                env_define(&catch_env, param.clone(), err_val);
                            }
                            self.exec_block(cb, &catch_env)?
                        } else {
                            Flow::Throw(err_val)
                        }
                    }
                    Ok(other) => other,
                    Err(err) => {
                        // Never allow try/catch to swallow CapabilityDenied or resource limit errors!
                        if matches!(
                            err,
                            PortableEvalError::CapabilityDenied(_)
                                | PortableEvalError::StepBudgetExceeded { .. }
                                | PortableEvalError::CallDepthExceeded { .. }
                        ) {
                            return Err(err);
                        }
                        if let Some(cb) = catch_block {
                            let catch_env = env_new(Some(Rc::clone(env)));
                            if let Some(param) = catch_param {
                                let err_obj = Rc::new(RefCell::new(vec![(
                                    "message".to_string(),
                                    JsVal::Str(err.to_string()),
                                )]));
                                env_define(&catch_env, param.clone(), JsVal::Object(err_obj));
                            }
                            self.exec_block(cb, &catch_env)?
                        } else {
                            return Err(err);
                        }
                    }
                };
                if let Some(fb) = finally_block {
                    let fin_flow = self.exec_block(fb, env)?;
                    if !matches!(fin_flow, Flow::Normal(_)) {
                        flow = fin_flow;
                    }
                }
                Ok(flow)
            }
            Stmt::Throw(expr) => {
                let val = self.eval_expr(expr, env)?;
                Ok(Flow::Throw(val))
            }
            Stmt::Return(expr) => {
                let val = match expr {
                    Some(e) => self.eval_expr(e, env)?,
                    None => JsVal::Undefined,
                };
                Ok(Flow::Return(val))
            }
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
        }
    }

    fn bind_pattern(
        &mut self,
        pattern: &Pattern,
        value: JsVal,
        env: &Env,
    ) -> Result<(), PortableEvalError> {
        match pattern {
            Pattern::Ident(name) => {
                env_define(env, name.clone(), value);
                Ok(())
            }
            Pattern::Object(fields) => {
                for field in fields {
                    let mut prop_val = self.get_property(&value, &field.key)?;
                    if matches!(prop_val, JsVal::Undefined)
                        && let Some(ref def) = field.default
                    {
                        prop_val = self.eval_expr(def, env)?;
                    }
                    self.bind_pattern(&field.pattern, prop_val, env)?;
                }
                Ok(())
            }
            Pattern::Array(elems) => {
                let items = self.collect_iterable(&value)?;
                for (ix, elem) in elems.iter().enumerate() {
                    match elem {
                        ArrayPatElem::Hole => {}
                        ArrayPatElem::Rest(name) => {
                            let rest = if ix < items.len() {
                                items[ix..].to_vec()
                            } else {
                                Vec::new()
                            };
                            env_define(
                                env,
                                name.clone(),
                                JsVal::Array(Rc::new(RefCell::new(rest))),
                            );
                        }
                        ArrayPatElem::Elem { pattern, default } => {
                            let mut val = items.get(ix).cloned().unwrap_or(JsVal::Undefined);
                            if matches!(val, JsVal::Undefined)
                                && let Some(def) = default
                            {
                                val = self.eval_expr(def, env)?;
                            }
                            self.bind_pattern(pattern, val, env)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }

    fn collect_iterable(&self, val: &JsVal) -> Result<Vec<JsVal>, PortableEvalError> {
        match val {
            JsVal::Array(arr) => Ok(arr.borrow().clone()),
            JsVal::Str(s) => Ok(s.chars().map(|c| JsVal::Str(c.to_string())).collect()),
            JsVal::Set(items) => Ok(items.borrow().clone()),
            JsVal::Map(entries) => Ok(entries
                .borrow()
                .iter()
                .map(|(k, v)| JsVal::Array(Rc::new(RefCell::new(vec![k.clone(), v.clone()]))))
                .collect()),
            JsVal::Null | JsVal::Undefined => Ok(Vec::new()),
            _ => Err(PortableEvalError::RuntimeError(format!(
                "value of type `{}` is not iterable",
                val.typeof_str()
            ))),
        }
    }

    fn eval_expr(&mut self, expr: &Expr, env: &Env) -> Result<JsVal, PortableEvalError> {
        self.tick()?;
        match expr {
            Expr::Undefined => Ok(JsVal::Undefined),
            Expr::Null => Ok(JsVal::Null),
            Expr::Bool(b) => Ok(JsVal::Bool(*b)),
            Expr::Number(n) => Ok(JsVal::Number(*n)),
            Expr::Str(s) => Ok(JsVal::Str(s.clone())),
            Expr::Regex { pattern, flags } => Ok(JsVal::Regex {
                pattern: pattern.clone(),
                flags: flags.clone(),
            }),
            Expr::Template(parts) => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        TemplateAstPart::Literal(s) => out.push_str(s),
                        TemplateAstPart::Expr(e) => {
                            let val = self.eval_expr(e, env)?;
                            out.push_str(&val.to_js_string());
                        }
                    }
                }
                Ok(JsVal::Str(out))
            }
            Expr::Ident(name) => {
                if let Some(val) = env_get(env, name) {
                    return Ok(val);
                }
                if DENIED_GLOBALS.contains(&name.as_str()) {
                    return Err(PortableEvalError::CapabilityDenied(name.clone()));
                }
                Err(PortableEvalError::RuntimeError(format!(
                    "reference error: `{name}` is not defined"
                )))
            }
            Expr::Array(elems) => {
                let mut out = Vec::new();
                for elem in elems {
                    match elem {
                        ArrayElem::Expr(e) => out.push(self.eval_expr(e, env)?),
                        ArrayElem::Spread(e) => {
                            let val = self.eval_expr(e, env)?;
                            out.extend(self.collect_iterable(&val)?);
                        }
                    }
                }
                Ok(JsVal::Array(Rc::new(RefCell::new(out))))
            }
            Expr::Object(props) => {
                let obj = Rc::new(RefCell::new(Vec::new()));
                for prop in props {
                    match prop {
                        ObjProp::Prop { key, value } => {
                            let k = match key {
                                PropKey::Static(s) => s.clone(),
                                PropKey::Computed(ke) => self.eval_expr(ke, env)?.to_js_string(),
                            };
                            let v = self.eval_expr(value, env)?;
                            obj_set(&obj, k, v);
                        }
                        ObjProp::Spread(se) => {
                            let val = self.eval_expr(se, env)?;
                            if let JsVal::Object(ref src) = val {
                                for (k, v) in src.borrow().iter() {
                                    obj_set(&obj, k.clone(), v.clone());
                                }
                            }
                        }
                    }
                }
                Ok(JsVal::Object(obj))
            }
            Expr::Function { name, params, body } => Ok(JsVal::Function(Rc::new(JsFunc {
                name: name.clone(),
                params: params.clone(),
                body: body.clone(),
                closure: Rc::clone(env),
            }))),
            Expr::Unary { op, arg } => match op {
                UnaryOp::Typeof => {
                    if let Expr::Ident(name) = arg.as_ref() {
                        if DENIED_GLOBALS.contains(&name.as_str()) {
                            return Err(PortableEvalError::CapabilityDenied(name.clone()));
                        }
                        let ty = env_get(env, name)
                            .map(|v| v.typeof_str())
                            .unwrap_or("undefined");
                        return Ok(JsVal::Str(ty.to_string()));
                    }
                    let v = self.eval_expr(arg, env)?;
                    Ok(JsVal::Str(v.typeof_str().to_string()))
                }
                UnaryOp::Not => Ok(JsVal::Bool(!self.eval_expr(arg, env)?.is_truthy())),
                UnaryOp::Neg => Ok(JsVal::Number(-self.eval_expr(arg, env)?.to_number())),
                UnaryOp::Pos => Ok(JsVal::Number(self.eval_expr(arg, env)?.to_number())),
            },
            Expr::Update {
                target,
                increment,
                prefix,
            } => {
                let current = self.eval_expr(target, env)?.to_number();
                let next = if *increment {
                    current + 1.0
                } else {
                    current - 1.0
                };
                self.assign_target(target, JsVal::Number(next), env)?;
                Ok(JsVal::Number(if *prefix { next } else { current }))
            }
            Expr::Binary { op, left, right } => self.eval_binary(*op, left, right, env),
            Expr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                if self.eval_expr(cond, env)?.is_truthy() {
                    self.eval_expr(then_expr, env)
                } else {
                    self.eval_expr(else_expr, env)
                }
            }
            Expr::Assign { op, target, value } => {
                let rhs = self.eval_expr(value, env)?;
                let final_val = match op {
                    AssignOp::Assign => rhs,
                    AssignOp::AddAssign => {
                        let cur = self.eval_expr(target, env)?;
                        js_add(&cur, &rhs)
                    }
                    AssignOp::SubAssign => {
                        let cur = self.eval_expr(target, env)?;
                        JsVal::Number(cur.to_number() - rhs.to_number())
                    }
                    AssignOp::MulAssign => {
                        let cur = self.eval_expr(target, env)?;
                        JsVal::Number(cur.to_number() * rhs.to_number())
                    }
                    AssignOp::DivAssign => {
                        let cur = self.eval_expr(target, env)?;
                        JsVal::Number(cur.to_number() / rhs.to_number())
                    }
                };
                self.assign_target(target, final_val.clone(), env)?;
                Ok(final_val)
            }
            Expr::Member {
                object,
                property,
                optional,
            } => {
                let obj = self.eval_expr(object, env)?;
                if *optional && obj.is_nullish() {
                    return Ok(JsVal::Undefined);
                }
                self.get_property(&obj, property)
            }
            Expr::Index {
                object,
                index,
                optional,
            } => {
                let obj = self.eval_expr(object, env)?;
                if *optional && obj.is_nullish() {
                    return Ok(JsVal::Undefined);
                }
                let idx = self.eval_expr(index, env)?;
                self.get_index(&obj, &idx)
            }
            Expr::Call {
                callee,
                args,
                optional,
            } => self.eval_call(callee, args, *optional, env),
            Expr::New { callee, args } => {
                let ctor = self.eval_expr(callee, env)?;
                let eval_args = self.eval_arg_list(args, env)?;
                match ctor {
                    JsVal::Builtin(BuiltinId::MapCtor) => {
                        let mut entries = Vec::new();
                        if let Some(first) = eval_args.first() {
                            for pair in self.collect_iterable(first)? {
                                if let JsVal::Array(ref arr) = pair {
                                    let b = arr.borrow();
                                    let k = b.first().cloned().unwrap_or(JsVal::Undefined);
                                    let v = b.get(1).cloned().unwrap_or(JsVal::Undefined);
                                    map_set_entry(&mut entries, k, v);
                                }
                            }
                        }
                        Ok(JsVal::Map(Rc::new(RefCell::new(entries))))
                    }
                    JsVal::Builtin(BuiltinId::SetCtor) => {
                        let mut items = Vec::new();
                        if let Some(first) = eval_args.first() {
                            for item in self.collect_iterable(first)? {
                                if !items.iter().any(|x| x.strict_eq(&item)) {
                                    items.push(item);
                                }
                            }
                        }
                        Ok(JsVal::Set(Rc::new(RefCell::new(items))))
                    }
                    JsVal::Builtin(BuiltinId::ErrorCtor) => {
                        let msg = eval_args
                            .first()
                            .map(JsVal::to_js_string)
                            .unwrap_or_default();
                        Ok(JsVal::Object(Rc::new(RefCell::new(vec![(
                            "message".to_string(),
                            JsVal::Str(msg),
                        )]))))
                    }
                    _ => Err(PortableEvalError::RuntimeError(
                        "constructor is not supported in portable evaluator".to_string(),
                    )),
                }
            }
        }
    }

    fn eval_binary(
        &mut self,
        op: BinOp,
        left: &Expr,
        right: &Expr,
        env: &Env,
    ) -> Result<JsVal, PortableEvalError> {
        // Short-circuiting operators
        match op {
            BinOp::And => {
                let l = self.eval_expr(left, env)?;
                return if !l.is_truthy() {
                    Ok(l)
                } else {
                    self.eval_expr(right, env)
                };
            }
            BinOp::Or => {
                let l = self.eval_expr(left, env)?;
                return if l.is_truthy() {
                    Ok(l)
                } else {
                    self.eval_expr(right, env)
                };
            }
            BinOp::Nullish => {
                let l = self.eval_expr(left, env)?;
                return if !l.is_nullish() {
                    Ok(l)
                } else {
                    self.eval_expr(right, env)
                };
            }
            _ => {}
        }

        let l = self.eval_expr(left, env)?;
        let r = self.eval_expr(right, env)?;
        Ok(match op {
            BinOp::Add => js_add(&l, &r),
            BinOp::Sub => JsVal::Number(l.to_number() - r.to_number()),
            BinOp::Mul => JsVal::Number(l.to_number() * r.to_number()),
            BinOp::Div => JsVal::Number(l.to_number() / r.to_number()),
            BinOp::Rem => JsVal::Number(l.to_number() % r.to_number()),
            BinOp::StrictEq => JsVal::Bool(l.strict_eq(&r)),
            BinOp::StrictNe => JsVal::Bool(!l.strict_eq(&r)),
            BinOp::Eq => JsVal::Bool(l.loose_eq(&r)),
            BinOp::Ne => JsVal::Bool(!l.loose_eq(&r)),
            BinOp::Lt => JsVal::Bool(js_cmp_lt(&l, &r)),
            BinOp::Le => JsVal::Bool(js_cmp_le(&l, &r)),
            BinOp::Gt => JsVal::Bool(js_cmp_lt(&r, &l)),
            BinOp::Ge => JsVal::Bool(js_cmp_le(&r, &l)),
            BinOp::In => {
                let key = l.to_js_string();
                let found = match &r {
                    JsVal::Object(obj) => obj.borrow().iter().any(|(k, _)| *k == key),
                    JsVal::Array(arr) => key
                        .parse::<usize>()
                        .ok()
                        .is_some_and(|i| i < arr.borrow().len()),
                    _ => false,
                };
                JsVal::Bool(found)
            }
            BinOp::And | BinOp::Or | BinOp::Nullish => unreachable!(),
        })
    }

    fn assign_target(
        &mut self,
        target: &Expr,
        value: JsVal,
        env: &Env,
    ) -> Result<(), PortableEvalError> {
        match target {
            Expr::Ident(name) => {
                if !env_set(env, name, value.clone()) {
                    env_define(&self.global, name.clone(), value);
                }
                Ok(())
            }
            Expr::Member {
                object, property, ..
            } => {
                let obj = self.eval_expr(object, env)?;
                if let JsVal::Object(ref o) = obj {
                    obj_set(o, property.clone(), value);
                    Ok(())
                } else {
                    Err(PortableEvalError::RuntimeError(format!(
                        "cannot set property `{property}` on `{}`",
                        obj.typeof_str()
                    )))
                }
            }
            Expr::Index { object, index, .. } => {
                let obj = self.eval_expr(object, env)?;
                let idx = self.eval_expr(index, env)?;
                match obj {
                    JsVal::Object(ref o) => {
                        obj_set(o, idx.to_js_string(), value);
                        Ok(())
                    }
                    JsVal::Array(ref a) => {
                        let i = idx.to_number();
                        if i >= 0.0 && i.fract() == 0.0 {
                            let ix = i as usize;
                            let mut guard = a.borrow_mut();
                            if ix >= guard.len() {
                                guard.resize(ix + 1, JsVal::Undefined);
                            }
                            guard[ix] = value;
                            Ok(())
                        } else {
                            Err(PortableEvalError::RuntimeError(
                                "invalid array index assignment".to_string(),
                            ))
                        }
                    }
                    _ => Err(PortableEvalError::RuntimeError(
                        "cannot assign index on non-object".to_string(),
                    )),
                }
            }
            _ => Err(PortableEvalError::RuntimeError(
                "invalid assignment target".to_string(),
            )),
        }
    }

    fn get_property(&self, obj: &JsVal, prop: &str) -> Result<JsVal, PortableEvalError> {
        match obj {
            JsVal::Undefined | JsVal::Null => Err(PortableEvalError::RuntimeError(format!(
                "cannot read property `{prop}` of null/undefined"
            ))),
            JsVal::Object(o) => Ok(obj_get(o, prop)),
            JsVal::Array(a) => match prop {
                "length" => Ok(JsVal::Number(a.borrow().len() as f64)),
                _ => Ok(JsVal::Undefined),
            },
            JsVal::Str(s) => match prop {
                "length" => Ok(JsVal::Number(s.encode_utf16().count() as f64)),
                _ => Ok(JsVal::Undefined),
            },
            JsVal::Map(m) => match prop {
                "size" => Ok(JsVal::Number(m.borrow().len() as f64)),
                _ => Ok(JsVal::Undefined),
            },
            JsVal::Set(s) => match prop {
                "size" => Ok(JsVal::Number(s.borrow().len() as f64)),
                _ => Ok(JsVal::Undefined),
            },
            JsVal::Builtin(BuiltinId::ArrayGlobal) => match prop {
                "isArray" => Ok(JsVal::Builtin(BuiltinId::ArrayIsArray)),
                "from" => Ok(JsVal::Builtin(BuiltinId::ArrayFrom)),
                _ => Ok(JsVal::Undefined),
            },
            JsVal::Builtin(BuiltinId::ObjectGlobal) => match prop {
                "keys" => Ok(JsVal::Builtin(BuiltinId::ObjectKeys)),
                "values" => Ok(JsVal::Builtin(BuiltinId::ObjectValues)),
                "entries" => Ok(JsVal::Builtin(BuiltinId::ObjectEntries)),
                "fromEntries" => Ok(JsVal::Builtin(BuiltinId::ObjectFromEntries)),
                "assign" => Ok(JsVal::Builtin(BuiltinId::ObjectAssign)),
                _ => Ok(JsVal::Undefined),
            },
            JsVal::Builtin(BuiltinId::MathGlobal) => match prop {
                "min" => Ok(JsVal::Builtin(BuiltinId::MathMin)),
                "max" => Ok(JsVal::Builtin(BuiltinId::MathMax)),
                "floor" => Ok(JsVal::Builtin(BuiltinId::MathFloor)),
                "ceil" => Ok(JsVal::Builtin(BuiltinId::MathCeil)),
                "round" => Ok(JsVal::Builtin(BuiltinId::MathRound)),
                "abs" => Ok(JsVal::Builtin(BuiltinId::MathAbs)),
                _ => Ok(JsVal::Undefined),
            },
            JsVal::Builtin(BuiltinId::JsonGlobal) => match prop {
                "stringify" => Ok(JsVal::Builtin(BuiltinId::JsonStringify)),
                "parse" => Ok(JsVal::Builtin(BuiltinId::JsonParse)),
                _ => Ok(JsVal::Undefined),
            },
            JsVal::Builtin(BuiltinId::NumberFn) => match prop {
                "isNaN" => Ok(JsVal::Builtin(BuiltinId::NumberIsNaN)),
                "isFinite" => Ok(JsVal::Builtin(BuiltinId::NumberIsFinite)),
                "isInteger" => Ok(JsVal::Builtin(BuiltinId::NumberIsInteger)),
                _ => Ok(JsVal::Undefined),
            },
            _ => Ok(JsVal::Undefined),
        }
    }

    fn get_index(&self, obj: &JsVal, idx: &JsVal) -> Result<JsVal, PortableEvalError> {
        match obj {
            JsVal::Array(a) => {
                if let JsVal::Str(s) = idx
                    && s == "length"
                {
                    return Ok(JsVal::Number(a.borrow().len() as f64));
                }
                let n = idx.to_number();
                if n >= 0.0 && n.fract() == 0.0 {
                    Ok(a.borrow()
                        .get(n as usize)
                        .cloned()
                        .unwrap_or(JsVal::Undefined))
                } else {
                    Ok(JsVal::Undefined)
                }
            }
            JsVal::Str(s) => {
                let n = idx.to_number();
                if n >= 0.0 && n.fract() == 0.0 {
                    Ok(s.chars()
                        .nth(n as usize)
                        .map(|c| JsVal::Str(c.to_string()))
                        .unwrap_or(JsVal::Undefined))
                } else {
                    Ok(JsVal::Undefined)
                }
            }
            JsVal::Object(o) => Ok(obj_get(o, &idx.to_js_string())),
            JsVal::Undefined | JsVal::Null => Err(PortableEvalError::RuntimeError(
                "cannot index null/undefined".to_string(),
            )),
            _ => Ok(JsVal::Undefined),
        }
    }

    fn eval_arg_list(
        &mut self,
        args: &[ArrayElem],
        env: &Env,
    ) -> Result<Vec<JsVal>, PortableEvalError> {
        let mut out = Vec::with_capacity(args.len());
        for arg in args {
            match arg {
                ArrayElem::Expr(e) => out.push(self.eval_expr(e, env)?),
                ArrayElem::Spread(e) => {
                    let v = self.eval_expr(e, env)?;
                    out.extend(self.collect_iterable(&v)?);
                }
            }
        }
        Ok(out)
    }

    fn eval_call(
        &mut self,
        callee: &Expr,
        args: &[ArrayElem],
        optional: bool,
        env: &Env,
    ) -> Result<JsVal, PortableEvalError> {
        if let Expr::Member {
            object,
            property,
            optional: mem_opt,
        } = callee
        {
            let recv = self.eval_expr(object, env)?;
            if (*mem_opt || optional) && recv.is_nullish() {
                return Ok(JsVal::Undefined);
            }
            let eval_args = self.eval_arg_list(args, env)?;
            return self.call_method(&recv, property, &eval_args);
        }

        let func = self.eval_expr(callee, env)?;
        if optional && func.is_nullish() {
            return Ok(JsVal::Undefined);
        }
        let eval_args = self.eval_arg_list(args, env)?;
        self.call_value(&func, JsVal::Undefined, &eval_args)
    }

    fn call_value(
        &mut self,
        func: &JsVal,
        this_val: JsVal,
        args: &[JsVal],
    ) -> Result<JsVal, PortableEvalError> {
        self.tick()?;
        match func {
            JsVal::Function(f) => {
                if self.depth >= self.limits.max_depth {
                    return Err(PortableEvalError::CallDepthExceeded {
                        limit: self.limits.max_depth,
                    });
                }
                self.depth += 1;
                let call_env = env_new(Some(Rc::clone(&f.closure)));
                env_define(&call_env, "this".into(), this_val);
                if let Some(ref name) = f.name {
                    env_define(&call_env, name.clone(), JsVal::Function(Rc::clone(f)));
                }
                for (ix, param) in f.params.iter().enumerate() {
                    if param.is_rest {
                        let rest = if ix < args.len() {
                            args[ix..].to_vec()
                        } else {
                            Vec::new()
                        };
                        self.bind_pattern(
                            &param.pattern,
                            JsVal::Array(Rc::new(RefCell::new(rest))),
                            &call_env,
                        )?;
                        break;
                    }
                    let mut val = args.get(ix).cloned().unwrap_or(JsVal::Undefined);
                    if matches!(val, JsVal::Undefined)
                        && let Some(ref def) = param.default
                    {
                        val = self.eval_expr(def, &call_env)?;
                    }
                    self.bind_pattern(&param.pattern, val, &call_env)?;
                }

                let res = match &f.body {
                    FuncBody::Expr(expr) => self.eval_expr(expr, &call_env),
                    FuncBody::Block(stmts) => match self.exec_block(stmts, &call_env)? {
                        Flow::Return(v) => Ok(v),
                        Flow::Normal(_) | Flow::Break | Flow::Continue => Ok(JsVal::Undefined),
                        Flow::Throw(v) => Err(PortableEvalError::RuntimeError(v.to_js_string())),
                    },
                };
                self.depth -= 1;
                res
            }
            JsVal::Builtin(id) => self.call_builtin(*id, args),
            _ => Err(PortableEvalError::RuntimeError(format!(
                "value of type `{}` is not callable",
                func.typeof_str()
            ))),
        }
    }

    fn call_builtin(&self, id: BuiltinId, args: &[JsVal]) -> Result<JsVal, PortableEvalError> {
        match id {
            BuiltinId::ArrayIsArray => {
                Ok(JsVal::Bool(matches!(args.first(), Some(JsVal::Array(_)))))
            }
            BuiltinId::ArrayFrom => {
                let first = args.first().cloned().unwrap_or(JsVal::Undefined);
                let items = self.collect_iterable(&first)?;
                Ok(JsVal::Array(Rc::new(RefCell::new(items))))
            }
            BuiltinId::ObjectKeys => {
                let keys = match args.first() {
                    Some(JsVal::Object(o)) => o
                        .borrow()
                        .iter()
                        .map(|(k, _)| JsVal::Str(k.clone()))
                        .collect(),
                    Some(JsVal::Array(a)) => (0..a.borrow().len())
                        .map(|i| JsVal::Str(i.to_string()))
                        .collect(),
                    _ => Vec::new(),
                };
                Ok(JsVal::Array(Rc::new(RefCell::new(keys))))
            }
            BuiltinId::ObjectValues => {
                let vals = match args.first() {
                    Some(JsVal::Object(o)) => o.borrow().iter().map(|(_, v)| v.clone()).collect(),
                    Some(JsVal::Array(a)) => a.borrow().clone(),
                    _ => Vec::new(),
                };
                Ok(JsVal::Array(Rc::new(RefCell::new(vals))))
            }
            BuiltinId::ObjectEntries => {
                let entries = match args.first() {
                    Some(JsVal::Object(o)) => o
                        .borrow()
                        .iter()
                        .map(|(k, v)| {
                            JsVal::Array(Rc::new(RefCell::new(vec![
                                JsVal::Str(k.clone()),
                                v.clone(),
                            ])))
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                Ok(JsVal::Array(Rc::new(RefCell::new(entries))))
            }
            BuiltinId::ObjectFromEntries => {
                let obj = Rc::new(RefCell::new(Vec::new()));
                if let Some(first) = args.first() {
                    for pair in self.collect_iterable(first)? {
                        if let JsVal::Array(ref arr) = pair {
                            let b = arr.borrow();
                            let k = b.first().map(JsVal::to_js_string).unwrap_or_default();
                            let v = b.get(1).cloned().unwrap_or(JsVal::Undefined);
                            obj_set(&obj, k, v);
                        }
                    }
                }
                Ok(JsVal::Object(obj))
            }
            BuiltinId::ObjectAssign => {
                let target = args
                    .first()
                    .cloned()
                    .unwrap_or_else(|| JsVal::Object(Rc::new(RefCell::new(Vec::new()))));
                if let JsVal::Object(ref dst) = target {
                    for src in args.iter().skip(1) {
                        if let JsVal::Object(ref s) = src {
                            for (k, v) in s.borrow().iter() {
                                obj_set(dst, k.clone(), v.clone());
                            }
                        }
                    }
                }
                Ok(target)
            }
            BuiltinId::MathMin => {
                if args.is_empty() {
                    return Ok(JsVal::Number(f64::INFINITY));
                }
                let mut m = f64::INFINITY;
                for a in args {
                    let n = a.to_number();
                    if n.is_nan() {
                        return Ok(JsVal::Number(f64::NAN));
                    }
                    if n < m {
                        m = n;
                    }
                }
                Ok(JsVal::Number(m))
            }
            BuiltinId::MathMax => {
                if args.is_empty() {
                    return Ok(JsVal::Number(f64::NEG_INFINITY));
                }
                let mut m = f64::NEG_INFINITY;
                for a in args {
                    let n = a.to_number();
                    if n.is_nan() {
                        return Ok(JsVal::Number(f64::NAN));
                    }
                    if n > m {
                        m = n;
                    }
                }
                Ok(JsVal::Number(m))
            }
            BuiltinId::MathFloor => Ok(JsVal::Number(
                args.first().map_or(f64::NAN, JsVal::to_number).floor(),
            )),
            BuiltinId::MathCeil => Ok(JsVal::Number(
                args.first().map_or(f64::NAN, JsVal::to_number).ceil(),
            )),
            BuiltinId::MathRound => Ok(JsVal::Number(
                args.first().map_or(f64::NAN, JsVal::to_number).round(),
            )),
            BuiltinId::MathAbs => Ok(JsVal::Number(
                args.first().map_or(f64::NAN, JsVal::to_number).abs(),
            )),
            BuiltinId::JsonStringify => {
                let v = args.first().map(JsVal::to_json).unwrap_or(Value::Null);
                let s = serde_json::to_string(&v)
                    .map_err(|e| PortableEvalError::RuntimeError(e.to_string()))?;
                Ok(JsVal::Str(s))
            }
            BuiltinId::JsonParse => {
                let s = args.first().map(JsVal::to_js_string).unwrap_or_default();
                let v: Value = serde_json::from_str(&s)
                    .map_err(|e| PortableEvalError::RuntimeError(e.to_string()))?;
                Ok(JsVal::from_json(&v))
            }
            BuiltinId::NumberFn => Ok(JsVal::Number(args.first().map_or(0.0, JsVal::to_number))),
            BuiltinId::StringFn => Ok(JsVal::Str(
                args.first().map_or_else(String::new, JsVal::to_js_string),
            )),
            BuiltinId::BooleanFn => Ok(JsVal::Bool(args.first().is_some_and(JsVal::is_truthy))),
            BuiltinId::ParseIntFn => {
                let s = args.first().map(JsVal::to_js_string).unwrap_or_default();
                let radix = args
                    .get(1)
                    .map(|v| v.to_number() as u32)
                    .filter(|&r| (2..=36).contains(&r))
                    .unwrap_or(10);
                let trimmed = s.trim();
                let digits: String = trimmed
                    .chars()
                    .enumerate()
                    .take_while(|(ix, c)| {
                        (*ix == 0 && (*c == '-' || *c == '+')) || c.is_digit(radix)
                    })
                    .map(|(_, c)| c)
                    .collect();
                let n = i64::from_str_radix(&digits, radix)
                    .map(|v| v as f64)
                    .unwrap_or(f64::NAN);
                Ok(JsVal::Number(n))
            }
            BuiltinId::ParseFloatFn => {
                let s = args.first().map(JsVal::to_js_string).unwrap_or_default();
                Ok(JsVal::Number(s.trim().parse::<f64>().unwrap_or(f64::NAN)))
            }
            BuiltinId::NumberIsNaN => Ok(JsVal::Bool(
                matches!(args.first(), Some(JsVal::Number(n)) if n.is_nan()),
            )),
            BuiltinId::NumberIsFinite => Ok(JsVal::Bool(
                matches!(args.first(), Some(JsVal::Number(n)) if n.is_finite()),
            )),
            BuiltinId::NumberIsInteger => Ok(JsVal::Bool(
                matches!(args.first(), Some(JsVal::Number(n)) if n.is_finite() && n.fract() == 0.0),
            )),
            _ => Err(PortableEvalError::RuntimeError(
                "builtin object is not directly callable".to_string(),
            )),
        }
    }

    fn call_method(
        &mut self,
        recv: &JsVal,
        method: &str,
        args: &[JsVal],
    ) -> Result<JsVal, PortableEvalError> {
        self.tick()?;
        // Builtin namespace static calls (e.g. `Array.isArray(...)`, `Object.keys(...)`)
        if let JsVal::Builtin(_) = recv {
            let prop = self.get_property(recv, method)?;
            return self.call_value(&prop, recv.clone(), args);
        }

        // Object property method calls (e.g. `obj.fn(...)`)
        if let JsVal::Object(ref o) = recv {
            let prop = obj_get(o, method);
            if matches!(prop, JsVal::Function(_) | JsVal::Builtin(_)) {
                return self.call_value(&prop, recv.clone(), args);
            }
            if method == "hasOwnProperty" {
                let key = args.first().map(JsVal::to_js_string).unwrap_or_default();
                return Ok(JsVal::Bool(o.borrow().iter().any(|(k, _)| *k == key)));
            }
        }

        match recv {
            JsVal::Str(s) => self.call_string_method(s, method, args),
            JsVal::Array(arr) => self.call_array_method(arr, method, args),
            JsVal::Map(map) => self.call_map_method(map, method, args),
            JsVal::Set(set) => self.call_set_method(set, method, args),
            JsVal::Number(n) => match method {
                "toString" => Ok(JsVal::Str(format_js_number(*n))),
                "toFixed" => {
                    let digits = args
                        .first()
                        .map_or(0, |v| v.to_number().clamp(0.0, 20.0) as usize);
                    Ok(JsVal::Str(format!("{n:.digits$}")))
                }
                _ => Err(PortableEvalError::RuntimeError(format!(
                    "unknown Number method `{method}`"
                ))),
            },
            JsVal::Regex { pattern, flags } => match method {
                "test" => {
                    let input = args.first().map(JsVal::to_js_string).unwrap_or_default();
                    Ok(JsVal::Bool(simple_regex_matches(pattern, flags, &input)))
                }
                _ => Err(PortableEvalError::RuntimeError(format!(
                    "unknown RegExp method `{method}`"
                ))),
            },
            _ => Err(PortableEvalError::RuntimeError(format!(
                "cannot call method `{method}` on `{}`",
                recv.typeof_str()
            ))),
        }
    }

    fn call_string_method(
        &self,
        s: &str,
        method: &str,
        args: &[JsVal],
    ) -> Result<JsVal, PortableEvalError> {
        match method {
            "split" => {
                let sep = args.first();
                let parts: Vec<JsVal> = match sep {
                    None | Some(JsVal::Undefined) => vec![JsVal::Str(s.to_string())],
                    Some(JsVal::Str(sep_str)) => {
                        if sep_str.is_empty() {
                            s.chars().map(|c| JsVal::Str(c.to_string())).collect()
                        } else {
                            s.split(sep_str.as_str())
                                .map(|p| JsVal::Str(p.to_string()))
                                .collect()
                        }
                    }
                    Some(JsVal::Regex { pattern, .. }) => {
                        let sep_lit = unescape_simple_regex(pattern);
                        s.split(&sep_lit)
                            .map(|p| JsVal::Str(p.to_string()))
                            .collect()
                    }
                    Some(other) => {
                        let sep_str = other.to_js_string();
                        s.split(&sep_str)
                            .map(|p| JsVal::Str(p.to_string()))
                            .collect()
                    }
                };
                Ok(JsVal::Array(Rc::new(RefCell::new(parts))))
            }
            "slice" => {
                let chars: Vec<char> = s.chars().collect();
                let len = chars.len() as isize;
                let start = normalize_slice_index(args.first(), len, 0);
                let end = normalize_slice_index(args.get(1), len, len);
                let out: String = if start < end {
                    chars[start as usize..end as usize].iter().collect()
                } else {
                    String::new()
                };
                Ok(JsVal::Str(out))
            }
            "substring" => {
                let chars: Vec<char> = s.chars().collect();
                let len = chars.len();
                let a = args
                    .first()
                    .map_or(0, |v| (v.to_number().max(0.0) as usize).min(len));
                let b = args
                    .get(1)
                    .map_or(len, |v| (v.to_number().max(0.0) as usize).min(len));
                let (start, end) = if a <= b { (a, b) } else { (b, a) };
                Ok(JsVal::Str(chars[start..end].iter().collect()))
            }
            "indexOf" => {
                let needle = args.first().map(JsVal::to_js_string).unwrap_or_default();
                let from = args
                    .get(1)
                    .map_or(0usize, |v| v.to_number().max(0.0) as usize);
                let chars: Vec<char> = s.chars().collect();
                if from > chars.len() {
                    return Ok(JsVal::Number(-1.0));
                }
                let byte_offset: usize = chars[..from].iter().map(|c| c.len_utf8()).sum();
                let found = s[byte_offset..]
                    .find(&needle)
                    .map(|b| s[..byte_offset + b].chars().count() as f64)
                    .unwrap_or(-1.0);
                Ok(JsVal::Number(found))
            }
            "lastIndexOf" => {
                let needle = args.first().map(JsVal::to_js_string).unwrap_or_default();
                let found = s
                    .rfind(&needle)
                    .map(|b| s[..b].chars().count() as f64)
                    .unwrap_or(-1.0);
                Ok(JsVal::Number(found))
            }
            "includes" => {
                let needle = args.first().map(JsVal::to_js_string).unwrap_or_default();
                Ok(JsVal::Bool(s.contains(&needle)))
            }
            "startsWith" => {
                let prefix = args.first().map(JsVal::to_js_string).unwrap_or_default();
                Ok(JsVal::Bool(s.starts_with(&prefix)))
            }
            "endsWith" => {
                let suffix = args.first().map(JsVal::to_js_string).unwrap_or_default();
                Ok(JsVal::Bool(s.ends_with(&suffix)))
            }
            "trim" => Ok(JsVal::Str(s.trim().to_string())),
            "trimStart" => Ok(JsVal::Str(s.trim_start().to_string())),
            "trimEnd" => Ok(JsVal::Str(s.trim_end().to_string())),
            "toLowerCase" => Ok(JsVal::Str(s.to_lowercase())),
            "toUpperCase" => Ok(JsVal::Str(s.to_uppercase())),
            "replace" => {
                let repl = args.get(1).map(JsVal::to_js_string).unwrap_or_default();
                let out = match args.first() {
                    Some(JsVal::Regex { pattern, flags }) => {
                        simple_regex_replace(s, pattern, flags, &repl)
                    }
                    Some(other) => {
                        let pat = other.to_js_string();
                        s.replacen(&pat, &repl, 1)
                    }
                    None => s.to_string(),
                };
                Ok(JsVal::Str(out))
            }
            "replaceAll" => {
                let pat = args.first().map(JsVal::to_js_string).unwrap_or_default();
                let repl = args.get(1).map(JsVal::to_js_string).unwrap_or_default();
                Ok(JsVal::Str(s.replace(&pat, &repl)))
            }
            "charAt" => {
                let ix = args
                    .first()
                    .map_or(0usize, |v| v.to_number().max(0.0) as usize);
                Ok(JsVal::Str(
                    s.chars().nth(ix).map(|c| c.to_string()).unwrap_or_default(),
                ))
            }
            "localeCompare" => {
                let other = args.first().map(JsVal::to_js_string).unwrap_or_default();
                let ord = match s.cmp(&other) {
                    std::cmp::Ordering::Less => -1.0,
                    std::cmp::Ordering::Equal => 0.0,
                    std::cmp::Ordering::Greater => 1.0,
                };
                Ok(JsVal::Number(ord))
            }
            "toString" => Ok(JsVal::Str(s.to_string())),
            _ => Err(PortableEvalError::RuntimeError(format!(
                "unknown String method `{method}`"
            ))),
        }
    }

    fn call_array_method(
        &mut self,
        arr: &Rc<RefCell<Vec<JsVal>>>,
        method: &str,
        args: &[JsVal],
    ) -> Result<JsVal, PortableEvalError> {
        match method {
            "push" => {
                let mut guard = arr.borrow_mut();
                for a in args {
                    guard.push(a.clone());
                }
                Ok(JsVal::Number(guard.len() as f64))
            }
            "pop" => Ok(arr.borrow_mut().pop().unwrap_or(JsVal::Undefined)),
            "shift" => {
                let mut guard = arr.borrow_mut();
                if guard.is_empty() {
                    Ok(JsVal::Undefined)
                } else {
                    Ok(guard.remove(0))
                }
            }
            "slice" => {
                let guard = arr.borrow();
                let len = guard.len() as isize;
                let start = normalize_slice_index(args.first(), len, 0);
                let end = normalize_slice_index(args.get(1), len, len);
                let out = if start < end {
                    guard[start as usize..end as usize].to_vec()
                } else {
                    Vec::new()
                };
                Ok(JsVal::Array(Rc::new(RefCell::new(out))))
            }
            "concat" => {
                let mut out = arr.borrow().clone();
                for a in args {
                    if let JsVal::Array(other) = a {
                        out.extend(other.borrow().iter().cloned());
                    } else {
                        out.push(a.clone());
                    }
                }
                Ok(JsVal::Array(Rc::new(RefCell::new(out))))
            }
            "join" => {
                let sep = args
                    .first()
                    .filter(|v| !matches!(v, JsVal::Undefined))
                    .map_or_else(|| ",".to_string(), JsVal::to_js_string);
                let joined = arr
                    .borrow()
                    .iter()
                    .map(|v| {
                        if v.is_nullish() {
                            String::new()
                        } else {
                            v.to_js_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(&sep);
                Ok(JsVal::Str(joined))
            }
            "includes" => {
                let needle = args.first().cloned().unwrap_or(JsVal::Undefined);
                Ok(JsVal::Bool(
                    arr.borrow().iter().any(|x| x.strict_eq(&needle)),
                ))
            }
            "indexOf" => {
                let needle = args.first().cloned().unwrap_or(JsVal::Undefined);
                let ix = arr
                    .borrow()
                    .iter()
                    .position(|x| x.strict_eq(&needle))
                    .map(|i| i as f64)
                    .unwrap_or(-1.0);
                Ok(JsVal::Number(ix))
            }
            "map" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let items = arr.borrow().clone();
                let mut out = Vec::with_capacity(items.len());
                for (ix, item) in items.into_iter().enumerate() {
                    let res = self.call_value(
                        &cb,
                        JsVal::Undefined,
                        &[item, JsVal::Number(ix as f64), JsVal::Array(Rc::clone(arr))],
                    )?;
                    out.push(res);
                }
                Ok(JsVal::Array(Rc::new(RefCell::new(out))))
            }
            "filter" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let items = arr.borrow().clone();
                let mut out = Vec::new();
                for (ix, item) in items.into_iter().enumerate() {
                    let keep = self.call_value(
                        &cb,
                        JsVal::Undefined,
                        &[
                            item.clone(),
                            JsVal::Number(ix as f64),
                            JsVal::Array(Rc::clone(arr)),
                        ],
                    )?;
                    if keep.is_truthy() {
                        out.push(item);
                    }
                }
                Ok(JsVal::Array(Rc::new(RefCell::new(out))))
            }
            "find" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let items = arr.borrow().clone();
                for (ix, item) in items.into_iter().enumerate() {
                    let hit = self.call_value(
                        &cb,
                        JsVal::Undefined,
                        &[
                            item.clone(),
                            JsVal::Number(ix as f64),
                            JsVal::Array(Rc::clone(arr)),
                        ],
                    )?;
                    if hit.is_truthy() {
                        return Ok(item);
                    }
                }
                Ok(JsVal::Undefined)
            }
            "findIndex" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let items = arr.borrow().clone();
                for (ix, item) in items.into_iter().enumerate() {
                    let hit = self.call_value(
                        &cb,
                        JsVal::Undefined,
                        &[item, JsVal::Number(ix as f64), JsVal::Array(Rc::clone(arr))],
                    )?;
                    if hit.is_truthy() {
                        return Ok(JsVal::Number(ix as f64));
                    }
                }
                Ok(JsVal::Number(-1.0))
            }
            "some" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let items = arr.borrow().clone();
                for (ix, item) in items.into_iter().enumerate() {
                    let hit = self.call_value(
                        &cb,
                        JsVal::Undefined,
                        &[item, JsVal::Number(ix as f64), JsVal::Array(Rc::clone(arr))],
                    )?;
                    if hit.is_truthy() {
                        return Ok(JsVal::Bool(true));
                    }
                }
                Ok(JsVal::Bool(false))
            }
            "every" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let items = arr.borrow().clone();
                for (ix, item) in items.into_iter().enumerate() {
                    let hit = self.call_value(
                        &cb,
                        JsVal::Undefined,
                        &[item, JsVal::Number(ix as f64), JsVal::Array(Rc::clone(arr))],
                    )?;
                    if !hit.is_truthy() {
                        return Ok(JsVal::Bool(false));
                    }
                }
                Ok(JsVal::Bool(true))
            }
            "reduce" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let items = arr.borrow().clone();
                let (mut acc, start_ix) = if let Some(init) = args.get(1) {
                    (init.clone(), 0usize)
                } else if let Some(first) = items.first() {
                    (first.clone(), 1usize)
                } else {
                    return Err(PortableEvalError::RuntimeError(
                        "reduce of empty array with no initial value".to_string(),
                    ));
                };
                for (ix, item) in items.into_iter().enumerate().skip(start_ix) {
                    acc = self.call_value(
                        &cb,
                        JsVal::Undefined,
                        &[
                            acc,
                            item,
                            JsVal::Number(ix as f64),
                            JsVal::Array(Rc::clone(arr)),
                        ],
                    )?;
                }
                Ok(acc)
            }
            "forEach" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let items = arr.borrow().clone();
                for (ix, item) in items.into_iter().enumerate() {
                    let _ = self.call_value(
                        &cb,
                        JsVal::Undefined,
                        &[item, JsVal::Number(ix as f64), JsVal::Array(Rc::clone(arr))],
                    )?;
                }
                Ok(JsVal::Undefined)
            }
            "flat" => {
                let items = arr.borrow().clone();
                let mut out = Vec::new();
                for item in items {
                    if let JsVal::Array(inner) = item {
                        out.extend(inner.borrow().iter().cloned());
                    } else {
                        out.push(item);
                    }
                }
                Ok(JsVal::Array(Rc::new(RefCell::new(out))))
            }
            "reverse" => {
                arr.borrow_mut().reverse();
                Ok(JsVal::Array(Rc::clone(arr)))
            }
            "sort" => {
                let mut items = arr.borrow().clone();
                if let Some(cmp_fn) = args.first()
                    && !matches!(cmp_fn, JsVal::Undefined)
                {
                    // Deterministic insertion sort supporting fallible JS comparator callbacks.
                    for i in 1..items.len() {
                        let mut j = i;
                        while j > 0 {
                            let cmp_res = self
                                .call_value(
                                    cmp_fn,
                                    JsVal::Undefined,
                                    &[items[j - 1].clone(), items[j].clone()],
                                )?
                                .to_number();
                            if cmp_res > 0.0 {
                                items.swap(j - 1, j);
                                j -= 1;
                            } else {
                                break;
                            }
                        }
                    }
                } else {
                    items.sort_by_key(JsVal::to_js_string);
                }
                *arr.borrow_mut() = items;
                Ok(JsVal::Array(Rc::clone(arr)))
            }
            "at" => {
                let guard = arr.borrow();
                let len = guard.len() as isize;
                let raw = args.first().map_or(0isize, |v| v.to_number() as isize);
                let idx = if raw < 0 { len + raw } else { raw };
                if idx >= 0 && (idx as usize) < guard.len() {
                    Ok(guard[idx as usize].clone())
                } else {
                    Ok(JsVal::Undefined)
                }
            }
            _ => Err(PortableEvalError::RuntimeError(format!(
                "unknown Array method `{method}`"
            ))),
        }
    }

    fn call_map_method(
        &mut self,
        map: &Rc<RefCell<Vec<(JsVal, JsVal)>>>,
        method: &str,
        args: &[JsVal],
    ) -> Result<JsVal, PortableEvalError> {
        match method {
            "get" => {
                let key = args.first().cloned().unwrap_or(JsVal::Undefined);
                Ok(map
                    .borrow()
                    .iter()
                    .find(|(k, _)| k.strict_eq(&key))
                    .map(|(_, v)| v.clone())
                    .unwrap_or(JsVal::Undefined))
            }
            "set" => {
                let key = args.first().cloned().unwrap_or(JsVal::Undefined);
                let val = args.get(1).cloned().unwrap_or(JsVal::Undefined);
                map_set_entry(&mut map.borrow_mut(), key, val);
                Ok(JsVal::Map(Rc::clone(map)))
            }
            "has" => {
                let key = args.first().cloned().unwrap_or(JsVal::Undefined);
                Ok(JsVal::Bool(
                    map.borrow().iter().any(|(k, _)| k.strict_eq(&key)),
                ))
            }
            "delete" => {
                let key = args.first().cloned().unwrap_or(JsVal::Undefined);
                let mut guard = map.borrow_mut();
                let before = guard.len();
                guard.retain(|(k, _)| !k.strict_eq(&key));
                Ok(JsVal::Bool(guard.len() != before))
            }
            "keys" => {
                let keys: Vec<JsVal> = map.borrow().iter().map(|(k, _)| k.clone()).collect();
                Ok(JsVal::Array(Rc::new(RefCell::new(keys))))
            }
            "values" => {
                let vals: Vec<JsVal> = map.borrow().iter().map(|(_, v)| v.clone()).collect();
                Ok(JsVal::Array(Rc::new(RefCell::new(vals))))
            }
            "entries" => {
                let entries: Vec<JsVal> = map
                    .borrow()
                    .iter()
                    .map(|(k, v)| JsVal::Array(Rc::new(RefCell::new(vec![k.clone(), v.clone()]))))
                    .collect();
                Ok(JsVal::Array(Rc::new(RefCell::new(entries))))
            }
            "forEach" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let entries = map.borrow().clone();
                for (k, v) in entries {
                    let _ = self.call_value(&cb, JsVal::Undefined, &[v, k])?;
                }
                Ok(JsVal::Undefined)
            }
            _ => Err(PortableEvalError::RuntimeError(format!(
                "unknown Map method `{method}`"
            ))),
        }
    }

    fn call_set_method(
        &mut self,
        set: &Rc<RefCell<Vec<JsVal>>>,
        method: &str,
        args: &[JsVal],
    ) -> Result<JsVal, PortableEvalError> {
        match method {
            "add" => {
                let val = args.first().cloned().unwrap_or(JsVal::Undefined);
                let mut guard = set.borrow_mut();
                if !guard.iter().any(|x| x.strict_eq(&val)) {
                    guard.push(val);
                }
                Ok(JsVal::Set(Rc::clone(set)))
            }
            "has" => {
                let val = args.first().cloned().unwrap_or(JsVal::Undefined);
                Ok(JsVal::Bool(set.borrow().iter().any(|x| x.strict_eq(&val))))
            }
            "delete" => {
                let val = args.first().cloned().unwrap_or(JsVal::Undefined);
                let mut guard = set.borrow_mut();
                let before = guard.len();
                guard.retain(|x| !x.strict_eq(&val));
                Ok(JsVal::Bool(guard.len() != before))
            }
            "values" | "keys" => Ok(JsVal::Array(Rc::new(RefCell::new(set.borrow().clone())))),
            "forEach" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let items = set.borrow().clone();
                for item in items {
                    let _ = self.call_value(&cb, JsVal::Undefined, &[item.clone(), item])?;
                }
                Ok(JsVal::Undefined)
            }
            _ => Err(PortableEvalError::RuntimeError(format!(
                "unknown Set method `{method}`"
            ))),
        }
    }
}

fn map_set_entry(entries: &mut Vec<(JsVal, JsVal)>, key: JsVal, val: JsVal) {
    if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| k.strict_eq(&key)) {
        *slot = val;
    } else {
        entries.push((key, val));
    }
}

fn pattern_bound_names(pattern: &Pattern) -> Vec<String> {
    let mut names = Vec::new();
    match pattern {
        Pattern::Ident(n) => names.push(n.clone()),
        Pattern::Object(fields) => {
            for f in fields {
                names.extend(pattern_bound_names(&f.pattern));
            }
        }
        Pattern::Array(elems) => {
            for e in elems {
                match e {
                    ArrayPatElem::Elem { pattern, .. } => {
                        names.extend(pattern_bound_names(pattern));
                    }
                    ArrayPatElem::Rest(n) => names.push(n.clone()),
                    ArrayPatElem::Hole => {}
                }
            }
        }
    }
    names
}

fn js_add(l: &JsVal, r: &JsVal) -> JsVal {
    if matches!(l, JsVal::Str(_)) || matches!(r, JsVal::Str(_)) {
        JsVal::Str(format!("{}{}", l.to_js_string(), r.to_js_string()))
    } else {
        JsVal::Number(l.to_number() + r.to_number())
    }
}

fn js_cmp_lt(l: &JsVal, r: &JsVal) -> bool {
    match (l, r) {
        (JsVal::Str(a), JsVal::Str(b)) => a < b,
        _ => l.to_number() < r.to_number(),
    }
}

fn js_cmp_le(l: &JsVal, r: &JsVal) -> bool {
    match (l, r) {
        (JsVal::Str(a), JsVal::Str(b)) => a <= b,
        _ => l.to_number() <= r.to_number(),
    }
}

fn normalize_slice_index(arg: Option<&JsVal>, len: isize, default: isize) -> isize {
    let raw = match arg {
        None | Some(JsVal::Undefined) => default,
        Some(v) => v.to_number() as isize,
    };
    if raw < 0 {
        (len + raw).max(0)
    } else {
        raw.min(len)
    }
}

fn unescape_simple_regex(pattern: &str) -> String {
    let mut out = String::new();
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(next) = chars.next()
        {
            out.push(next);
            continue;
        }
        out.push(c);
    }
    out
}

fn simple_regex_matches(pattern: &str, flags: &str, input: &str) -> bool {
    let ignore_case = flags.contains('i');
    let hay = if ignore_case {
        input.to_lowercase()
    } else {
        input.to_string()
    };
    for branch in pattern.split('|') {
        let anchored_start = branch.starts_with('^');
        let anchored_end = branch.ends_with('$');
        let mut inner = branch;
        if anchored_start {
            inner = &inner[1..];
        }
        if anchored_end && !inner.is_empty() {
            inner = &inner[..inner.len() - 1];
        }
        let lit = unescape_simple_regex(inner);
        let needle = if ignore_case { lit.to_lowercase() } else { lit };
        let matched = match (anchored_start, anchored_end) {
            (true, true) => hay == needle,
            (true, false) => hay.starts_with(&needle),
            (false, true) => hay.ends_with(&needle),
            (false, false) => hay.contains(&needle),
        };
        if matched {
            return true;
        }
    }
    false
}

fn simple_regex_replace(input: &str, pattern: &str, flags: &str, repl: &str) -> String {
    let global = flags.contains('g');
    let anchored_start = pattern.starts_with('^');
    let anchored_end = pattern.ends_with('$');
    let mut inner = pattern;
    if anchored_start {
        inner = &inner[1..];
    }
    if anchored_end && !inner.is_empty() {
        inner = &inner[..inner.len() - 1];
    }
    let lit = unescape_simple_regex(inner);
    if lit.is_empty() {
        return input.to_string();
    }
    if anchored_start {
        if let Some(rest) = input.strip_prefix(&lit) {
            return format!("{repl}{rest}");
        }
        return input.to_string();
    }
    if anchored_end {
        if let Some(prefix) = input.strip_suffix(&lit) {
            return format!("{prefix}{repl}");
        }
        return input.to_string();
    }
    if global {
        input.replace(&lit, repl)
    } else {
        input.replacen(&lit, repl, 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_bundle(
        source: &str,
        export_fn: Option<&str>,
        schema: Vec<PortableSettingField>,
    ) -> PortableBundleSpec {
        let mut files = BTreeMap::new();
        files.insert("index.js".to_string(), source.to_string());
        PortableBundleSpec {
            artifact_digest: "sha256:test-bundle".to_string(),
            source_digest: "sha256:test-source".to_string(),
            module_id: "user.review.custom".to_string(),
            version: "1.0.0".to_string(),
            role_id: "theorem.code.review".to_string(),
            role_version: "1.0.0".to_string(),
            entry_point: "index.js".to_string(),
            export_function: export_fn.map(ToString::to_string),
            files,
            settings_schema: schema,
            requested_capabilities: vec!["scm.read".to_string()],
            declared_operations: vec![
                "showDiff".to_string(),
                "refresh".to_string(),
                "selectedFile".to_string(),
                "editFile".to_string(),
                "inspectHistorical".to_string(),
                "attach".to_string(),
            ],
        }
    }

    fn fixture_five_files() -> Vec<PortableReviewFile> {
        vec![
            PortableReviewFile::new("README.md"),
            PortableReviewFile::new("src/core.rs"),
            PortableReviewFile::new("src/two words.rs"),
            PortableReviewFile::new("résumé/δ.md"),
            PortableReviewFile::new("src/extra/hidden.rs"),
        ]
    }

    #[test]
    fn rule_1_top_level_directory_grouping_handles_nested_unicode_and_custom_root_label() {
        let js = r#"
export function groupChanges(files, settings) {
  const { otherLabel = "Other" } = settings || {};
  const buckets = new Map();
  for (const file of files) {
    const clean = file.path.replace(/^\.\//, "");
    const slash = clean.indexOf("/");
    const key = slash === -1 ? "__root__" : clean.slice(0, slash);
    const label = slash === -1 ? otherLabel : key;
    if (!buckets.has(key)) {
      buckets.set(key, { key, label, files: [] });
    }
    buckets.get(key).files.push(file);
  }
  return { groups: Array.from(buckets.values()) };
}
"#;
        let bundle = make_bundle(
            js,
            Some("groupChanges"),
            vec![PortableSettingField {
                name: "otherLabel".to_string(),
                label: "Root files label".to_string(),
                kind: "string".to_string(),
                default: Some(json!("Other")),
            }],
        );
        let files = fixture_five_files();

        // Default setting -> "Other"
        let out_default =
            evaluate_review_grouping_bundle(&bundle, &files, &json!({})).expect("eval default");
        let root_default = out_default
            .groups
            .iter()
            .find(|g| g.key == "__root__")
            .expect("root group");
        assert_eq!(root_default.label, "Other");
        assert_eq!(root_default.files.len(), 1);

        let src_group = out_default
            .groups
            .iter()
            .find(|g| g.key == "src")
            .expect("src group");
        assert_eq!(
            src_group.files.len(),
            3,
            "nested src/extra/hidden.rs must group under src"
        );
        assert!(src_group.files.iter().any(|f| f.path == "src/two words.rs"));
        assert!(
            src_group
                .files
                .iter()
                .any(|f| f.path == "src/extra/hidden.rs")
        );

        let resume_group = out_default
            .groups
            .iter()
            .find(|g| g.key == "résumé")
            .expect("unicode résumé group");
        assert_eq!(resume_group.files.len(), 1);
        assert_eq!(resume_group.files[0].path, "résumé/δ.md");

        // Custom user setting overrides default label
        let out_custom = evaluate_review_grouping_bundle(
            &bundle,
            &files,
            &json!({ "otherLabel": "Top-Level Docs" }),
        )
        .expect("eval custom");
        let root_custom = out_custom
            .groups
            .iter()
            .find(|g| g.key == "__root__")
            .expect("root custom");
        assert_eq!(root_custom.label, "Top-Level Docs");
    }

    #[test]
    fn rule_2_file_extension_grouping_executes_without_host_presets() {
        let js = r#"
export const groupByExt = (projection, settings) => {
  const files = Array.isArray(projection) ? projection : projection.files;
  const fallback = settings?.noExtLabel ?? "No Extension";
  const record = {};
  for (const f of files) {
    const base = f.path.split("/").slice(-1)[0];
    const dot = base.lastIndexOf(".");
    const ext = dot > 0 ? base.slice(dot + 1).toLowerCase() : fallback;
    if (!record[ext]) record[ext] = [];
    record[ext].push(f);
  }
  return record;
};
"#;
        let bundle = make_bundle(
            js,
            Some("groupByExt"),
            vec![PortableSettingField {
                name: "noExtLabel".to_string(),
                label: "Extensionless label".to_string(),
                kind: "string".to_string(),
                default: Some(json!("Plain")),
            }],
        );
        let out = evaluate_review_grouping_bundle(&bundle, &fixture_five_files(), &json!({}))
            .expect("eval ext");
        let rs = out.groups.iter().find(|g| g.key == "rs").expect("rs");
        let md = out.groups.iter().find(|g| g.key == "md").expect("md");
        assert_eq!(rs.files.len(), 3);
        assert_eq!(md.files.len(), 2);
    }

    #[test]
    fn rule_3_unseen_evaluator_predicate_and_renamed_control_work_post_freeze() {
        let js = r#"
export default function (files, settings) {
  const bucketTitle = settings.rootBucketTitle || "Shallow";
  const deepTitle = settings.deepBucketTitle || "Deep";
  const byDepth = files.reduce((acc, f) => {
    const depth = f.path.split("/").length - 1;
    const hasSpaceOrNonAscii = f.path.includes(" ") || f.path.startsWith("résumé");
    const key = hasSpaceOrNonAscii ? "special" : (depth === 0 ? "shallow" : `depth-${depth}`);
    const label = key === "shallow" ? bucketTitle : (depth >= 2 ? `${deepTitle} (${depth})` : key);
    if (!acc[key]) acc[key] = { key, label, files: [] };
    acc[key].files.push(f);
    return acc;
  }, {});
  return Object.values(byDepth).sort((a, b) => a.key.localeCompare(b.key));
}
"#;
        let bundle = make_bundle(
            js,
            None,
            vec![
                PortableSettingField {
                    name: "rootBucketTitle".to_string(),
                    label: "Root bucket title".to_string(),
                    kind: "string".to_string(),
                    default: Some(json!("Surface Files")),
                },
                PortableSettingField {
                    name: "deepBucketTitle".to_string(),
                    label: "Nested bucket prefix".to_string(),
                    kind: "string".to_string(),
                    default: Some(json!("Nested")),
                },
            ],
        );
        let out = evaluate_review_grouping_bundle(
            &bundle,
            &fixture_five_files(),
            &json!({ "rootBucketTitle": "Evaluator Root" }),
        )
        .expect("eval rule 3");
        assert_eq!(bundle.settings_schema[0].label, "Root bucket title");
        assert_eq!(
            out.groups
                .iter()
                .find(|g| g.key == "shallow")
                .expect("shallow")
                .label,
            "Evaluator Root"
        );
        assert_eq!(
            out.groups
                .iter()
                .find(|g| g.key == "special")
                .expect("special")
                .files
                .len(),
            2
        );
        assert_eq!(
            out.groups
                .iter()
                .find(|g| g.key == "depth-2")
                .expect("depth-2")
                .label,
            "Nested (2)"
        );
    }

    #[test]
    fn infinite_loop_is_rejected_by_step_budget() {
        let js = r#"
export function groupChanges(files) {
  while (true) {}
  return { groups: [] };
}
"#;
        let bundle = make_bundle(js, Some("groupChanges"), vec![]);
        let err = evaluate_review_grouping_bundle_with_limits(
            &bundle,
            &fixture_five_files(),
            &json!({}),
            EvalLimits {
                max_steps: 500,
                max_depth: 16,
            },
        )
        .expect_err("infinite loop must fail");
        assert!(matches!(
            err,
            PortableEvalError::StepBudgetExceeded { limit: 500 }
        ));
    }

    #[test]
    fn ambient_host_and_network_globals_are_explicitly_denied() {
        for forbidden in [
            "fetch('https://example.com')",
            "process.env",
            "require('fs')",
        ] {
            let js = format!(
                "export function groupChanges(files) {{ const x = {forbidden}; return {{ groups: [] }}; }}"
            );
            let bundle = make_bundle(&js, Some("groupChanges"), vec![]);
            let err = evaluate_review_grouping_bundle(&bundle, &fixture_five_files(), &json!({}))
                .expect_err("ambient host access must be denied");
            assert!(
                matches!(err, PortableEvalError::CapabilityDenied(_)),
                "expected CapabilityDenied for `{forbidden}`, got {err:?}"
            );
        }
    }
}
