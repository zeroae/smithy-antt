use crate::analyze::SemanticOverlay;
use crate::ast::{ExactInt, Rational, Value};
use crate::codegen::{CodegenContext, assemble_module};
use crate::error::Result;
use crate::naming::{antt_exact_int_literal, antt_rat_literal, antt_string_literal};

/// Emits `src/Semantics.antt`: compiled mathematical & behavioral overlay traits AND
/// parameterized proof obligations bound to each annotated operation's concrete types.
pub fn emit_semantics(ctx: &CodegenContext<'_>) -> Result<String> {
    let mut body = String::new();
    let mut contract_names = Vec::new();

    for ov in &ctx.analyzed.semantics {
        let tname = ctx.analyzed.names.type_name(&ov.target);
        let cname = format!("{tname}_semantics");
        contract_names.push(cname.clone());

        let bool_lit = |b: bool| if b { "BoolM.true" } else { "BoolM.false" };

        let isolation = match ov.isolation_level.as_deref() {
            None => "OptM.none".to_string(),
            Some("serializable") => "OptM.some Rt.IsolationLevel.serializable".to_string(),
            Some("snapshot") => "OptM.some Rt.IsolationLevel.snapshot".to_string(),
            Some("readCommitted" | "read_committed") => {
                "OptM.some Rt.IsolationLevel.read_committed".to_string()
            }
            Some("eventual") => "OptM.some Rt.IsolationLevel.eventual".to_string(),
            Some(other) => format!(
                "OptM.some (Rt.IsolationLevel.custom_isolation {})",
                antt_string_literal(other)
            ),
        };

        let consistency = match ov.consistency_mode.as_deref() {
            None => "OptM.none".to_string(),
            Some("strong") => "OptM.some Rt.ConsistencyMode.strong".to_string(),
            Some("eventual") => "OptM.some Rt.ConsistencyMode.eventual_consistency".to_string(),
            Some("configurable") => "OptM.some Rt.ConsistencyMode.configurable".to_string(),
            Some(other) => format!(
                "OptM.some (Rt.ConsistencyMode.custom_consistency {})",
                antt_string_literal(other)
            ),
        };

        let idempotency =
            if ov.idempotency_duration_seconds.is_some() || ov.idempotency_begins_at.is_some() {
                let dur = ov.idempotency_duration_seconds.unwrap_or(0);
                let anchor = match ov.idempotency_begins_at.as_deref() {
                    None | Some("completion") => "Rt.IdempotencyAnchor.completion".to_string(),
                    Some("invocation") => "Rt.IdempotencyAnchor.invocation".to_string(),
                    Some(other) => format!(
                        "Rt.IdempotencyAnchor.custom_anchor {}",
                        antt_string_literal(other)
                    ),
                };
                format!("OptM.some (record {{ duration_seconds = {dur}; begins_at = {anchor} }})")
            } else {
                "OptM.none".to_string()
            };

        let size_limits = if ov.max_item_bytes.is_some()
            || ov.max_request_bytes.is_some()
            || ov.max_aggregate_item_bytes.is_some()
        {
            let opt_nat = |o: Option<u128>| match o {
                Some(n) => format!("OptM.some {n}"),
                None => "OptM.none".to_string(),
            };
            format!(
                "OptM.some (record {{ max_item_bytes = {}; max_request_bytes = {}; max_aggregate_item_bytes = {} }})",
                opt_nat(ov.max_item_bytes),
                opt_nat(ov.max_request_bytes),
                opt_nat(ov.max_aggregate_item_bytes),
            )
        } else {
            "OptM.none".to_string()
        };

        let mut custom_list = String::from("ListM.[]");
        for (tid, val) in ov.custom_traits.iter().rev() {
            let tv = emit_trait_value(val)?;
            let entry = format!(
                "(record {{ trait_id = {}; payload = {} }})",
                antt_string_literal(&tid.as_canonical()),
                tv
            );
            custom_list = format!("(ListM.◌∷◌ {entry} {custom_list})");
        }

        body.push_str(&format!("unfoldable pub {cname} : Rt.SemanticContract\n"));
        body.push_str(&format!("{cname} = record {{\n"));
        body.push_str(&format!(
            "  target = {};\n",
            antt_string_literal(&ov.target.as_canonical())
        ));
        body.push_str(&format!("  atomic = {};\n", bool_lit(ov.atomic)));
        body.push_str(&format!("  isolation = {isolation};\n"));
        body.push_str(&format!(
            "  distinct_targets = {};\n",
            bool_lit(ov.distinct_targets)
        ));
        body.push_str(&format!("  idempotency = {idempotency};\n"));
        body.push_str(&format!(
            "  ambiguous_commit = {};\n",
            bool_lit(ov.ambiguous_commit)
        ));
        body.push_str(&format!("  consistency = {consistency};\n"));
        body.push_str(&format!("  size_limits = {size_limits};\n"));
        body.push_str(&format!(
            "  linearizable = {};\n",
            bool_lit(ov.linearizable)
        ));
        body.push_str(&format!("  custom_traits = {custom_list};\n"));
        body.push_str("}\n\n");

        // Emit parameterized executable proof obligations when target is a compiled operation.
        if let Some(op) = ctx
            .analyzed
            .operations
            .iter()
            .find(|o| o.shape_id == ov.target)
        {
            emit_operation_obligations(ctx, &tname, op, ov, &mut body);
        }
    }

    // Aggregate list of all semantic contracts
    body.push_str("unfoldable pub all_semantics : ListM.List Rt.SemanticContract\n");
    let mut list_expr = String::from("ListM.[]");
    for name in contract_names.iter().rev() {
        list_expr = format!("(ListM.◌∷◌ {name} {list_expr})");
    }
    body.push_str(&format!("all_semantics = {list_expr}\n"));

    let rt_import = format!("use package.{}.Runtime as Rt", ctx.pkg);
    let ops_import = format!("use package.{}.Operations as Ops", ctx.pkg);
    let prims_import = format!("use package.{}.Primitives as Prims", ctx.pkg);
    let enums_import = format!("use package.{}.Enums as Enums", ctx.pkg);
    let shapes_import = format!("use package.{}.Shapes as Shapes", ctx.pkg);
    let imports = [
        (rt_import.as_str(), "Rt."),
        (ops_import.as_str(), "Ops."),
        (prims_import.as_str(), "Prims."),
        (enums_import.as_str(), "Enums."),
        (shapes_import.as_str(), "Shapes."),
        ("use package.Prim.Native.Nat as Nat", "Nat."),
        ("use package.native.Int as Int", "Int."),
        ("use package.native.Rat as Rat", "Rat."),
        ("use package.std.Bool as BoolM", "BoolM."),
        ("use package.std.List as ListM", "ListM."),
        ("use package.std.Option as OptM", "OptM."),
        ("use package.std.Path as PathM", "PathM."),
    ];
    Ok(assemble_module(
        "-- Generated by smithy-antt. Compiled mathematical overlay contracts and proof obligations.",
        &imports,
        &body,
    ))
}

