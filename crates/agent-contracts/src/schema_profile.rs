//! Bounded JSON-schema subset validation for tool arguments.
//!
//! The model may only invoke tools whose arguments match the immutable round
//! surface the model actually saw. This module compiles each `input_schema`
//! once per surface revision into a `SchemaProfile` and validates arguments
//! against it before approval or dispatch. Unsupported keywords fail
//! composition/admission instead of being silently ignored; a mismatch is a
//! typed no-dispatch result. Effect authority stays `HostToolPolicy`; the
//! schema only gates well-formedness.
//!
//! Supported subset (the repository's actual surface): `type`
//! (object/string/integer/number/boolean/array/null), `properties`,
//! `required`, `items`, `minItems`/`maxItems`, `minimum`/`maximum`,
//! `minLength`/`maxLength`, `enum` (primitive options), and
//! `additionalProperties` (boolean). `description` is an annotation and is
//! ignored. A type array supports exactly `["string", "null"]` (either order)
//! for native optional strings. Object `allOf` supports only bounded
//! `if`/`then` presence rules selected by a required string-enum field;
//! other unions/combinators fail compilation.
//! Every other keyword fails compilation.
//!
//! ## Constraint survival
//!
//! A constraint that compilation accepts must keep executable semantics in
//! the compiled node: `enum` is carried by every primitive node, including
//! boolean and null, and an empty `enum` (which admits no value) fails
//! compilation. A schema node without a `type` supports only `enum` plus
//! annotations; any other constraint keyword on such a node fails
//! compilation instead of decaying into an unconstrained node that silently
//! drops the rule. There is no path that accepts a keyword at compile time
//! and ignores it at validation: what the compiled profile enforces, the
//! model-facing schema advertises, and the Core gate refuses, are one set.
//!
//! ## Numeric domain
//!
//! RFC 8785 §3.1 renders every JSON number through an IEEE 754 binary64
//! value, and `ArgumentDigest` hashes exactly those canonical bytes while
//! dispatch carries the original `call.arguments`. Argument admission
//! therefore restricts numbers to values that survive that conversion
//! unchanged: floating-point spellings are already binary64, and integer
//! spellings must lie within ±2^53 ([`MAX_BINARY64_INTEGER`]). Integers
//! beyond that magnitude still pass an exact `i64` shape check yet
//! canonically collide with their rounded neighbor (9007199254740993 and
//! 9007199254740992 would share one digest), so they are refused here with
//! a typed violation — never rounded silently. A tool that needs exact long
//! integers must expose them through a versioned string field. Constraint
//! values (`minimum`/`maximum`/`enum` options) obey the same rule and are
//! read straight from their JSON literals so no lossy f64 round trip can
//! enter the schema itself. The result is one semantic value for
//! authorization, digest and dispatch: every argument that passes
//! `validate` serializes to canonical bytes identical to the value the tool
//! will read.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// Maximum nesting depth of a compiled schema.
pub const MAX_SCHEMA_DEPTH: usize = 24;
/// Maximum number of profile nodes in one compiled schema.
pub const MAX_SCHEMA_NODES: usize = 4096;
/// Maximum nesting depth of accepted arguments.
pub const MAX_ARGUMENT_DEPTH: usize = 32;
/// Maximum number of JSON nodes in accepted arguments.
pub const MAX_ARGUMENT_NODES: usize = 8192;
/// Maximum serialized byte estimate for accepted arguments.
pub const MAX_ARGUMENT_BYTES: usize = 256 * 1024;

/// Largest integer magnitude admitted for tool arguments: 2^53, the exact
/// limit of binary64 integer precision that RFC 8785 canonicalization uses.
/// Integers with `|n| > 2^53` are refused at admission (a typed violation,
/// never a silent round) because they would canonicalize to the same bytes
/// as a different argument and share one [`ArgumentDigest`]. Fields that
/// need exact long integers must be versioned string schemas instead.
pub const MAX_BINARY64_INTEGER: i64 = 1 << 53;

/// One immutable compiled tool-argument pattern. `compile` is fallible:
/// unsupported keywords, structural misuse and unbounded schemas refuse to
/// build rather than degrade the gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchemaProfile {
    root: BoundedNode,
}

/// A typed schema mismatch: where the value sits, what the schema required,
/// and what the value actually was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaViolation {
    /// JSON pointer into the argument value, e.g. `/tasks/2/limit`.
    pub pointer: String,
    /// Bounded description of the expected shape.
    pub expected: String,
    /// Bounded description of the observed shape.
    pub actual: String,
}

impl std::fmt::Display for SchemaViolation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "at {}: expected {}, found {}",
            self.pointer, self.expected, self.actual
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum BoundedNode {
    Any,
    /// The supported optional-string shape: exactly string plus null.
    /// The inner string retains every constraint, and enum may exclude null.
    NullableString {
        inner: Box<BoundedNode>,
        accept_null: bool,
    },
    Null {
        enum_options: Option<Vec<Value>>,
    },
    Bool {
        enum_options: Option<Vec<Value>>,
    },
    Integer {
        minimum: Option<i64>,
        maximum: Option<i64>,
        enum_options: Option<Vec<Value>>,
    },
    Number {
        minimum: Option<f64>,
        maximum: Option<f64>,
        enum_options: Option<Vec<Value>>,
    },
    String {
        min_length: Option<usize>,
        max_length: Option<usize>,
        enum_options: Option<Vec<Value>>,
        /// Anchored match constraint, serialized verbatim. Compiled once at
        /// compile time for validity; validated per call against the value.
        pattern: Option<String>,
    },
    Enum {
        options: Vec<Value>,
    },
    Array {
        items: Box<BoundedNode>,
        min_items: usize,
        max_items: Option<usize>,
    },
    Object {
        properties: BTreeMap<String, BoundedNode>,
        required: BTreeSet<String>,
        allow_additional: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        conditional_required: Vec<ConditionalRequired>,
    },
}

/// A finite discriminator controls presence only. Field shapes stay in the
/// enclosing object, so no branch can weaken a type or additional-key gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ConditionalRequired {
    selector: String,
    values: BTreeSet<String>,
    required: BTreeSet<String>,
}

