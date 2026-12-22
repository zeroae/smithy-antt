use std::collections::{BTreeMap, BTreeSet};

use crate::ast::{
    ApplyStatement, Member, Model, ParsedDocument, ResourceShape, Shape, ShapeId, ShapeKind,
    TraitMap, Value,
};
use crate::error::{CompilerError, Result};
use crate::idl::parser::RELATIVE_NS_PREFIX;

/// Built-in Smithy 2.0 prelude shape names in `smithy.api`.
pub const PRELUDE_SHAPES: &[&str] = &[
    "Blob",
    "Boolean",
    "String",
    "Byte",
    "Short",
    "Integer",
    "Long",
    "Float",
    "Double",
    "BigInteger",
    "BigDecimal",
    "Timestamp",
    "Document",
    "Unit",
    "PrimitiveBoolean",
    "PrimitiveByte",
    "PrimitiveShort",
    "PrimitiveInteger",
    "PrimitiveLong",
    "PrimitiveFloat",
    "PrimitiveDouble",
];

/// Common Smithy 2.0 prelude traits in `smithy.api`.
pub const PRELUDE_TRAITS: &[&str] = &[
    "addedDefault",
    "auth",
    "authDefinition",
    "box",
    "clientOptional",
    "cors",
    "default",
    "deprecated",
    "documentation",
    "endpoint",
    "enum",
    "enumValue",
    "error",
    "eventHeader",
    "eventPayload",
    "examples",
    "externalDocumentation",
    "hostLabel",
    "http",
    "httpBasicAuth",
    "httpBearerAuth",
    "httpChecksumRequired",
    "httpDigestAuth",
    "httpError",
    "httpHeader",
    "httpLabel",
    "httpPayload",
    "httpPrefixHeaders",
    "httpQuery",
    "httpQueryParams",
    "httpResponseCode",
    "idempotencyToken",
    "idempotent",
    "input",
    "internal",
    "jsonName",
    "length",
    "mediaType",
    "mixin",
    "nestedProperties",
    "noReplace",
    "notProperty",
    "optionalAuth",
    "output",
    "paginated",
    "pattern",
    "private",
    "property",
    "protocolDefinition",
    "range",
    "readonly",
    "recommended",
    "references",
    "requestCompression",
    "required",
    "requiresLength",
    "resourceIdentifier",
    "retryable",
    "sensitive",
    "since",
    "sparse",
    "streaming",
    "suppress",
    "tags",
    "timestampFormat",
    "title",
    "trait",
    "traitValidators",
    "uniqueItems",
    "unitType",
    "unstable",
    "xmlAttribute",
    "xmlFlattened",
    "xmlName",
    "xmlNamespace",
];

/// Built-in mathematical/behavioral overlay traits in `antt.semantics`.
pub const ANTT_SEMANTIC_TRAITS: &[&str] = &[
    "atomic",
    "isolation",
    "distinctTargets",
    "idempotency",
    "ambiguousCommit",
    "consistency",
    "sizeLimit",
    "linearizable",
    "commutes",
    "monotonic",
];

pub fn is_prelude_shape(id: &ShapeId) -> bool {
    id.namespace == "smithy.api" && PRELUDE_SHAPES.contains(&id.name.as_str())
}

