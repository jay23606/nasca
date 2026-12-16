//! Canonical JSON Pointer (RFC 6901) identity seam shared by T4.1/T4.3.
//!
//! `core::merge` identifies elements by an opaque `Pointer = u64`; the
//! mapping from canonical RFC 6901 pointer strings to those identities (and
//! back) lives here so assembly (`io::openapi_emit`, T4.1) and fragment
//! submission (`app`, T4.3) agree on one spelling and one collision
//! discipline.
//!
//! # Canonical pointer spelling
//!
//! There is exactly ONE spelling per element, and every reference token is
//! escaped with [`escape_token`] (`~` → `~0`, `/` → `~1`):
//!
//! - **Schema elements** live under `/components/schemas/{name}`:
//!   - `/components/schemas/{name}` — the schema declaration itself;
//!   - `/components/schemas/{name}/description` — its optional description;
//!   - `/components/schemas/{name}/properties/{property}` — one property;
//!   - nested object fields append `/properties/{property}`;
//!   - array item schemas append `/items`.
//! - **Security scheme elements** live under
//!   `/components/securitySchemes/{name}` (lifted from verified route
//!   `security` requirements and extra scheme declarations).
//! - **Route elements** live under `/paths/{method+path}`, where the single
//!   operation reference token is the canonical target key
//!   `{METHOD} {path}` (for example `POST /api/runs`), escaped:
//!   `/paths/POST ~1api~1runs`. Sub-pointers append one reference token per
//!   OpenAPI field:
//!   - `/parameters/{index}`
//!   - `/requestBody`
//!   - `/responses/{status}` (status key as declared: `200`, `default`, ...)
//!   - `/responses/{status}/headers/{header}`
//!   - `/security`
//!   - `/summary`, `/description`
//!   - inline request/response object fields extend the route scheme with
//!     `/properties/{property}` (and nested `/properties/...` / `/items`)
//!     beneath `/requestBody` or `/responses/{status}`;
//!   - nested header fields extend `/responses/{status}/headers/{header}`
//!     with `/properties/{property}` (and nested `/properties/...` /
//!     `/items`).
//!
//! In the schema scheme, `{name}`/`{property}` stand for the escaped
//! schema/property name, not literal braces.
//!
//! # Static fallback path convention
//!
//! The rust-axum adapter reports an axum `.fallback(...)` / `.fallback_service`
//! catch-all route under the literal path `/*` (`FALLBACK_PATH`) with
//! transport `static_fallback`. `/*` is **not** OpenAPI path templating
//! (OpenAPI templates use `{param}`; `*` has no wildcard meaning in a path
//! key): it is nasca's fixed spelling for the otherwise-unmatched fallback
//! handler, and the emitter renders it under the literal path key `/*` with
//! `x-transport: static_fallback`. Its operation pointer is therefore
//! `/paths/GET ~1*` (`*` needs no RFC 6901 escaping, `/` does).
//!
//! # Identity and collision discipline
//!
//! [`pointer_id`] is FNV-1a over the exact canonical spelling, the same
//! discipline as `adapters::route_path_identity`: in-process and stable
//! across releases, but a 64-bit hash is not collision-free. Callers that
//! map pointers into `core::merge`'s `Pointer = u64` and back MUST keep a
//! bidirectional [`PointerRegistry`] for the run and treat a collision
//! between two different canonical spellings as an error
//! ([`PointerError::Collision`]) rather than silently merging two elements.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use crate::core::evidence::ElementKind;
use crate::core::fragment::{Citation, DraftFragment, PropertyDraft, SchemaFragment};

/// Failure of a pointer spelling or pointer identity operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerError {
    /// Two distinct canonical pointer spellings hash to the same 64-bit
    /// identity; the registry refuses to conflate them.
    Collision {
        /// The new spelling that collided.
        pointer: String,
        /// The spelling that already owns the identity.
        existing: String,
    },
    /// A reference token contains a `~` not followed by `0` or `1`
    /// (malformed RFC 6901 escape).
    InvalidEscape {
        /// The rejected reference token.
        token: String,
    },
}

impl fmt::Display for PointerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Collision { pointer, existing } => write!(
                f,
                "pointer identity collision between {pointer:?} and {existing:?}"
            ),
            Self::InvalidEscape { token } => {
                write!(f, "invalid RFC 6901 escape in reference token {token:?}")
            }
        }
    }
}

impl std::error::Error for PointerError {}

