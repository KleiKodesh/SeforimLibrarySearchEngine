//! The schema a host declares when it creates an index.
//!
//! The engine holds no field names of its own: a host names its fields, gives
//! each a type and options, and says which field plays which role (see
//! [`Role`]). The spec is stored beside the index and read back on open, so
//! every capability resolves its fields from it.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tantivy::schema::{
    BytesOptions, FacetOptions, Field, IndexRecordOption, NumericOptions, Schema, SchemaBuilder, TextFieldIndexing,
    TextOptions,
};
use tantivy::{IndexSettings, IndexSortByField, Order};

use crate::{Error, Result};

/// The file the spec is stored in, beside the index.
pub const SCHEMA_FILE: &str = "schema_spec.json";

/// A field's value type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    U64,
    I64,
    F64,
    /// A string: tokenized by `tokenizer` (`"raw"` keeps the whole value as
    /// one term), or fed already tokenized by the host.
    Text,
    /// A hierarchical path (`/a/b/c`); a term matches a path and all below it.
    Facet,
    Bytes,
}

/// One declared field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldSpec {
    pub name: String,
    #[serde(rename = "type")]
    pub field_type: FieldType,
    /// Searchable through the term dictionary (text, numbers, bytes; a facet
    /// always is).
    #[serde(default)]
    pub indexed: bool,
    /// A column read per document (numbers, bytes; text as its raw value).
    #[serde(default)]
    pub fast: bool,
    /// Kept in the document store and returned by a document read.
    #[serde(default)]
    pub stored: bool,
    /// Text only: postings keep term frequencies and positions.
    #[serde(default)]
    pub positions: bool,
    /// Text only: the tokenizer's registered name. Default `"raw"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer: Option<String>,
}

/// What a field is FOR. A capability asks the spec for a role's field and
/// never knows the field's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The document's unique u64 key (fast + indexed).
    Key,
    /// The u64 the index is sorted by (fast); documents come back in its order.
    Sort,
    /// The u64 a search filters and counts by (fast).
    Group,
    /// The u64 naming the scope a same-scope search stays inside (fast).
    Scope,
    /// The u64 of per-document flag bits (fast).
    Flags,
    /// The text field the word capabilities (walks, snippets, sidecar) run on.
    Text,
    /// Written by the engine: a u64 (indexed) holding one term on every
    /// document whose text carries an attached mark (vocalized search).
    Marked,
    /// Written by the engine: a u64 (fast), position + 1 of the text's first
    /// content word (cross-document phrases; 0 = no content word).
    FirstWord,
    /// Written by the engine: a u64 (fast), position + 1 of the text's last
    /// content word.
    LastWord,
}

/// The schema a host declares at index creation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaSpec {
    pub fields: Vec<FieldSpec>,
    /// Role -> field name.
    #[serde(default)]
    pub roles: BTreeMap<Role, String>,
}

impl SchemaSpec {
    /// Parses a spec from its JSON form and validates it.
    pub fn from_json(json: &str) -> Result<SchemaSpec> {
        let spec: SchemaSpec = serde_json::from_str(json).map_err(|e| Error::Unsupported(format!("schema spec: {e}")))?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a schema spec serializes")
    }

    pub fn field(&self, name: &str) -> Option<&FieldSpec> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// The name of the field playing `role`, when one was declared.
    pub fn role(&self, role: Role) -> Option<&str> {
        self.roles.get(&role).map(String::as_str)
    }