/// Merges one or more parsed Smithy documents (base models + overlays) into a resolved `Model`.
pub fn merge_documents(docs: Vec<ParsedDocument>) -> Result<Model> {
    let mut metadata = BTreeMap::new();
    let mut shapes = BTreeMap::new();
    let mut applies = Vec::new();

    for doc in docs {
        for (k, v) in doc.metadata {
            match metadata.get_mut(&k) {
                Some(existing) => merge_metadata_value(existing, v),
                None => {
                    metadata.insert(k, v);
                }
            }
        }
        for (id, shape) in doc.shapes {
            if shapes.contains_key(&id) {
                return Err(CompilerError::DuplicateShape {
                    id: id.as_canonical(),
                });
            }
            shapes.insert(id, shape);
        }
        applies.extend(doc.applies);
    }

    // Collect custom trait definition short names -> ShapeId for ergonomic overlay resolution
    let mut custom_traits_by_name: BTreeMap<String, Vec<ShapeId>> = BTreeMap::new();
    for (id, shape) in &shapes {
        if shape.is_trait_def() {
            custom_traits_by_name
                .entry(id.name.clone())
                .or_default()
                .push(id.clone());
        }
    }

    // 1. Resolve relative shape IDs across all shapes and apply statements
    let known_ids: BTreeSet<ShapeId> = shapes.keys().cloned().collect();
    let mut resolved_shapes = BTreeMap::new();
    for (id, shape) in shapes {
        let resolved = resolve_shape(shape, &known_ids, &custom_traits_by_name);
        resolved_shapes.insert(id, resolved);
    }

    let resolved_applies: Vec<ApplyStatement> = applies
        .into_iter()
        .map(|app| ApplyStatement {
            target: resolve_id(&app.target, &known_ids, &custom_traits_by_name, false),
            traits: resolve_trait_map(app.traits, &known_ids, &custom_traits_by_name),
        })
        .collect();

    // 2. Flatten mixins before applying overlays (so overlays can also target mixed-in members)
    let mut flattened_shapes = flatten_mixins(resolved_shapes)?;

    // 3. Apply `apply` statements (both shape-level and `$member`-level)
    for app in resolved_applies {
        apply_traits(&mut flattened_shapes, app)?;
    }

    // 4. Validate shape references on all concrete (non-mixin, non-trait) shapes
    validate_targets(&flattened_shapes)?;

    Ok(Model {
        metadata,
        shapes: flattened_shapes,
    })
}

fn resolve_id(
    id: &ShapeId,
    known_ids: &BTreeSet<ShapeId>,
    custom_traits_by_name: &BTreeMap<String, Vec<ShapeId>>,
    is_trait: bool,
) -> ShapeId {
    let Some(default_ns) = id.namespace.strip_prefix(RELATIVE_NS_PREFIX) else {
        return id.clone();
    };

    // 1. Same namespace takes precedence per Smithy 2.0 spec
    let local = ShapeId {
        namespace: default_ns.to_string(),
        name: id.name.clone(),
        member: id.member.clone(),
    };
    if known_ids.contains(&local.without_member()) {
        return local;
    }

    // 2. Smithy prelude shapes and traits
    if is_trait && PRELUDE_TRAITS.contains(&id.name.as_str()) {
        return ShapeId {
            namespace: "smithy.api".to_string(),
            name: id.name.clone(),
            member: id.member.clone(),
        };
    }
    if !is_trait && PRELUDE_SHAPES.contains(&id.name.as_str()) {
        return ShapeId {
            namespace: "smithy.api".to_string(),
            name: id.name.clone(),
            member: id.member.clone(),
        };
    }

    // 3. For traits: unique custom @trait in model, or built-in antt.semantics trait
    if is_trait {
        if let Some(candidates) = custom_traits_by_name.get(&id.name)
            && candidates.len() == 1
        {
            return candidates[0].clone();
        }
        if ANTT_SEMANTIC_TRAITS.contains(&id.name.as_str()) {
            return ShapeId {
                namespace: "antt.semantics".to_string(),
                name: id.name.clone(),
                member: id.member.clone(),
            };
        }
    }

    // 4. Fallback to local namespace
    local
}

fn resolve_trait_map(
    traits: TraitMap,
    known_ids: &BTreeSet<ShapeId>,
    custom_traits_by_name: &BTreeMap<String, Vec<ShapeId>>,
) -> TraitMap {
    traits
        .into_iter()
        .map(|(tid, val)| {
            (
                resolve_id(&tid, known_ids, custom_traits_by_name, true),
                val,
            )
        })
        .collect()
}

fn resolve_member(
    m: Member,
    known_ids: &BTreeSet<ShapeId>,
    custom_traits_by_name: &BTreeMap<String, Vec<ShapeId>>,
) -> Member {
    Member {
        target: resolve_id(&m.target, known_ids, custom_traits_by_name, false),
        traits: resolve_trait_map(m.traits, known_ids, custom_traits_by_name),
    }
}