impl ConditionalRequired {
    fn compile_all(
        value: &Value,
        properties: &BTreeMap<String, BoundedNode>,
        required: &BTreeSet<String>,
        budget: &mut BuildBudget,
    ) -> Result<Vec<Self>, String> {
        let error = || "allOf supports only bounded if-enum/then-required object rules".to_string();
        let rules = value
            .as_array()
            .filter(|rules| !rules.is_empty() && rules.len() <= 16)
            .ok_or_else(error)?;
        let mut compiled = Vec::with_capacity(rules.len());
        for rule in rules {
            budget.charge()?;
            let rule = rule
                .as_object()
                .filter(|rule| rule.len() == 2)
                .ok_or_else(error)?;
            let condition = rule
                .get("if")
                .and_then(Value::as_object)
                .filter(|condition| condition.len() == 2)
                .ok_or_else(error)?;
            let fields = condition
                .get("properties")
                .and_then(Value::as_object)
                .filter(|fields| fields.len() == 1)
                .ok_or_else(error)?;
            let (selector, constraint) = fields.iter().next().ok_or_else(error)?;
            if selector.len() > 64 || !required.contains(selector) {
                return Err(error());
            }
            let Some(BoundedNode::String {
                enum_options: Some(domain),
                ..
            }) = properties.get(selector)
            else {
                return Err(error());
            };
            let condition_required = condition
                .get("required")
                .and_then(Value::as_array)
                .ok_or_else(error)?;
            if condition_required.len() != 1 || condition_required[0].as_str() != Some(selector) {
                return Err(error());
            }
            let constraint = constraint
                .as_object()
                .filter(|constraint| constraint.len() == 1)
                .ok_or_else(error)?;
            let tags = constraint
                .get("enum")
                .and_then(Value::as_array)
                .filter(|tags| !tags.is_empty() && tags.len() <= 64)
                .ok_or_else(error)?;
            let mut values = BTreeSet::new();
            for tag in tags {
                budget.charge()?;
                let text = tag
                    .as_str()
                    .filter(|text| text.len() <= 128)
                    .ok_or_else(error)?;
                if !domain.contains(tag) || !values.insert(text.to_string()) {
                    return Err(error());
                }
            }
            let consequence = rule
                .get("then")
                .and_then(Value::as_object)
                .filter(|consequence| consequence.len() == 1)
                .ok_or_else(error)?;
            let names = consequence
                .get("required")
                .and_then(Value::as_array)
                .filter(|names| !names.is_empty() && names.len() <= 24)
                .ok_or_else(error)?;
            let mut required_fields = BTreeSet::new();
            for name in names {
                budget.charge()?;
                let name = name
                    .as_str()
                    .filter(|name| name.len() <= 64)
                    .ok_or_else(error)?;
                if !properties.contains_key(name) || !required_fields.insert(name.to_string()) {
                    return Err(error());
                }
            }
            compiled.push(Self {
                selector: selector.clone(),
                values,
                required: required_fields,
            });
        }
        Ok(compiled)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeType {
    Any,
    Null,
    Bool,
    Integer,
    Number,
    String,
    Array,
    Object,
}

impl SchemaProfile {
    /// Compile a tool `input_schema` into a bounded profile. The schema must
    /// be an object with `properties`; anything else, any unsupported
    /// keyword, or any structure exceeding the compile bounds fails closed.
    pub fn compile(schema: &Value) -> Result<Self, String> {
        let mut budget = BuildBudget::default();
        let root = BoundedNode::compile(schema, 0, &mut budget)?;
        // Every tool schema is an object whose keys are the argument names.
        let NodeType::Object = root.node_type() else {
            return Err("tool input_schema must be an object".into());
        };
        Ok(Self { root })
    }

    /// Validate one argument value against the profile. Returns the first
    /// mismatch; depth/node/size overflow is itself a mismatch.
    pub fn validate(&self, arguments: &Value) -> Result<(), SchemaViolation> {
        let mut budget = VerifyBudget::default();
        self.root.validate(arguments, "", &mut budget)
    }

    /// Bounded diagnostic of the compiled node at a refused argument path.
    /// Names/types come from the same profile that validates the call; this
    /// contains no rejected values, annotations, or authorization claim.
    pub fn repair_shape(&self, pointer: &str) -> Value {
        fn kind(node: &BoundedNode) -> &'static str {
            match node.node_type() {
                NodeType::Any => "any",
                NodeType::Null => "null",
                NodeType::Bool => "boolean",
                NodeType::Integer => "integer",
                NodeType::Number => "number",
                NodeType::String => "string",
                NodeType::Array => "array",
                NodeType::Object => "object",
            }
        }
        fn required(node: &BoundedNode) -> Vec<&str> {
            match node {
                BoundedNode::Object { required, .. } => required
                    .iter()
                    .filter(|name| name.len() <= 64)
                    .take(24)
                    .map(String::as_str)
                    .collect(),
                _ => Vec::new(),
            }
        }
        fn constraints(node: &BoundedNode, hint: &mut Value) {
            if let BoundedNode::NullableString { inner, accept_null } = node {
                constraints(inner, hint);
                hint["nullable"] = serde_json::json!(accept_null);
                return;
            }
            let options = match node {
                BoundedNode::Null { enum_options }
                | BoundedNode::Bool { enum_options }
                | BoundedNode::Integer { enum_options, .. }
                | BoundedNode::Number { enum_options, .. }
                | BoundedNode::String { enum_options, .. } => enum_options.as_deref(),
                BoundedNode::Enum { options } => Some(options.as_slice()),
                _ => None,
            };
            if let Some(options) = options {
                let shown: Vec<_> = options
                    .iter()
                    .filter(|value| value.as_str().is_none_or(|text| text.len() <= 48))
                    .take(8)
                    .cloned()
                    .collect();
                hint["enum_values_omitted"] = serde_json::json!(options.len() - shown.len());
                hint["enum"] = serde_json::json!(shown);
            }
            match node {
                BoundedNode::Integer {
                    minimum, maximum, ..
                } => {
                    if let Some(value) = minimum {
                        hint["minimum"] = serde_json::json!(value);
                    }
                    if let Some(value) = maximum {
                        hint["maximum"] = serde_json::json!(value);
                    }
                }
                BoundedNode::Number {
                    minimum, maximum, ..
                } => {
                    if let Some(value) = minimum {
                        hint["minimum"] = serde_json::json!(value);
                    }
                    if let Some(value) = maximum {
                        hint["maximum"] = serde_json::json!(value);
                    }
                }
                BoundedNode::String {
                    min_length,
                    max_length,
                    pattern,
                    ..
                } => {
                    if let Some(value) = min_length {
                        hint["min_length"] = serde_json::json!(value);
                    }
                    if let Some(value) = max_length {
                        hint["max_length"] = serde_json::json!(value);
                    }
                    if let Some(pattern) = pattern {
                        if pattern.len() <= 128 {
                            hint["pattern"] = serde_json::json!(pattern);
                        } else {
                            hint["pattern_omitted"] = serde_json::json!(true);
                        }
                    }
                }
                _ => {}
            }
        }
        fn describe(node: &BoundedNode, depth: usize) -> Value {
            let mut hint = serde_json::json!({"type":kind(node),"required_fields":required(node)});
            constraints(node, &mut hint);
            match node {
                BoundedNode::Object {
                    properties,
                    allow_additional,
                    required: required_set,
                    conditional_required,
                    ..
                } => {
                    hint["additional_fields_allowed"] = serde_json::json!(allow_additional);
                    if !conditional_required.is_empty() {
                        hint["required_when"] = serde_json::json!(conditional_required);
                    }
                    hint["required_fields_omitted"] =
                        serde_json::json!(required_set.len().saturating_sub(required(node).len()));
                    hint["fields"] = serde_json::json!(
                        properties
                            .iter()
                            .filter(|(name, _)| name.len() <= 64)
                            .take(24)
                            .map(|(name, field)| {
                                let mut value = serde_json::json!({"name":name,"type":kind(field)});
                                constraints(field, &mut value);
                                value
                            })
                            .collect::<Vec<_>>()
                    );
                    hint["fields_omitted"] = serde_json::json!(
                        properties
                            .len()
                            .saturating_sub(hint["fields"].as_array().map_or(0, Vec::len))
                    );
                }
                BoundedNode::Array {
                    items,
                    min_items,
                    max_items,
                } => {
                    hint["min_items"] = serde_json::json!(min_items);
                    hint["max_items"] = serde_json::json!(max_items);
                    if depth == 0 {
                        hint["items"] = describe(items, 1);
                    }
                }
                _ => {}
            }
            hint
        }
        let mut node = &self.root;
        for token in pointer.split('/').skip(1).take(MAX_SCHEMA_DEPTH) {
            let token = token.replace("~1", "/").replace("~0", "~");
            let next = match node {
                BoundedNode::Object { properties, .. } => properties.get(&token),
                BoundedNode::Array { items, .. } if token.parse::<usize>().is_ok() => {
                    Some(items.as_ref())
                }
                _ => None,
            };
            match next {
                Some(next) => node = next,
                None => break,
            }
        }
        let hint = describe(node, 0);
        if hint.to_string().len() <= 2048 {
            hint
        } else {
            let required_total = match node {
                BoundedNode::Object { required, .. } => required.len(),
                _ => 0,
            };
            serde_json::json!({"required_fields":required(node),"shape_truncated":true,
                "required_fields_omitted":required_total.saturating_sub(required(node).len())})
        }
    }
}

#[derive(Default)]
struct BuildBudget {
    nodes: usize,
}

impl BuildBudget {
    fn charge(&mut self) -> Result<(), String> {
        self.nodes += 1;
        if self.nodes > MAX_SCHEMA_NODES {
            return Err(format!(
                "tool input_schema exceeds the {MAX_SCHEMA_NODES}-node compile bound"
            ));
        }
        Ok(())
    }
}

fn primitive_type(value: &Value) -> Result<NodeType, String> {
    match value.as_str() {
        Some("null") => Ok(NodeType::Null),
        Some("boolean") => Ok(NodeType::Bool),
        Some("integer") => Ok(NodeType::Integer),
        Some("number") => Ok(NodeType::Number),
        Some("string") => Ok(NodeType::String),
        Some("array") => Ok(NodeType::Array),
        Some("object") => Ok(NodeType::Object),
        Some(other) => Err(format!("unsupported schema type '{other}'")),
        None => Err("schema 'type' must be a string".into()),
    }
}

impl BoundedNode {
    fn compile(schema: &Value, depth: usize, budget: &mut BuildBudget) -> Result<Self, String> {
        if depth > MAX_SCHEMA_DEPTH {
            return Err(format!(
                "tool input_schema exceeds the {MAX_SCHEMA_DEPTH}-level compile depth bound"
            ));
        }
        let object = schema
            .as_object()
            .ok_or_else(|| "tool input_schema nodes must be objects".to_string())?;
        budget.charge()?;

        let mut declared: Option<NodeType> = None;
        let mut nullable_string = false;
        let mut properties: BTreeMap<String, BoundedNode> = BTreeMap::new();
        let mut required: BTreeSet<String> = BTreeSet::new();
        let mut items: Option<BoundedNode> = None;
        let mut min_items: Option<usize> = None;
        let mut max_items: Option<usize> = None;
        let mut minimum: Option<f64> = None;
        let mut maximum: Option<f64> = None;
        let mut min_length: Option<usize> = None;
        let mut max_length: Option<usize> = None;
        let mut enum_options: Option<Vec<Value>> = None;
        let mut allow_additional: Option<bool> = None;
        let mut pattern: Option<String> = None;
        let mut conditional_schema = None;
        let mut saw_container_keyword = false;

        for (key, value) in object {
            match key.as_str() {
                "type" => {
                    if let Some(types) = value.as_array() {
                        // No general unions or combinators: only the finite
                        // string/null shape used by native Option<String>.
                        if types.len() != 2
                            || !types.contains(&Value::String("string".into()))
                            || !types.contains(&Value::String("null".into()))
                        {
                            return Err("schema type arrays support exactly string and null".into());
                        }
                        nullable_string = true;
                        declared = Some(NodeType::String);
                    } else {
                        declared = Some(primitive_type(value)?);
                    }
                }
                "properties" => {
                    saw_container_keyword = true;
                    let map = value
                        .as_object()
                        .ok_or_else(|| "schema 'properties' must be an object".to_string())?;
                    for (name, nested) in map {
                        properties.insert(
                            name.clone(),
                            BoundedNode::compile(nested, depth + 1, budget)?,
                        );
                    }
                }
                "required" => {
                    saw_container_keyword = true;
                    let list = value
                        .as_array()
                        .ok_or_else(|| "schema 'required' must be an array".to_string())?;
                    for entry in list {
                        let name = entry.as_str().ok_or_else(|| {
                            "schema 'required' entries must be strings".to_string()
                        })?;
                        // `required` may name keys that `properties` leaves
                        // unconstrained (standard JSON Schema): the check is
                        // presence, not shape.
                        required.insert(name.to_string());
                    }
                }
                "allOf" => {
                    saw_container_keyword = true;
                    conditional_schema = Some(value);
                }
                "items" => {
                    saw_container_keyword = true;
                    items = Some(BoundedNode::compile(value, depth + 1, budget)?);
                }
                "minItems" => {
                    saw_container_keyword = true;
                    min_items = Some(usize_from(value, "minItems")?);
                }
                "maxItems" => {
                    saw_container_keyword = true;
                    max_items = Some(usize_from(value, "maxItems")?);
                }
                "minimum" => minimum = Some(number_from(value, "minimum")?),
                "maximum" => maximum = Some(number_from(value, "maximum")?),
                "minLength" => min_length = Some(usize_from(value, "minLength")?),
                "maxLength" => max_length = Some(usize_from(value, "maxLength")?),
                "enum" => {
                    let options = value
                        .as_array()
                        .ok_or_else(|| "schema 'enum' must be an array".to_string())?;
                    if options.is_empty() {
                        // The JSON Schema meta-schema requires a non-empty
                        // array: an empty option set admits no value, which
                        // is a producer bug surfaced at admission instead of
                        // compiling into an always-refusing gate.
                        return Err("schema 'enum' must not be empty".into());
                    }
                    let mut bounded: Vec<Value> = Vec::with_capacity(options.len());
                    for option in options {
                        if !is_primitive(option) {
                            return Err("schema 'enum' options must be primitive values".into());
                        }
                        if bounded.contains(option) {
                            return Err("schema 'enum' options must be unique".into());
                        }
                        if let Value::Number(number) = option
                            && !number_in_binary64_domain(number)
                        {
                            return Err(
                                "schema 'enum' options must be exactly representable as IEEE 754 binary64 values"
                                    .into(),
                            );
                        }
                        bounded.push(option.clone());
                    }
                    enum_options = Some(bounded);
                }
                "pattern" => {
                    let text = value
                        .as_str()
                        .ok_or_else(|| "schema 'pattern' must be a string".to_string())?;
                    // Validate the regular expression once at compile time;
                    // an invalid pattern fails the tool's capability
                    // admission instead of failing shape checks mid-flight.
                    regex::Regex::new(text)
                        .map_err(|error| format!("schema 'pattern' is invalid: {error}"))?;
                    pattern = Some(text.to_string());
                }
                "additionalProperties" => {
                    let flag = value.as_bool().ok_or_else(|| {
                        "schema 'additionalProperties' must be a boolean".to_string()
                    })?;
                    allow_additional = Some(flag);
                }
                // Annotation retained on the model surface for parameter
                // semantics; it is not executable validation or authority.
                "description" => {}
                other => {
                    return Err(format!(
                        "unsupported JSON-schema keyword '{other}' in tool input_schema"
                    ));
                }
            }
        }

        if let (Some(min), Some(max)) = (min_items, max_items)
            && min > max
        {
            return Err("schema minItems exceeds maxItems".into());
        }
        if let (Some(min), Some(max)) = (min_length, max_length)
            && min > max
        {
            return Err("schema minLength exceeds maxLength".into());
        }
        if let (Some(min), Some(max)) = (minimum, maximum)
            && min > max
        {
            return Err("schema minimum exceeds maximum".into());
        }
        if enum_options
            .as_ref()
            .is_some_and(|_| declared.is_some_and(|ty| ty.is_container()))
        {
            return Err("schema 'enum' cannot constrain a container type".into());
        }
        if enum_options.as_ref().is_some_and(|options| {
            declared.is_some_and(|ty| {
                options.iter().any(|option| {
                    !ty.matches_value(option) && !(nullable_string && option.is_null())
                })
            })
        }) {
            return Err("schema enum options must match the declared type".into());
        }
        if declared.is_some_and(|ty| !ty.is_container()) && saw_container_keyword {
            return Err("primitive schema carries container-only keywords".into());
        }
        if pattern.is_some() && !matches!(declared, None | Some(NodeType::String)) {
            return Err("schema 'pattern' applies only to strings".into());
        }
        if declared.is_none() {
            // A typeless node carries no shape semantics: accepting shape
            // keywords here would compile into an unconstrained node that
            // silently drops them. `enum` alone stays executable (the
            // `Enum` node below); anything else fails capability admission.
            let dropped: Option<&'static str> = if !properties.is_empty() {
                Some("'properties'")
            } else if !required.is_empty() {
                Some("'required'")
            } else if items.is_some() || min_items.is_some() || max_items.is_some() {
                Some("'items'/'minItems'/'maxItems'")
            } else if minimum.is_some() || maximum.is_some() {
                Some("'minimum'/'maximum'")
            } else if min_length.is_some() || max_length.is_some() {
                Some("'minLength'/'maxLength'")
            } else if pattern.is_some() {
                Some("'pattern'")
            } else if allow_additional.is_some() {
                Some("'additionalProperties'")
            } else {
                None
            };
            if let Some(keyword) = dropped {
                return Err(format!(
                    "typeless schema node carries {keyword}: declare a JSON type so the constraint is enforced; a typeless node supports only 'enum' and annotations"
                ));
            }
        }