/// Deterministic 64-bit identity of a canonical RFC 6901 pointer string:
/// FNV-1a over its bytes.
///
/// `pointer` must already be in the canonical spelling documented in the
/// module docs (build it with [`schema_pointer`], [`route_pointer`], and
/// [`append_token`]); the hash is computed over the string as given. See the
/// module docs for the collision assumption and why callers keep a
/// [`PointerRegistry`].
#[must_use]
pub fn pointer_id(pointer: &str) -> u64 {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET_BASIS;
    for byte in pointer.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Escape one RFC 6901 reference token: `~` becomes `~0`, then `/` becomes
/// `~1`.
#[must_use]
pub fn escape_token(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for ch in token.chars() {
        match ch {
            '~' => out.push_str("~0"),
            '/' => out.push_str("~1"),
            other => out.push(other),
        }
    }
    out
}

/// Inverse of [`escape_token`]: `~1` becomes `/` and `~0` becomes `~`.
///
/// A `~` followed by anything other than `0` or `1` is rejected with
/// [`PointerError::InvalidEscape`] (fail closed).
pub fn unescape_token(token: &str) -> Result<String, PointerError> {
    let mut out = String::with_capacity(token.len());
    let mut chars = token.chars();
    while let Some(ch) = chars.next() {
        if ch != '~' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('0') => out.push('~'),
            Some('1') => out.push('/'),
            _ => {
                return Err(PointerError::InvalidEscape {
                    token: token.to_owned(),
                });
            }
        }
    }
    Ok(out)
}

/// Append one escaped reference token to a pointer:
/// `append_token("/components/schemas/Run", "properties")` →
/// `/components/schemas/Run/properties`.
#[must_use]
pub fn append_token(pointer: &str, token: &str) -> String {
    let mut out = String::with_capacity(pointer.len() + 1 + token.len());
    out.push_str(pointer);
    out.push('/');
    out.push_str(&escape_token(token));
    out
}

/// Canonical pointer of a shared component schema declaration:
/// `/components/schemas/{name}`.
#[must_use]
pub fn schema_pointer(name: &str) -> String {
    append_token(
        &append_token(&append_token("", "components"), "schemas"),
        name,
    )
}

/// Canonical pointer of a lifted security scheme component:
/// `/components/securitySchemes/{name}`.
#[must_use]
pub fn security_scheme_pointer(name: &str) -> String {
    append_token(
        &append_token(&append_token("", "components"), "securitySchemes"),
        name,
    )
}

/// Canonical pointer of a route operation: `/paths/{METHOD} {path}` with the
/// operation target key escaped as one RFC 6901 reference token (for example
/// `POST /api/runs` → `/paths/POST ~1api~1runs`).
#[must_use]
pub fn route_pointer(method: &str, path: &str) -> String {
    let operation = format!("{method} {path}");
    append_token(&append_token("", "paths"), &operation)
}

/// Bidirectional map between canonical pointer spellings and their 64-bit
/// identities, with collision detection.
///
/// Same discipline as the route-path identity contract: [`Self::intern`]
/// returns the existing identity for a known spelling, allocates the FNV-1a
/// identity for a new spelling, and returns [`PointerError::Collision`] when
/// a new spelling hashes to an identity already owned by a different
/// spelling. [`Self::spelling`] is the reverse lookup `core::merge` needs to
/// emit the JSON Pointer for an assembled `Pointer`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PointerRegistry {
    by_pointer: HashMap<String, u64>,
    by_id: HashMap<u64, String>,
}

impl PointerRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Intern `pointer`, returning its stable identity.
    ///
    /// Re-interning the same spelling is idempotent. A different spelling
    /// that hashes to an already-owned identity fails with
    /// [`PointerError::Collision`].
    pub fn intern(&mut self, pointer: &str) -> Result<u64, PointerError> {
        if let Some(id) = self.by_pointer.get(pointer) {
            return Ok(*id);
        }
        let id = pointer_id(pointer);
        if let Some(existing) = self.by_id.get(&id)
            && existing != pointer
        {
            return Err(PointerError::Collision {
                pointer: pointer.to_owned(),
                existing: existing.clone(),
            });
        }
        self.by_pointer.insert(pointer.to_owned(), id);
        self.by_id.insert(id, pointer.to_owned());
        Ok(id)
    }

    /// The identity of `pointer`, if it has been interned.
    #[must_use]
    pub fn id_of(&self, pointer: &str) -> Option<u64> {
        self.by_pointer.get(pointer).copied()
    }

    /// The canonical spelling that owns `id`, if any.
    #[must_use]
    pub fn spelling(&self, id: u64) -> Option<&str> {
        self.by_id.get(&id).map(String::as_str)
    }

    /// Number of interned pointers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_pointer.len()
    }

    /// Whether no pointer has been interned.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_pointer.is_empty()
    }
}