fn resolve_shape(
    shape: Shape,
    known_ids: &BTreeSet<ShapeId>,
    custom_traits_by_name: &BTreeMap<String, Vec<ShapeId>>,
) -> Shape {
    let r_id = |s: ShapeId| resolve_id(&s, known_ids, custom_traits_by_name, false);
    let r_vec = |v: Vec<ShapeId>| v.into_iter().map(r_id).collect::<Vec<_>>();
    let r_mem = |m: Member| resolve_member(m, known_ids, custom_traits_by_name);
    let r_mems = |ms: Vec<(String, Member)>| {
        ms.into_iter()
            .map(|(k, m)| (k, r_mem(m)))
            .collect::<Vec<_>>()
    };

    let kind = match shape.kind {
        ShapeKind::Simple(sk) => ShapeKind::Simple(sk),
        ShapeKind::List { member } => ShapeKind::List {
            member: r_mem(member),
        },
        ShapeKind::Set { member } => ShapeKind::Set {
            member: r_mem(member),
        },
        ShapeKind::Map { key, value } => ShapeKind::Map {
            key: r_mem(key),
            value: r_mem(value),
        },
        ShapeKind::Structure { members, mixins } => ShapeKind::Structure {
            members: r_mems(members),
            mixins: r_vec(mixins),
        },
        ShapeKind::Union { members, mixins } => ShapeKind::Union {
            members: r_mems(members),
            mixins: r_vec(mixins),
        },
        ShapeKind::Enum { members, mixins } => ShapeKind::Enum {
            members: r_mems(members),
            mixins: r_vec(mixins),
        },
        ShapeKind::IntEnum { members, mixins } => ShapeKind::IntEnum {
            members: r_mems(members),
            mixins: r_vec(mixins),
        },
        ShapeKind::Operation {
            input,
            output,
            errors,
            mixins,
        } => ShapeKind::Operation {
            input: input.map(r_id),
            output: output.map(r_id),
            errors: r_vec(errors),
            mixins: r_vec(mixins),
        },
        ShapeKind::Service {
            version,
            operations,
            resources,
            errors,
            rename,
            mixins,
        } => ShapeKind::Service {
            version,
            operations: r_vec(operations),
            resources: r_vec(resources),
            errors: r_vec(errors),
            rename,
            mixins: r_vec(mixins),
        },
        ShapeKind::Resource(res) => ShapeKind::Resource(Box::new(ResourceShape {
            identifiers: res
                .identifiers
                .into_iter()
                .map(|(k, v)| (k, r_id(v)))
                .collect(),
            properties: res
                .properties
                .into_iter()
                .map(|(k, v)| (k, r_id(v)))
                .collect(),
            put: res.put.map(r_id),
            create: res.create.map(r_id),
            read: res.read.map(r_id),
            update: res.update.map(r_id),
            delete: res.delete.map(r_id),
            list: res.list.map(r_id),
            operations: r_vec(res.operations),
            collection_operations: r_vec(res.collection_operations),
            resources: r_vec(res.resources),
            mixins: r_vec(res.mixins),
        })),
    };

    Shape {
        id: shape.id,
        kind,
        traits: resolve_trait_map(shape.traits, known_ids, custom_traits_by_name),
    }
}

fn flatten_mixins(shapes: BTreeMap<ShapeId, Shape>) -> Result<BTreeMap<ShapeId, Shape>> {
    let mut out = BTreeMap::new();
    for (id, shape) in &shapes {
        let mut visiting = BTreeSet::new();
        let flattened = flatten_one(shape, &shapes, &mut visiting)?;
        out.insert(id.clone(), flattened);
    }
    Ok(out)
}