        let conditional_required = match conditional_schema {
            Some(value) if declared == Some(NodeType::Object) => {
                ConditionalRequired::compile_all(value, &properties, &required, budget)?
            }
            Some(_) => return Err("conditional presence requires an explicit object type".into()),
            None => Vec::new(),
        };
        let accept_null = nullable_string
            && enum_options
                .as_ref()
                .is_none_or(|options| options.contains(&Value::Null));
        let node = match declared.unwrap_or(NodeType::Any) {
            NodeType::Array => {
                let items = items.ok_or_else(|| "array schema requires 'items'".to_string())?;
                BoundedNode::Array {
                    items: Box::new(items),
                    min_items: min_items.unwrap_or(0),
                    max_items,
                }
            }
            NodeType::Object => BoundedNode::Object {
                properties,
                required,
                allow_additional: allow_additional.unwrap_or(true),
                conditional_required,
            },
            NodeType::Integer => {
                // `number_from` already confined both bound literals to the
                // binary64 domain, so no f64 round trip can shift a bound (a
                // `9007199254740993` minimum once compiled to
                // `9007199254740992` that way); what remains is refusing
                // fractional literals.
                let minimum = minimum.map(|value| i64_constraint_from(value, "minimum"));
                let maximum = maximum.map(|value| i64_constraint_from(value, "maximum"));
                let (minimum, maximum) = (minimum.transpose()?, maximum.transpose()?);
                if let (Some(min), Some(max)) = (minimum, maximum)
                    && min > max
                {
                    return Err("schema minimum exceeds maximum".into());
                }
                BoundedNode::Integer {
                    minimum,
                    maximum,
                    enum_options,
                }
            }
            NodeType::Number => BoundedNode::Number {
                minimum,
                maximum,
                enum_options,
            },
            NodeType::String => BoundedNode::String {
                min_length,
                max_length,
                enum_options,
                pattern,
            },
            NodeType::Null => BoundedNode::Null { enum_options },
            NodeType::Bool => BoundedNode::Bool { enum_options },
            NodeType::Any => match enum_options {
                Some(options) => BoundedNode::Enum { options },
                None => BoundedNode::Any,
            },
        };
        if nullable_string {
            budget.charge()?;
            Ok(BoundedNode::NullableString {
                inner: Box::new(node),
                accept_null,
            })
        } else {
            Ok(node)
        }
    }

    fn node_type(&self) -> NodeType {
        match self {
            BoundedNode::Any => NodeType::Any,
            BoundedNode::NullableString { .. } => NodeType::String,
            BoundedNode::Null { .. } => NodeType::Null,
            BoundedNode::Bool { .. } => NodeType::Bool,
            BoundedNode::Integer { .. } => NodeType::Integer,
            BoundedNode::Number { .. } => NodeType::Number,
            BoundedNode::String { .. } => NodeType::String,
            BoundedNode::Enum { .. } => NodeType::Any,
            BoundedNode::Array { .. } => NodeType::Array,
            BoundedNode::Object { .. } => NodeType::Object,
        }
    }