/// One flattened element of a [`DraftFragment`], in deterministic fragment
/// order.
///
/// This is the shared seam between `app` submission (T4.3, which assigns
/// evidence from the citation gate) and `core::merge` / `io::openapi_emit`
/// assembly (T4.1, which joins pointer entries into the canonical table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FragmentElement {
    /// Canonical pointer spelling (see the module docs).
    pub pointer: String,
    /// Element kind at this pointer, when the fragment alone determines it.
    ///
    /// `None` for the schema declaration and its properties/items: whether a
    /// schema property is a `requestField` or a `responseField` depends on
    /// the referencing operation (T4.3 decides at the use site). Description
    /// annotations are `Some(ElementKind::Description)`.
    pub kind: Option<ElementKind>,
    /// The element's citation, when it carries one. Descriptions are uncited
    /// (inferred-only under a verified parent).
    pub citation: Option<Citation>,
    /// Canonical pointer spelling of the `$ref` target, when the element
    /// references a shared schema (route fragments only; TODO(T4.3)).
    pub ref_target: Option<String>,
}

/// Flatten a [`DraftFragment`] into its canonical pointer entries.
///
/// Schema fragments are flattened completely (declaration, description,
/// properties, nested properties, array items). Route fragments are a
/// documented TODO for T4.3: the pointer spelling above is already fixed, but
/// element kinds and `$ref` targets are assigned when T4.3 builds the
/// citation-gate batch, so route flattening currently returns an empty
/// skeleton vector.
#[must_use]
pub fn flatten_fragment(fragment: &DraftFragment) -> Vec<FragmentElement> {
    match fragment {
        DraftFragment::Schema(schema) => flatten_schema_fragment(schema),
        // TODO(T4.3): flatten route fragments to `/paths/{METHOD} {path}/...`
        // pointers with concrete kinds (`Param`, `RequestField`,
        // `ResponseField`, `StatusCode`, `Header`, `Security`, `Description`)
        // and `$ref` targets.
        DraftFragment::Route(_) => Vec::new(),
    }
}

/// Flatten a schema fragment into its canonical pointer entries:
/// declaration, optional description, and every property/item subtree.
#[must_use]
pub fn flatten_schema_fragment(schema: &SchemaFragment) -> Vec<FragmentElement> {
    let base = schema_pointer(&schema.name);
    let mut out = Vec::new();
    out.push(FragmentElement {
        pointer: base.clone(),
        kind: None,
        citation: Some(schema.citation.clone()),
        ref_target: None,
    });
    if schema.description.is_some() {
        out.push(description_element(&base));
    }
    if !schema.properties.is_empty() {
        let properties = append_token(&base, "properties");
        for (name, property) in &schema.properties {
            flatten_property(append_token(&properties, name), property, &mut out);
        }
    }
    out
}

fn flatten_property(pointer: String, property: &PropertyDraft, out: &mut Vec<FragmentElement>) {
    out.push(FragmentElement {
        pointer: pointer.clone(),
        kind: None,
        citation: Some(property.citation.clone()),
        ref_target: None,
    });
    if property.description.is_some() {
        out.push(description_element(&pointer));
    }
    if !property.properties.is_empty() {
        let properties = append_token(&pointer, "properties");
        for (name, nested) in &property.properties {
            flatten_property(append_token(&properties, name), nested, out);
        }
    }
    if let Some(items) = &property.items {
        flatten_property(append_token(&pointer, "items"), items, out);
    }
}

fn description_element(pointer: &str) -> FragmentElement {
    FragmentElement {
        pointer: append_token(pointer, "description"),
        kind: Some(ElementKind::Description),
        citation: None,
        ref_target: None,
    }
}

