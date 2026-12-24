//! Runs a portable `CustomizeArtifactBundle` review grouping function inside an
//! isolated QuickJS runtime (`rquickjs`).
//!
//! The guest receives only `(projection, settings)` as JSON and returns JSON.
//! No host functions or globals are registered, memory, stack and wall clock
//! are bounded, and every failure is a named [`PortableEvalError`]. Hosts run
//! the bundle's `compiled` CommonJS, never its authored source.
//!
//! [`evaluate_review_grouping_bundle`] blocks for up to [`EVAL_DEADLINE`], so
//! callers run it off the UI thread.

use rquickjs::{Context, Ctx, Function, Runtime, Value as JsValue, context::EvalOptions};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Guest heap limit, matching the web host.
pub const MEMORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;
/// Guest stack limit, matching the web host.
pub const STACK_LIMIT_BYTES: usize = 512 * 1024;
/// Wall-clock limit for one evaluation, matching the web host.
pub const EVAL_DEADLINE: Duration = Duration::from_millis(1500);
/// Most groups one bundle may return.
pub const MAX_GROUPS: usize = 500;
/// Longest group label, counted in UTF-16 units like JavaScript `length`.
pub const MAX_LABEL_UNITS: usize = 200;
/// Label of the host-owned final group holding every file the bundle left out.
pub const NOT_GROUPED_LABEL: &str = "Not grouped";

const DEFAULT_EXPORT_FUNCTION: &str = "groupChanges";

/// One choice of a setting that declares options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortableSettingOption {
    pub label: String,
    pub value: Value,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PortableSettingOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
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
    /// CommonJS the author compiled once, keyed by entry path.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub compiled: BTreeMap<String, String>,
    #[serde(default)]
    pub settings_schema: Vec<PortableSettingField>,
    #[serde(default)]
    pub requested_capabilities: Vec<String>,
    #[serde(default)]
    pub declared_operations: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectionStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectionLineKind {
    Context,
    Add,
    Del,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionLine {
    pub kind: ProjectionLineKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_line: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionHunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<ProjectionLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionFile {
    pub path: String,
    pub status: ProjectionStatus,
    pub additions: usize,
    pub deletions: usize,
    pub hunks: Vec<ProjectionHunk>,
}

/// The read-only view of one Review handed to a grouping function; the same
/// shape the web host builds in `review-bridge.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewProjection {
    pub project_id: String,
    pub workspace_id: String,
    pub repo_id: String,
    pub worktree_id: String,
    pub head_oid: String,
    pub source_kind: String,
    /// `null` when the changes carry no run attribution.
    pub attribution: Value,
    pub files: Vec<ProjectionFile>,
}

/// One validated group of projection paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableReviewGroup {
    /// Unique within one output: the bundle's `id`, else its label.
    pub key: String,
    pub label: String,
    pub paths: Vec<String>,
    /// True only for the host-owned "Not grouped" group.
    pub ungrouped: bool,
}

/// Validated result of one review grouping bundle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableGroupingOutput {
    pub groups: Vec<PortableReviewGroup>,
    pub effective_settings: BTreeMap<String, Value>,
}

/// Why a bundle produced no grouping. The host shows the original Review and
/// this message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PortableEvalError {
    #[error("bundle has no compiled output for entry `{0}`")]
    EntryPointMissing(String),
    #[error("bundle does not export a function named `{0}` or a default function")]
    ExportNotFound(String),
    #[error("bundle code does not parse: {0}")]
    ParseError(String),
    #[error("grouping function threw: {0}")]
    Thrown(String),
    #[error("grouping function returned null or nothing")]
    NullResult,
    #[error("grouping function returned a Promise; it must return synchronously")]
    PromiseResult,
    #[error("grouping function ran past {0} ms")]
    Timeout(u128),
    #[error("grouping function used more than {0} MiB of memory")]
    MemoryLimit(usize),
    #[error("grouping function recursed past the stack limit")]
    StackOverflow,
    #[error("invalid grouping output: {0}")]
    InvalidOutput(String),
    #[error("grouping output names `{0}`, which is not in this Review")]
    UnknownPath(String),
    #[error("JavaScript engine error: {0}")]
    Engine(String),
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