    fn validate(
        &self,
        value: &Value,
        pointer: &str,
        budget: &mut VerifyBudget,
    ) -> Result<(), SchemaViolation> {
        budget.charge(pointer)?;
        match self {
            // An unconstrained node still bounds and domain-checks the value
            // it admits: numbers under it reach the digest like any other.
            BoundedNode::Any => budget.scan_value(value, pointer),
            BoundedNode::NullableString { inner, accept_null } => {
                if value.is_null() {
                    if !accept_null {
                        return Err(violation_named(
                            pointer,
                            "declared enum excluding null",
                            value,
                        ));
                    }
                    budget.node_size(value, pointer)
                } else if !value.is_string() {
                    Err(violation(pointer, "string or null", value))
                } else {
                    inner.validate(value, pointer, budget)
                }
            }
            BoundedNode::Null { enum_options } => {
                expect(value, pointer, NodeType::Null, budget)?;
                check_enum(enum_options.as_deref(), value, pointer)?;
                Ok(())
            }
            BoundedNode::Bool { enum_options } => {
                expect(value, pointer, NodeType::Bool, budget)?;
                check_enum(enum_options.as_deref(), value, pointer)?;
                Ok(())
            }
            BoundedNode::Integer {
                minimum,
                maximum,
                enum_options,
            } => {
                let Some(number) = value.as_i64() else {
                    return Err(violation(pointer, "integer", value));
                };
                if let Some(raw) = value.as_number()
                    && !number_in_binary64_domain(raw)
                {
                    // Exact as i64, but outside the RFC 8785 binary64
                    // domain: refusing here keeps digest, authorization and
                    // dispatch on one semantic value.
                    return Err(violation_named(
                        pointer,
                        lossless_number_expectation(),
                        value,
                    ));
                }
                if let Some(min) = minimum
                    && number < *min
                {
                    return Err(violation_named(
                        pointer,
                        &format!("integer >= {min}"),
                        value,
                    ));
                }
                if let Some(max) = maximum
                    && number > *max
                {
                    return Err(violation_named(
                        pointer,
                        &format!("integer <= {max}"),
                        value,
                    ));
                }
                check_enum(enum_options.as_deref(), value, pointer)?;
                budget.node_size(value, pointer)?;
                Ok(())
            }
            BoundedNode::Number {
                minimum,
                maximum,
                enum_options,
            } => {
                let Some(number) = value.as_f64() else {
                    return Err(violation(pointer, "number", value));
                };
                if let Some(raw) = value.as_number()
                    && !number_in_binary64_domain(raw)
                {
                    return Err(violation_named(
                        pointer,
                        lossless_number_expectation(),
                        value,
                    ));
                }
                if let Some(min) = minimum
                    && number < *min
                {
                    return Err(violation_named(pointer, &format!("number >= {min}"), value));
                }
                if let Some(max) = maximum
                    && number > *max
                {
                    return Err(violation_named(pointer, &format!("number <= {max}"), value));
                }
                check_enum(enum_options.as_deref(), value, pointer)?;
                budget.node_size(value, pointer)?;
                Ok(())
            }
            BoundedNode::String {
                min_length,
                max_length,
                enum_options,
                pattern,
            } => {
                let Some(text) = value.as_str() else {
                    return Err(violation(pointer, "string", value));
                };
                let length = text.chars().count();
                if let Some(min) = min_length
                    && length < *min
                {
                    return Err(violation_named(
                        pointer,
                        &format!("string of at least {min} characters"),
                        value,
                    ));
                }
                if let Some(max) = max_length
                    && length > *max
                {
                    return Err(violation_named(
                        pointer,
                        &format!("string of at most {max} characters"),
                        value,
                    ));
                }
                if let Some(pattern) = pattern {
                    // The compile step already proved this regular
                    // expression is valid, so this cannot fail here.
                    let matcher = regex::Regex::new(pattern)
                        .expect("schema pattern was validated at compile time");
                    if !matcher.is_match(text) {
                        return Err(violation_named(
                            pointer,
                            &format!("string matching \"/{pattern}/\""),
                            value,
                        ));
                    }
                }
                check_enum(enum_options.as_deref(), value, pointer)?;
                budget.node_size(value, pointer)?;
                Ok(())
            }
            BoundedNode::Enum { options } => {
                if !options.iter().any(|option| option == value) {
                    return Err(violation_named(
                        pointer,
                        &format!("one of [{}]", bounded_options(options)),
                        value,
                    ));
                }
                budget.node_size(value, pointer)?;
                Ok(())
            }
            BoundedNode::Array {
                items,
                min_items,
                max_items,
            } => {
                let Some(array) = value.as_array() else {
                    return Err(violation(pointer, "array", value));
                };
                budget.enter(pointer)?;
                budget.elements(array.len(), pointer)?;
                if array.len() < *min_items {
                    return Err(violation_named(
                        pointer,
                        &format!("array of at least {min_items} items"),
                        value,
                    ));
                }
                if let Some(max) = max_items
                    && array.len() > *max
                {
                    return Err(violation_named(
                        pointer,
                        &format!("array of at most {max} items"),
                        value,
                    ));
                }
                for (index, element) in array.iter().enumerate() {
                    let child = pointer.join_path(&index.to_string());
                    items.validate(element, &child, budget)?;
                }
                budget.leave();
                Ok(())
            }
            BoundedNode::Object {
                properties,
                required,
                allow_additional,
                conditional_required,
            } => {
                let Some(map) = value.as_object() else {
                    return Err(violation(pointer, "object", value));
                };
                budget.enter(pointer)?;
                budget.elements(map.len(), pointer)?;
                for name in required {
                    if !map.contains_key(name) {
                        return Err(violation_named(
                            pointer,
                            &format!("object with required field '{name}'"),
                            value,
                        ));
                    }
                }
                for (name, field) in map {
                    match properties.get(name) {
                        Some(node) => {
                            let child_pointer = pointer.join_path(name);
                            node.validate(field, &child_pointer, budget)?;
                        }
                        None if !*allow_additional => {
                            return Err(violation_named(
                                pointer,
                                "object without additional properties",
                                value,
                            ));
                        }
                        None => budget.scan_value(field, pointer)?,
                    }
                }
                for rule in conditional_required {
                    if map
                        .get(&rule.selector)
                        .and_then(Value::as_str)
                        .is_some_and(|tag| rule.values.contains(tag))
                    {
                        for name in &rule.required {
                            if !map.contains_key(name) {
                                return Err(violation_named(
                                    pointer,
                                    &format!(
                                        "object with required field '{name}' for '{}'",
                                        rule.selector
                                    ),
                                    value,
                                ));
                            }
                        }
                    }
                }
                budget.leave();
                Ok(())
            }
        }
    }
}

fn check_enum(
    options: Option<&[Value]>,
    value: &Value,
    pointer: &str,
) -> Result<(), SchemaViolation> {
    let Some(options) = options else {
        return Ok(());
    };
    if !options.iter().any(|option| option == value) {
        return Err(violation_named(
            pointer,
            &format!("one of [{}]", bounded_options(options)),
            value,
        ));
    }
    Ok(())
}

fn expect(
    value: &Value,
    pointer: &str,
    ty: NodeType,
    budget: &mut VerifyBudget,
) -> Result<(), SchemaViolation> {
    if ty.matches_value(value) {
        budget.node_size(value, pointer)?;
        Ok(())
    } else {
        Err(violation_named(pointer, type_name(ty), value))
    }
}

fn violation(pointer: &str, expected: &str, value: &Value) -> SchemaViolation {
    SchemaViolation {
        pointer: pointer.to_string(),
        expected: expected.to_string(),
        actual: bounded_value_shape(value),
    }
}

fn violation_named(pointer: &str, expected: &str, value: &Value) -> SchemaViolation {
    SchemaViolation {
        pointer: pointer.to_string(),
        expected: expected.to_string(),
        actual: bounded_value_shape(value),
    }
}

/// Expected-shape text for the binary64 admission rule.
fn lossless_number_expectation() -> &'static str {
    "a number exactly representable as an IEEE 754 binary64 value \
     (integer magnitude at most 2^53)"
}

/// True when the JSON number keeps its exact mathematical value through the
/// binary64 conversion RFC 8785 applies before digesting. Floating-point
/// spellings are stored as binary64, so they are their own value; integer
/// spellings are exact and must stay within ±[`MAX_BINARY64_INTEGER`] so
/// their canonical bytes cannot collide with a different argument.
pub(crate) fn number_in_binary64_domain(number: &Number) -> bool {
    if number.is_f64() {
        return true;
    }
    match number.as_i64() {
        Some(value) => (-MAX_BINARY64_INTEGER..=MAX_BINARY64_INTEGER).contains(&value),
        // u64 values beyond the i64 range are far outside binary64 integer
        // precision.
        None => false,
    }
}

