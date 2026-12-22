use serde_json::{Map, Value, json};

use super::error::{SurfaceError, SurfaceErrorCode, nearest};
use super::schema::{Schema, SchemaViolation, Ty, check_int, check_str, list, wrong};

const MAX_PROPS: usize = 32;
const MAX_NAME_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct OwnedSchema {
    pub props: Vec<OwnedProp>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OwnedProp {
    pub name: String,
    pub ty: OwnedTy,
    pub required: bool,
    pub help: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OwnedTy {
    Str { max_len: u32 },
    Enum(Vec<String>),
    Int { min: i64, max: i64 },
    Num { min: f64, max: f64 },
    Bool,
    StrList { max_items: u32, max_len: u32 },
    IntList { max_items: u32, min: i64, max: i64 },
    ObjList { max_items: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OwnedSchemaError {
    #[error("plugin input schemas are not supported yet")]
    Unsupported,
    #[error(transparent)]
    Violation(#[from] SchemaViolation),
    #[error("{0}")]
    Subset(&'static str),
}

impl From<&Ty> for OwnedTy {
    fn from(ty: &Ty) -> Self {
        match *ty {
            Ty::Str { max_len } => OwnedTy::Str { max_len },
            Ty::Enum(allowed) => OwnedTy::Enum(allowed.iter().map(|s| (*s).to_owned()).collect()),
            Ty::Int { min, max } => OwnedTy::Int { min, max },
            Ty::Num { min, max } => OwnedTy::Num { min, max },
            Ty::Bool => OwnedTy::Bool,
            Ty::StrList { max_items, max_len } => OwnedTy::StrList { max_items, max_len },
            Ty::IntList {
                max_items,
                min,
                max,
            } => OwnedTy::IntList {
                max_items,
                min,
                max,
            },
            Ty::ObjList { max_items } => OwnedTy::ObjList { max_items },
        }
    }
}

impl From<&Schema> for OwnedSchema {
    fn from(schema: &Schema) -> Self {
        OwnedSchema {
            props: schema
                .props
                .iter()
                .map(|prop| OwnedProp {
                    name: prop.name.to_owned(),
                    ty: OwnedTy::from(&prop.ty),
                    required: prop.required,
                    help: prop.help.to_owned(),
                })
                .collect(),
        }
    }
}

impl OwnedSchema {
    pub fn names(&self) -> Vec<&str> {
        self.props.iter().map(|p| p.name.as_str()).collect()
    }

    pub fn validate(&self, input: &Value) -> Result<(), OwnedSchemaError> {
        let object = input.as_object().ok_or(SchemaViolation::NotObject)?;
        if let Some(field) = object
            .keys()
            .find(|key| !self.props.iter().any(|p| p.name == key.as_str()))
        {
            return Err(SchemaViolation::Unknown {
                field: field.clone(),
            }
            .into());
        }
        for prop in &self.props {
            match object.get(&prop.name) {
                None | Some(Value::Null) if prop.required => {
                    return Err(SchemaViolation::Missing {
                        field: prop.name.clone(),
                    }
                    .into());
                }
                None | Some(Value::Null) => {}
                Some(value) => prop.ty.check(&prop.name, value)?,
            }
        }
        Ok(())
    }

    pub fn signature(&self) -> Result<String, OwnedSchemaError> {
        Ok(self
            .props
            .iter()
            .map(|p| {
                let optional = if p.required { "" } else { "?" };
                format!("{}{optional}: {}", p.name, p.ty.short())
            })
            .collect::<Vec<_>>()
            .join(", "))
    }

    pub fn check_subset(&self) -> Result<(), OwnedSchemaError> {
        if self.props.len() > MAX_PROPS {
            return Err(OwnedSchemaError::Subset("more than 32 props"));
        }
        for (i, prop) in self.props.iter().enumerate() {
            let name_ok = !prop.name.is_empty()
                && prop.name.len() <= MAX_NAME_LEN
                && prop
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'_');
            if !name_ok {
                return Err(OwnedSchemaError::Subset(
                    "prop name must match [a-z_]{1,32}",
                ));
            }
            if self
                .props
                .get(..i)
                .is_some_and(|before| before.iter().any(|p| p.name == prop.name))
            {
                return Err(OwnedSchemaError::Subset("duplicate prop name"));
            }
            if let OwnedTy::Enum(values) = &prop.ty
                && values.is_empty()
            {
                return Err(OwnedSchemaError::Subset("an enum needs at least one value"));
            }
        }
        Ok(())
    }

    pub fn example(&self, id: &str) -> String {
        let mut input = Map::new();
        for prop in self.props.iter().filter(|p| p.required) {
            input.insert(prop.name.clone(), prop.ty.sample());
        }
        format!("forge_do(\"{id}\", {})", Value::Object(input))
    }
}

impl OwnedTy {
    fn short(&self) -> String {
        match self {
            OwnedTy::Str { .. } => "str".to_owned(),
            OwnedTy::Enum(allowed) => allowed.join("|"),
            OwnedTy::Int { min, max } if *min == i64::MIN && *max == i64::MAX => "int".to_owned(),
            OwnedTy::Int { min, max } => format!("{min}..{max}"),
            OwnedTy::Num { min, max } if min.is_infinite() && max.is_infinite() => "num".to_owned(),
            OwnedTy::Num { min, max } => format!("{min}..{max}"),
            OwnedTy::Bool => "bool".to_owned(),
            OwnedTy::StrList { .. } => "[str]".to_owned(),
            OwnedTy::IntList { .. } => "[int]".to_owned(),
            OwnedTy::ObjList { .. } => "[object]".to_owned(),
        }
    }

    fn sample(&self) -> Value {
        match self {
            OwnedTy::Str { .. } => json!("text"),
            OwnedTy::Enum(allowed) => json!(allowed.first().cloned().unwrap_or_default()),
            OwnedTy::Int { min, max } => json!((*min).max(0).min(*max)),
            OwnedTy::Num { min, max } => json!(min.max(0.0).min(*max)),
            OwnedTy::Bool => json!(true),
            OwnedTy::StrList { .. } => json!(["text"]),
            OwnedTy::IntList { min, max, .. } => json!([(*min).max(0).min(*max)]),
            OwnedTy::ObjList { .. } => json!([{}]),
        }
    }

    fn check(&self, field: &str, value: &Value) -> Result<(), SchemaViolation> {
        match self {
            OwnedTy::Str { max_len } => check_str(field, value, *max_len),
            OwnedTy::Enum(allowed) => {
                let text = value.as_str().ok_or_else(|| wrong(field, "a string"))?;
                if allowed.iter().any(|a| a == text) {
                    Ok(())
                } else {
                    Err(SchemaViolation::NotInEnum {
                        field: field.to_owned(),
                        allowed: allowed.clone(),
                    })
                }
            }
            OwnedTy::Int { min, max } => check_int(field, value, *min, *max),
            OwnedTy::Num { min, max } => {
                let n = value.as_f64().ok_or_else(|| wrong(field, "a number"))?;
                if n < *min || n > *max {
                    return Err(SchemaViolation::OutOfRange {
                        field: field.to_owned(),
                        min: min.to_string(),
                        max: max.to_string(),
                    });
                }
                Ok(())
            }
            OwnedTy::Bool => match value {
                Value::Bool(_) => Ok(()),
                _ => Err(wrong(field, "a boolean")),
            },
            OwnedTy::StrList { max_items, max_len } => {
                let items = list(field, value, *max_items)?;
                items
                    .iter()
                    .enumerate()
                    .try_for_each(|(i, item)| check_str(&format!("{field}[{i}]"), item, *max_len))
            }
            OwnedTy::IntList {
                max_items,
                min,
                max,
            } => {
                let items = list(field, value, *max_items)?;
                items
                    .iter()
                    .enumerate()
                    .try_for_each(|(i, item)| check_int(&format!("{field}[{i}]"), item, *min, *max))
            }
            OwnedTy::ObjList { max_items } => {
                let items = list(field, value, *max_items)?;
                if items.iter().all(Value::is_object) {
                    Ok(())
                } else {
                    Err(wrong(field, "a list of objects"))
                }
            }
        }
    }
}

impl SurfaceError {
    pub fn bad_input_owned(id: &str, violation: &SchemaViolation, schema: &OwnedSchema) -> Self {
        let names = schema.names();
        let (valid, next) = match violation {
            SchemaViolation::Unknown { field } => {
                let hint = nearest(field, &names, 1)
                    .first()
                    .map(|best| format!("did you mean `{best}`?"));
                (names.iter().map(|n| (*n).to_owned()).collect(), hint)
            }
            SchemaViolation::NotInEnum { allowed, .. } => (allowed.clone(), None),
            SchemaViolation::NotObject
            | SchemaViolation::Missing { .. }
            | SchemaViolation::WrongType { .. }
            | SchemaViolation::OutOfRange { .. }
            | SchemaViolation::TooLong { .. }
            | SchemaViolation::TooMany { .. } => (Vec::new(), None),
        };
        let signature = schema.signature().unwrap_or_default();
        SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: format!("`{id}`: {violation}"),
            valid,
            example: Some(schema.example(id)),
            next: next.or_else(|| (!signature.is_empty()).then(|| format!("input: {signature}"))),
        }
    }
}