/// JSON with object keys sorted by UTF-16 code unit and no whitespace, the
/// encoding `canonicalJson` produces on the web.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => write_canonical_object(map, &[], out),
        Value::Number(number) => match number.as_f64() {
            // JavaScript has one number type: `2.0` prints as `2`.
            Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < 1e21 => {
                out.push_str(&format!("{:.0}", float + 0.0));
            }
            _ => out.push_str(&number.to_string()),
        },
        other => out.push_str(&other.to_string()),
    }
}

fn write_canonical_object(map: &Map<String, Value>, skip: &[&str], out: &mut String) {
    let mut keys: Vec<&String> = map
        .keys()
        .filter(|key| !skip.contains(&key.as_str()))
        .collect();
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    out.push('{');
    for (index, key) in keys.into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&Value::from(key.as_str()).to_string());
        out.push(':');
        write_canonical(&map[key], out);
    }
    out.push('}');
}

/// `sha256:` digest of a whole bundle record except `artifactDigest`, as the
/// engine and the web host compute it. Pass the record as received so that
/// fields this host does not model stay covered.
pub fn bundle_artifact_digest(record: &Value) -> String {
    let mut canonical = String::new();
    match record.as_object() {
        Some(map) => write_canonical_object(map, &["artifactDigest"], &mut canonical),
        None => write_canonical(record, &mut canonical),
    }
    format!("sha256:{:x}", Sha256::digest(canonical.as_bytes()))
}

/// Group the files of `projection` with the bundle's compiled function.
pub fn evaluate_review_grouping_bundle(
    bundle: &PortableBundleSpec,
    projection: &ReviewProjection,
    settings: &Value,
) -> Result<PortableGroupingOutput, PortableEvalError> {
    let effective_settings = merge_bundle_settings(&bundle.settings_schema, settings);
    let value = run_guest(bundle, projection, &effective_settings)?;
    Ok(PortableGroupingOutput {
        groups: validate_groups(&value, projection)?,
        effective_settings,
    })
}

/// Run the bundle's function and return the JSON round trip of its result.
fn run_guest(
    bundle: &PortableBundleSpec,
    projection: &ReviewProjection,
    settings: &BTreeMap<String, Value>,
) -> Result<Value, PortableEvalError> {
    let compiled = bundle
        .compiled
        .get(&bundle.entry_point)
        .filter(|code| !code.trim().is_empty())
        .ok_or_else(|| PortableEvalError::EntryPointMissing(bundle.entry_point.clone()))?;
    let export_name = bundle
        .export_function
        .as_deref()
        .unwrap_or(DEFAULT_EXPORT_FUNCTION);
    let payload = serde_json::json!({
        "exportName": export_name,
        "projection": projection,
        "settings": settings,
    })
    .to_string();
    // The same wrapper as the web host's `quickjs-sandbox.ts`.
    let script = format!(
        r#"(function () {{
  "use strict";
  return function (raw) {{
    var payload = JSON.parse(raw);
    var exports = {{}};
    var module = {{ exports: exports }};
    (function (exports, module) {{
{compiled}
    }})(exports, module);
    var exported = module.exports || exports;
    var fn = exported[payload.exportName] || exports[payload.exportName] || exported.default || exports.default;
    if (typeof fn !== "function") return JSON.stringify({{ failure: "export" }});
    var value = fn(payload.projection, payload.settings);
    if (value && typeof value.then === "function") return JSON.stringify({{ failure: "promise" }});
    if (value === undefined || value === null) return JSON.stringify({{ failure: "null" }});
    return JSON.stringify({{ value: value }});
  }};
}})()"#
    );

    let engine = |error: rquickjs::Error| PortableEvalError::Engine(error.to_string());
    let runtime = Runtime::new().map_err(engine)?;
    runtime.set_memory_limit(MEMORY_LIMIT_BYTES);
    runtime.set_max_stack_size(STACK_LIMIT_BYTES);
    let timed_out = Arc::new(AtomicBool::new(false));
    let deadline = Instant::now() + EVAL_DEADLINE;
    let interrupted = Arc::clone(&timed_out);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        let expired = Instant::now() >= deadline;
        if expired {
            interrupted.store(true, Ordering::Relaxed);
        }
        expired
    })));
    let context = Context::full(&runtime).map_err(engine)?;

    let envelope = context.with(|ctx| {
        let fail = |error: rquickjs::Error| classify_failure(&ctx, error, &timed_out);
        let mut options = EvalOptions::default();
        options.strict = false;
        let runner: Function = ctx.eval_with_options(script, options).map_err(fail)?;
        let result: rquickjs::String = runner.call((payload,)).map_err(fail)?;
        result.to_string().map_err(fail)
    })?;

    let mut envelope: Value = serde_json::from_str(&replace_lone_surrogates(&envelope))
        .map_err(|error| PortableEvalError::InvalidOutput(error.to_string()))?;
    match envelope.get("failure").and_then(Value::as_str) {
        Some("export") => Err(PortableEvalError::ExportNotFound(export_name.to_string())),
        Some("promise") => Err(PortableEvalError::PromiseResult),
        Some("null") => Err(PortableEvalError::NullResult),
        _ => envelope.get_mut("value").map(Value::take).ok_or_else(|| {
            PortableEvalError::InvalidOutput("the result is not JSON data".to_string())
        }),
    }
}

