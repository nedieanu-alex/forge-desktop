use serde_json::{Map, Value, json};

const MAX_PROPS: usize = 32;
const MAX_NAME_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Schema {
    pub props: &'static [Prop],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prop {
    pub name: &'static str,
    pub ty: Ty,
    pub required: bool,
    pub help: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ty {
    Str { max_len: u32 },
    Enum(&'static [&'static str]),
    Int { min: i64, max: i64 },
    Num { min: f64, max: f64 },
    Bool,
    StrList { max_items: u32, max_len: u32 },
    IntList { max_items: u32, min: i64, max: i64 },
    ObjList { max_items: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchemaViolation {
    #[error("input must be a JSON object")]
    NotObject,
    #[error("unknown field `{field}`")]
    Unknown { field: String },
    #[error("missing field `{field}`")]
    Missing { field: String },
    #[error("field `{field}` must be {expected}")]
    WrongType {
        field: String,
        expected: &'static str,
    },
    #[error("field `{field}` must be within {min}..{max}")]
    OutOfRange {
        field: String,
        min: String,
        max: String,
    },
    #[error("field `{field}` must be one of {}", allowed.join(", "))]
    NotInEnum { field: String, allowed: Vec<String> },
    #[error("field `{field}` is longer than {max}")]
    TooLong { field: String, max: u32 },
    #[error("field `{field}` has more than {max} items")]
    TooMany { field: String, max: u32 },
}

impl Schema {
    pub const EMPTY: Schema = Schema { props: &[] };

    pub fn check_subset(&self) -> Result<(), &'static str> {
        if self.props.len() > MAX_PROPS {
            return Err("more than 32 props");
        }
        for (i, prop) in self.props.iter().enumerate() {
            let name_ok = !prop.name.is_empty()
                && prop.name.len() <= MAX_NAME_LEN
                && prop
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'_');
            if !name_ok {
                return Err("prop name must match [a-z_]{1,32}");
            }
            if self.props[..i].iter().any(|p| p.name == prop.name) {
                return Err("duplicate prop name");
            }
        }
        Ok(())
    }

    pub fn validate(&self, input: &Value) -> Result<(), SchemaViolation> {
        let object = input.as_object().ok_or(SchemaViolation::NotObject)?;
        if let Some(field) = object
            .keys()
            .find(|key| !self.props.iter().any(|p| p.name == key.as_str()))
        {
            return Err(SchemaViolation::Unknown {
                field: field.clone(),
            });
        }
        for prop in self.props {
            match object.get(prop.name) {
                None | Some(Value::Null) if prop.required => {
                    return Err(SchemaViolation::Missing {
                        field: prop.name.to_owned(),
                    });
                }
                None | Some(Value::Null) => {}
                Some(value) => prop.ty.check(prop.name, value)?,
            }
        }
        Ok(())
    }

    pub fn to_json_schema(&self) -> Value {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for prop in self.props {
            let mut node = prop.ty.to_json_schema();
            if let (Some(map), false) = (node.as_object_mut(), prop.help.is_empty()) {
                map.insert("description".to_owned(), json!(prop.help));
            }
            properties.insert(prop.name.to_owned(), node);
            if prop.required {
                required.push(prop.name);
            }
        }
        let mut schema = Map::new();
        schema.insert("type".to_owned(), json!("object"));
        schema.insert("properties".to_owned(), Value::Object(properties));
        if !required.is_empty() {
            schema.insert("required".to_owned(), json!(required));
        }
        schema.insert("additionalProperties".to_owned(), json!(false));
        Value::Object(schema)
    }

    pub fn signature(&self) -> String {
        self.props
            .iter()
            .map(|p| {
                let optional = if p.required { "" } else { "?" };
                format!("{}{optional}: {}", p.name, p.ty.short())
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

const WIDEST_SHOWN_LIMIT: i64 = 1_000_000;

pub(super) fn int_text(min: i64, max: i64) -> String {
    if max >= WIDEST_SHOWN_LIMIT {
        "int".to_owned()
    } else {
        format!("{min}..{max}")
    }
}

impl Ty {
    fn short(&self) -> String {
        match *self {
            Ty::Str { .. } => "str".to_owned(),
            Ty::Enum(allowed) => allowed.join("|"),
            Ty::Int { min, max } => int_text(min, max),
            Ty::Num { min, max } if min.is_infinite() && max.is_infinite() => "num".to_owned(),
            Ty::Num { min, max } => format!("{min}..{max}"),
            Ty::Bool => "bool".to_owned(),
            Ty::StrList { .. } => "[str]".to_owned(),
            Ty::IntList { .. } => "[int]".to_owned(),
            Ty::ObjList { .. } => "[object]".to_owned(),
        }
    }

    fn to_json_schema(self) -> Value {
        match self {
            Ty::Str { max_len } => json!({"type": "string", "maxLength": max_len}),
            Ty::Enum(allowed) => json!({"type": "string", "enum": allowed}),
            Ty::Int { min, max } => json!({"type": "integer", "minimum": min, "maximum": max}),
            Ty::Num { min, max } => {
                let mut node = Map::new();
                node.insert("type".to_owned(), json!("number"));
                if min.is_finite() {
                    node.insert("minimum".to_owned(), json!(min));
                }
                if max.is_finite() {
                    node.insert("maximum".to_owned(), json!(max));
                }
                Value::Object(node)
            }
            Ty::Bool => json!({"type": "boolean"}),
            Ty::StrList { max_items, max_len } => json!({
                "type": "array",
                "maxItems": max_items,
                "items": {"type": "string", "maxLength": max_len},
            }),
            Ty::IntList {
                max_items,
                min,
                max,
            } => json!({
                "type": "array",
                "maxItems": max_items,
                "items": {"type": "integer", "minimum": min, "maximum": max},
            }),
            Ty::ObjList { max_items } => json!({
                "type": "array",
                "maxItems": max_items,
                "items": {"type": "object"},
            }),
        }
    }

    fn check(&self, field: &str, value: &Value) -> Result<(), SchemaViolation> {
        match *self {
            Ty::Str { max_len } => check_str(field, value, max_len),
            Ty::Enum(allowed) => {
                let text = value.as_str().ok_or_else(|| wrong(field, "a string"))?;
                if allowed.contains(&text) {
                    Ok(())
                } else {
                    Err(SchemaViolation::NotInEnum {
                        field: field.to_owned(),
                        allowed: allowed.iter().map(|s| (*s).to_owned()).collect(),
                    })
                }
            }
            Ty::Int { min, max } => check_int(field, value, min, max),
            Ty::Num { min, max } => {
                let n = value.as_f64().ok_or_else(|| wrong(field, "a number"))?;
                if n < min || n > max {
                    return Err(SchemaViolation::OutOfRange {
                        field: field.to_owned(),
                        min: min.to_string(),
                        max: max.to_string(),
                    });
                }
                Ok(())
            }
            Ty::Bool => match value {
                Value::Bool(_) => Ok(()),
                _ => Err(wrong(field, "a boolean")),
            },
            Ty::StrList { max_items, max_len } => {
                let items = list(field, value, max_items)?;
                items
                    .iter()
                    .enumerate()
                    .try_for_each(|(i, item)| check_str(&format!("{field}[{i}]"), item, max_len))
            }
            Ty::IntList {
                max_items,
                min,
                max,
            } => {
                let items = list(field, value, max_items)?;
                items
                    .iter()
                    .enumerate()
                    .try_for_each(|(i, item)| check_int(&format!("{field}[{i}]"), item, min, max))
            }
            Ty::ObjList { max_items } => {
                let items = list(field, value, max_items)?;
                if items.iter().all(Value::is_object) {
                    Ok(())
                } else {
                    Err(wrong(field, "a list of objects"))
                }
            }
        }
    }
}

pub(super) fn wrong(field: &str, expected: &'static str) -> SchemaViolation {
    SchemaViolation::WrongType {
        field: field.to_owned(),
        expected,
    }
}

pub(super) fn check_str(field: &str, value: &Value, max_len: u32) -> Result<(), SchemaViolation> {
    let text = value.as_str().ok_or_else(|| wrong(field, "a string"))?;
    if text.chars().count() > max_len as usize {
        return Err(SchemaViolation::TooLong {
            field: field.to_owned(),
            max: max_len,
        });
    }
    Ok(())
}

pub(super) fn check_int(
    field: &str,
    value: &Value,
    min: i64,
    max: i64,
) -> Result<(), SchemaViolation> {
    let n = value.as_i64().ok_or_else(|| wrong(field, "an integer"))?;
    if n < min || n > max {
        return Err(SchemaViolation::OutOfRange {
            field: field.to_owned(),
            min: min.to_string(),
            max: max.to_string(),
        });
    }
    Ok(())
}

pub(super) fn list<'a>(
    field: &str,
    value: &'a Value,
    max_items: u32,
) -> Result<&'a [Value], SchemaViolation> {
    let items = value.as_array().ok_or_else(|| wrong(field, "an array"))?;
    if items.len() > max_items as usize {
        return Err(SchemaViolation::TooMany {
            field: field.to_owned(),
            max: max_items,
        });
    }
    Ok(items)
}
