use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value as JsonValue;

use crate::ast::{
    ApplyStatement, Member, ParsedDocument, ResourceShape, Shape, ShapeId, ShapeKind, SimpleKind,
    TraitMap, Value,
};
use crate::error::{CompilerError, Result};

/// Parses a Smithy JSON AST (v2.0 or v1.0) from a string.
pub fn parse_json_ast(input: &str, path: &Path) -> Result<ParsedDocument> {
    let root: JsonValue = serde_json::from_str(input).map_err(|e| CompilerError::JsonAst {
        path: path.to_path_buf(),
        message: e.to_string(),
    })?;

    let root_obj = root.as_object().ok_or_else(|| CompilerError::JsonAst {
        path: path.to_path_buf(),
        message: "root JSON value must be an object".to_string(),
    })?;

    let version = root_obj
        .get("smithy")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CompilerError::JsonAst {
            path: path.to_path_buf(),
            message: "missing required `smithy` version field".to_string(),
        })?
        .to_string();

    if !version.starts_with("2.") && version != "2" && !version.starts_with("1.") && version != "1"
    {
        return Err(CompilerError::UnsupportedVersion {
            path: path.to_path_buf(),
            version,
        });
    }

    let mut metadata = BTreeMap::new();
    if let Some(meta_val) = root_obj.get("metadata") {
        let meta_obj = meta_val.as_object().ok_or_else(|| CompilerError::JsonAst {
            path: path.to_path_buf(),
            message: "`metadata` must be a JSON object".to_string(),
        })?;
        for (k, v) in meta_obj {
            metadata.insert(k.clone(), json_to_value(v));
        }
    }

    let mut shapes = BTreeMap::new();
    let mut applies = Vec::new();

    if let Some(shapes_val) = root_obj.get("shapes") {
        let shapes_obj = shapes_val
            .as_object()
            .ok_or_else(|| CompilerError::JsonAst {
                path: path.to_path_buf(),
                message: "`shapes` must be a JSON object".to_string(),
            })?;

        for (raw_id, shape_val) in shapes_obj {
            let id = ShapeId::parse_absolute(raw_id)?;
            let obj = shape_val
                .as_object()
                .ok_or_else(|| CompilerError::JsonAst {
                    path: path.to_path_buf(),
                    message: format!("shape `{raw_id}` must be a JSON object"),
                })?;

            let shape_type =
                obj.get("type")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| CompilerError::JsonAst {
                        path: path.to_path_buf(),
                        message: format!("shape `{raw_id}` missing `type`"),
                    })?;

            if shape_type == "apply" {
                let traits = parse_traits(obj.get("traits"), path, raw_id)?;
                applies.push(ApplyStatement { target: id, traits });
                continue;
            }

            let traits = parse_traits(obj.get("traits"), path, raw_id)?;
            let mixins = parse_shape_ref_list(obj.get("mixins"), path, raw_id)?;

            let kind = match shape_type {
                "blob" => ShapeKind::Simple(SimpleKind::Blob),
                "boolean" => ShapeKind::Simple(SimpleKind::Boolean),
                "string" => {
                    // Smithy 1.0 compatibility: string with smithy.api#enum trait -> Enum
                    if let Some(enum_val) = traits.get(&ShapeId::new("smithy.api", "enum")) {
                        if let Some(entries) = enum_val.as_array() {
                            let members = convert_v1_enum(entries);
                            ShapeKind::Enum {
                                members,
                                mixins: Vec::new(),
                            }
                        } else {
                            ShapeKind::Simple(SimpleKind::String)
                        }
                    } else {
                        ShapeKind::Simple(SimpleKind::String)
                    }
                }
                "byte" => ShapeKind::Simple(SimpleKind::Byte),
                "short" => ShapeKind::Simple(SimpleKind::Short),
                "integer" => ShapeKind::Simple(SimpleKind::Integer),
                "long" => ShapeKind::Simple(SimpleKind::Long),
                "float" => ShapeKind::Simple(SimpleKind::Float),
                "double" => ShapeKind::Simple(SimpleKind::Double),
                "bigInteger" => ShapeKind::Simple(SimpleKind::BigInteger),
                "bigDecimal" => ShapeKind::Simple(SimpleKind::BigDecimal),
                "timestamp" => ShapeKind::Simple(SimpleKind::Timestamp),
                "document" => ShapeKind::Simple(SimpleKind::Document),
                "list" => {
                    let member = parse_member(
                        obj.get("member").ok_or_else(|| CompilerError::JsonAst {
                            path: path.to_path_buf(),
                            message: format!("list `{raw_id}` missing `member`"),
                        })?,
                        path,
                        raw_id,
                    )?;
                    ShapeKind::List { member }
                }
                "set" => {
                    let member = parse_member(
                        obj.get("member").ok_or_else(|| CompilerError::JsonAst {
                            path: path.to_path_buf(),
                            message: format!("set `{raw_id}` missing `member`"),
                        })?,
                        path,
                        raw_id,
                    )?;
                    ShapeKind::Set { member }
                }
                "map" => {
                    let key = parse_member(
                        obj.get("key").ok_or_else(|| CompilerError::JsonAst {
                            path: path.to_path_buf(),
                            message: format!("map `{raw_id}` missing `key`"),
                        })?,
                        path,
                        raw_id,
                    )?;
                    let value = parse_member(
                        obj.get("value").ok_or_else(|| CompilerError::JsonAst {
                            path: path.to_path_buf(),
                            message: format!("map `{raw_id}` missing `value`"),
                        })?,
                        path,
                        raw_id,
                    )?;
                    ShapeKind::Map { key, value }
                }
                "structure" => {
                    let members = parse_members(obj.get("members"), path, raw_id)?;
                    ShapeKind::Structure { members, mixins }
                }
                "union" => {
                    let members = parse_members(obj.get("members"), path, raw_id)?;
                    ShapeKind::Union { members, mixins }
                }
                "enum" => {
                    let members = parse_members(obj.get("members"), path, raw_id)?;
                    ShapeKind::Enum { members, mixins }
                }
                "intEnum" => {
                    let members = parse_members(obj.get("members"), path, raw_id)?;
                    ShapeKind::IntEnum { members, mixins }
                }
                "operation" => {
                    let input = parse_opt_shape_ref(obj.get("input"), path, raw_id)?;
                    let output = parse_opt_shape_ref(obj.get("output"), path, raw_id)?;
                    let errors = parse_shape_ref_list(obj.get("errors"), path, raw_id)?;
                    ShapeKind::Operation {
                        input,
                        output,
                        errors,
                        mixins,
                    }
                }
                "service" => {
                    let version = obj
                        .get("version")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let operations = parse_shape_ref_list(obj.get("operations"), path, raw_id)?;
                    let resources = parse_shape_ref_list(obj.get("resources"), path, raw_id)?;
                    let errors = parse_shape_ref_list(obj.get("errors"), path, raw_id)?;
                    let mut rename = BTreeMap::new();
                    if let Some(ren_val) = obj.get("rename")
                        && let Some(ren_obj) = ren_val.as_object()
                    {
                        for (k, v) in ren_obj {
                            if let Some(new_name) = v.as_str() {
                                rename.insert(ShapeId::parse_absolute(k)?, new_name.to_string());
                            }
                        }
                    }
                    ShapeKind::Service {
                        version,
                        operations,
                        resources,
                        errors,
                        rename,
                        mixins,
                    }
                }
                "resource" => {
                    let identifiers = parse_shape_ref_map(obj.get("identifiers"), path, raw_id)?;
                    let properties = parse_shape_ref_map(obj.get("properties"), path, raw_id)?;
                    let put = parse_opt_shape_ref(obj.get("put"), path, raw_id)?;
                    let create = parse_opt_shape_ref(obj.get("create"), path, raw_id)?;
                    let read = parse_opt_shape_ref(obj.get("read"), path, raw_id)?;
                    let update = parse_opt_shape_ref(obj.get("update"), path, raw_id)?;
                    let delete = parse_opt_shape_ref(obj.get("delete"), path, raw_id)?;
                    let list = parse_opt_shape_ref(obj.get("list"), path, raw_id)?;
                    let operations = parse_shape_ref_list(obj.get("operations"), path, raw_id)?;
                    let collection_operations =
                        parse_shape_ref_list(obj.get("collectionOperations"), path, raw_id)?;
                    let resources = parse_shape_ref_list(obj.get("resources"), path, raw_id)?;
                    ShapeKind::Resource(Box::new(ResourceShape {
                        identifiers,
                        properties,
                        put,
                        create,
                        read,
                        update,
                        delete,
                        list,
                        operations,
                        collection_operations,
                        resources,
                        mixins,
                    }))
                }
                other => {
                    return Err(CompilerError::JsonAst {
                        path: path.to_path_buf(),
                        message: format!("unknown shape type `{other}` on `{raw_id}`"),
                    });
                }
            };

            let mut final_traits = traits;
            // Convert Smithy 1.0 `set` to `list` + `smithy.api#uniqueItems` cleanly?
            // Keep ShapeKind::Set here so downstream knows it was a set, and also ensure uniqueItems.
            if matches!(kind, ShapeKind::Set { .. }) {
                final_traits
                    .entry(ShapeId::new("smithy.api", "uniqueItems"))
                    .or_insert_with(Value::unit_object);
            }

            shapes.insert(
                id.clone(),
                Shape {
                    id,
                    kind,
                    traits: final_traits,
                },
            );
        }
    }

    Ok(ParsedDocument {
        version,
        metadata,
        shapes,
        applies,
    })
}

