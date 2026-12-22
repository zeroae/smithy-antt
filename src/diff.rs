use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::analyze::{AnalyzedModel, SemanticOverlay, ShapeConstraints};
use crate::ast::{Member, Shape, ShapeId, ShapeKind};
use crate::merge::trait_bool_flag;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Breaking,
    Additive,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffEntry {
    pub severity: Severity,
    pub target: String,
    pub category: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DiffReport {
    pub breaking_count: usize,
    pub additive_count: usize,
    pub info_count: usize,
    pub entries: Vec<DiffEntry>,
}

impl DiffReport {
    pub fn push(
        &mut self,
        severity: Severity,
        target: impl Into<String>,
        category: impl Into<String>,
        message: impl Into<String>,
    ) {
        match severity {
            Severity::Breaking => self.breaking_count += 1,
            Severity::Additive => self.additive_count += 1,
            Severity::Info => self.info_count += 1,
        }
        self.entries.push(DiffEntry {
            severity,
            target: target.into(),
            category: category.into(),
            message: message.into(),
        });
    }

    pub fn has_breaking(&self) -> bool {
        self.breaking_count > 0
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Computes a formal-verification-aware semantic diff between two analyzed Smithy models.
/// Detects added/removed shapes, kind/type changes, required/optional field changes,
/// constraint (`@length`, `@range`, `@pattern`, `@uniqueItems`) shifts, operation/error
/// contract changes, and mathematical overlay drift.
pub fn diff_models(old: &AnalyzedModel, new: &AnalyzedModel) -> DiffReport {
    let mut report = DiffReport::default();

    let old_active = active_shape_set(old);
    let new_active = active_shape_set(new);

    // 1. Removed & added shapes
    for id in old_active.difference(&new_active) {
        report.push(
            Severity::Breaking,
            id.as_canonical(),
            "shape_removed",
            format!("shape `{id}` was removed"),
        );
    }
    for id in new_active.difference(&old_active) {
        report.push(
            Severity::Additive,
            id.as_canonical(),
            "shape_added",
            format!("shape `{id}` was added"),
        );
    }

    // 2. Modified shapes present in both models
    for id in old_active.intersection(&new_active) {
        let s_old = &old.model.shapes[id];
        let s_new = &new.model.shapes[id];
        diff_shape(id, s_old, s_new, &mut report);

        if let (Some(c_old), Some(c_new)) =
            (old.shape_constraints.get(id), new.shape_constraints.get(id))
        {
            diff_constraints(&id.as_canonical(), c_old, c_new, &mut report);
        }
    }

    // 3. Operation-level contracts (errors, pagination, idempotency tokens, flags)
    let old_ops: BTreeMap<&ShapeId, _> = old.operations.iter().map(|o| (&o.shape_id, o)).collect();
    let new_ops: BTreeMap<&ShapeId, _> = new.operations.iter().map(|o| (&o.shape_id, o)).collect();
    for (op_id, op_old) in &old_ops {
        let Some(op_new) = new_ops.get(op_id) else {
            continue;
        };
        if op_old.input != op_new.input {
            report.push(
                Severity::Breaking,
                op_id.as_canonical(),
                "operation_input_changed",
                format!(
                    "operation input changed from `{:?}` to `{:?}`",
                    op_old.input, op_new.input
                ),
            );
        }
        if op_old.output != op_new.output {
            report.push(
                Severity::Breaking,
                op_id.as_canonical(),
                "operation_output_changed",
                format!(
                    "operation output changed from `{:?}` to `{:?}`",
                    op_old.output, op_new.output
                ),
            );
        }
        let old_errs: BTreeSet<&ShapeId> = op_old.errors.iter().collect();
        let new_errs: BTreeSet<&ShapeId> = op_new.errors.iter().collect();
        for e in old_errs.difference(&new_errs) {
            report.push(
                Severity::Breaking,
                op_id.as_canonical(),
                "operation_error_removed",
                format!("error `{e}` removed from operation (breaks error constructors)"),
            );
        }
        for e in new_errs.difference(&old_errs) {
            report.push(
                Severity::Breaking,
                op_id.as_canonical(),
                "operation_error_added",
                format!("error `{e}` added to operation (breaks exhaustive matches on Error ADT)"),
            );
        }
        let old_tok = op_old.idempotency_token.as_ref().map(|t| &t.member_name);
        let new_tok = op_new.idempotency_token.as_ref().map(|t| &t.member_name);
        if old_tok != new_tok {
            report.push(
                Severity::Breaking,
                op_id.as_canonical(),
                "idempotency_token_changed",
                format!("@idempotencyToken changed from `{old_tok:?}` to `{new_tok:?}`"),
            );
        }
    }

    // 4. Mathematical / behavioral overlay drift
    let old_sem: BTreeMap<&ShapeId, &SemanticOverlay> =
        old.semantics.iter().map(|s| (&s.target, s)).collect();
    let new_sem: BTreeMap<&ShapeId, &SemanticOverlay> =
        new.semantics.iter().map(|s| (&s.target, s)).collect();
    let all_sem_keys: BTreeSet<&ShapeId> = old_sem.keys().chain(new_sem.keys()).copied().collect();
    for id in all_sem_keys {
        match (old_sem.get(id), new_sem.get(id)) {
            (Some(_), None) => report.push(
                Severity::Breaking,
                id.as_canonical(),
                "semantic_overlay_removed",
                "semantic overlay removed from shape",
            ),
            (None, Some(_)) => report.push(
                Severity::Additive,
                id.as_canonical(),
                "semantic_overlay_added",
                "semantic overlay added to shape",
            ),
            (Some(a), Some(b)) => diff_semantic_overlay(id, a, b, &mut report),
            (None, None) => {}
        }
    }

    report
}

fn active_shape_set(m: &AnalyzedModel) -> BTreeSet<ShapeId> {
    let mut set = BTreeSet::new();
    set.extend(m.enums.iter().cloned());
    set.extend(m.primitives.iter().cloned());
    for scc in &m.aggregate_sccs {
        set.extend(scc.members.iter().cloned());
    }
    set.extend(m.operations.iter().map(|o| o.shape_id.clone()));
    set.extend(m.services.iter().cloned());
    set
}

fn shape_kind_tag(k: &ShapeKind) -> &'static str {
    match k {
        ShapeKind::Simple(sk) => match sk {
            crate::ast::SimpleKind::Blob => "blob",
            crate::ast::SimpleKind::Boolean => "boolean",
            crate::ast::SimpleKind::String => "string",
            crate::ast::SimpleKind::Byte => "byte",
            crate::ast::SimpleKind::Short => "short",
            crate::ast::SimpleKind::Integer => "integer",
            crate::ast::SimpleKind::Long => "long",
            crate::ast::SimpleKind::Float => "float",
            crate::ast::SimpleKind::Double => "double",
            crate::ast::SimpleKind::BigInteger => "bigInteger",
            crate::ast::SimpleKind::BigDecimal => "bigDecimal",
            crate::ast::SimpleKind::Timestamp => "timestamp",
            crate::ast::SimpleKind::Document => "document",
        },
        ShapeKind::List { .. } => "list",
        ShapeKind::Set { .. } => "set",
        ShapeKind::Map { .. } => "map",
        ShapeKind::Structure { .. } => "structure",
        ShapeKind::Union { .. } => "union",
        ShapeKind::Enum { .. } => "enum",
        ShapeKind::IntEnum { .. } => "intEnum",
        ShapeKind::Operation { .. } => "operation",
        ShapeKind::Service { .. } => "service",
        ShapeKind::Resource(_) => "resource",
    }
}

fn diff_shape(id: &ShapeId, old: &Shape, new: &Shape, report: &mut DiffReport) {
    let old_tag = shape_kind_tag(&old.kind);
    let new_tag = shape_kind_tag(&new.kind);
    if old_tag != new_tag {
        report.push(
            Severity::Breaking,
            id.as_canonical(),
            "shape_kind_changed",
            format!("shape kind changed from `{old_tag}` to `{new_tag}`"),
        );
        return;
    }

    match (&old.kind, &new.kind) {
        (ShapeKind::List { member: m1 }, ShapeKind::List { member: m2 })
        | (ShapeKind::Set { member: m1 }, ShapeKind::Set { member: m2 }) => {
            if m1.target != m2.target {
                report.push(
                    Severity::Breaking,
                    id.as_canonical(),
                    "list_member_changed",
                    format!(
                        "list element changed from `{}` to `{}`",
                        m1.target, m2.target
                    ),
                );
            }
        }
        (ShapeKind::Map { key: k1, value: v1 }, ShapeKind::Map { key: k2, value: v2 }) => {
            if k1.target != k2.target {
                report.push(
                    Severity::Breaking,
                    id.as_canonical(),
                    "map_key_changed",
                    format!("map key changed from `{}` to `{}`", k1.target, k2.target),
                );
            }
            if v1.target != v2.target {
                report.push(
                    Severity::Breaking,
                    id.as_canonical(),
                    "map_value_changed",
                    format!("map value changed from `{}` to `{}`", v1.target, v2.target),
                );
            }
        }
        (ShapeKind::Structure { members: m1, .. }, ShapeKind::Structure { members: m2, .. }) => {
            diff_member_map(id, m1, m2, true, report)
        }
        (ShapeKind::Union { members: m1, .. }, ShapeKind::Union { members: m2, .. })
        | (ShapeKind::Enum { members: m1, .. }, ShapeKind::Enum { members: m2, .. })
        | (ShapeKind::IntEnum { members: m1, .. }, ShapeKind::IntEnum { members: m2, .. }) => {
            diff_member_map(id, m1, m2, false, report)
        }
        _ => {}
    }
}

fn diff_member_map(
    id: &ShapeId,
    old_members: &[(String, Member)],
    new_members: &[(String, Member)],
    is_structure: bool,
    report: &mut DiffReport,
) {
    let old_map: BTreeMap<&str, &Member> =
        old_members.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let new_map: BTreeMap<&str, &Member> =
        new_members.iter().map(|(k, v)| (k.as_str(), v)).collect();

    for name in old_map.keys() {
        if !new_map.contains_key(name) {
            report.push(
                Severity::Breaking,
                format!("{id}${name}"),
                "member_removed",
                format!("member `{name}` removed from `{id}`"),
            );
        }
    }

    for (name, m_new) in &new_map {
        match old_map.get(name) {
            None => {
                let req = trait_bool_flag(&m_new.traits, "smithy.api", "required");
                let sev = if is_structure && !req {
                    // Adding a new record field still affects record literals in AnTT,
                    // though optional fields are additive in Smithy API evolution.
                    Severity::Additive
                } else {
                    Severity::Breaking
                };
                report.push(
                    sev,
                    format!("{id}${name}"),
                    "member_added",
                    format!("member `{name}` added to `{id}` (required={req})"),
                );
            }
            Some(m_old) => {
                if m_old.target != m_new.target {
                    report.push(
                        Severity::Breaking,
                        format!("{id}${name}"),
                        "member_target_changed",
                        format!(
                            "member `{name}` target changed from `{}` to `{}`",
                            m_old.target, m_new.target
                        ),
                    );
                }
                if is_structure {
                    let r_old = trait_bool_flag(&m_old.traits, "smithy.api", "required");
                    let r_new = trait_bool_flag(&m_new.traits, "smithy.api", "required");
                    if r_old != r_new {
                        report.push(
                            Severity::Breaking,
                            format!("{id}${name}"),
                            "member_required_changed",
                            format!(
                                "member `{name}` @required changed from `{r_old}` to `{r_new}`"
                            ),
                        );
                    }
                }
            }
        }
    }
}

fn diff_constraints(
    target: &str,
    old: &ShapeConstraints,
    new: &ShapeConstraints,
    report: &mut DiffReport,
) {
    if old.length != new.length {
        report.push(
            Severity::Breaking,
            target,
            "length_constraint_changed",
            format!(
                "@length changed from `{:?}` to `{:?}`",
                old.length, new.length
            ),
        );
    }
    if old.range != new.range {
        report.push(
            Severity::Breaking,
            target,
            "range_constraint_changed",
            format!("@range changed from `{:?}` to `{:?}`", old.range, new.range),
        );
    }
    if old.pattern != new.pattern {
        report.push(
            Severity::Breaking,
            target,
            "pattern_constraint_changed",
            format!(
                "@pattern changed from `{:?}` to `{:?}`",
                old.pattern, new.pattern
            ),
        );
    }
    if old.unique_items != new.unique_items {
        report.push(
            Severity::Breaking,
            target,
            "unique_items_changed",
            format!(
                "@uniqueItems changed from `{}` to `{}`",
                old.unique_items, new.unique_items
            ),
        );
    }
}

fn diff_semantic_overlay(
    id: &ShapeId,
    old: &SemanticOverlay,
    new: &SemanticOverlay,
    report: &mut DiffReport,
) {
    let tid = id.as_canonical();
    if old.atomic != new.atomic {
        report.push(
            Severity::Breaking,
            &tid,
            "semantic_atomic_changed",
            format!("@atomic changed from `{}` to `{}`", old.atomic, new.atomic),
        );
    }
    if old.isolation_level != new.isolation_level {
        report.push(
            Severity::Breaking,
            &tid,
            "semantic_isolation_changed",
            format!(
                "@isolation changed from `{:?}` to `{:?}`",
                old.isolation_level, new.isolation_level
            ),
        );
    }
    if old.distinct_targets != new.distinct_targets {
        report.push(
            Severity::Breaking,
            &tid,
            "semantic_distinct_targets_changed",
            format!(
                "@distinctTargets changed from `{}` to `{}`",
                old.distinct_targets, new.distinct_targets
            ),
        );
    }
    if old.idempotency_duration_seconds != new.idempotency_duration_seconds
        || old.idempotency_begins_at != new.idempotency_begins_at
    {
        report.push(
            Severity::Breaking,
            &tid,
            "semantic_idempotency_changed",
            format!(
                "@idempotency changed from `({:?}s, {:?})` to `({:?}s, {:?})`",
                old.idempotency_duration_seconds,
                old.idempotency_begins_at,
                new.idempotency_duration_seconds,
                new.idempotency_begins_at
            ),
        );
    }
    if old.ambiguous_commit != new.ambiguous_commit {
        report.push(
            Severity::Breaking,
            &tid,
            "semantic_ambiguous_commit_changed",
            format!(
                "@ambiguousCommit changed from `{}` to `{}`",
                old.ambiguous_commit, new.ambiguous_commit
            ),
        );
    }
    if old.max_item_bytes != new.max_item_bytes
        || old.max_request_bytes != new.max_request_bytes
        || old.max_aggregate_item_bytes != new.max_aggregate_item_bytes
    {
        report.push(
            Severity::Breaking,
            &tid,
            "semantic_size_limit_changed",
            format!(
                "@sizeLimit changed from `({:?}, {:?}, {:?})` to `({:?}, {:?}, {:?})`",
                old.max_item_bytes,
                old.max_request_bytes,
                old.max_aggregate_item_bytes,
                new.max_item_bytes,
                new.max_request_bytes,
                new.max_aggregate_item_bytes
            ),
        );
    }
    if old.consistency_mode != new.consistency_mode {
        report.push(
            Severity::Breaking,
            &tid,
            "semantic_consistency_changed",
            format!(
                "@consistency changed from `{:?}` to `{:?}`",
                old.consistency_mode, new.consistency_mode
            ),
        );
    }
}