fn flatten_one(
    shape: &Shape,
    all: &BTreeMap<ShapeId, Shape>,
    visiting: &mut BTreeSet<ShapeId>,
) -> Result<Shape> {
    let mixin_ids: Vec<ShapeId> = match &shape.kind {
        ShapeKind::Structure { mixins, .. }
        | ShapeKind::Union { mixins, .. }
        | ShapeKind::Enum { mixins, .. }
        | ShapeKind::IntEnum { mixins, .. }
        | ShapeKind::Operation { mixins, .. }
        | ShapeKind::Service { mixins, .. } => mixins.clone(),
        ShapeKind::Resource(res) => res.mixins.clone(),
        _ => Vec::new(),
    };

    if mixin_ids.is_empty() {
        return Ok(shape.clone());
    }

    if !visiting.insert(shape.id.clone()) {
        return Err(CompilerError::InvalidMixin {
            shape: shape.id.as_canonical(),
            mixin: shape.id.as_canonical(),
            reason: "cyclic mixin inheritance".to_string(),
        });
    }

    let mut inherited_traits = TraitMap::new();
    let mut inherited_members: Vec<(String, Member)> = Vec::new();
    let mut inherited_errors: Vec<ShapeId> = Vec::new();

    for mid in &mixin_ids {
        let mixin_shape = all.get(mid).ok_or_else(|| CompilerError::InvalidMixin {
            shape: shape.id.as_canonical(),
            mixin: mid.as_canonical(),
            reason: "mixin shape not found".to_string(),
        })?;
        let flat_mixin = flatten_one(mixin_shape, all, visiting)?;

        // Copy traits except `smithy.api#mixin`
        for (tid, val) in &flat_mixin.traits {
            if tid.namespace == "smithy.api" && tid.name == "mixin" {
                continue;
            }
            inherited_traits.insert(tid.clone(), val.clone());
        }

        match &flat_mixin.kind {
            ShapeKind::Structure { members, .. }
            | ShapeKind::Union { members, .. }
            | ShapeKind::Enum { members, .. }
            | ShapeKind::IntEnum { members, .. } => {
                for (mname, member) in members {
                    if let Some(existing) = inherited_members.iter_mut().find(|(n, _)| n == mname) {
                        existing.1 = member.clone();
                    } else {
                        inherited_members.push((mname.clone(), member.clone()));
                    }
                }
            }
            ShapeKind::Operation { errors, .. } | ShapeKind::Service { errors, .. } => {
                for e in errors {
                    if !inherited_errors.contains(e) {
                        inherited_errors.push(e.clone());
                    }
                }
            }
            _ => {}
        }
    }

    visiting.remove(&shape.id);

    // Shape's own traits override inherited mixin traits
    for (tid, val) in &shape.traits {
        inherited_traits.insert(tid.clone(), val.clone());
    }

    let merge_members = |own: &[(String, Member)]| -> Result<Vec<(String, Member)>> {
        let mut combined = inherited_members.clone();
        for (mname, own_member) in own {
            let is_elided = own_member.target.namespace == "__elided__";
            if let Some(existing) = combined.iter_mut().find(|(n, _)| n == mname) {
                if !is_elided {
                    existing.1.target = own_member.target.clone();
                }
                for (tid, val) in &own_member.traits {
                    existing.1.traits.insert(tid.clone(), val.clone());
                }
            } else if is_elided {
                return Err(CompilerError::InvalidMixin {
                    shape: shape.id.as_canonical(),
                    mixin: "<elided>".to_string(),
                    reason: format!("elided member `${mname}` not found in any mixin"),
                });
            } else {
                combined.push((mname.clone(), own_member.clone()));
            }
        }
        Ok(combined)
    };

    let new_kind = match &shape.kind {
        ShapeKind::Structure { members, .. } => ShapeKind::Structure {
            members: merge_members(members)?,
            mixins: Vec::new(),
        },
        ShapeKind::Union { members, .. } => ShapeKind::Union {
            members: merge_members(members)?,
            mixins: Vec::new(),
        },
        ShapeKind::Enum { members, .. } => ShapeKind::Enum {
            members: merge_members(members)?,
            mixins: Vec::new(),
        },
        ShapeKind::IntEnum { members, .. } => ShapeKind::IntEnum {
            members: merge_members(members)?,
            mixins: Vec::new(),
        },
        ShapeKind::Operation {
            input,
            output,
            errors,
            ..
        } => {
            let mut merged_errors = inherited_errors;
            for e in errors {
                if !merged_errors.contains(e) {
                    merged_errors.push(e.clone());
                }
            }
            ShapeKind::Operation {
                input: input.clone(),
                output: output.clone(),
                errors: merged_errors,
                mixins: Vec::new(),
            }
        }
        ShapeKind::Service {
            version,
            operations,
            resources,
            errors,
            rename,
            ..
        } => {
            let mut merged_errors = inherited_errors;
            for e in errors {
                if !merged_errors.contains(e) {
                    merged_errors.push(e.clone());
                }
            }
            ShapeKind::Service {
                version: version.clone(),
                operations: operations.clone(),
                resources: resources.clone(),
                errors: merged_errors,
                rename: rename.clone(),
                mixins: Vec::new(),
            }
        }
        other => other.clone(),
    };

    Ok(Shape {
        id: shape.id.clone(),
        kind: new_kind,
        traits: inherited_traits,
    })
}