/// Flatten the properties of a schema fragment keyed by canonical pointer
/// spelling, for callers that need lookup rather than order.
#[must_use]
pub fn flatten_schema_fragment_by_pointer(
    schema: &SchemaFragment,
) -> BTreeMap<String, FragmentElement> {
    flatten_schema_fragment(schema)
        .into_iter()
        .map(|element| (element.pointer.clone(), element))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::fragment::SchemaType;
    use crate::core::fragment::SourceKind;

    fn citation(file: &str, line: u32) -> Citation {
        Citation {
            file: file.to_owned(),
            start_line: line,
            end_line: line,
            snippet: "snippet".to_owned(),
        }
    }

    #[test]
    fn token_escaping_roundtrips_and_rejects_malformed() {
        assert_eq!(escape_token("a/b~c"), "a~1b~0c");
        assert_eq!(escape_token("plain"), "plain");
        assert_eq!(unescape_token("a~1b~0c").expect("unescape"), "a/b~c");
        assert_eq!(unescape_token("plain").expect("unescape"), "plain");
        assert_eq!(
            unescape_token("bad~2escape"),
            Err(PointerError::InvalidEscape {
                token: "bad~2escape".to_owned()
            })
        );
        assert_eq!(
            unescape_token("trailing~"),
            Err(PointerError::InvalidEscape {
                token: "trailing~".to_owned()
            })
        );
        for raw in ["", "a", "a/b", "~", "~1", "x/~0/y", "POST /api/runs/{id}"] {
            assert_eq!(
                unescape_token(&escape_token(raw)).expect("roundtrip"),
                raw,
                "token {raw:?}"
            );
        }
    }

    #[test]
    fn canonical_pointer_spellings() {
        assert_eq!(
            schema_pointer("RunSummary"),
            "/components/schemas/RunSummary"
        );
        assert_eq!(
            schema_pointer("weird/name~x"),
            "/components/schemas/weird~1name~0x"
        );
        assert_eq!(
            route_pointer("POST", "/api/runs"),
            "/paths/POST ~1api~1runs"
        );
        assert_eq!(route_pointer("GET", "/"), "/paths/GET ~1");
        assert_eq!(
            append_token("/components/schemas/RunSummary", "properties"),
            "/components/schemas/RunSummary/properties"
        );
        assert_eq!(
            append_token("/components/schemas/RunSummary/properties", "a/b"),
            "/components/schemas/RunSummary/properties/a~1b"
        );
        assert_eq!(
            security_scheme_pointer("operator/Passcode~1"),
            "/components/securitySchemes/operator~1Passcode~01"
        );
        // Static fallback convention: literal `/*` path key (not OpenAPI
        // templating) escaped as one operation token.
        assert_eq!(route_pointer("GET", "/*"), "/paths/GET ~1*");
    }

    #[test]
    fn pointer_id_is_stable_and_distinct_for_distinct_spellings() {
        let a = pointer_id("/components/schemas/RunSummary");
        assert_eq!(a, pointer_id("/components/schemas/RunSummary"));
        assert_ne!(a, pointer_id("/components/schemas/CreateRunRequest"));
        assert_ne!(
            pointer_id(&schema_pointer("RunSummary")),
            pointer_id(&route_pointer("POST", "/api/runs"))
        );
        // Raw and escaped spellings are different identities: callers must
        // use the canonical constructors.
        assert_ne!(
            pointer_id("/paths/POST /api/runs"),
            pointer_id("/paths/POST ~1api~1runs")
        );
    }

    #[test]
    fn registry_interning_is_idempotent_bidirectional_and_detects_collisions() {
        let mut registry = PointerRegistry::new();
        assert!(registry.is_empty());

        let run = "/components/schemas/RunSummary".to_owned();
        let route = route_pointer("POST", "/api/runs");
        let run_id = registry.intern(&run).expect("intern schema");
        assert_eq!(run_id, pointer_id(&run));
        assert_eq!(registry.intern(&run).expect("re-intern"), run_id);
        let route_id = registry.intern(&route).expect("intern route");
        assert_ne!(run_id, route_id);

        assert_eq!(registry.len(), 2);
        assert!(!registry.is_empty());
        assert_eq!(registry.id_of(&run), Some(run_id));
        assert_eq!(registry.spelling(run_id), Some(run.as_str()));
        assert_eq!(registry.id_of(&route), Some(route_id));
        assert_eq!(registry.spelling(route_id), Some(route.as_str()));
        assert_eq!(registry.id_of("/components/schemas/Other"), None);
        assert_eq!(registry.spelling(0), None);

        // Force a hash collision: claim the identity of `other` for a
        // different spelling, then try to intern `other`.
        let other = "/components/schemas/Collision".to_owned();
        let other_id = pointer_id(&other);
        registry.by_pointer.insert("spoofed".to_owned(), other_id);
        registry.by_id.insert(other_id, "spoofed".to_owned());
        assert_eq!(
            registry.intern(&other),
            Err(PointerError::Collision {
                pointer: other,
                existing: "spoofed".to_owned(),
            })
        );
        // The colliding spelling was not recorded.
        assert_eq!(registry.id_of("/components/schemas/Collision"), None);
    }

    #[test]
    fn flatten_schema_fragment_emits_canonical_pointers_in_order() {
        let mut nested_properties = BTreeMap::new();
        nested_properties.insert(
            "label".to_owned(),
            PropertyDraft {
                schema_type: SchemaType::String,
                required: true,
                citation: citation("sim/src/domain.rs", 131),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let mut properties = BTreeMap::new();
        properties.insert(
            "nested".to_owned(),
            PropertyDraft {
                schema_type: SchemaType::Object,
                required: false,
                citation: citation("sim/src/domain.rs", 130),
                description: Some("Nested metadata.".to_owned()),
                properties: nested_properties,
                items: None,
            },
        );
        properties.insert(
            "tags".to_owned(),
            PropertyDraft {
                schema_type: SchemaType::Array,
                required: false,
                citation: citation("sim/src/domain.rs", 132),
                description: None,
                properties: BTreeMap::new(),
                items: Some(Box::new(PropertyDraft {
                    schema_type: SchemaType::String,
                    required: false,
                    citation: citation("sim/src/domain.rs", 133),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                })),
            },
        );
        let schema = SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: citation("sim/src/domain.rs", 120),
            description: Some("Summary metadata for a simulation run.".to_owned()),
            properties,
        };

        let elements = flatten_fragment(&DraftFragment::Schema(schema.clone()));
        let pointers: Vec<&str> = elements.iter().map(|e| e.pointer.as_str()).collect();
        assert_eq!(
            pointers,
            [
                "/components/schemas/RunSummary",
                "/components/schemas/RunSummary/description",
                "/components/schemas/RunSummary/properties/nested",
                "/components/schemas/RunSummary/properties/nested/description",
                "/components/schemas/RunSummary/properties/nested/properties/label",
                "/components/schemas/RunSummary/properties/tags",
                "/components/schemas/RunSummary/properties/tags/items",
            ]
        );

        // Declaration and properties carry their citations; descriptions are
        // inferred-only and uncited.
        assert_eq!(
            elements[0].citation,
            Some(citation("sim/src/domain.rs", 120))
        );
        assert_eq!(elements[0].kind, None);
        assert_eq!(elements[1].kind, Some(ElementKind::Description));
        assert_eq!(elements[1].citation, None);
        assert_eq!(
            elements[5].citation,
            Some(citation("sim/src/domain.rs", 132))
        );
        assert_eq!(
            elements[6].citation,
            Some(citation("sim/src/domain.rs", 133))
        );
        assert!(elements.iter().all(|e| e.ref_target.is_none()));

        // Every flattened pointer interns uniquely.
        let mut registry = PointerRegistry::new();
        let ids: Vec<u64> = elements
            .iter()
            .map(|element| registry.intern(&element.pointer).expect("intern"))
            .collect();
        assert_eq!(registry.len(), elements.len());
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), ids.len());

        let by_pointer = flatten_schema_fragment_by_pointer(&schema);
        assert_eq!(by_pointer.len(), elements.len());
        assert!(by_pointer.contains_key("/components/schemas/RunSummary/properties/tags/items"));
    }

    #[test]
    fn flatten_schema_fragment_omits_absent_descriptions_and_properties() {
        let schema = SchemaFragment {
            task_id: "schema:Empty".to_owned(),
            name: "Empty".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: citation("sim/src/domain.rs", 1),
            description: None,
            properties: BTreeMap::new(),
        };
        let elements = flatten_schema_fragment(&schema);
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].pointer, "/components/schemas/Empty");
    }

    #[test]
    fn route_fragment_flattening_is_a_documented_t4_3_todo() {
        // Skeleton behaviour until T4.3 assigns route element kinds and refs.
        let route = crate::core::fragment::RouteFragment {
            task_id: "route:GET /health".to_owned(),
            method: crate::core::discovery::Method::Get,
            path: "/health".to_owned(),
            transport: crate::core::discovery::Transport::Http,
            operation_citation: citation("sim/src/server.rs", 1),
            handler_citation: citation("sim/src/server.rs", 2),
            summary: None,
            description: None,
            security: None,
            parameters: Vec::new(),
            request_body: None,
            responses: BTreeMap::from([(
                "200".to_owned(),
                crate::core::fragment::ResponseDraft {
                    content_type: None,
                    schema_ref: None,
                    properties: BTreeMap::new(),
                    headers: BTreeMap::new(),
                    citation: citation("sim/src/server.rs", 3),
                    description: None,
                },
            )]),
        };
        let elements = flatten_fragment(&DraftFragment::Route(Box::new(route)));
        assert!(elements.is_empty());
    }
}