fn emit_operation_obligations(
    ctx: &CodegenContext<'_>,
    op_name: &str,
    op: &crate::analyze::OperationInfo,
    ov: &SemanticOverlay,
    body: &mut String,
) {
    let in_ty = format!("Ops.{op_name}InputType");
    let out_ty = format!("Ops.{op_name}OutputType");
    let err_ty = format!("Ops.{op_name}Error");

    // 1. Atomic / ambiguous-commit transition contract & invariant-preservation combinator
    if ov.atomic || ov.ambiguous_commit {
        body.push_str(&format!(
            "abbrev pub {op_name}_Transition : Type 0 → Type 1\n"
        ));
        body.push_str(&format!(
            "{op_name}_Transition State = Rt.AtomicTransition State {in_ty} {out_ty} {err_ty}\n\n"
        ));

        body.push_str(&format!(
            "pub {op_name}_preserves :\n    {{State : Type 0}} {{Inv : State → Type 0}}\n    (old : State) (o : Ops.{op_name}Outcome State)\n    → Inv old\n    → ((new : State) (out : {out_ty}) → PathM.◌≡◌ o (Rt.OperationOutcome.committed new out) → Inv new)\n    → ((new : State) → PathM.◌≡◌ o (Rt.OperationOutcome.ambiguous_committed new) → Inv new)\n    → Inv (Rt.outcome_post_state old o)\n"
        ));
        body.push_str(&format!(
            "{op_name}_preserves old o h_old hc ha = Rt.outcome_preserves old o h_old hc ha\n\n"
        ));
    }

    // 2. Distinct target keys obligation (`@distinctTargets`)
    if ov.distinct_targets {
        body.push_str(&format!(
            "abbrev pub {op_name}_DistinctTargets : {{Key : Type 0}} → ({in_ty} → ListM.List Key) → {in_ty} → Type 0\n"
        ));
        body.push_str(&format!(
            "{op_name}_DistinctTargets extract_keys req = Rt.DistinctTargets extract_keys req\n\n"
        ));
    }

    // 3. Idempotency window predicate & replay contract (`@idempotency`)
    if let Some(dur_secs) = ov.idempotency_duration_seconds {
        let dur_ms = dur_secs.saturating_mul(1000);
        body.push_str(&format!(
            "abbrev pub {op_name}_WithinIdempotencyWindow : Rt.Timestamp → Rt.Timestamp → Type 0\n"
        ));
        body.push_str(&format!(
            "{op_name}_WithinIdempotencyWindow anchor_ms now_ms = Rt.WithinWindowMillis {dur_ms} anchor_ms now_ms\n\n"
        ));

        if let Some(idem) = &op.idempotency_token {
            let tok_ty = ctx.type_ref(&idem.target, None);
            body.push_str(&format!(
                "abbrev pub {op_name}_IdempotentReplay : Type 0 → Type 1\n"
            ));
            body.push_str(&format!(
                "{op_name}_IdempotentReplay State = Rt.IdempotentReplaySpec State {in_ty} {out_ty} {err_ty} {tok_ty} {dur_ms}\n\n"
            ));
        }
    }

    // 4. Concrete omega-ready envelope size-limit record (`@sizeLimit`)
    if ov.max_item_bytes.is_some()
        || ov.max_request_bytes.is_some()
        || ov.max_aggregate_item_bytes.is_some()
    {
        let mut params = Vec::new();
        let mut fields = Vec::new();

        if let Some(max_item) = ov.max_item_bytes {
            params.push(format!("(item_sizes : {in_ty} → ListM.List Nat.ℕ)"));
            fields.push(format!(
                "  pub items_fit : Rt.AllValid (λ b. Nat.◌≤◌ b {max_item}) (item_sizes req)\n"
            ));
        }
        if let Some(max_req) = ov.max_request_bytes {
            params.push(format!("(request_bytes : {in_ty} → Nat.ℕ)"));
            fields.push(format!(
                "  pub request_fits : Nat.◌≤◌ (request_bytes req) {max_req}\n"
            ));
        }
        if let Some(max_agg) = ov.max_aggregate_item_bytes {
            params.push(format!("(aggregate_item_bytes : {in_ty} → Nat.ℕ)"));
            fields.push(format!(
                "  pub aggregate_fits : Nat.◌≤◌ (aggregate_item_bytes req) {max_agg}\n"
            ));
        }
        params.push(format!("(req : {in_ty})"));

        body.push_str(&format!(
            "pub record {op_name}_FitsEnvelope {} : Type 0 where\n",
            params.join(" ")
        ));
        for f in fields {
            body.push_str(&f);
        }
        body.push('\n');
    }

    // 5. Linearizable / serializable execution witness (`@linearizable` / `@isolation(level: "serializable")`)
    if ov.linearizable || ov.isolation_level.as_deref() == Some("serializable") {
        body.push_str(&format!(
            "abbrev pub {op_name}_LinearizableExec : Type 0 → Type 0\n"
        ));
        body.push_str(&format!(
            "{op_name}_LinearizableExec State = Rt.LinearizableExec State {in_ty} {out_ty} {err_ty}\n\n"
        ));
    }

    // 6. Read consistency contract (`@consistency`)
    if let Some(mode) = ov.consistency_mode.as_deref() {
        match mode {
            "strong" => {
                body.push_str(&format!(
                    "abbrev pub {op_name}_ReadConsistent : {{Key Val : Type 0}} → (Nat.ℕ → Key → Val) → Nat.ℕ → Nat.ℕ → Key → Val → Type 0\n"
                ));
                body.push_str(&format!(
                    "{op_name}_ReadConsistent H invoke_pos complete_pos k v = Rt.StrongRead H invoke_pos complete_pos k v\n\n"
                ));
            }
            "eventual" => {
                body.push_str(&format!(
                    "abbrev pub {op_name}_ReadConsistent : {{Key Val : Type 0}} → (Nat.ℕ → Key → Val) → Nat.ℕ → Key → Val → Type 0\n"
                ));
                body.push_str(&format!(
                    "{op_name}_ReadConsistent H complete_pos k v = Rt.EventualRead H complete_pos k v\n\n"
                ));
            }
            "configurable" => {
                body.push_str(&format!(
                    "abbrev pub {op_name}_ReadConsistent : {{Key Val : Type 0}} → BoolM.Bool → (Nat.ℕ → Key → Val) → Nat.ℕ → Nat.ℕ → Key → Val → Type 0\n"
                ));
                body.push_str(&format!(
                    "{op_name}_ReadConsistent strong H invoke_pos complete_pos k v = BoolM.cond strong (Rt.StrongRead H invoke_pos complete_pos k v) (Rt.EventualRead H complete_pos k v)\n\n"
                ));
            }
            _ => {}
        }
    }
}