fn type_name(ty: NodeType) -> &'static str {
    match ty {
        NodeType::Any => "any value",
        NodeType::Null => "null",
        NodeType::Bool => "boolean",
        NodeType::Integer => "integer",
        NodeType::Number => "number",
        NodeType::String => "string",
        NodeType::Array => "array",
        NodeType::Object => "object",
    }
}

impl NodeType {
    fn is_container(self) -> bool {
        matches!(self, NodeType::Array | NodeType::Object)
    }

    fn matches_value(self, value: &Value) -> bool {
        match self {
            NodeType::Any => true,
            NodeType::Null => value.is_null(),
            NodeType::Bool => value.is_boolean(),
            NodeType::Integer => value.is_i64() || value.is_u64(),
            NodeType::Number => value.is_number(),
            NodeType::String => value.is_string(),
            NodeType::Array => value.is_array(),
            NodeType::Object => value.is_object(),
        }
    }
}

fn is_primitive(value: &Value) -> bool {
    value.is_null() || value.is_boolean() || value.is_number() || value.is_string()
}

fn bounded_value_shape(value: &Value) -> String {
    if let Some(items) = value.as_array() {
        format!("array of {} items", items.len())
    } else if let Some(map) = value.as_object() {
        format!("object with {} fields", map.len())
    } else if let Some(text) = value.as_str() {
        let length = text.chars().count();
        if length > 48 {
            let preview: String = text.chars().take(48).collect();
            format!("string \"{preview}...\" ({length} chars)")
        } else {
            format!("string \"{text}\"")
        }
    } else {
        match value {
            Value::Null => "null".into(),
            Value::Bool(flag) => format!("boolean {flag}"),
            Value::Number(number) => format!("number {number}"),
            _ => "value".into(),
        }
    }
}

fn bounded_options(options: &[Value]) -> String {
    let preview: Vec<String> = options.iter().take(6).map(bounded_value_shape).collect();
    if options.len() > 6 {
        preview.join(", ") + ", ..."
    } else {
        preview.join(", ")
    }
}

fn number_from(value: &Value, keyword: &str) -> Result<f64, String> {
    let number = value
        .as_number()
        .ok_or_else(|| format!("schema '{keyword}' must be a number"))?;
    // Constraint literals obey the same binary64 domain as arguments: a
    // bound that f64 would round must never enter the compiled schema.
    if !number_in_binary64_domain(number) {
        return Err(format!(
            "schema '{keyword}' must be exactly representable as an IEEE 754 binary64 value"
        ));
    }
    number
        .as_f64()
        .ok_or_else(|| format!("schema '{keyword}' must be a finite number"))
}

fn i64_constraint_from(value: f64, keyword: &str) -> Result<i64, String> {
    // `number_from` already confined this literal to the binary64 domain, so
    // an integral value here converts to i64 without loss.
    if value.fract() != 0.0 {
        return Err(format!(
            "integer schema '{keyword}' must be an exact integer"
        ));
    }
    Ok(value as i64)
}

fn usize_from(value: &Value, keyword: &str) -> Result<usize, String> {
    let number = value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|n| u64::try_from(n).ok()))
        .ok_or_else(|| format!("schema '{keyword}' must be a non-negative integer"))?;
    usize::try_from(number).map_err(|_| format!("schema '{keyword}' exceeds usize"))
}

#[derive(Default)]
struct VerifyBudget {
    nodes: usize,
    bytes: usize,
    depth: usize,
}

impl VerifyBudget {
    fn charge(&mut self, pointer: &str) -> Result<(), SchemaViolation> {
        self.nodes += 1;
        if self.nodes > MAX_ARGUMENT_NODES {
            return Err(SchemaViolation {
                pointer: pointer.to_string(),
                expected: format!("at most {MAX_ARGUMENT_NODES} JSON nodes"),
                actual: "argument exceeded the node bound".into(),
            });
        }
        Ok(())
    }