fn apply_traits(shapes: &mut BTreeMap<ShapeId, Shape>, app: ApplyStatement) -> Result<()> {
    let base_id = app.target.without_member();
    let shape = shapes
        .get_mut(&base_id)
        .ok_or_else(|| CompilerError::UnresolvedApplyTarget {
            target: app.target.as_canonical(),
        })?;

    if let Some(member_name) = &app.target.member {
        let target_member: Option<&mut Member> = match &mut shape.kind {
            ShapeKind::List { member } | ShapeKind::Set { member } if member_name == "member" => {
                Some(member)
            }
            ShapeKind::Map { key, .. } if member_name == "key" => Some(key),
            ShapeKind::Map { value, .. } if member_name == "value" => Some(value),
            ShapeKind::Structure { members, .. }
            | ShapeKind::Union { members, .. }
            | ShapeKind::Enum { members, .. }
            | ShapeKind::IntEnum { members, .. } => members
                .iter_mut()
                .find(|(n, _)| n == member_name)
                .map(|(_, m)| m),
            _ => None,
        };
        let member = target_member.ok_or_else(|| CompilerError::UnresolvedApplyTarget {
            target: app.target.as_canonical(),
        })?;
        for (tid, val) in app.traits {
            member.traits.insert(tid, val);
        }
    } else {
        for (tid, val) in app.traits {
            shape.traits.insert(tid, val);
        }
    }

    Ok(())
}

fn validate_targets(shapes: &BTreeMap<ShapeId, Shape>) -> Result<()> {
    let check = |from: &ShapeId, tgt: &ShapeId| -> Result<()> {
        if shapes.contains_key(tgt) || is_prelude_shape(tgt) {
            Ok(())
        } else {
            Err(CompilerError::UnresolvedTarget {
                from: from.as_canonical(),
                target: tgt.as_canonical(),
            })
        }
    };

    for shape in shapes.values() {
        if shape.is_mixin() || shape.is_trait_def() {
            continue;
        }
        match &shape.kind {
            ShapeKind::Simple(_) => {}
            ShapeKind::List { member } | ShapeKind::Set { member } => {
                check(&shape.id, &member.target)?;
            }
            ShapeKind::Map { key, value } => {
                check(&shape.id, &key.target)?;
                check(&shape.id, &value.target)?;
            }
            ShapeKind::Structure { members, .. } | ShapeKind::Union { members, .. } => {
                for (_, m) in members {
                    check(&shape.id, &m.target)?;
                }
            }
            ShapeKind::Enum { .. } | ShapeKind::IntEnum { .. } => {}
            ShapeKind::Operation {
                input,
                output,
                errors,
                ..
            } => {
                if let Some(i) = input {
                    check(&shape.id, i)?;
                }
                if let Some(o) = output {
                    check(&shape.id, o)?;
                }
                for e in errors {
                    check(&shape.id, e)?;
                }
            }
            ShapeKind::Service {
                operations,
                resources,
                errors,
                ..
            } => {
                for op in operations {
                    check(&shape.id, op)?;
                }
                for r in resources {
                    check(&shape.id, r)?;
                }
                for e in errors {
                    check(&shape.id, e)?;
                }
            }
            ShapeKind::Resource(res) => {
                for t in res.identifiers.values() {
                    check(&shape.id, t)?;
                }
                for t in res.properties.values() {
                    check(&shape.id, t)?;
                }
                for t in [
                    &res.put,
                    &res.create,
                    &res.read,
                    &res.update,
                    &res.delete,
                    &res.list,
                ]
                .into_iter()
                .flatten()
                {
                    check(&shape.id, t)?;
                }
                for t in res
                    .operations
                    .iter()
                    .chain(res.collection_operations.iter())
                    .chain(res.resources.iter())
                {
                    check(&shape.id, t)?;
                }
            }
        }
    }
    Ok(())
}

fn merge_metadata_value(target: &mut Value, incoming: Value) {
    match (target, incoming) {
        (Value::Array(dst), Value::Array(src)) => dst.extend(src),
        (Value::Object(dst), Value::Object(src)) => {
            for (k, v) in src {
                match dst.get_mut(&k) {
                    Some(existing) => merge_metadata_value(existing, v),
                    None => {
                        dst.insert(k, v);
                    }
                }
            }
        }
        (dst, src) => *dst = src,
    }
}

/// Helper to synthesize a `Value` for boolean/empty defaults when needed.
pub fn trait_bool_flag(traits: &TraitMap, ns: &str, name: &str) -> bool {
    traits.contains_key(&ShapeId::new(ns, name))
}

pub fn trait_get<'a>(traits: &'a TraitMap, ns: &str, name: &str) -> Option<&'a Value> {
    traits.get(&ShapeId::new(ns, name))
}
