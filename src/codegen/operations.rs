use crate::ast::ShapeKind;
use crate::codegen::{CodegenContext, assemble_module};
use crate::merge::{trait_bool_flag, trait_get};
use crate::naming::{antt_string_literal, dedup_member_names, format_doc_comment};

/// Emits `src/Operations.antt`: typed operation inputs, outputs, error unions, results,
/// distributed outcomes, pagination descriptors and idempotency token projections.
pub fn emit_operations(ctx: &CodegenContext<'_>) -> String {
    let mut body = String::new();

    for op in &ctx.analyzed.operations {
        let shape = &ctx.analyzed.model.shapes[&op.shape_id];
        let op_name = ctx.analyzed.names.type_name(&op.shape_id);

        if ctx.emit_docs
            && let Some(doc) =
                trait_get(&shape.traits, "smithy.api", "documentation").and_then(|v| v.as_str())
        {
            let comment = format_doc_comment(doc, "", 2);
            if !comment.is_empty() {
                body.push_str(&comment);
                body.push('\n');
            }
        }

        let in_ty = match &op.input {
            Some(id) => ctx.type_ref(id, None),
            None => "Unit {0}".to_string(),
        };
        let out_ty = match &op.output {
            Some(id) => ctx.type_ref(id, None),
            None => "Unit {0}".to_string(),
        };

        body.push_str(&format!("abbrev pub {op_name}InputType : Type 0\n"));
        body.push_str(&format!("{op_name}InputType = {in_ty}\n\n"));

        body.push_str(&format!("abbrev pub {op_name}OutputType : Type 0\n"));
        body.push_str(&format!("{op_name}OutputType = {out_ty}\n\n"));

        // Per-operation error union
        if op.errors.is_empty() {
            body.push_str(&format!("abbrev pub {op_name}Error : Type 0\n"));
            body.push_str(&format!("{op_name}Error = ⊥\n\n"));
        } else {
            let raw_names: Vec<String> = op
                .errors
                .iter()
                .map(|e| ctx.analyzed.names.type_name(e))
                .collect();
            let ctors = dedup_member_names(&raw_names);
            body.push_str(&format!("pub data {op_name}Error : Type 0 where\n"));
            for (err_id, ctor) in op.errors.iter().zip(ctors.iter()) {
                let err_ty = ctx.type_ref(err_id, None);
                body.push_str(&format!("  {ctor} : {err_ty} → {op_name}Error\n"));
            }
            body.push('\n');
        }

        // Result & distributed OperationOutcome types
        body.push_str(&format!("abbrev pub {op_name}Result : Type 0\n"));
        body.push_str(&format!(
            "{op_name}Result = Rt.OpResult {op_name}OutputType {op_name}Error\n\n"
        ));

        body.push_str(&format!("abbrev pub {op_name}Outcome : Type 0 → Type 0\n"));
        body.push_str(&format!(
            "{op_name}Outcome State = Rt.OperationOutcome State {op_name}OutputType {op_name}Error\n\n"
        ));

        // Idempotency token accessor if present on input structure
        if let (Some(in_id), Some(idem)) = (&op.input, &op.idempotency_token)
            && let Some(in_shape) = ctx.analyzed.model.shapes.get(in_id)
            && let ShapeKind::Structure { members, .. } = &in_shape.kind
        {
            let raw_names: Vec<String> = members.iter().map(|(n, _)| n.clone()).collect();
            let fnames = dedup_member_names(&raw_names);
            if let Some(((_, m), fname)) = members
                .iter()
                .zip(fnames.iter())
                .find(|((n, _), _)| n == &idem.member_name)
            {
                let tok_ty = ctx.type_ref(&m.target, None);
                let is_req = trait_bool_flag(&m.traits, "smithy.api", "required");
                let ret_ty = if is_req {
                    tok_ty
                } else {
                    format!("OptM.Option {tok_ty}")
                };
                let body_expr = if ctx.is_cyclic_shape(in_id) {
                    let sname = ctx.analyzed.names.type_name(in_id);
                    let clean_fname = fname.trim_matches(['«', '»']);
                    format!("Shapes.{sname}_{clean_fname} req")
                } else {
                    format!("req.{fname}")
                };
                body.push_str(&format!(
                    "abbrev pub {op_name}_idempotency_token : {op_name}InputType → {ret_ty}\n"
                ));
                body.push_str(&format!(
                    "{op_name}_idempotency_token req = {body_expr}\n\n"
                ));
            }
        }

        // Pagination spec constant if present
        let pagination_expr = if let Some(pg) = &op.pagination {
            let opt_str = |o: &Option<String>| match o {
                Some(s) => format!("OptM.some {}", antt_string_literal(s)),
                None => "OptM.none".to_string(),
            };
            body.push_str(&format!(
                "unfoldable pub {op_name}_pagination : Rt.PaginationSpec\n"
            ));
            body.push_str(&format!(
                "{op_name}_pagination = record {{ input_token = {}; output_token = {}; items = {}; page_size = {} }}\n\n",
                opt_str(&pg.input_token),
                opt_str(&pg.output_token),
                opt_str(&pg.items),
                opt_str(&pg.page_size),
            ));
            format!("OptM.some {op_name}_pagination")
        } else {
            "OptM.none".to_string()
        };

        let idem_meta_expr = match &op.idempotency_token {
            Some(it) => format!(
                "OptM.some (record {{ member_name = {}; target_shape = {} }})",
                antt_string_literal(&it.member_name),
                antt_string_literal(&it.target.name)
            ),
            None => "OptM.none".to_string(),
        };

        let ro = if op.readonly {
            "BoolM.true"
        } else {
            "BoolM.false"
        };
        let id = if op.idempotent {
            "BoolM.true"
        } else {
            "BoolM.false"
        };

        body.push_str(&format!(
            "unfoldable pub {op_name}_meta : Rt.OperationMeta\n"
        ));
        body.push_str(&format!(
            "{op_name}_meta = record {{ name = {}; readonly = {ro}; idempotent = {id}; pagination = {pagination_expr}; idempotency_token = {idem_meta_expr} }}\n\n",
            antt_string_literal(&op.shape_id.name)
        ));
    }

    let rt_import = format!("use package.{}.Runtime as Rt", ctx.pkg);
    let enums_import = format!("use package.{}.Enums as Enums", ctx.pkg);
    let prims_import = format!("use package.{}.Primitives as Prims", ctx.pkg);
    let shapes_import = format!("use package.{}.Shapes as Shapes", ctx.pkg);
    let imports = [
        (rt_import.as_str(), "Rt."),
        (enums_import.as_str(), "Enums."),
        (prims_import.as_str(), "Prims."),
        (shapes_import.as_str(), "Shapes."),
        ("use package.std.Bool as BoolM", "BoolM."),
        ("use package.std.Option as OptM", "OptM."),
    ];
    assemble_module(
        "-- Generated by smithy-antt. Typed operations, error unions, outcomes, pagination and idempotency.",
        &imports,
        &body,
    )
}