    /// Checks names, option combinations and role targets.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(Error::Unsupported(format!("schema spec: {m}")));
        if self.fields.is_empty() {
            return bad("no fields".into());
        }
        for (i, f) in self.fields.iter().enumerate() {
            if f.name.is_empty() {
                return bad("a field has no name".into());
            }
            if self.fields[..i].iter().any(|g| g.name == f.name) {
                return bad(format!("field '{}' is declared twice", f.name));
            }
            let text = f.field_type == FieldType::Text;
            if !text && (f.positions || f.tokenizer.is_some()) {
                return bad(format!("field '{}': positions and tokenizer apply to text only", f.name));
            }
            if text && f.positions && !f.indexed {
                return bad(format!("field '{}': positions need an indexed field", f.name));
            }
            if f.field_type == FieldType::Facet && f.fast {
                return bad(format!("field '{}': a facet is not a fast field", f.name));
            }
            if !f.indexed && !f.fast && !f.stored && f.field_type != FieldType::Facet {
                return bad(format!("field '{}' is neither indexed, fast nor stored", f.name));
            }
        }
        for (role, name) in &self.roles {
            let Some(f) = self.field(name) else {
                return bad(format!("role {role:?} names the unknown field '{name}'"));
            };
            let ok = match role {
                Role::Text => f.field_type == FieldType::Text && f.indexed,
                Role::Key => f.field_type == FieldType::U64 && f.fast && f.indexed,
                Role::Sort | Role::Group | Role::Scope | Role::Flags | Role::FirstWord | Role::LastWord => {
                    f.field_type == FieldType::U64 && f.fast
                }
                Role::Marked => f.field_type == FieldType::U64 && f.indexed,
            };
            if !ok {
                return bad(format!("field '{name}' cannot play role {role:?} (wrong type or options)"));
            }
        }
        Ok(())
    }

    /// The tantivy schema and index settings this spec stands for.
    pub fn build(&self) -> Result<(Schema, IndexSettings)> {
        self.validate()?;
        let mut b = SchemaBuilder::new();
        for f in &self.fields {
            match f.field_type {
                FieldType::U64 => {
                    b.add_u64_field(&f.name, numeric(f));
                }
                FieldType::I64 => {
                    b.add_i64_field(&f.name, numeric(f));
                }
                FieldType::F64 => {
                    b.add_f64_field(&f.name, numeric(f));
                }
                FieldType::Text => {
                    let mut o = TextOptions::default();
                    if f.indexed {
                        let record =
                            if f.positions { IndexRecordOption::WithFreqsAndPositions } else { IndexRecordOption::Basic };
                        o = o.set_indexing_options(
                            TextFieldIndexing::default()
                                .set_tokenizer(f.tokenizer.as_deref().unwrap_or("raw"))
                                .set_index_option(record),
                        );
                    }
                    if f.fast {
                        o = o.set_fast("raw");
                    }
                    if f.stored {
                        o = o.set_stored();
                    }
                    b.add_text_field(&f.name, o);
                }
                FieldType::Facet => {
                    let mut o = FacetOptions::default();
                    if f.stored {
                        o = o.set_stored();
                    }
                    b.add_facet_field(&f.name, o);
                }
                FieldType::Bytes => {
                    let mut o = BytesOptions::default();
                    if f.indexed {
                        o = o.set_indexed();
                    }
                    if f.fast {
                        o = o.set_fast();
                    }
                    if f.stored {
                        o = o.set_stored();
                    }
                    b.add_bytes_field(&f.name, o);
                }
            }
        }
        let sort_by_field =
            self.role(Role::Sort).map(|name| IndexSortByField { field: name.to_string(), order: Order::Asc });
        Ok((b.build(), IndexSettings { sort_by_field, ..Default::default() }))
    }

    /// Writes the spec beside the index, with the engine's version stamp
    /// ([`crate::stamp`]).
    pub fn save(&self, dir: &Path) -> Result<()> {
        fs::write(dir.join(SCHEMA_FILE), self.to_json())?;
        crate::stamp::write(dir)
    }

    /// Reads the spec stored beside the index; `None` when the index has none.
    /// The version stamp is checked first ([`crate::stamp::check`]: an older
    /// index is `NeedsRebuild`, a newer engine's is `NewerEngine`).
    pub fn load(dir: &Path) -> Result<Option<SchemaSpec>> {
        let path = dir.join(SCHEMA_FILE);
        if !path.exists() {
            return Ok(None);
        }
        crate::stamp::check(dir)?;
        SchemaSpec::from_json(&fs::read_to_string(path)?).map(Some)
    }
}

fn numeric(f: &FieldSpec) -> NumericOptions {
    let mut o = NumericOptions::default();
    if f.indexed {
        o = o.set_indexed();
    }
    if f.fast {
        o = o.set_fast();
    }
    if f.stored {
        o = o.set_stored();
    }
    o
}

/// A spec with its fields resolved against an open index.
#[derive(Clone, Debug)]
pub struct ResolvedSchema {
    pub spec: SchemaSpec,
    handles: BTreeMap<String, Field>,
}

impl ResolvedSchema {
    pub fn new(spec: SchemaSpec, schema: &Schema) -> Result<ResolvedSchema> {
        let mut handles = BTreeMap::new();
        for f in &spec.fields {
            let field = schema
                .get_field(&f.name)
                .map_err(|_| Error::Unsupported(format!("the index has no field '{}' its schema spec declares", f.name)))?;
            handles.insert(f.name.clone(), field);
        }
        Ok(ResolvedSchema { spec, handles })
    }

