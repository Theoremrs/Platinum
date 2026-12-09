//! Immutable revisions and portable bundles (DL-001, DL-012, PL-008).
//!
//! A revision is a named, content-addressed recipe with an exact parent. A
//! bundle is the safe export form: canonical JSON with a declared content id,
//! the recipe, the patterns it depends on, and its required capabilities.
//! Import checks size, schema, hash and limits. Graph nodes, bindings and
//! fields this version does not understand are preserved as opaque data in
//! `Recipe::unsupported` and written back on export; they are never executed.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

use crate::canonical::{canonical_bytes, content_id};
use crate::error::{DesignError, DesignResult};
use crate::graph::{operator, Node};
use crate::limits::Limits;
use crate::pattern::Pattern;
use crate::recipe::{Recipe, RECIPE_SCHEMA};

pub const BUNDLE_SCHEMA: &str = "theorem.design-bundle/1";

/// A named immutable revision. `id` covers name, parent and recipe, so two
/// saves of the same recipe under different parents are distinct revisions,
/// while `program_id` identifies the design program alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Revision {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub program_id: String,
    pub recipe: Recipe,
}

#[derive(Serialize)]
struct RevisionIdentity<'a> {
    name: &'a str,
    parent: &'a Option<String>,
    recipe: &'a Recipe,
}

impl Revision {
    pub fn new(
        name: &str,
        recipe: Recipe,
        parent: Option<String>,
        limits: &Limits,
    ) -> DesignResult<Self> {
        let mut recipe = recipe.normalized();
        recipe.name = name.to_string();
        recipe.validate(limits)?;
        let id = content_id(&RevisionIdentity {
            name,
            parent: &parent,
            recipe: &recipe,
        })?;
        Ok(Self {
            id,
            name: name.into(),
            parent,
            program_id: recipe.program_id()?,
            recipe,
        })
    }

    /// Recompute and compare the id (detects tampering or drift).
    pub fn verify(&self) -> DesignResult<()> {
        let computed = content_id(&RevisionIdentity {
            name: &self.name,
            parent: &self.parent,
            recipe: &self.recipe,
        })?;
        if computed != self.id {
            return Err(DesignError::HashMismatch {
                declared: self.id.clone(),
                computed,
            });
        }
        Ok(())
    }
}

/// Opaque data carried through import/export without execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnsupportedItem {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportReport {
    pub recipe: Recipe,
    pub patterns: Vec<Pattern>,
    pub content_id: String,
    pub unsupported: Vec<UnsupportedItem>,
    /// Required capabilities the importing host lacks; the recipe resolves
    /// with named fallbacks for these.
    pub missing_capabilities: Vec<String>,
}

#[derive(Serialize)]
struct BundleBody<'a> {
    schema: &'a str,
    recipe: &'a Json,
    patterns: &'a [Json],
    requires: &'a BTreeSet<String>,
}

const UNSUPPORTED_NODE: &str = "graph.";
const UNSUPPORTED_BINDING: &str = "binding.";
const UNSUPPORTED_FIELD: &str = "field.";

/// Recipe to its full JSON form, re-merging opaque unsupported data.
fn recipe_wire(recipe: &Recipe) -> DesignResult<Json> {
    let mut r = recipe.normalized();
    let unsupported = std::mem::take(&mut r.unsupported);
    let mut json = serde_json::to_value(&r).map_err(|e| DesignError::Parse(e.to_string()))?;
    let obj = json
        .as_object_mut()
        .expect("recipe serializes to an object");
    for (key, value) in unsupported {
        if let Some(node) = key.strip_prefix(UNSUPPORTED_NODE) {
            let graph = obj
                .entry("graph")
                .or_insert_with(|| Json::Object(Map::new()));
            if let Some(g) = graph.as_object_mut() {
                g.insert(node.to_string(), value);
            }
        } else if let Some(rest) = key.strip_prefix(UNSUPPORTED_BINDING) {
            if let Some((role, slot)) = rest.split_once('.') {
                let roles = obj
                    .entry("roles")
                    .or_insert_with(|| Json::Object(Map::new()));
                if let Some(roles) = roles.as_object_mut() {
                    let binding = roles
                        .entry(role.to_string())
                        .or_insert_with(|| serde_json::json!({ "slots": {} }));
                    if let Some(slots) = binding.get_mut("slots").and_then(Json::as_object_mut) {
                        slots.insert(slot.to_string(), value);
                    }
                }
            }
        } else if let Some(field) = key.strip_prefix(UNSUPPORTED_FIELD) {
            obj.insert(field.to_string(), value);
        } else {
            obj.insert(key, value);
        }
    }
    Ok(json)
}

