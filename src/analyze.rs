use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::ast::{Member, Model, Shape, ShapeId, ShapeKind, SimpleKind, TraitMap, Value};
use crate::error::{CompilerError, Result};
use crate::merge::{is_prelude_shape, trait_bool_flag, trait_get};
use crate::naming::NameTable;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LengthConstraint {
    pub min: Option<u128>,
    pub max: Option<u128>,
}

impl LengthConstraint {
    pub fn is_empty(&self) -> bool {
        self.min.is_none() && self.max.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RangeConstraint {
    pub min: Option<String>,
    pub max: Option<String>,
}

impl RangeConstraint {
    pub fn is_empty(&self) -> bool {
        self.min.is_none() && self.max.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntBitWidth {
    Byte,
    Short,
    Int32,
    Int64,
}

impl IntBitWidth {
    pub fn bounds(self) -> (i128, i128) {
        match self {
            IntBitWidth::Byte => (i8::MIN as i128, i8::MAX as i128),
            IntBitWidth::Short => (i16::MIN as i128, i16::MAX as i128),
            IntBitWidth::Int32 => (i32::MIN as i128, i32::MAX as i128),
            IntBitWidth::Int64 => (i64::MIN as i128, i64::MAX as i128),
        }
    }

    pub fn runtime_pred_name(self) -> &'static str {
        match self {
            IntBitWidth::Byte => "ValidByte",
            IntBitWidth::Short => "ValidShort",
            IntBitWidth::Int32 => "ValidInt32",
            IntBitWidth::Int64 => "ValidInt64",
        }
    }
}

/// Extracted machine-readable Smithy structural constraints on a shape or member.
#[derive(Debug, Clone, Default)]
pub struct ShapeConstraints {
    pub length: Option<LengthConstraint>,
    pub range: Option<RangeConstraint>,
    pub pattern: Option<String>,
    pub unique_items: bool,
    pub bit_width: Option<IntBitWidth>,
    pub is_blob: bool,
}

impl ShapeConstraints {
    pub fn has_direct_constraint(&self) -> bool {
        self.length.as_ref().is_some_and(|l| !l.is_empty())
            || self.range.as_ref().is_some_and(|r| !r.is_empty())
            || self.pattern.is_some()
            || self.unique_items
            || self.bit_width.is_some()
            || self.is_blob
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorFault {
    Client,
    Server,
}

#[derive(Debug, Clone)]
pub struct ErrorInfo {
    pub shape_id: ShapeId,
    pub fault: ErrorFault,
    pub http_status: Option<u16>,
    pub retryable: bool,
    pub throttling: bool,
}

#[derive(Debug, Clone)]
pub struct PaginationInfo {
    pub input_token: Option<String>,
    pub output_token: Option<String>,
    pub items: Option<String>,
    pub page_size: Option<String>,
}

#[derive(Debug, Clone)]
pub struct IdempotencyTokenInfo {
    pub member_name: String,
    pub target: ShapeId,
}

#[derive(Debug, Clone)]
pub struct OperationInfo {
    pub shape_id: ShapeId,
    pub input: Option<ShapeId>,
    pub output: Option<ShapeId>,
    pub errors: Vec<ShapeId>,
    pub pagination: Option<PaginationInfo>,
    pub idempotency_token: Option<IdempotencyTokenInfo>,
    pub readonly: bool,
    pub idempotent: bool,
}

/// Parsed mathematical/behavioral overlay traits attached to a shape or operation.
#[derive(Debug, Clone, Default)]
pub struct SemanticOverlay {
    pub target: ShapeId,
    pub atomic: bool,
    pub isolation_level: Option<String>,
    pub distinct_targets: bool,
    pub idempotency_duration_seconds: Option<u128>,
    pub idempotency_begins_at: Option<String>,
    pub ambiguous_commit: bool,
    pub consistency_mode: Option<String>,
    pub max_item_bytes: Option<u128>,
    pub max_request_bytes: Option<u128>,
    pub max_aggregate_item_bytes: Option<u128>,
    pub linearizable: bool,
    pub custom_traits: BTreeMap<ShapeId, Value>,
}

impl SemanticOverlay {
    pub fn is_empty(&self) -> bool {
        !self.atomic
            && self.isolation_level.is_none()
            && !self.distinct_targets
            && self.idempotency_duration_seconds.is_none()
            && self.idempotency_begins_at.is_none()
            && !self.ambiguous_commit
            && self.consistency_mode.is_none()
            && self.max_item_bytes.is_none()
            && self.max_request_bytes.is_none()
            && self.max_aggregate_item_bytes.is_none()
            && !self.linearizable
            && self.custom_traits.is_empty()
    }
}

/// A strongly connected component in the aggregate shape dependency graph.
#[derive(Debug, Clone)]
pub struct ShapeScc {
    pub members: Vec<ShapeId>,
    pub is_cyclic: bool,
    /// For cyclic SCCs: target ShapeIds inside this SCC that are referenced optionally by a structure in this SCC.
    pub synthetic_options: Vec<ShapeId>,
}

/// Complete analyzed representation ready for AnTT code generation.
#[derive(Debug)]
pub struct AnalyzedModel {
    pub model: Model,
    pub names: NameTable,
    pub enums: Vec<ShapeId>,
    pub primitives: Vec<ShapeId>,
    pub aggregate_sccs: Vec<ShapeScc>,
    pub shape_to_scc: BTreeMap<ShapeId, usize>,
    pub shape_constraints: BTreeMap<ShapeId, ShapeConstraints>,
    pub constrained_shapes: BTreeSet<ShapeId>,
    pub errors: Vec<ErrorInfo>,
    pub operations: Vec<OperationInfo>,
    pub services: Vec<ShapeId>,
    pub semantics: Vec<SemanticOverlay>,
}

/// Runs all semantic analysis passes over a merged Smithy `Model`.
pub fn analyze(model: Model, service_filter: Option<&str>) -> Result<AnalyzedModel> {
    let active_ids = select_active_shapes(&model, service_filter)?;

    // Gather `service.rename` mappings from active service(s)
    let mut renames = BTreeMap::new();
    for sid in &active_ids {
        if let ShapeKind::Service { rename, .. } = &model.shapes[sid].kind {
            for (target, new_name) in rename {
                renames.insert(target.clone(), new_name.clone());
            }
        }
    }

    let names = NameTable::build_with_renames(active_ids.iter(), &renames);

    let mut enums = Vec::new();
    let mut primitives = Vec::new();
    let mut aggregates = Vec::new();
    let mut op_ids = Vec::new();
    let mut services = Vec::new();

    for sid in &active_ids {
        let shape = &model.shapes[sid];
        match &shape.kind {
            ShapeKind::Enum { .. } | ShapeKind::IntEnum { .. } => enums.push(sid.clone()),
            ShapeKind::Simple(_) => primitives.push(sid.clone()),
            ShapeKind::List { .. }
            | ShapeKind::Set { .. }
            | ShapeKind::Map { .. }
            | ShapeKind::Structure { .. }
            | ShapeKind::Union { .. } => aggregates.push(sid.clone()),
            ShapeKind::Operation { .. } => op_ids.push(sid.clone()),
            ShapeKind::Service { .. } => services.push(sid.clone()),
            ShapeKind::Resource { .. } => {}
        }
    }

    // Build Tarjan SCCs over aggregate shapes in topological dependency order (deps first!)
    let aggregate_set: BTreeSet<ShapeId> = aggregates.iter().cloned().collect();
    let (aggregate_sccs, shape_to_scc) =
        compute_aggregate_sccs(&model, &aggregates, &aggregate_set);

    // Extract direct constraints on every active data shape
    let mut shape_constraints = BTreeMap::new();
    for sid in enums
        .iter()
        .chain(primitives.iter())
        .chain(aggregates.iter())
    {
        let shape = &model.shapes[sid];
        shape_constraints.insert(sid.clone(), extract_shape_constraints(shape));
    }

    // Compute transitive `constrained_shapes` bottom-up across primitives & aggregate SCCs
    let mut constrained_shapes = BTreeSet::new();
    for sid in &primitives {
        if shape_constraints[sid].has_direct_constraint() {
            constrained_shapes.insert(sid.clone());
        }
    }

    for scc in &aggregate_sccs {
        if !scc.is_cyclic {
            let sid = &scc.members[0];
            if is_shape_constrained(
                &model.shapes[sid],
                &shape_constraints[sid],
                &constrained_shapes,
            ) {
                constrained_shapes.insert(sid.clone());
            }
        } else {
            // Fixpoint inside cyclic SCC: if ANY shape in the SCC has a direct constraint or
            // references an external constrained shape, mark all reachable members in the SCC
            // (for simplicity and uniformity in mutual Valid predicates, if any member in the
            // cyclic SCC is constrained, emit the mutual Valid block for the whole SCC).
            let any_constrained = scc.members.iter().any(|sid| {
                is_shape_constrained(
                    &model.shapes[sid],
                    &shape_constraints[sid],
                    &constrained_shapes,
                )
            });
            if any_constrained {
                for sid in &scc.members {
                    constrained_shapes.insert(sid.clone());
                }
            }
        }
    }

    // Extract error info
    let mut errors = Vec::new();
    for sid in &aggregates {
        let shape = &model.shapes[sid];
        if let Some(err_val) = trait_get(&shape.traits, "smithy.api", "error") {
            let fault = match err_val.as_str() {
                Some("server") => ErrorFault::Server,
                _ => ErrorFault::Client,
            };
            let http_status = trait_get(&shape.traits, "smithy.api", "httpError")
                .and_then(|v| v.as_u128())
                .and_then(|n| u16::try_from(n).ok());
            let (retryable, throttling) = match trait_get(&shape.traits, "smithy.api", "retryable")
            {
                Some(v) => (
                    true,
                    v.get("throttling")
                        .and_then(|t| t.as_bool())
                        .unwrap_or(false),
                ),
                None => (false, false),
            };
            errors.push(ErrorInfo {
                shape_id: sid.clone(),
                fault,
                http_status,
                retryable,
                throttling,
            });
        }
    }

    // Collect service-level common errors inherited by each bound operation (Smithy 2.0 spec)
    let mut op_inherited_errors: BTreeMap<ShapeId, Vec<ShapeId>> = BTreeMap::new();
    for svc_id in &services {
        if let ShapeKind::Service {
            operations: svc_ops,
            resources: svc_res,
            errors: svc_errs,
            ..
        } = &model.shapes[svc_id].kind
        {
            if svc_errs.is_empty() {
                continue;
            }
            let mut bound: BTreeSet<ShapeId> = svc_ops.iter().cloned().collect();
            let mut res_stack = svc_res.clone();
            let mut res_seen = BTreeSet::new();
            while let Some(rid) = res_stack.pop() {
                if !res_seen.insert(rid.clone()) {
                    continue;
                }
                if let Some(Shape {
                    kind: ShapeKind::Resource(res),
                    ..
                }) = model.shapes.get(&rid)
                {
                    for op in [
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
                        bound.insert(op.clone());
                    }
                    bound.extend(res.operations.iter().cloned());
                    bound.extend(res.collection_operations.iter().cloned());
                    res_stack.extend(res.resources.iter().cloned());
                }
            }
            for op_id in bound {
                let entry = op_inherited_errors.entry(op_id).or_default();
                for err_id in svc_errs {
                    if !entry.contains(err_id) {
                        entry.push(err_id.clone());
                    }
                }
            }
        }
    }

    // Extract operation info
    let mut operations = Vec::new();
    for sid in &op_ids {
        let shape = &model.shapes[sid];
        if let ShapeKind::Operation {
            input,
            output,
            errors: op_errors,
            ..
        } = &shape.kind
        {
            let mut combined_errors = op_errors.clone();
            if let Some(inherited) = op_inherited_errors.get(sid) {
                for err_id in inherited {
                    if !combined_errors.contains(err_id) {
                        combined_errors.push(err_id.clone());
                    }
                }
            }

            let pagination =
                trait_get(&shape.traits, "smithy.api", "paginated").map(|v| PaginationInfo {
                    input_token: v
                        .get("inputToken")
                        .and_then(|x| x.as_str())
                        .map(String::from),
                    output_token: v
                        .get("outputToken")
                        .and_then(|x| x.as_str())
                        .map(String::from),
                    items: v.get("items").and_then(|x| x.as_str()).map(String::from),
                    page_size: v.get("pageSize").and_then(|x| x.as_str()).map(String::from),
                });

            // Check input structure for `@idempotencyToken`
            let idempotency_token = input.as_ref().and_then(|in_id| {
                let in_shape = model.shapes.get(in_id)?;
                if let ShapeKind::Structure { members, .. } = &in_shape.kind {
                    for (mname, m) in members {
                        if trait_bool_flag(&m.traits, "smithy.api", "idempotencyToken") {
                            return Some(IdempotencyTokenInfo {
                                member_name: mname.clone(),
                                target: m.target.clone(),
                            });
                        }
                    }
                }
                None
            });

            operations.push(OperationInfo {
                shape_id: sid.clone(),
                input: input.clone(),
                output: output.clone(),
                errors: combined_errors,
                pagination,
                idempotency_token,
                readonly: trait_bool_flag(&shape.traits, "smithy.api", "readonly"),
                idempotent: trait_bool_flag(&shape.traits, "smithy.api", "idempotent"),
            });
        }
    }

    // Extract semantic / mathematical overlay annotations
    let mut semantics = Vec::new();
    for sid in &active_ids {
        let shape = &model.shapes[sid];
        let overlay = extract_semantic_overlay(sid, &shape.traits);
        if !overlay.is_empty() {
            semantics.push(overlay);
        }
    }

    Ok(AnalyzedModel {
        model,
        names,
        enums,
        primitives,
        aggregate_sccs,
        shape_to_scc,
        shape_constraints,
        constrained_shapes,
        errors,
        operations,
        services,
        semantics,
    })
}

fn select_active_shapes(model: &Model, service_filter: Option<&str>) -> Result<Vec<ShapeId>> {
    let Some(svc_str) = service_filter else {
        return Ok(model
            .shapes
            .values()
            .filter(|s| !s.is_mixin() && !s.is_trait_def())
            .map(|s| s.id.clone())
            .collect());
    };

    let svc_id = if svc_str.contains('#') {
        ShapeId::parse_absolute(svc_str)?
    } else {
        model
            .services()
            .into_iter()
            .find(|s| s.id.name == svc_str)
            .map(|s| s.id.clone())
            .ok_or_else(|| CompilerError::ServiceNotFound {
                service: svc_str.to_string(),
            })?
    };

    if !model.shapes.contains_key(&svc_id) {
        return Err(CompilerError::ServiceNotFound {
            service: svc_str.to_string(),
        });
    }

    // BFS reachability from service shape
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    visited.insert(svc_id.clone());
    queue.push_back(svc_id);

    while let Some(cur) = queue.pop_front() {
        let Some(shape) = model.shapes.get(&cur) else {
            continue;
        };
        let mut deps = Vec::new();
        match &shape.kind {
            ShapeKind::Simple(_) | ShapeKind::Enum { .. } | ShapeKind::IntEnum { .. } => {}
            ShapeKind::List { member } | ShapeKind::Set { member } => {
                deps.push(member.target.clone());
            }
            ShapeKind::Map { key, value } => {
                deps.push(key.target.clone());
                deps.push(value.target.clone());
            }
            ShapeKind::Structure { members, .. } | ShapeKind::Union { members, .. } => {
                for (_, m) in members {
                    deps.push(m.target.clone());
                }
            }
            ShapeKind::Operation {
                input,
                output,
                errors,
                ..
            } => {
                if let Some(i) = input {
                    deps.push(i.clone());
                }
                if let Some(o) = output {
                    deps.push(o.clone());
                }
                deps.extend(errors.iter().cloned());
            }
            ShapeKind::Service {
                operations,
                resources,
                errors,
                ..
            } => {
                deps.extend(operations.iter().cloned());
                deps.extend(resources.iter().cloned());
                deps.extend(errors.iter().cloned());
            }
            ShapeKind::Resource(res) => {
                deps.extend(res.identifiers.values().cloned());
                deps.extend(res.properties.values().cloned());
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
                    deps.push(t.clone());
                }
                deps.extend(res.operations.iter().cloned());
                deps.extend(res.collection_operations.iter().cloned());
                deps.extend(res.resources.iter().cloned());
            }
        }
        for d in deps {
            if model.shapes.contains_key(&d) && !is_prelude_shape(&d) && visited.insert(d.clone()) {
                queue.push_back(d);
            }
        }
    }

    Ok(visited.into_iter().collect())
}

fn compute_aggregate_sccs(
    model: &Model,
    aggregates: &[ShapeId],
    aggregate_set: &BTreeSet<ShapeId>,
) -> (Vec<ShapeScc>, BTreeMap<ShapeId, usize>) {
    // Adjacency list: u -> deps of u within aggregate_set
    let mut adj: BTreeMap<ShapeId, BTreeSet<ShapeId>> = BTreeMap::new();
    for sid in aggregates {
        let mut deps = BTreeSet::new();
        let shape = &model.shapes[sid];
        match &shape.kind {
            ShapeKind::List { member } | ShapeKind::Set { member } => {
                if aggregate_set.contains(&member.target) {
                    deps.insert(member.target.clone());
                }
            }
            ShapeKind::Map { key, value } => {
                if aggregate_set.contains(&key.target) {
                    deps.insert(key.target.clone());
                }
                if aggregate_set.contains(&value.target) {
                    deps.insert(value.target.clone());
                }
            }
            ShapeKind::Structure { members, .. } | ShapeKind::Union { members, .. } => {
                for (_, m) in members {
                    if aggregate_set.contains(&m.target) {
                        deps.insert(m.target.clone());
                    }
                }
            }
            _ => {}
        }
        adj.insert(sid.clone(), deps);
    }

    // Tarjan's SCC algorithm emits SCCs in reverse topological order of edges u -> dep,
    // which means every dependency SCC is emitted BEFORE any SCC that depends on it!
    struct Tarjan<'a> {
        adj: &'a BTreeMap<ShapeId, BTreeSet<ShapeId>>,
        next_idx: usize,
        index: BTreeMap<ShapeId, usize>,
        lowlink: BTreeMap<ShapeId, usize>,
        stack: Vec<ShapeId>,
        on_stack: BTreeSet<ShapeId>,
        sccs: Vec<Vec<ShapeId>>,
    }

    impl<'a> Tarjan<'a> {
        fn dfs(&mut self, v: &ShapeId) {
            let idx = self.next_idx;
            self.next_idx += 1;
            self.index.insert(v.clone(), idx);
            self.lowlink.insert(v.clone(), idx);
            self.stack.push(v.clone());
            self.on_stack.insert(v.clone());

            if let Some(neighbors) = self.adj.get(v) {
                for w in neighbors {
                    if !self.index.contains_key(w) {
                        self.dfs(w);
                        let lw = self.lowlink[w];
                        let lv = self.lowlink[v];
                        self.lowlink.insert(v.clone(), lv.min(lw));
                    } else if self.on_stack.contains(w) {
                        let iw = self.index[w];
                        let lv = self.lowlink[v];
                        self.lowlink.insert(v.clone(), lv.min(iw));
                    }
                }
            }

            if self.lowlink[v] == self.index[v] {
                let mut scc = Vec::new();
                while let Some(w) = self.stack.pop() {
                    self.on_stack.remove(&w);
                    let done = &w == v;
                    scc.push(w);
                    if done {
                        break;
                    }
                }
                scc.sort();
                self.sccs.push(scc);
            }
        }
    }

    let mut t = Tarjan {
        adj: &adj,
        next_idx: 0,
        index: BTreeMap::new(),
        lowlink: BTreeMap::new(),
        stack: Vec::new(),
        on_stack: BTreeSet::new(),
        sccs: Vec::new(),
    };

    for v in aggregates {
        if !t.index.contains_key(v) {
            t.dfs(v);
        }
    }

    let mut out_sccs = Vec::with_capacity(t.sccs.len());
    let mut shape_to_scc = BTreeMap::new();

    for (scc_idx, members) in t.sccs.into_iter().enumerate() {
        let is_cyclic =
            members.len() > 1 || (members.len() == 1 && adj[&members[0]].contains(&members[0]));
        let member_set: BTreeSet<ShapeId> = members.iter().cloned().collect();

        // Find optional structure fields AND `@sparse` list/map targets inside the same cyclic SCC
        let mut synthetic_options = BTreeSet::new();
        if is_cyclic {
            for sid in &members {
                let shape = &model.shapes[sid];
                let is_sparse = trait_bool_flag(&shape.traits, "smithy.api", "sparse");
                match &shape.kind {
                    ShapeKind::Structure { members: smems, .. } => {
                        for (_, m) in smems {
                            let is_req = trait_bool_flag(&m.traits, "smithy.api", "required");
                            if !is_req && member_set.contains(&m.target) {
                                synthetic_options.insert(m.target.clone());
                            }
                        }
                    }
                    ShapeKind::List { member } | ShapeKind::Set { member }
                        if is_sparse && member_set.contains(&member.target) =>
                    {
                        synthetic_options.insert(member.target.clone());
                    }
                    ShapeKind::Map { value, .. }
                        if is_sparse && member_set.contains(&value.target) =>
                    {
                        synthetic_options.insert(value.target.clone());
                    }
                    _ => {}
                }
            }
        }

        for sid in &members {
            shape_to_scc.insert(sid.clone(), scc_idx);
        }

        out_sccs.push(ShapeScc {
            members,
            is_cyclic,
            synthetic_options: synthetic_options.into_iter().collect(),
        });
    }

    (out_sccs, shape_to_scc)
}

pub fn extract_member_constraints(m: &Member) -> ShapeConstraints {
    extract_traits_constraints(&m.traits, None)
}

fn extract_shape_constraints(shape: &Shape) -> ShapeConstraints {
    let simple = match shape.kind {
        ShapeKind::Simple(sk) => Some(sk),
        _ => None,
    };
    let mut sc = extract_traits_constraints(&shape.traits, simple);
    if matches!(shape.kind, ShapeKind::Set { .. }) {
        sc.unique_items = true;
    }
    sc
}

fn extract_traits_constraints(traits: &TraitMap, simple: Option<SimpleKind>) -> ShapeConstraints {
    let length = trait_get(traits, "smithy.api", "length").and_then(|v| {
        let min = v.get("min").and_then(|x| x.as_u128());
        let max = v.get("max").and_then(|x| x.as_u128());
        if min.is_some() || max.is_some() {
            Some(LengthConstraint { min, max })
        } else {
            None
        }
    });

    let range = trait_get(traits, "smithy.api", "range").and_then(|v| {
        let min = v
            .get("min")
            .and_then(|x| x.as_number_str())
            .map(String::from);
        let max = v
            .get("max")
            .and_then(|x| x.as_number_str())
            .map(String::from);
        if min.is_some() || max.is_some() {
            Some(RangeConstraint { min, max })
        } else {
            None
        }
    });

    let pattern = trait_get(traits, "smithy.api", "pattern")
        .and_then(|v| v.as_str())
        .map(String::from);

    let unique_items = trait_bool_flag(traits, "smithy.api", "uniqueItems");

    let bit_width = match simple {
        Some(SimpleKind::Byte) => Some(IntBitWidth::Byte),
        Some(SimpleKind::Short) => Some(IntBitWidth::Short),
        Some(SimpleKind::Integer) => Some(IntBitWidth::Int32),
        Some(SimpleKind::Long) => Some(IntBitWidth::Int64),
        _ => None,
    };

    let is_blob = matches!(simple, Some(SimpleKind::Blob));

    ShapeConstraints {
        length,
        range,
        pattern,
        unique_items,
        bit_width,
        is_blob,
    }
}

fn is_shape_constrained(
    shape: &Shape,
    direct: &ShapeConstraints,
    constrained: &BTreeSet<ShapeId>,
) -> bool {
    if direct.has_direct_constraint() {
        return true;
    }
    match &shape.kind {
        ShapeKind::List { member } | ShapeKind::Set { member } => {
            constrained.contains(&member.target)
                || extract_member_constraints(member).has_direct_constraint()
        }
        ShapeKind::Map { key, value } => {
            constrained.contains(&key.target)
                || constrained.contains(&value.target)
                || extract_member_constraints(key).has_direct_constraint()
                || extract_member_constraints(value).has_direct_constraint()
        }
        ShapeKind::Structure { members, .. } | ShapeKind::Union { members, .. } => {
            members.iter().any(|(_, m)| {
                constrained.contains(&m.target)
                    || extract_member_constraints(m).has_direct_constraint()
            })
        }
        _ => false,
    }
}

/// Namespaces treated as standard/protocol metadata rather than user mathematical overlays.
fn is_standard_metadata_namespace(ns: &str) -> bool {
    ns == "smithy.api" || ns.starts_with("smithy.") || ns.starts_with("aws.")
}

fn extract_semantic_overlay(target: &ShapeId, traits: &TraitMap) -> SemanticOverlay {
    let mut ov = SemanticOverlay {
        target: target.clone(),
        ..Default::default()
    };

    for (tid, val) in traits {
        if tid.namespace == "antt.semantics" {
            match tid.name.as_str() {
                "atomic" => ov.atomic = true,
                "isolation" => {
                    ov.isolation_level = val
                        .get("level")
                        .and_then(|v| v.as_str())
                        .or_else(|| val.as_str())
                        .map(String::from);
                }
                "distinctTargets" => ov.distinct_targets = true,
                "idempotency" => {
                    ov.idempotency_duration_seconds =
                        val.get("durationSeconds").and_then(|v| v.as_u128());
                    ov.idempotency_begins_at = val
                        .get("beginsAt")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                }
                "ambiguousCommit" => ov.ambiguous_commit = true,
                "consistency" => {
                    ov.consistency_mode = val
                        .get("mode")
                        .and_then(|v| v.as_str())
                        .or_else(|| val.as_str())
                        .map(String::from);
                }
                "sizeLimit" => {
                    ov.max_item_bytes = val.get("maxItemBytes").and_then(|v| v.as_u128());
                    ov.max_request_bytes = val.get("maxRequestBytes").and_then(|v| v.as_u128());
                    ov.max_aggregate_item_bytes =
                        val.get("maxAggregateItemBytes").and_then(|v| v.as_u128());
                }
                "linearizable" => ov.linearizable = true,
                _ => {
                    ov.custom_traits.insert(tid.clone(), val.clone());
                }
            }
        } else if !is_standard_metadata_namespace(&tid.namespace) {
            ov.custom_traits.insert(tid.clone(), val.clone());
        }
    }

    ov
}