fn emit_trait_value(val: &Value) -> Result<String> {
    Ok(match val {
        Value::Null => "Rt.TraitValue.tv_null".to_string(),
        Value::Bool(b) => format!(
            "(Rt.TraitValue.tv_bool {})",
            if *b { "BoolM.true" } else { "BoolM.false" }
        ),
        Value::Number(s) => {
            if let Some(i) = ExactInt::parse(s) {
                format!(
                    "(Rt.TraitValue.tv_int {})",
                    antt_exact_int_literal(&i, "Int")
                )
            } else {
                let r = Rational::parse_decimal(s)?;
                format!("(Rt.TraitValue.tv_rat {})", antt_rat_literal(&r, "Rat"))
            }
        }
        Value::String(s) => format!("(Rt.TraitValue.tv_str {})", antt_string_literal(s)),
        Value::Array(arr) => {
            let mut cur = "Rt.TraitValueList.tv_list_nil".to_string();
            for item in arr.iter().rev() {
                let iv = emit_trait_value(item)?;
                cur = format!("(Rt.TraitValueList.tv_list_cons {iv} {cur})");
            }
            format!("(Rt.TraitValue.tv_list {cur})")
        }
        Value::Object(map) => {
            let mut cur = "Rt.TraitValueMap.tv_map_nil".to_string();
            for (k, v) in map.iter().rev() {
                let vv = emit_trait_value(v)?;
                cur = format!(
                    "(Rt.TraitValueMap.tv_map_cons {} {vv} {cur})",
                    antt_string_literal(k)
                );
            }
            format!("(Rt.TraitValue.tv_object {cur})")
        }
    })
}