/// Export a recipe and the patterns it depends on as canonical bundle bytes.
pub fn export_bundle(
    recipe: &Recipe,
    patterns: &[Pattern],
    limits: &Limits,
) -> DesignResult<Vec<u8>> {
    recipe.validate(limits)?;
    let recipe_json = recipe_wire(recipe)?;
    let pattern_json: Vec<Json> = patterns
        .iter()
        .map(|p| serde_json::to_value(p).map_err(|e| DesignError::Parse(e.to_string())))
        .collect::<DesignResult<_>>()?;
    let body = BundleBody {
        schema: BUNDLE_SCHEMA,
        recipe: &recipe_json,
        patterns: &pattern_json,
        requires: &recipe.requires,
    };
    let id = content_id(&body)?;
    let mut full = serde_json::to_value(&body).map_err(|e| DesignError::Parse(e.to_string()))?;
    full.as_object_mut()
        .expect("bundle body is an object")
        .insert("content_id".into(), Json::String(id));
    let bytes = canonical_bytes(&full)?;
    limits.check("bundle bytes", bytes.len(), limits.max_bundle_bytes)?;
    Ok(bytes)
}

const KNOWN_RECIPE_FIELDS: &[&str] = &[
    "schema",
    "name",
    "seed",
    "graph",
    "palette",
    "lighting",
    "roles",
    "pins",
    "patterns",
    "requires",
    "unsupported",
];