fn convert_v1_enum(entries: &[Value]) -> Vec<(String, Member)> {
    let mut members = Vec::new();
    for (idx, entry) in entries.iter().enumerate() {
        let val = entry.get("value").and_then(|v| v.as_str()).unwrap_or("");
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                let sanitized: String = val
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .collect();
                if sanitized.is_empty() {
                    format!("VARIANT_{idx}")
                } else {
                    sanitized
                }
            });
        let mut traits = BTreeMap::new();
        traits.insert(
            ShapeId::new("smithy.api", "enumValue"),
            Value::String(val.to_string()),
        );
        if let Some(doc) = entry.get("documentation") {
            traits.insert(ShapeId::new("smithy.api", "documentation"), doc.clone());
        }
        members.push((
            name,
            Member {
                target: ShapeId::new("smithy.api", "Unit"),
                traits,
            },
        ));
    }
    members
}

fn parse_traits(val: Option<&JsonValue>, path: &Path, shape_id: &str) -> Result<TraitMap> {
    let mut out = BTreeMap::new();
    let Some(v) = val else {
        return Ok(out);
    };
    let obj = v.as_object().ok_or_else(|| CompilerError::JsonAst {
        path: path.to_path_buf(),
        message: format!("`traits` on `{shape_id}` must be an object"),
    })?;
    for (k, tv) in obj {
        let tid = ShapeId::parse_absolute(k)?;
        out.insert(tid, json_to_value(tv));
    }
    Ok(out)
}