    /// The handle and declaration of the field named `name`.
    pub fn field(&self, name: &str) -> Result<(Field, &FieldSpec)> {
        match (self.handles.get(name), self.spec.field(name)) {
            (Some(&h), Some(f)) => Ok((h, f)),
            _ => Err(Error::Unsupported(format!("unknown field '{name}'"))),
        }
    }

    /// The field playing `role`, when one was declared.
    pub fn role(&self, role: Role) -> Option<Field> {
        self.spec.role(role).and_then(|name| self.handles.get(name).copied())
    }
}

/// A sample line schema for the engine's own tests, examples and benchmarks
/// (hosts declare their own; nothing in the engine reads these names).
#[doc(hidden)]
pub fn sample_line_spec(positions: bool, keep_marks: bool) -> SchemaSpec {
    let u64_field = |name: &str, indexed: bool, fast: bool| FieldSpec {
        name: name.to_string(),
        field_type: FieldType::U64,
        indexed,
        fast,
        stored: false,
        positions: false,
        tokenizer: None,
    };
    let tokenizer =
        if keep_marks { hebrew_fts::tokenizer::HEBREW_MARKED_TOKENIZER_NAME } else { hebrew_fts::HEBREW_TOKENIZER_NAME };
    let mut fields = vec![
        u64_field("line_id", true, true),
        u64_field("position", false, true),
        u64_field("book_id", false, true),
        FieldSpec {
            name: "text".to_string(),
            field_type: FieldType::Text,
            indexed: true,
            fast: false,
            stored: false,
            positions,
            tokenizer: Some(tokenizer.to_string()),
        },
    ];
    let mut roles = BTreeMap::from([
        (Role::Key, "line_id"),
        (Role::Sort, "position"),
        (Role::Group, "book_id"),
        (Role::Text, "text"),
        (Role::FirstWord, "line_first"),
        (Role::LastWord, "line_last"),
        (Role::Flags, "line_flags"),
        (Role::Scope, "section_id"),
    ]);
    if keep_marks {
        fields.push(u64_field("marked", true, false));
        roles.insert(Role::Marked, "marked");
    }
    for name in ["line_first", "line_last", "line_flags", "section_id"] {
        fields.push(u64_field(name, false, true));
    }
    SchemaSpec { fields, roles: roles.into_iter().map(|(r, n)| (r, n.to_string())).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(json: &str) -> Result<SchemaSpec> {
        SchemaSpec::from_json(json)
    }

    #[test]
    fn a_spec_round_trips_and_builds() {
        let s = spec(
            r#"{"fields":[
                {"name":"id","type":"u64","indexed":true,"fast":true},
                {"name":"ord","type":"u64","fast":true},
                {"name":"body","type":"text","indexed":true,"positions":true,"tokenizer":"default"},
                {"name":"where","type":"facet"},
                {"name":"blob","type":"bytes","stored":true}],
               "roles":{"key":"id","sort":"ord","text":"body"}}"#,
        )
        .unwrap();
        assert_eq!(SchemaSpec::from_json(&s.to_json()).unwrap(), s);
        let (schema, settings) = s.build().unwrap();
        assert_eq!(settings.sort_by_field.unwrap().field, "ord");
        let resolved = ResolvedSchema::new(s, &schema).unwrap();
        assert_eq!(resolved.role(Role::Text), Some(schema.get_field("body").unwrap()));
        assert_eq!(resolved.role(Role::Group), None);
        assert!(resolved.field("nope").is_err());
    }

    #[test]
    fn bad_specs_are_refused() {
        for json in [
            r#"{"fields":[]}"#,
            r#"{"fields":[{"name":"a","type":"u64","fast":true},{"name":"a","type":"u64","fast":true}]}"#,
            r#"{"fields":[{"name":"a","type":"u64"}]}"#,
            r#"{"fields":[{"name":"a","type":"u64","fast":true,"positions":true}]}"#,
            r#"{"fields":[{"name":"a","type":"text","positions":true,"stored":true}]}"#,
            r#"{"fields":[{"name":"a","type":"u64","fast":true}],"roles":{"key":"a"}}"#,
            r#"{"fields":[{"name":"a","type":"u64","fast":true}],"roles":{"sort":"b"}}"#,
            r#"{"fields":[{"name":"a","type":"text","indexed":true}],"roles":{"group":"a"}}"#,
        ] {
            assert!(spec(json).is_err(), "{json}");
        }
    }
}