    fn enter(&mut self, pointer: &str) -> Result<(), SchemaViolation> {
        self.depth += 1;
        if self.depth > MAX_ARGUMENT_DEPTH {
            return Err(SchemaViolation {
                pointer: pointer.to_string(),
                expected: format!("at most {MAX_ARGUMENT_DEPTH} levels of nesting"),
                actual: "argument exceeded the depth bound".into(),
            });
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn elements(&mut self, count: usize, pointer: &str) -> Result<(), SchemaViolation> {
        if count > MAX_ARGUMENT_NODES {
            return Err(SchemaViolation {
                pointer: pointer.to_string(),
                expected: format!("at most {MAX_ARGUMENT_NODES} entries"),
                actual: format!("{count} entries"),
            });
        }
        Ok(())
    }

    fn node_size(&mut self, value: &Value, pointer: &str) -> Result<(), SchemaViolation> {
        self.bytes = self.bytes.saturating_add(value_byte_estimate(value));
        if self.bytes > MAX_ARGUMENT_BYTES {
            return Err(SchemaViolation {
                pointer: pointer.to_string(),
                expected: format!("at most {MAX_ARGUMENT_BYTES} argument bytes"),
                actual: "argument exceeded the byte bound".into(),
            });
        }
        Ok(())
    }

    /// Raw bounded scan of a value the schema does not constrain further
    /// (`additionalProperties` allowed): depth, node and byte limits still
    /// apply so an untyped argument cannot smuggle unbounded structure.
    fn scan_value(&mut self, value: &Value, pointer: &str) -> Result<(), SchemaViolation> {
        self.charge(pointer)?;
        match value {
            Value::Array(items) => {
                self.enter(pointer)?;
                self.elements(items.len(), pointer)?;
                for (index, item) in items.iter().enumerate() {
                    let child = pointer.join_path(&index.to_string());
                    self.scan_value(item, &child)?;
                }
                self.leave();
                Ok(())
            }
            Value::Object(map) => {
                self.enter(pointer)?;
                self.elements(map.len(), pointer)?;
                for (name, field) in map {
                    let child = pointer.join_path(name);
                    self.scan_value(field, &child)?;
                }
                self.leave();
                Ok(())
            }
            other => {
                if let Value::Number(number) = other
                    && !number_in_binary64_domain(number)
                {
                    return Err(violation_named(
                        pointer,
                        lossless_number_expectation(),
                        other,
                    ));
                }
                self.node_size(other, pointer)
            }
        }
    }
}

fn value_byte_estimate(value: &Value) -> usize {
    match value {
        // Strings contribute their real length: the byte bound protects
        // against oversized payloads, so a long string must count in full.
        Value::String(text) => text.len().saturating_add(16),
        Value::Array(items) => items.len().saturating_mul(8).min(4096),
        Value::Object(map) => map.len().saturating_mul(16).min(4096),
        Value::Number(number) if number.is_f64() => 16,
        _ => 8,
    }
}

trait PointerExt {
    fn join_path(&self, field: &str) -> String;
}

impl PointerExt for str {
    /// Append a JSON-pointer path segment with the required `~0`/`~1`
    /// escaping for its key.
    fn join_path(&self, field: &str) -> String {
        let escaped = field.replace('~', "~0").replace('/', "~1");
        format!("{self}/{escaped}")
    }
}

/// Parse one tool-argument JSON document strictly: syntactically valid,
/// duplicate object keys rejected, and the document bounded by the same
/// depth/node/size limits used for validation. Returns the parsed value.
pub fn parse_arguments_strict(text: &str) -> Result<Value, String> {
    if text.len() > MAX_ARGUMENT_BYTES {
        return Err(format!(
            "tool arguments exceed the {MAX_ARGUMENT_BYTES}-byte bound"
        ));
    }
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let seed = StrictDeserialize {
        budget: StrictBudget::default(),
    };
    let value = serde::de::DeserializeSeed::deserialize(seed, &mut deserializer)
        .map_err(|error| format!("tool arguments are not valid strict JSON: {error}"))?;
    deserializer
        .end()
        .map_err(|error| format!("tool arguments contain trailing content: {error}"))?;
    Ok(value)
}

/// Shared depth/node accounting for one strict parse. `Rc<Cell>` lets child
/// seeds update the same counters regardless of where they were spawned.
#[derive(Clone, Default)]
struct StrictBudget {
    depth: Rc<Cell<usize>>,
    nodes: Rc<Cell<usize>>,
}

impl StrictBudget {
    fn charge(&self) -> Result<(), String> {
        let nodes = self.nodes.get() + 1;
        self.nodes.set(nodes);
        if nodes > MAX_ARGUMENT_NODES {
            return Err(format!(
                "tool arguments exceed the {MAX_ARGUMENT_NODES}-node bound"
            ));
        }
        Ok(())
    }

    fn enter(&self) -> Result<(), String> {
        let depth = self.depth.get() + 1;
        self.depth.set(depth);
        if depth > MAX_ARGUMENT_DEPTH {
            return Err(format!(
                "tool arguments exceed the {MAX_ARGUMENT_DEPTH}-level depth bound"
            ));
        }
        Ok(())
    }

    fn leave(&self) {
        self.depth.set(self.depth.get().saturating_sub(1));
    }
}

struct StrictDeserialize {
    budget: StrictBudget,
}

impl<'de> serde::de::DeserializeSeed<'de> for StrictDeserialize {
    type Value = Value;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(StrictValueVisitor {
            budget: self.budget,
        })
    }
}

/// Visitor that rebuilds a `Value` with duplicate-key rejection and bounded
/// depth/node accounting.
struct StrictValueVisitor {
    budget: StrictBudget,
}

impl<'de> serde::de::Visitor<'de> for StrictValueVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a bounded strict JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.budget.charge().map_err(serde::de::Error::custom)?;
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.budget.charge().map_err(serde::de::Error::custom)?;
        Ok(Value::Number(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.budget.charge().map_err(serde::de::Error::custom)?;
        Ok(Value::Number(value.into()))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.budget.charge().map_err(serde::de::Error::custom)?;
        Number::from_f64(value)
            .map(Value::Number)
            .ok_or_else(|| serde::de::Error::custom("non-finite number in tool arguments"))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.budget.charge().map_err(serde::de::Error::custom)?;
        Ok(Value::String(value.to_string()))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.budget.charge().map_err(serde::de::Error::custom)?;
        Ok(Value::String(value))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.budget.charge().map_err(serde::de::Error::custom)?;
        Ok(Value::Null)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.budget.charge().map_err(serde::de::Error::custom)?;
        Ok(Value::Null)
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: serde::de::SeqAccess<'de>,
    {
        self.budget.enter().map_err(serde::de::Error::custom)?;
        let mut items: Vec<Value> = Vec::new();
        while let Some(item) = sequence.next_element_seed(StrictDeserialize {
            budget: self.budget.clone(),
        })? {
            items.push(item);
        }
        self.budget.leave();
        Ok(Value::Array(items))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: serde::de::MapAccess<'de>,
    {
        self.budget.enter().map_err(serde::de::Error::custom)?;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut fields: BTreeMap<String, Value> = BTreeMap::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key.clone()) {
                return Err(serde::de::Error::custom(format!(
                    "duplicate object key '{key}' in tool arguments"
                )));
            }
            let value = map.next_value_seed(StrictDeserialize {
                budget: self.budget.clone(),
            })?;
            fields.insert(key, value);
        }
        self.budget.leave();
        Ok(Value::Object(Map::from_iter(fields)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn conditional_schema() -> Value {
        json!({"type":"object", "required":["op"], "additionalProperties":false,
            "properties":{"op":{"type":"string","enum":["search","load"]},
                "name":{"type":"string","minLength":1}},
            "allOf":[{"if":{"properties":{"op":{"enum":["load"]}},"required":["op"]},
                "then":{"required":["name"]}}]})
    }

    #[test]
    fn bounded_conditional_presence_is_enforced_and_survives_serialization() {
        let profile = compile(conditional_schema());
        assert!(profile.validate(&json!({"op":"search"})).is_ok());
        assert!(
            profile
                .validate(&json!({"op":"load","name":"fs.read"}))
                .is_ok()
        );
        assert!(profile.validate(&json!({"op":"load","name":""})).is_err());
        assert!(
            profile
                .validate(&json!({"op":"unknown","name":"fs.read"}))
                .is_err()
        );
        let mismatch = profile.validate(&json!({"op":"load"})).unwrap_err();
        assert!(mismatch.expected.contains("name"));
        let hint = profile.repair_shape(&mismatch.pointer);
        assert!(hint.to_string().contains("required_when"), "{hint}");
        let encoded = serde_json::to_value(&profile).unwrap();
        let restored: SchemaProfile = serde_json::from_value(encoded).unwrap();
        assert_eq!(restored, profile);
        assert!(restored.validate(&json!({"op":"load"})).is_err());

        // Old compiled profiles have no conditional field and remain readable.
        let old = compile(json!({"type":"object","properties":{"op":{"type":"string"}}}));
        let mut encoded = serde_json::to_value(&old).unwrap();
        encoded["root"]["Object"]
            .as_object_mut()
            .unwrap()
            .remove("conditional_required");
        let restored: SchemaProfile = serde_json::from_value(encoded).unwrap();
        assert_eq!(restored, old);
    }

    #[test]
    fn conditional_presence_rejects_unbounded_or_unsupported_logic() {
        let mut cases = Vec::new();
        for replacement in [
            json!({"properties":{"name":{"type":"string"}}}),
            json!({"required":["undeclared"]}),
            json!({"required":[]}),
        ] {
            let mut schema = conditional_schema();
            schema["allOf"][0]["then"] = replacement;
            cases.push(schema);
        }
        let mut schema = conditional_schema();
        schema["allOf"][0]["else"] = json!({"required":["name"]});
        cases.push(schema);
        let mut schema = conditional_schema();
        schema["allOf"][0]["if"]["properties"]["op"]["enum"] = json!(["unadvertised"]);
        cases.push(schema);
        let mut schema = conditional_schema();
        schema["allOf"][0]["if"]["required"] = json!([]);
        cases.push(schema);
        let mut schema = conditional_schema();
        schema["required"] = json!([]);
        cases.push(schema);
        let mut schema = conditional_schema();
        schema["allOf"] = json!(vec![schema["allOf"][0].clone(); 17]);
        cases.push(schema);
        cases.push(json!({"type":"object","anyOf":[{"type":"object"}]}));
        for schema in cases {
            assert!(SchemaProfile::compile(&schema).is_err(), "{schema}");
        }
    }

    #[test]
    fn optional_string_null_keeps_constraints_and_required_presence() {
        for types in [json!(["string", "null"]), json!(["null", "string"])] {
            let profile = compile(json!({"type":"object","required":["cwd"],
                "properties":{"cwd":{"type":types,"maxLength":3,"pattern":"^[a-z.]+$"}}}));
            valid(&profile, json!({"cwd":null}));
            valid(&profile, json!({"cwd":"."}));
            assert_eq!(invalid(&profile, json!({})).pointer, "");
            assert_eq!(invalid(&profile, json!({"cwd":false})).pointer, "/cwd");
            assert!(
                invalid(&profile, json!({"cwd":"long"}))
                    .expected
                    .contains("at most 3")
            );
            assert!(profile.validate(&json!({"cwd":"!"})).is_err());
            let hint = profile.repair_shape("/cwd");
            assert_eq!(hint["nullable"], true);
            assert_eq!(hint["max_length"], 3);
            let restored: SchemaProfile =
                serde_json::from_slice(&serde_json::to_vec(&profile).unwrap()).unwrap();
            assert_eq!(profile, restored);
            valid(&restored, json!({"cwd":null}));
        }
    }

    #[test]
    fn nullable_string_enum_never_bypasses_enum_or_value_bounds() {
        for options in [json!(["a"]), json!([null]), json!([null, "a"])] {
            let profile = compile(json!({"type":"object","properties":{"value":{
                "type":["string","null"],"enum":options,"maxLength":2}}}));
            assert_eq!(
                profile.validate(&json!({"value":null})).is_ok(),
                options.as_array().unwrap().contains(&Value::Null)
            );
            assert_eq!(
                profile.validate(&json!({"value":"a"})).is_ok(),
                options.as_array().unwrap().contains(&json!("a"))
            );
            assert!(profile.validate(&json!({"value":"b"})).is_err());
            assert!(profile.validate(&json!({"value":123})).is_err());
        }
    }

    #[test]
    fn nullable_admission_keeps_original_argument_bytes_distinct_for_authority() {
        let profile =
            compile(json!({"type":"object","properties":{"cwd":{"type":["string","null"]}}}));
        let values = [json!({}), json!({"cwd":null}), json!({"cwd":"."})];
        for value in &values {
            valid(&profile, value.clone());
        }
        let canonical = values
            .iter()
            .map(|value| crate::jcs_serialize(value).unwrap())
            .collect::<Vec<_>>();
        assert_ne!(canonical[0], canonical[1]);
        assert_ne!(canonical[1], canonical[2]);
        assert_eq!(
            values[1],
            json!({"cwd":null}),
            "validation cannot rewrite approval arguments"
        );
    }

    #[test]
    fn unsupported_type_unions_remain_fail_closed() {
        for types in [
            json!(["string"]),
            json!(["null", "null"]),
            json!(["integer", "null"]),
            json!(["string", "number"]),
            json!(["string", "null", "boolean"]),
            json!([]),
        ] {
            assert!(
                SchemaProfile::compile(
                    &json!({"type":"object","properties":{"value":{"type":types}}})
                )
                .is_err()
            );
        }
        assert!(
            SchemaProfile::compile(&json!({"type":"object","properties":{"value":{
            "type":["string","null"],"enum":[null,7]}}}))
            .is_err()
        );
        assert!(
            SchemaProfile::compile(&json!({"type":"object","properties":{"value":{
            "type":["string","null"],"anyOf":[]}}}))
            .is_err()
        );
    }

    #[test]
    fn scalar_repair_choices_are_bounded_and_still_validate() {
        for field in [
            json!({"type":"boolean","enum":[false]}),
            json!({"type":"null","enum":[null]}),
            json!({"type":"integer","enum":[1,2]}),
            json!({"type":"number","enum":[0.5,1.5]}),
            json!({"enum":[null,true,1,"one"]}),
        ] {
            let profile = compile(json!({"type":"object","required":["value"],
                "properties":{"value":field}}));
            let hint = profile.repair_shape("/value");
            assert_eq!(hint["enum_values_omitted"], 0);
            for value in hint["enum"].as_array().unwrap() {
                valid(&profile, json!({"value":value}));
            }
        }
        let mut choices: Vec<_> = (0..30).map(|i| json!(format!("choice-{i}"))).collect();
        choices.push(json!("x".repeat(200)));
        let profile = compile(json!({"type":"object","properties":{"value":{
            "type":"string","enum":choices,"description":"private annotation"
        }}}));
        let hint = profile.repair_shape("/value");
        assert_eq!(hint["enum"].as_array().unwrap().len(), 8);
        assert_eq!(hint["enum_values_omitted"], 23);
        assert!(hint.to_string().len() <= 2048);
        assert!(!hint.to_string().contains("private annotation"));
        assert!(!hint.to_string().contains(&"x".repeat(200)));
        for value in hint["enum"].as_array().unwrap() {
            valid(&profile, json!({"value":value}));
        }
    }

    fn compile(value: Value) -> SchemaProfile {
        SchemaProfile::compile(&value).expect("schema compiles")
    }

    fn valid(profile: &SchemaProfile, arguments: Value) {
        profile.validate(&arguments).expect("arguments validate");
    }

    fn invalid(profile: &SchemaProfile, arguments: Value) -> SchemaViolation {
        profile
            .validate(&arguments)
            .expect_err("arguments must fail validation")
    }

    #[test]
    fn object_required_and_additional_properties_are_enforced() {
        let profile = compile(json!({
            "type": "object",
            "properties": {"path": {"type": "string"}},
            "required": ["path"],
            "additionalProperties": false
        }));
        valid(&profile, json!({"path": "a"}));
        assert_eq!(
            invalid(&profile, json!({})).expected,
            "object with required field 'path'"
        );
        assert_eq!(
            invalid(&profile, json!({"path": "a", "extra": 1})).expected,
            "object without additional properties"
        );
    }

    #[test]
    fn missing_field_and_wrong_type_carry_pointers() {
        let profile = compile(json!({
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 50}
            },
            "required": ["path"]
        }));
        let violation = invalid(&profile, json!({"path": 7}));
        assert_eq!(violation.pointer, "/path");
        assert!(violation.expected.contains("string"), "{violation}");
        let violation = invalid(&profile, json!({"path": "x", "limit": 0}));
        assert!(violation.expected.contains("integer >= 1"), "{violation}");
    }

    #[test]
    fn arrays_items_and_bounds_are_enforced() {
        let profile = compile(json!({
            "type": "object",
            "properties": {
                "argv": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 64}
            },
            "required": ["argv"]
        }));
        valid(&profile, json!({"argv": ["cargo", "test"]}));
        assert_eq!(
            invalid(&profile, json!({"argv": []})).expected,
            "array of at least 1 items"
        );
        assert_eq!(
            invalid(&profile, json!({"argv": ["x", 2]})).pointer,
            "/argv/1"
        );
        let long: Vec<Value> = (0..65).map(|i| json!(i.to_string())).collect();
        assert!(
            invalid(&profile, json!({"argv": long}))
                .expected
                .contains("at most 64")
        );
    }

    #[test]
    fn string_lengths_and_enum_are_enforced() {
        let profile = compile(json!({
            "type": "object",
            "properties": {
                "task_id": {"type": "string", "minLength": 36},
                "mode": {"type": "string", "enum": ["normal", "resume"]}
            },
            "required": ["mode"]
        }));
        valid(
            &profile,
            json!({"mode": "normal", "task_id": "a".repeat(36)}),
        );
        let violation = invalid(&profile, json!({"mode": "restart"}));
        assert!(violation.expected.starts_with("one of ["), "{violation}");
        let violation = invalid(&profile, json!({"mode": "normal", "task_id": "short"}));
        assert!(violation.expected.contains("at least 36"), "{violation}");
    }

    #[test]
    fn unsupported_keywords_fail_compilation() {
        for schema in [
            json!({"type": "object", "properties": {"x": {"type": "string"}}, "$ref": "#"}),
            json!({"type": "object", "properties": {"x": {"anyOf": [{"type": "string"}]}}}),
            json!({"type": "object", "properties": {"x": {"type": "string", "format": "uri"}}}),
            json!({"type": "object", "properties": {"x": {"type": "string", "patternProperties": {}}}}),
        ] {
            let error = SchemaProfile::compile(&schema).unwrap_err();
            assert!(error.contains("unsupported JSON-schema keyword"), "{error}");
        }
    }

    #[test]
    fn required_may_name_unconstrained_keys() {
        // Standard JSON Schema: `required` can demand keys that `properties`
        // does not describe. The validator enforces presence only.
        let profile = compile(json!({
            "type": "object",
            "required": ["op", "name"]
        }));
        valid(&profile, json!({"op": "load", "name": "x"}));
        assert!(
            invalid(&profile, json!({"op": "load"}))
                .expected
                .contains("required field 'name'"),
            "an unconstrained required key is still enforced for presence"
        );
    }

    #[test]
    fn enum_options_must_be_primitive_and_unique() {
        assert!(
            SchemaProfile::compile(&json!({
                "type": "object",
                "properties": {"x": {"enum": [{"a": 1}]}}
            }))
            .is_err()
        );
        assert!(
            SchemaProfile::compile(&json!({
                "type": "object",
                "properties": {"x": {"type": "string", "enum": ["a", "a"]}}
            }))
            .is_err()
        );
    }

    #[test]
    fn plain_integer_profile_closes_the_2e53_canonicalization_collision() {
        // Red counterexample: 9007199254740992 (= 2^53) and 9007199254740993
        // are distinct i64 values that a plain integer profile used to accept
        // both. JCS renders numbers through binary64, where the neighbor
        // rounds down to 2^53, so both arguments hashed to identical bytes:
        // a canonicalization collision before hashing, not a SHA-256
        // collision. Admission must refuse the neighbor so every argument
        // that passes validation canonicalizes losslessly.
        let exact = json!(9007199254740992i64);
        let neighbor = json!(9007199254740993i64);
        assert_ne!(exact.as_i64(), neighbor.as_i64(), "raw i64 values differ");
        assert_eq!(exact.as_f64(), neighbor.as_f64(), "binary64 collapses them");
        let profile = compile(json!({
            "type": "object",
            "properties": {"n": {"type": "integer"}},
            "required": ["n"]
        }));
        valid(&profile, json!({"n": 9007199254740992i64}));
        let violation = invalid(&profile, json!({"n": 9007199254740993i64}));
        assert_eq!(violation.pointer, "/n");
        assert!(
            violation.expected.contains("binary64"),
            "domain refusal must name the binary64 admission rule: {violation}"
        );
    }

    #[test]
    fn negative_non_lossless_integer_is_refused_and_boundary_stays_valid() {
        let profile = compile(json!({
            "type": "object",
            "properties": {"n": {"type": "integer"}},
            "required": ["n"]
        }));
        valid(&profile, json!({"n": -9007199254740992i64}));
        let violation = invalid(&profile, json!({"n": -9007199254740993i64}));
        assert_eq!(violation.pointer, "/n");
        assert!(
            violation.expected.contains("binary64"),
            "-(2^53+1) must be refused by the same domain rule: {violation}"
        );
    }

    #[test]
    fn unconstrained_argument_numbers_obey_the_same_domain() {
        // Numbers reach the digest from every schema shape: untyped nodes,
        // `number` properties and additional properties alike. Each path
        // must refuse integers that binary64 would round.
        let number_profile = compile(json!({
            "type": "object",
            "properties": {"x": {"type": "number"}}
        }));
        valid(&number_profile, json!({"x": 9007199254740992i64}));
        assert!(
            invalid(&number_profile, json!({"x": 9007199254740993i64}))
                .expected
                .contains("binary64")
        );
        let any_profile = compile(json!({
            "type": "object",
            "properties": {"x": {}}
        }));
        valid(&any_profile, json!({"x": {"deep": [-9007199254740992i64]}}));
        assert_eq!(
            invalid(&any_profile, json!({"x": {"deep": [9007199254740993i64]}})).pointer,
            "/x/deep/0"
        );
        let additional_profile = compile(json!({
            "type": "object",
            "properties": {},
            "additionalProperties": true
        }));
        assert!(
            invalid(&additional_profile, json!({"spare": 9007199254740993i64}))
                .expected
                .contains("binary64")
        );
    }

    #[test]
    fn integer_constraints_must_be_exact_integer_literals() {
        // Constraint values take the same road as arguments: no lossy f64
        // round trip may enter the schema itself. `9007199254740993` used to
        // compile to a `minimum` of 9007199254740992 because the literal was
        // routed through binary64 first.
        let error = SchemaProfile::compile(&json!({
            "type": "object",
            "properties": {"n": {"type": "integer", "minimum": 9007199254740993i64}}
        }))
        .unwrap_err();
        assert!(error.contains("minimum"), "{error}");
        let error = SchemaProfile::compile(&json!({
            "type": "object",
            "properties": {"n": {"type": "integer", "maximum": -9007199254740993i64}}
        }))
        .unwrap_err();
        assert!(error.contains("maximum"), "{error}");
        // A fractional literal is not an integer constraint at all.
        assert!(
            SchemaProfile::compile(&json!({
                "type": "object",
                "properties": {"n": {"type": "integer", "minimum": 1.5}}
            }))
            .is_err()
        );
        let profile = compile(json!({
            "type": "object",
            "properties": {
                "n": {"type": "integer", "minimum": -9007199254740992i64, "maximum": 9007199254740992i64}
            }
        }));
        valid(&profile, json!({"n": 0}));
        assert!(
            invalid(&profile, json!({"n": 9007199254740993i64}))
                .expected
                .contains("binary64")
        );
    }

    #[test]
    fn number_constraints_and_enum_options_obey_the_binary64_domain() {
        let error = SchemaProfile::compile(&json!({
            "type": "object",
            "properties": {"x": {"type": "number", "maximum": 9007199254740993i64}}
        }))
        .unwrap_err();
        assert!(error.contains("maximum"), "{error}");
        let error = SchemaProfile::compile(&json!({
            "type": "object",
            "properties": {"m": {"enum": [1, 9007199254740993i64]}}
        }))
        .unwrap_err();
        assert!(error.contains("enum"), "{error}");
        // In-domain floats and integers keep compiling as before.
        let profile = compile(json!({
            "type": "object",
            "properties": {"x": {"type": "number", "minimum": 0.5, "maximum": 9007199254740992i64}}
        }));
        valid(&profile, json!({"x": 0.75}));
    }

    #[test]
    fn integer_accepts_only_json_integers() {
        let profile = compile(json!({
            "type": "object",
            "properties": {"n": {"type": "integer"}},
            "required": ["n"]
        }));
        valid(&profile, json!({"n": 3}));
        assert!(
            invalid(&profile, json!({"n": 3.0}))
                .expected
                .contains("integer"),
            "a float literal is not an integer"
        );
    }

    #[test]
    fn string_pattern_is_enforced_and_invalid_regex_fails_compile() {
        let profile = compile(json!({
            "type": "object",
            "properties": {"rev": {"type": "string", "pattern": "^[0-9a-f]{64}$"}},
            "required": ["rev"]
        }));
        valid(&profile, json!({"rev": "a".repeat(64)}));
        assert!(
            invalid(&profile, json!({"rev": "abc"}))
                .expected
                .contains("matching"),
            "pattern mismatch must be a typed violation"
        );
        assert!(
            SchemaProfile::compile(&json!({
                "type": "object",
                "properties": {"x": {"type": "string", "pattern": "("}}
            }))
            .is_err(),
            "an invalid regex must fail capability admission"
        );
    }

    #[test]
    fn boolean_enum_survives_compile_into_validation() {
        // SCHEMA_CASES.json `boolean_enum_is_enforced`: the compiler read and
        // checked `enum` on `{"type":"boolean"}` but dropped the allowed set
        // when building the node, so `true` passed an `enum:[false]` gate.
        // The allowed set must reach validation on every primitive type.
        let profile = compile(json!({
            "type": "object",
            "properties": {"flag": {"type": "boolean", "enum": [false]}},
            "required": ["flag"]
        }));
        valid(&profile, json!({"flag": false}));
        let violation = invalid(&profile, json!({"flag": true}));
        assert_eq!(violation.pointer, "/flag");
        assert!(
            violation.expected.starts_with("one of ["),
            "boolean enum mismatch must be a typed violation: {violation}"
        );
        let inverse = compile(json!({
            "type": "object",
            "properties": {"flag": {"type": "boolean", "enum": [true]}}
        }));
        valid(&inverse, json!({"flag": true}));
        assert!(
            invalid(&inverse, json!({"flag": false}))
                .expected
                .starts_with("one of [")
        );
        let null_enum = compile(json!({
            "type": "object",
            "properties": {"unit": {"type": "null", "enum": [null]}}
        }));
        valid(&null_enum, json!({"unit": null}));
    }

    #[test]
    fn typeless_constraint_keywords_fail_compilation() {
        // SCHEMA_CASES.json `nested_typeless_pattern` /
        // `nested_typeless_required`: a typeless node supports only `enum`
        // (plus annotations); any other constraint keyword must fail
        // capability admission instead of compiling to an unconstrained Any
        // that silently drops the rule.
        for schema in [
            json!({"type": "object", "properties": {"s": {"pattern": "^ok$"}}}),
            json!({"type": "object", "properties": {"child": {"properties": {"x": {"type": "string"}}, "required": ["x"]}}}),
            json!({"type": "object", "properties": {"s": {"minLength": 2}}}),
            json!({"type": "object", "properties": {"n": {"minimum": 1}}}),
            json!({"type": "object", "properties": {"a": {"items": {"type": "string"}}}}),
            json!({"type": "object", "properties": {"a": {"minItems": 1}}}),
            json!({"type": "object", "properties": {"o": {"additionalProperties": false}}}),
            // `enum` alone is executable on a typeless node; combining it
            // with a shape constraint is not.
            json!({"type": "object", "properties": {"e": {"enum": ["a"], "pattern": "^a$"}}}),
        ] {
            let error = SchemaProfile::compile(&schema)
                .err()
                .unwrap_or_else(|| panic!("typeless constraint must fail compile: {schema}"));
            assert!(
                error.contains("typeless"),
                "must name the typeless-node rule: {error}"
            );
        }
    }

    #[test]
    fn typeless_enum_only_nodes_stay_executable() {
        let profile = compile(json!({
            "type": "object",
            "properties": {"mode": {"enum": ["normal", "resume"]}}
        }));
        valid(&profile, json!({"mode": "normal"}));
        let violation = invalid(&profile, json!({"mode": "restart"}));
        assert!(violation.expected.starts_with("one of ["), "{violation}");
        // A truly empty schema stays an unconstrained (but bounded) node.
        valid(
            &compile(json!({"type": "object", "properties": {"x": {}}})),
            json!({"x": 1}),
        );
    }

    #[test]
    fn empty_enum_fails_compilation() {
        // The JSON Schema meta-schema requires a non-empty `enum`; an empty
        // option set admits no value and is refused at admission instead of
        // compiling into an always-refusing gate.
        let error = SchemaProfile::compile(&json!({
            "type": "object",
            "properties": {"x": {"enum": []}}
        }))
        .unwrap_err();
        assert!(error.contains("empty"), "{error}");
    }

    #[test]
    fn primitive_schema_rejects_container_keywords() {
        assert!(
            SchemaProfile::compile(&json!({
                "type": "object",
                "properties": {"x": {"type": "string", "items": {"type": "string"}}}
            }))
            .is_err()
        );
    }

    #[test]
    fn depth_and_size_overflow_fail_closed() {
        let profile = compile(json!({
            "type": "object",
            "properties": {},
            "additionalProperties": true
        }));
        // Layers built by hand: `json!` macro expansion places the variable
        // by move, so an explicit loop is needed to reach depth 40.
        let mut deep = Value::Null;
        for _ in 0..40 {
            deep = Value::Object(Map::from_iter([("a".to_string(), deep)]));
        }
        let violation = invalid(
            &profile,
            Value::Object(Map::from_iter([("a".to_string(), deep)])),
        );
        assert_eq!(
            violation.actual, "argument exceeded the depth bound",
            "{violation}"
        );
        let huge = json!({"blob": "x".repeat(MAX_ARGUMENT_BYTES + 1)});
        let violation = invalid(&profile, huge);
        assert!(violation.expected.contains("byte"), "{violation}");
    }

    #[test]
    fn strict_parser_rejects_duplicate_keys() {
        let error = parse_arguments_strict(r#"{"a":1,"a":2}"#).unwrap_err();
        assert!(error.contains("duplicate object key 'a'"), "{error}");
        let error = parse_arguments_strict(r#"{"nested":{"x":1,"x":2}}"#).unwrap_err();
        assert!(error.contains("duplicate object key 'x'"), "{error}");
        let parsed = parse_arguments_strict(r#"{"a":1,"b":[1,2,3]}"#).unwrap();
        assert_eq!(parsed, json!({"a": 1, "b": [1, 2, 3]}));
        assert!(
            parse_arguments_strict(r#"{"a":1} trailing"#)
                .unwrap_err()
                .contains("trailing")
        );
    }

    #[test]
    fn strict_parser_bounds_depth_and_size() {
        let mut deep = String::new();
        for _ in 0..40 {
            deep.push_str(r#"{"a":"#);
        }
        deep.push_str("null");
        for _ in 0..40 {
            deep.push('}');
        }
        assert!(
            parse_arguments_strict(&deep).is_err(),
            "depth overflow must fail closed"
        );
        let huge = format!(r#"{{"blob":"{}"}}"#, "x".repeat(MAX_ARGUMENT_BYTES + 1));
        assert!(parse_arguments_strict(&huge).is_err());
    }
}