fn parse_members(
    val: Option<&JsonValue>,
    path: &Path,
    shape_id: &str,
) -> Result<Vec<(String, Member)>> {
    let mut out = Vec::new();
    let Some(v) = val else {
        return Ok(out);
    };
    let obj = v.as_object().ok_or_else(|| CompilerError::JsonAst {
        path: path.to_path_buf(),
        message: format!("`members` on `{shape_id}` must be an object"),
    })?;
    for (name, mv) in obj {
        let member = parse_member(mv, path, shape_id)?;
        out.push((name.clone(), member));
    }
    Ok(out)
}

fn parse_member(val: &JsonValue, path: &Path, shape_id: &str) -> Result<Member> {
    let obj = val.as_object().ok_or_else(|| CompilerError::JsonAst {
        path: path.to_path_buf(),
        message: format!("member on `{shape_id}` must be an object"),
    })?;
    let target_str =
        obj.get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CompilerError::JsonAst {
                path: path.to_path_buf(),
                message: format!("member on `{shape_id}` missing `target`"),
            })?;
    let target = ShapeId::parse_absolute(target_str)?;
    let traits = parse_traits(obj.get("traits"), path, shape_id)?;
    Ok(Member { target, traits })
}

fn parse_opt_shape_ref(
    val: Option<&JsonValue>,
    path: &Path,
    shape_id: &str,
) -> Result<Option<ShapeId>> {
    let Some(v) = val else {
        return Ok(None);
    };
    let target_str =
        v.get("target")
            .and_then(|t| t.as_str())
            .ok_or_else(|| CompilerError::JsonAst {
                path: path.to_path_buf(),
                message: format!("shape reference on `{shape_id}` missing `target`"),
            })?;
    Ok(Some(ShapeId::parse_absolute(target_str)?))
}

fn parse_shape_ref_list(
    val: Option<&JsonValue>,
    path: &Path,
    shape_id: &str,
) -> Result<Vec<ShapeId>> {
    let Some(v) = val else {
        return Ok(Vec::new());
    };
    let arr = v.as_array().ok_or_else(|| CompilerError::JsonAst {
        path: path.to_path_buf(),
        message: format!("expected array of shape references on `{shape_id}`"),
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let target_str =
            item.get("target")
                .and_then(|t| t.as_str())
                .ok_or_else(|| CompilerError::JsonAst {
                    path: path.to_path_buf(),
                    message: format!("shape reference item on `{shape_id}` missing `target`"),
                })?;
        out.push(ShapeId::parse_absolute(target_str)?);
    }
    Ok(out)
}

fn parse_shape_ref_map(
    val: Option<&JsonValue>,
    path: &Path,
    shape_id: &str,
) -> Result<BTreeMap<String, ShapeId>> {
    let Some(v) = val else {
        return Ok(BTreeMap::new());
    };
    let obj = v.as_object().ok_or_else(|| CompilerError::JsonAst {
        path: path.to_path_buf(),
        message: format!("expected object of shape references on `{shape_id}`"),
    })?;
    let mut out = BTreeMap::new();
    for (k, item) in obj {
        let target_str =
            item.get("target")
                .and_then(|t| t.as_str())
                .ok_or_else(|| CompilerError::JsonAst {
                    path: path.to_path_buf(),
                    message: format!(
                        "shape reference map entry `{k}` on `{shape_id}` missing `target`"
                    ),
                })?;
        out.insert(k.clone(), ShapeId::parse_absolute(target_str)?);
    }
    Ok(out)
}

fn json_to_value(v: &JsonValue) -> Value {
    match v {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(b) => Value::Bool(*b),
        JsonValue::Number(n) => Value::Number(n.to_string()),
        JsonValue::String(s) => Value::String(s.clone()),
        JsonValue::Array(arr) => Value::Array(arr.iter().map(json_to_value).collect()),
        JsonValue::Object(map) => {
            let mut out = BTreeMap::new();
            for (k, mv) in map {
                out.insert(k.clone(), json_to_value(mv));
            }
            Value::Object(out)
        }
    }
}