/// Import bundle bytes. Refuses oversize, malformed, wrong-schema or
/// hash-mismatched input and invalid supported content; preserves
/// unsupported nodes, bindings and fields as opaque data.
pub fn import_bundle(
    bytes: &[u8],
    limits: &Limits,
    capabilities: &BTreeSet<String>,
) -> DesignResult<ImportReport> {
    limits.check("bundle bytes", bytes.len(), limits.max_bundle_bytes)?;
    let full: Json =
        serde_json::from_slice(bytes).map_err(|e| DesignError::Parse(e.to_string()))?;
    let obj = full
        .as_object()
        .ok_or_else(|| DesignError::Parse("bundle is not an object".into()))?;
    let schema = obj.get("schema").and_then(Json::as_str).unwrap_or_default();
    if schema != BUNDLE_SCHEMA {
        return Err(DesignError::Schema {
            expected: BUNDLE_SCHEMA.into(),
            found: schema.into(),
        });
    }
    let declared = obj
        .get("content_id")
        .and_then(Json::as_str)
        .ok_or_else(|| DesignError::Parse("bundle has no content_id".into()))?
        .to_string();
    let recipe_json = obj
        .get("recipe")
        .cloned()
        .ok_or_else(|| DesignError::Parse("bundle has no recipe".into()))?;
    let pattern_json: Vec<Json> = match obj.get("patterns") {
        Some(Json::Array(a)) => a.clone(),
        None => Vec::new(),
        _ => return Err(DesignError::Parse("patterns is not an array".into())),
    };
    let requires: BTreeSet<String> = match obj.get("requires") {
        Some(v) => {
            serde_json::from_value(v.clone()).map_err(|e| DesignError::Parse(e.to_string()))?
        }
        None => BTreeSet::new(),
    };
    let computed = content_id(&BundleBody {
        schema: BUNDLE_SCHEMA,
        recipe: &recipe_json,
        patterns: &pattern_json,
        requires: &requires,
    })?;
    if computed != declared {
        return Err(DesignError::HashMismatch { declared, computed });
    }
    limits.check("patterns", pattern_json.len(), limits.max_patterns)?;

    let mut unsupported = Vec::new();
    let mut opaque: BTreeMap<String, Json> = BTreeMap::new();
    let mut r = recipe_json
        .as_object()
        .cloned()
        .ok_or_else(|| DesignError::Parse("recipe is not an object".into()))?;
    let rschema = r.get("schema").and_then(Json::as_str).unwrap_or_default();
    if rschema != RECIPE_SCHEMA {
        return Err(DesignError::Schema {
            expected: RECIPE_SCHEMA.into(),
            found: rschema.into(),
        });
    }
    // Unknown top-level fields.
    let unknown_fields: Vec<String> = r
        .keys()
        .filter(|k| !KNOWN_RECIPE_FIELDS.contains(&k.as_str()))
        .cloned()
        .collect();
    for k in unknown_fields {
        let v = r.remove(&k).expect("key listed");
        unsupported.push(UnsupportedItem {
            path: format!("recipe.{k}"),
            reason: "field not understood by this version".into(),
        });
        opaque.insert(format!("{UNSUPPORTED_FIELD}{k}"), v);
    }
    // Carried-over opaque entries.
    if let Some(Json::Object(prior)) = r.remove("unsupported") {
        for (k, v) in prior {
            opaque.insert(k, v);
        }
    }
    // Graph nodes with operators this version does not implement.
    let mut unknown_nodes = BTreeSet::new();
    if let Some(Json::Object(graph)) = r.get_mut("graph") {
        let ids: Vec<String> = graph.keys().cloned().collect();
        for id in ids {
            let node = &graph[&id];
            let supported = serde_json::from_value::<Node>(node.clone())
                .ok()
                .is_some_and(|n| operator(&n.op, n.version).is_some());
            if !supported {
                let v = graph.remove(&id).expect("key listed");
                let op = v.get("op").and_then(Json::as_str).unwrap_or("?");
                unsupported.push(UnsupportedItem {
                    path: format!("recipe.graph.{id}"),
                    reason: format!(
                        "operator `{op}` is not implemented here; preserved, not executed"
                    ),
                });
                opaque.insert(format!("{UNSUPPORTED_NODE}{id}"), v);
                unknown_nodes.insert(id);
            }
        }
    }
    // Bindings that point at preserved nodes stay with them.
    if let Some(Json::Object(roles)) = r.get_mut("roles") {
        for (role, binding) in roles.iter_mut() {
            if let Some(Json::Object(slots)) = binding.get_mut("slots") {
                let keys: Vec<String> = slots.keys().cloned().collect();
                for slot in keys {
                    let target = slots[&slot].as_str().unwrap_or_default().to_string();
                    if unknown_nodes.contains(&target) {
                        let v = slots.remove(&slot).expect("key listed");
                        unsupported.push(UnsupportedItem {
                            path: format!("recipe.roles.{role}.{slot}"),
                            reason: format!("bound to preserved node `{target}`; role uses its inherited or default value"),
                        });
                        opaque.insert(format!("{UNSUPPORTED_BINDING}{role}.{slot}"), v);
                    }
                }
            }
        }
    }
    limits.check(
        "unsupported entries",
        opaque.len(),
        limits.max_unsupported_entries,
    )?;
    let mut recipe: Recipe =
        serde_json::from_value(Json::Object(r)).map_err(|e| DesignError::Parse(e.to_string()))?;
    recipe.unsupported = opaque;
    recipe.validate(limits)?;

    let mut patterns = Vec::new();
    for (i, p) in pattern_json.into_iter().enumerate() {
        match serde_json::from_value::<Pattern>(p) {
            Ok(p) if p.validate(limits).is_ok() => patterns.push(p),
            _ => unsupported.push(UnsupportedItem {
                path: format!("patterns[{i}]"),
                reason: "pattern not understood or invalid; not imported".into(),
            }),
        }
    }
    let missing_capabilities = requires
        .iter()
        .filter(|c| !capabilities.contains(*c))
        .cloned()
        .collect();
    Ok(ImportReport {
        recipe,
        patterns,
        content_id: declared,
        unsupported,
        missing_capabilities,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::starter;

    #[test]
    fn round_trip_is_exact() {
        let limits = Limits::default();
        let r = Recipe::calm();
        let p = starter("raised-functional-surface").unwrap();
        let bytes = export_bundle(&r, std::slice::from_ref(&p), &limits).unwrap();
        let report = import_bundle(&bytes, &limits, &BTreeSet::new()).unwrap();
        assert_eq!(report.recipe, r.normalized());
        assert_eq!(report.patterns, vec![p.clone()]);
        assert!(report.unsupported.is_empty());
        let again = export_bundle(&report.recipe, &report.patterns, &limits).unwrap();
        assert_eq!(bytes, again);
    }

    #[test]
    fn tampering_and_oversize_are_refused() {
        let limits = Limits::default();
        let bytes = export_bundle(&Recipe::calm(), &[], &limits).unwrap();
        let text = String::from_utf8(bytes.clone())
            .unwrap()
            .replace("#7b3a2c", "#7b3a2d");
        assert!(matches!(
            import_bundle(text.as_bytes(), &limits, &BTreeSet::new()),
            Err(DesignError::HashMismatch { .. })
        ));
        let tiny = Limits {
            max_bundle_bytes: 64,
            ..limits
        };
        assert!(matches!(
            import_bundle(&bytes, &tiny, &BTreeSet::new()),
            Err(DesignError::Limit { .. })
        ));
        assert!(import_bundle(b"not json", &limits, &BTreeSet::new()).is_err());
    }

    #[test]
    fn unknown_operator_preserved_not_executed() {
        let limits = Limits::default();
        let bytes = export_bundle(&Recipe::calm(), &[], &limits).unwrap();
        let mut json: Json = serde_json::from_slice(&bytes).unwrap();
        let recipe = json.get_mut("recipe").unwrap();
        recipe["graph"]["future"] =
            serde_json::json!({"op": "shape.blob", "version": 3, "params": {}});
        recipe["roles"]["row"] = serde_json::json!({"slots": {"shape": "future"}});
        recipe["future_field"] = serde_json::json!({"x": 1});
        let obj = json.as_object_mut().unwrap();
        obj.remove("content_id");
        let id = content_id(&BundleBody {
            schema: BUNDLE_SCHEMA,
            recipe: &obj["recipe"].clone(),
            patterns: obj["patterns"].as_array().unwrap(),
            requires: &serde_json::from_value(obj["requires"].clone()).unwrap(),
        })
        .unwrap();
        obj.insert("content_id".into(), Json::String(id));
        let bytes = canonical_bytes(&json).unwrap();
        let report = import_bundle(&bytes, &limits, &BTreeSet::new()).unwrap();
        assert_eq!(report.unsupported.len(), 3, "{:?}", report.unsupported);
        assert!(!report.recipe.graph.contains_key("future"));
        // Round trip writes the opaque data back.
        let again = export_bundle(&report.recipe, &[], &limits).unwrap();
        let back: Json = serde_json::from_slice(&again).unwrap();
        assert_eq!(back["recipe"]["graph"]["future"]["op"], "shape.blob");
        assert_eq!(back["recipe"]["roles"]["row"]["slots"]["shape"], "future");
        assert_eq!(back["recipe"]["future_field"]["x"], 1);
    }

    #[test]
    fn revisions_are_content_addressed() {
        let limits = Limits::default();
        let a = Revision::new("Calm", Recipe::calm(), None, &limits).unwrap();
        let b = Revision::new("Calm", Recipe::calm(), None, &limits).unwrap();
        assert_eq!(a.id, b.id);
        let c = Revision::new("Calm", Recipe::calm(), Some(a.id.clone()), &limits).unwrap();
        assert_ne!(a.id, c.id);
        assert_eq!(a.program_id, c.program_id);
        let mut t = a.clone();
        t.recipe.seed = 9;
        assert!(t.verify().is_err());
        a.verify().unwrap();
    }

    #[test]
    fn missing_capabilities_reported() {
        let limits = Limits::default();
        let mut r = Recipe::calm();
        r.requires.insert("backdrop".into());
        let bytes = export_bundle(&r, &[], &limits).unwrap();
        let report = import_bundle(&bytes, &limits, &BTreeSet::new()).unwrap();
        assert_eq!(report.missing_capabilities, vec!["backdrop".to_string()]);
    }
}