fn classify_failure(
    ctx: &Ctx<'_>,
    error: rquickjs::Error,
    timed_out: &AtomicBool,
) -> PortableEvalError {
    let thrown: Option<JsValue<'_>> =
        matches!(error, rquickjs::Error::Exception).then(|| ctx.catch());
    if timed_out.load(Ordering::Relaxed) {
        return PortableEvalError::Timeout(EVAL_DEADLINE.as_millis());
    }
    let memory = PortableEvalError::MemoryLimit(MEMORY_LIMIT_BYTES / (1024 * 1024));
    let Some(thrown) = thrown else {
        return match error {
            rquickjs::Error::Allocation => memory,
            other => PortableEvalError::Engine(other.to_string()),
        };
    };
    let text = |key: &str| {
        thrown
            .as_object()
            .and_then(|object| object.get::<_, String>(key).ok())
            .unwrap_or_default()
    };
    let (name, message) = (text("name"), text("message"));
    match (name.as_str(), message.as_str()) {
        (_, "out of memory") | ("RangeError", "invalid string length") => memory,
        ("RangeError", "Maximum call stack size exceeded") => PortableEvalError::StackOverflow,
        ("SyntaxError", _) => PortableEvalError::ParseError(message),
        ("", "") => PortableEvalError::Thrown(
            thrown
                .as_string()
                .and_then(|string| string.to_string().ok())
                .unwrap_or_else(|| format!("a {} value", thrown.type_name())),
        ),
        _ => PortableEvalError::Thrown(format!("{name}: {message}")),
    }
}

/// `JSON.stringify` writes an unpaired surrogate as a `\udXXX` escape, which a
/// Rust string cannot hold. Paired surrogates are written as characters, so
/// every such escape is unpaired.
fn replace_lone_surrogates(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let mut rest = json;
    while let Some(index) = rest.find('\\') {
        out.push_str(&rest[..index]);
        let escape = &rest[index..];
        let surrogate = escape.get(2..6).is_some_and(|hex| {
            u32::from_str_radix(hex, 16).is_ok_and(|unit| (0xD800..=0xDFFF).contains(&unit))
        });
        if escape.as_bytes().get(1) == Some(&b'u') && surrogate {
            out.push_str("\\ufffd");
            rest = &escape[6..];
        } else {
            // Copy the backslash and the character it escapes together.
            let end = 1 + escape[1..].chars().next().map_or(0, char::len_utf8);
            out.push_str(&escape[..end]);
            rest = &escape[end..];
        }
    }
    out.push_str(rest);
    out
}

fn validate_groups(
    value: &Value,
    projection: &ReviewProjection,
) -> Result<Vec<PortableReviewGroup>, PortableEvalError> {
    let invalid = |message: String| PortableEvalError::InvalidOutput(message);
    let raw = value
        .get("groups")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("expected `{ groups: [...] }`".to_string()))?;
    if raw.len() > MAX_GROUPS {
        return Err(invalid(format!(
            "{} groups; at most {MAX_GROUPS} are allowed",
            raw.len()
        )));
    }

    let known: BTreeSet<&str> = projection
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    let mut grouped = BTreeSet::new();
    let mut keys = BTreeSet::new();
    let mut groups = Vec::with_capacity(raw.len() + 1);
    for (index, group) in raw.iter().enumerate() {
        let label = group
            .get("label")
            .and_then(Value::as_str)
            .filter(|label| !label.trim().is_empty())
            .ok_or_else(|| invalid(format!("group {index} needs a non-empty string label")))?;
        if label.encode_utf16().count() > MAX_LABEL_UNITS {
            return Err(invalid(format!(
                "group {index} has a label longer than {MAX_LABEL_UNITS} characters"
            )));
        }
        let files = group
            .get("files")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid(format!("group {index} needs a `files` array")))?;
        let mut paths = Vec::with_capacity(files.len());
        let mut seen = BTreeSet::new();
        for file in files {
            let path = file
                .as_str()
                .or_else(|| file.get("path").and_then(Value::as_str))
                .ok_or_else(|| invalid(format!("group {index} has a file without a path")))?;
            if !known.contains(path) {
                return Err(PortableEvalError::UnknownPath(path.to_string()));
            }
            if seen.insert(path) {
                paths.push(path.to_string());
                grouped.insert(path);
            }
        }
        let mut key = group
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .unwrap_or(label)
            .to_string();
        while !keys.insert(key.clone()) {
            key = format!("{key}#{index}");
        }
        groups.push(PortableReviewGroup {
            key,
            label: label.to_string(),
            paths,
            ungrouped: false,
        });
    }

    let left_over: Vec<String> = projection
        .files
        .iter()
        .filter(|file| !grouped.contains(file.path.as_str()))
        .map(|file| file.path.clone())
        .collect();
    if !left_over.is_empty() {
        let mut key = NOT_GROUPED_LABEL.to_string();
        while keys.contains(&key) {
            key.push('#');
        }
        groups.push(PortableReviewGroup {
            key,
            label: NOT_GROUPED_LABEL.to_string(),
            paths: left_over,
            ungrouped: true,
        });
    }
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CORPUS: &str = include_str!("../tests/fixtures/customize_eval_corpus.json");

    fn bundle(compiled: &str) -> PortableBundleSpec {
        PortableBundleSpec {
            artifact_digest: String::new(),
            source_digest: "sha256:source".to_string(),
            module_id: "test.grouping".to_string(),
            version: "1.0.0".to_string(),
            role_id: "theorem.code.review".to_string(),
            role_version: "1.0.0".to_string(),
            entry_point: "src/index.ts".to_string(),
            export_function: None,
            files: BTreeMap::new(),
            compiled: BTreeMap::from([("src/index.ts".to_string(), compiled.to_string())]),
            settings_schema: Vec::new(),
            requested_capabilities: Vec::new(),
            declared_operations: Vec::new(),
        }
    }

    fn projection() -> ReviewProjection {
        let corpus: Value = serde_json::from_str(CORPUS).unwrap();
        serde_json::from_value(corpus["projection"].clone()).unwrap()
    }

    fn failure_class(error: &PortableEvalError) -> &'static str {
        match error {
            PortableEvalError::Timeout(_) => "timeout",
            PortableEvalError::MemoryLimit(_) => "memory",
            PortableEvalError::StackOverflow => "stack",
            PortableEvalError::NullResult => "null",
            PortableEvalError::PromiseResult => "promise",
            PortableEvalError::Thrown(_) => "thrown",
            PortableEvalError::ExportNotFound(_) => "export",
            _ => "other",
        }
    }

    #[test]
    fn corpus_matches_the_web_engine() {
        let corpus: Value = serde_json::from_str(CORPUS).unwrap();
        let projection = projection();
        let mut wrong = Vec::new();
        for case in corpus["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let settings: BTreeMap<String, Value> =
                serde_json::from_value(case["settings"].clone()).unwrap();
            let started = Instant::now();
            let result = run_guest(
                &bundle(case["compiled"].as_str().unwrap()),
                &projection,
                &settings,
            );
            let elapsed = started.elapsed();
            match (case["failure"].as_str(), result) {
                (None, Ok(value)) if value == case["expected"] => {}
                (Some(class), Err(error)) if failure_class(&error) == class => {}
                (_, result) => wrong.push(format!("{name}: {result:?}")),
            }
            assert!(elapsed < EVAL_DEADLINE * 4, "{name} took {elapsed:?}");
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    fn group_with(body: &str) -> Result<PortableGroupingOutput, PortableEvalError> {
        let compiled =
            format!("exports.groupChanges = function (projection, settings) {{ {body} }};");
        evaluate_review_grouping_bundle(&bundle(&compiled), &projection(), &json!({}))
    }

    #[test]
    fn files_in_two_groups_appear_twice_and_the_rest_are_not_grouped() {
        let output = group_with(
            "var p = projection.files[0].path; return { groups: [\
             { id: 'a', label: 'A', files: [p] }, { label: 'B', files: [{ path: p }] }] };",
        )
        .unwrap();
        assert_eq!(output.groups.len(), 3);
        assert_eq!(output.groups[0].key, "a");
        assert_eq!(output.groups[0].paths, output.groups[1].paths);
        let rest = &output.groups[2];
        assert!(rest.ungrouped);
        assert_eq!(rest.label, NOT_GROUPED_LABEL);
        assert_eq!(rest.paths.len(), projection().files.len() - 1);
    }

    #[test]
    fn invalid_outputs_are_named() {
        for body in [
            "return [];",
            "return { groups: {} };",
            "return { groups: [{ label: '', files: [] }] };",
            "return { groups: [{ label: 'x'.repeat(201), files: [] }] };",
            "return { groups: [{ label: 'x' }] };",
            "return { groups: Array.from({ length: 501 }, function () { return { label: 'x', files: [] }; }) };",
        ] {
            assert!(
                matches!(group_with(body), Err(PortableEvalError::InvalidOutput(_))),
                "{body}"
            );
        }
        assert_eq!(
            group_with("return { groups: [{ label: 'x', files: ['../secret'] }] };"),
            Err(PortableEvalError::UnknownPath("../secret".to_string()))
        );
        assert!(group_with("return { groups: [{ label: 'x'.repeat(200), files: [] }] };").is_ok());
    }

    #[test]
    fn an_unpaired_surrogate_becomes_the_replacement_character() {
        let output = group_with(
            "return { groups: [{ label: '\\ud83d\\ude00'.slice(0, 1) + '\\\\ud800', files: [] }] };",
        )
        .unwrap();
        assert_eq!(output.groups[0].label, "\u{fffd}\\ud800");
    }

    #[test]
    fn source_without_compiled_output_does_not_run() {
        let mut spec = bundle("");
        spec.files.insert(
            "src/index.ts".to_string(),
            "export function groupChanges() {}".to_string(),
        );
        assert_eq!(
            evaluate_review_grouping_bundle(&spec, &projection(), &json!({})),
            Err(PortableEvalError::EntryPointMissing(
                "src/index.ts".to_string()
            ))
        );
    }

    #[test]
    fn syntax_errors_are_parse_errors() {
        assert!(matches!(
            evaluate_review_grouping_bundle(&bundle("function ("), &projection(), &json!({})),
            Err(PortableEvalError::ParseError(_))
        ));
    }

    #[test]
    fn the_web_authored_bundle_has_the_digest_the_web_gave_it() {
        let corpus: Value = serde_json::from_str(CORPUS).unwrap();
        let record = &corpus["bundle"];
        assert_eq!(bundle_artifact_digest(record), record["artifactDigest"]);
    }

    #[test]
    fn digest_covers_the_whole_record_but_not_itself() {
        let record = json!({
            "artifactDigest": "sha256:whatever",
            "createdAtMs": 5,
            "b": [2.0, 1.5, "é\n"],
            "a": { "\u{e000}": 1, "😀": 2 },
        });
        // Node: canonicalJson of the record without `artifactDigest`.
        let canonical =
            "{\"a\":{\"😀\":2,\"\u{e000}\":1},\"b\":[2,1.5,\"é\\n\"],\"createdAtMs\":5}";
        assert_eq!(
            bundle_artifact_digest(&record),
            format!("sha256:{:x}", Sha256::digest(canonical.as_bytes()))
        );
        let mut changed = record.clone();
        changed["compiled"] = json!({ "src/index.ts": "x" });
        assert_ne!(
            bundle_artifact_digest(&changed),
            bundle_artifact_digest(&record)
        );
    }
}
