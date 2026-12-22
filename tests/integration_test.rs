use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use smithy_antt::ast::{ExactInt, Rational, ShapeId, Value};
use smithy_antt::diff::{Severity, diff_models};
use smithy_antt::naming::{
    antt_exact_int_literal, antt_field_name, sanitize_antt_ident, to_snake_case,
};
use smithy_antt::{
    CompilerConfig, compile_files, load_and_analyze, merge, parse_source, run_antt_check,
    run_antt_check_opts,
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_test_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("smithy_antt_test_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn manifest_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel)
}

#[test]
fn unit_rational_and_naming_hygiene() {
    assert_eq!(
        Rational::parse_decimal("0.5").unwrap(),
        Rational {
            negative: false,
            numerator: "1".to_string(),
            denominator: "2".to_string(),
        }
    );
    assert_eq!(
        Rational::parse_decimal("-1.25").unwrap(),
        Rational {
            negative: true,
            numerator: "5".to_string(),
            denominator: "4".to_string(),
        }
    );
    assert_eq!(
        Rational::parse_decimal("1e-3").unwrap(),
        Rational {
            negative: false,
            numerator: "1".to_string(),
            denominator: "1000".to_string(),
        }
    );
    assert_eq!(
        Rational::parse_decimal("-0.0").unwrap(),
        Rational {
            negative: false,
            numerator: "0".to_string(),
            denominator: "1".to_string(),
        }
    );
    // Extreme scientific notation exceeding u128 (e.g. IEEE-754 double bounds)
    let huge = Rational::parse_decimal("1.7976931348623157e+308").unwrap();
    assert!(!huge.negative);
    assert_eq!(huge.denominator, "1");
    assert_eq!(huge.numerator.len(), 309);
    assert!(huge.numerator.starts_with("17976931348623157"));

    let tiny = Rational::parse_decimal("-1e-50").unwrap();
    assert!(tiny.negative);
    assert_eq!(tiny.numerator, "1");
    assert_eq!(tiny.denominator.len(), 51);

    assert_eq!(to_snake_case("SSEEnabled"), "sse_enabled");
    assert_eq!(to_snake_case("KMSMasterKeyId"), "kms_master_key_id");
    assert_eq!(to_snake_case("ALL_OLD"), "all_old");
    assert_eq!(to_snake_case("TransactItems"), "transact_items");

    // `deriving` cannot even be escaped in AnTT
    assert_eq!(sanitize_antt_ident("deriving"), "deriving_");
    // Other AnTT reserved words are escaped with guillemets
    assert_eq!(antt_field_name("IN"), "«in»");
    assert_eq!(antt_field_name("Where"), "«where»");
    assert_eq!(antt_field_name("Package"), "«package»");
}

#[test]
fn unit_v1_json_enum_and_set_compat() {
    let json = r#"{
      "smithy": "1.0",
      "shapes": {
        "com.example#Color": {
          "type": "string",
          "traits": {
            "smithy.api#enum": [
              { "value": "red", "name": "RED" },
              { "value": "blue", "name": "BLUE" }
            ]
          }
        },
        "com.example#ColorSet": {
          "type": "set",
          "member": { "target": "com.example#Color" }
        }
      }
    }"#;
    let doc = parse_source(json, Path::new("v1.json")).unwrap();
    let model = merge::merge_documents(vec![doc]).unwrap();
    assert!(matches!(
        model
            .get(&ShapeId::new("com.example", "Color"))
            .unwrap()
            .kind,
        smithy_antt::ast::ShapeKind::Enum { .. }
    ));
    let set_shape = model.get(&ShapeId::new("com.example", "ColorSet")).unwrap();
    assert!(set_shape.has_trait("smithy.api#uniqueItems"));
}

#[test]
fn unit_error_on_unresolved_target_and_duplicate_shape() {
    let idl = r#"
        $version: "2.0"
        namespace com.bad
        structure Broken {
            missing: DoesNotExist
        }
    "#;
    let doc = parse_source(idl, Path::new("bad.smithy")).unwrap();
    let err = merge::merge_documents(vec![doc]).unwrap_err();
    assert!(
        err.to_string().contains("unresolved shape reference"),
        "unexpected error: {err}"
    );

    let d1 = parse_source(
        "$version: \"2.0\"\nnamespace com.dup\nstring Foo\n",
        Path::new("a.smithy"),
    )
    .unwrap();
    let d2 = parse_source(
        "$version: \"2.0\"\nnamespace com.dup\ninteger Foo\n",
        Path::new("b.smithy"),
    )
    .unwrap();
    let dup_err = merge::merge_documents(vec![d1, d2]).unwrap_err();
    assert!(
        dup_err.to_string().contains("duplicate shape"),
        "unexpected error: {dup_err}"
    );
}

#[test]
fn synthetic_idl_all_features_and_antt_check() {
    let dir = temp_test_dir("synthetic");
    let model_a = dir.join("model_a.smithy");
    let model_b = dir.join("model_b.smithy");
    let overlay = dir.join("overlay.smithy");
    let out_dir = dir.join("out_antt");

    fs::write(
        &model_a,
        r#"
$version: "2.0"

metadata author = "smithy-antt-test"

namespace com.example.alpha

/// Custom mathematical trait definition with structured payload
@trait
structure costBound {
    maxRcu: Integer
    label: String
    tags: TagList
}

list TagList {
    member: String
}

/// Mixin shared by multiple structures
@mixin
structure Auditable {
    @required
    createdAt: Timestamp
    @length(min: 1, max: 64)
    actor: String
}

@range(min: -10, max: 10)
byte SmallByte

short SmallShort

@range(min: 1, max: 1000)
integer Count

long BigCount

bigInteger HugeInt

@range(min: -1.5, max: 99.75)
double Rate

float Ratio

bigDecimal ExactAmount

@length(min: 1, max: 32)
blob Payload

@pattern("^[a-z0-9-]+$")
@length(min: 2, max: 40)
string Slug

document ArbitraryDoc

enum KeywordEnum {
    IN = "in"
    WHERE = "where"
    DERIVING = "deriving"
    NONE = "none"
    YES = "yes"
    NO = "no"
}

intEnum StatusCode {
    UNKNOWN = -1
    OK = 200
    NOT_FOUND = 404
}

@uniqueItems
@length(min: 1, max: 5)
list UniqueSlugs {
    member: Slug
}

@sparse
list SparseCounts {
    member: Count
}

@sparse
@length(min: 0, max: 16)
map SparseRates {
    key: Slug
    value: Rate
}

// Self-recursive structure with optional self-references -> tests synthetic Opt_TreeNode!
structure TreeNode {
    @required
    label: Slug
    left: TreeNode
    right: TreeNode
    children: NodeList
}

@length(min: 0, max: 8)
list NodeList {
    member: TreeNode
}

// Collides with com.example.beta#Widget -> tests multi-namespace disambiguation
structure Widget with [Auditable] {
    $actor
    @required
    id: Slug
    code: StatusCode
    kind: KeywordEnum
    deriving: String
    in: Count
    where: Payload
    doc: ArbitraryDoc
    tree: TreeNode
    slugs: UniqueSlugs
    sparseCounts: SparseCounts
    rates: SparseRates
    extra: SmallByte
    shortVal: SmallShort
    longVal: BigCount
    bigIntVal: HugeInt
    floatVal: Ratio
    decVal: ExactAmount
}

union AnyValue {
    widget: Widget
    beta: com.example.beta#Widget
    code: StatusCode
}

@error("client")
@httpError(409)
@retryable(throttling: true)
structure ConflictError {
    message: String
}

@idempotent
@paginated(inputToken: "nextToken", outputToken: "nextToken", items: "items", pageSize: "limit")
operation ListWidgets {
    input := {
        nextToken: String
        @range(min: 1, max: 50)
        limit: Integer
        @idempotencyToken
        clientToken: Slug
    }
    output := {
        @required
        items: UniqueSlugs
        nextToken: String
    }
    errors: [ConflictError]
}

@readonly
operation Ping {
    output := {
        ok: Boolean
    }
}

resource WidgetResource {
    identifiers: { id: Slug }
    read: Ping
    list: ListWidgets
}

service AlphaService {
    version: "2026-01-01"
    resources: [WidgetResource]
}
"#,
    )
    .unwrap();

    fs::write(
        &model_b,
        r#"
$version: "2.0"

namespace com.example.beta

/// Same short name `Widget` in another namespace
structure Widget {
    @required
    tag: String
}
"#,
    )
    .unwrap();

    fs::write(
        &overlay,
        r#"
$version: "2.0"

namespace antt.overlay

use com.example.alpha#ListWidgets
use com.example.alpha#Widget
use com.example.alpha#costBound

/// Apply built-in antt.semantics traits and a custom structured trait
apply ListWidgets {
    @atomic
    @isolation(level: "snapshot")
    @distinctTargets
    @idempotency(durationSeconds: 300, beginsAt: "invocation")
    @ambiguousCommit
    @consistency(mode: "strong")
    @sizeLimit(maxItemBytes: 1024, maxRequestBytes: 65536)
    @costBound(maxRcu: 10, label: "bounded", tags: ["fast", "safe"])
}

// Member-level apply overlay
apply Widget$deriving @length(min: 1, max: 20)
"#,
    )
    .unwrap();

    let cfg = CompilerConfig {
        package_name: Some("alpha_svc".to_string()),
        service: None,
        chunk_size: 80,
        emit_docs: true,
        clean: false,
    };

    let report = compile_files(&[model_a, model_b], &[overlay], &out_dir, &cfg).unwrap();
    assert_eq!(report.package_name, "alpha_svc");
    assert_eq!(report.enums, 2);
    assert_eq!(report.cyclic_sccs, 1);
    assert_eq!(report.operations, 2);
    assert_eq!(report.errors, 1);
    assert_eq!(report.semantic_overlays, 1);

    let check_out = run_antt_check(&out_dir).unwrap();
    assert!(
        !check_out.contains("warning:"),
        "expected zero AnTT warnings on synthetic model, got:\n{check_out}"
    );
    assert!(
        check_out.contains("0 not"),
        "expected 0 rejected declarations, got:\n{check_out}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn service_filter_scopes_to_reachable_shapes() {
    let dir = temp_test_dir("svc_filter");
    let model = dir.join("multi.smithy");
    let out_dir = dir.join("out");

    fs::write(
        &model,
        r#"
$version: "2.0"
namespace com.multi

structure UsedInput { @required x: String }
structure UnusedOrphan { @required z: Integer }

operation DoWork { input: UsedInput }

service SmallService {
    version: "1.0"
    operations: [DoWork]
}
"#,
    )
    .unwrap();

    let analyzed =
        load_and_analyze(std::slice::from_ref(&model), &[], Some("SmallService")).unwrap();
    assert!(
        analyzed
            .model
            .shapes
            .contains_key(&ShapeId::new("com.multi", "UnusedOrphan"))
    );
    let active_agg: Vec<_> = analyzed
        .aggregate_sccs
        .iter()
        .flat_map(|s| s.members.iter())
        .collect();
    assert!(active_agg.contains(&&ShapeId::new("com.multi", "UsedInput")));
    assert!(!active_agg.contains(&&ShapeId::new("com.multi", "UnusedOrphan")));

    let cfg = CompilerConfig {
        package_name: Some("small_svc".to_string()),
        service: Some("SmallService".to_string()),
        ..Default::default()
    };
    compile_files(&[model], &[], &out_dir, &cfg).unwrap();
    let check_out = run_antt_check(&out_dir).unwrap();
    assert!(!check_out.contains("warning:"), "{check_out}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn real_aws_dynamodb_compile_and_downstream_proofs() {
    let dir = temp_test_dir("dynamodb_e2e");
    let ddb_out = dir.join("dynamodb");
    let proofs_dir = dir.join("proofs");
    fs::create_dir_all(proofs_dir.join("src")).unwrap();

    let ddb_json = manifest_path("fixtures/aws/dynamodb-2012-08-10.json");
    let ddb_overlay = manifest_path("fixtures/overlays/dynamodb-semantics.smithy");

    let cfg = CompilerConfig {
        package_name: Some("dynamodb".to_string()),
        service: None,
        chunk_size: 80,
        emit_docs: true,
        clean: true,
    };

    let report = compile_files(&[ddb_json], &[ddb_overlay], &ddb_out, &cfg).unwrap();
    assert_eq!(report.enums, 50);
    assert_eq!(report.primitives, 123);
    assert_eq!(report.aggregates, 381);
    assert_eq!(report.cyclic_sccs, 1);
    assert_eq!(report.errors, 35);
    assert_eq!(report.operations, 62);
    assert_eq!(report.services, 1);
    assert_eq!(report.semantic_overlays, 10);

    // 1. Verify the generated DynamoDB library itself passes `antt check` with 0 warnings
    let ddb_check = run_antt_check(&ddb_out).unwrap();
    assert!(
        !ddb_check.contains("warning:"),
        "unexpected warnings in generated DynamoDB library:\n{ddb_check}"
    );
    assert!(
        ddb_check.contains("0 not"),
        "expected 0 rejected declarations:\n{ddb_check}"
    );

    // 2. Write a downstream AnTT proof project mounting the generated `dynamodb` library
    //    and prove real theorems directly against AWS's generated types, constraints and overlays.
    let proofs_proj = serde_json::json!({
        "name": "ddb_acceptance",
        "mounts": {
            "std": ".antt/lib",
            "native": ".antt/lib/native",
            "text": ".antt/lib/native-text",
            "dynamodb": "../dynamodb"
        },
        "native-extensions": ["nat", "char", "string"]
    });
    fs::write(
        proofs_dir.join("antt-project.json"),
        serde_json::to_string_pretty(&proofs_proj).unwrap() + "\n",
    )
    .unwrap();

    fs::write(proofs_dir.join("src/Lib.antt"), "pub mod Acceptance\n").unwrap();

    fs::write(
        proofs_dir.join("src/Acceptance.antt"),
        r#"-- Downstream formal proofs checked directly against the smithy-antt generated DynamoDB model.
-- Exercises AWS Smithy structural constraints AND compiler-generated overlay proof obligations.
from Prim.Native.Nat use ℕ, ◌+◌, ◌-◌, ◌≤◌
from Prim.Native.String use count
from dynamodb.Constraints use
    Valid_AttributeValue, Valid_BatchWriteItemInput, Valid_TransactWriteItemsInput
from dynamodb.Operations use TransactWriteItemsInputType, TransactWriteItemsOutcome
from dynamodb.Runtime use
    IdempotencyAnchor, IsolationLevel, OperationOutcome, outcome_post_state
from dynamodb.Semantics use
    GetItem_ReadConsistent, TransactWriteItems_DistinctTargets, TransactWriteItems_FitsEnvelope,
    TransactWriteItems_WithinIdempotencyWindow, TransactWriteItems_preserves,
    TransactWriteItems_semantics
from dynamodb.Shapes use
    AttributeValue, BatchWriteItemInput, ListAttributeValue, ListAttributeValue_length,
    MapAttributeValue, TransactWriteItemsInput
from native.Int use linear, of_nat, ℤ, ◌+◌ as ◌+ℤ◌
from native.List use length
from std.Bool use false, true
from std.List use List, [], ◌∷◌
from std.Option use some
from std.Path use refl, ◌≡◌

-- 1. A DynamoDB transaction with 101 or more actions cannot satisfy AWS's Smithy constraints.
pub tx_101_actions_invalid :
    (r : TransactWriteItemsInput)
    → 101 ≤ length r.transact_items
    → ¬ Valid_TransactWriteItemsInput r
tx_101_actions_invalid r h v = absurd (omega (h, v.transact_items_valid.max_length))

-- 2. An empty DynamoDB transaction cannot satisfy AWS's Smithy constraints.
pub tx_empty_invalid :
    (r : TransactWriteItemsInput)
    → r.transact_items ≡ []
    → ¬ Valid_TransactWriteItemsInput r
tx_empty_invalid r e v = absurd (omega (rw e at v.transact_items_valid.min_length))

-- 3. A ClientRequestToken longer than 36 codepoints violates AWS's Smithy constraints.
pub token_too_long_invalid :
    (r : TransactWriteItemsInput) (tok : dynamodb.Primitives.ClientRequestToken)
    → r.client_request_token ≡ some tok
    → 37 ≤ count tok
    → ¬ Valid_TransactWriteItemsInput r
token_too_long_invalid r tok e h v =
    let tv : dynamodb.Constraints.Valid_ClientRequestToken tok =
      rw e at v.client_request_token_valid in
    absurd (omega (h, tv.max_length))

-- 4. BatchWriteItem targeting 26 tables violates AWS's 25-table limit.
pub batch_write_26_tables_invalid :
    (r : BatchWriteItemInput)
    → 26 ≤ length r.request_items
    → ¬ Valid_BatchWriteItemInput r
batch_write_26_tables_invalid r h v = absurd (omega (h, v.request_items_valid.max_length))

-- 5. Overlay semantic contract for TransactWriteItems computes directly by refl.
pub tx_is_atomic : TransactWriteItems_semantics.atomic ≡ true
unfolding TransactWriteItems_semantics
tx_is_atomic = refl

pub tx_is_serializable :
    TransactWriteItems_semantics.isolation ≡ some IsolationLevel.serializable
unfolding TransactWriteItems_semantics
tx_is_serializable = refl

pub tx_idempotency_600s :
    TransactWriteItems_semantics.idempotency
    ≡ some (record { duration_seconds = 600; begins_at = IdempotencyAnchor.completion })
unfolding TransactWriteItems_semantics
tx_idempotency_600s = refl

-- 6. Generated `@sizeLimit` envelope obligation rejects a >4 MiB request or >400 KiB item via omega.
pub tx_over_4mib_rejected :
    (item_sizes : TransactWriteItemsInputType → List ℕ)
    (req_bytes agg_bytes : TransactWriteItemsInputType → ℕ)
    (r : TransactWriteItemsInputType)
    → 4194305 ≤ req_bytes r
    → ¬ TransactWriteItems_FitsEnvelope item_sizes req_bytes agg_bytes r
tx_over_4mib_rejected item_sizes req_bytes agg_bytes r h env =
    absurd (omega (h, env.request_fits))

-- 7. Generated `@idempotency(durationSeconds: 600)` window obligation (600,000 ms).
pub tx_within_10min_ok : (t : ℤ) → TransactWriteItems_WithinIdempotencyWindow t (t +ℤ of_nat 600000)
tx_within_10min_ok t = (omega linear, omega linear)

pub tx_past_10min_expired :
    (t : ℤ) → ¬ TransactWriteItems_WithinIdempotencyWindow t (t +ℤ of_nat 600001)
tx_past_10min_expired t h = absurd (omega (linear, h.1))

-- 8. Generated `@distinctTargets` obligation rejects duplicate target keys in one transaction.
pub tx_duplicate_target_rejected :
    (k : ℕ) (r : TransactWriteItemsInputType)
    → ¬ TransactWriteItems_DistinctTargets (λ _. k ∷ k ∷ []) r
tx_duplicate_target_rejected k r h = h.0.0 refl

-- 9. Recursive AttributeValue construction, length computation, and validity proof.
pub sample_list : ListAttributeValue
sample_list =
    ListAttributeValue.list_attribute_value_cons
      (AttributeValue.attribute_value_s "hello")
      (ListAttributeValue.list_attribute_value_cons
        (AttributeValue.attribute_value_bool true)
        ListAttributeValue.list_attribute_value_nil)

pub sample_list_len : ListAttributeValue_length sample_list ≡ 2
unfolding sample_list
sample_list_len = refl

pub sample_item : AttributeValue
sample_item =
    AttributeValue.attribute_value_m
      (MapAttributeValue.map_attribute_value_cons "items"
        (AttributeValue.attribute_value_l sample_list)
        MapAttributeValue.map_attribute_value_nil)

pub sample_item_valid : Valid_AttributeValue sample_item
unfolding sample_item sample_list
sample_item_valid = (record { min_length = omega; max_length = omega }, (tt, (tt, tt)), tt)

-- 10. Oxifrost-style ledger conservation proved across all 4 TransactWriteItemsOutcome cases
--     using the compiler-generated `TransactWriteItems_preserves` combinator.
pub record LedgerState : Type 0 where
  pub balance : ℕ
  pub recorded : ℕ

abbrev pub Conserved : ℕ → LedgerState → Type 0
Conserved total s = s.balance + s.recorded ≡ total

pub debit_step_conserved :
    (total amount : ℕ) (s : LedgerState)
    → Conserved total s
    → amount ≤ s.balance
    → Conserved total (record { balance = s.balance - amount; recorded = s.recorded + amount })
debit_step_conserved total amount s h le = omega (h, le)

pub tx_ledger_conserved :
    (total : ℕ) (old : LedgerState) (o : TransactWriteItemsOutcome LedgerState)
    → Conserved total old
    → ((new : LedgerState) (out : dynamodb.Operations.TransactWriteItemsOutputType)
       → o ≡ OperationOutcome.committed new out → Conserved total new)
    → ((new : LedgerState)
       → o ≡ OperationOutcome.ambiguous_committed new → Conserved total new)
    → Conserved total (outcome_post_state old o)
tx_ledger_conserved total old o h_old hc ha =
    TransactWriteItems_preserves {Inv = Conserved total} old o h_old hc ha

-- 11. Generated `@consistency(mode: "configurable")` for GetItem distinguishes strong vs eventual reads.
pub strong_read_in_interval :
    (H : ℕ → ℕ → ℕ) (k : ℕ)
    → GetItem_ReadConsistent true H 5 10 k (H 7 k)
strong_read_in_interval H k = (7, omega, omega, refl)

pub eventual_read_may_be_stale :
    (H : ℕ → ℕ → ℕ) (k : ℕ)
    → GetItem_ReadConsistent false H 5 10 k (H 2 k)
eventual_read_may_be_stale H k = (2, omega, refl)
"#,
    )
    .unwrap();

    let proofs_check = run_antt_check_opts(&proofs_dir, false).unwrap();
    assert!(
        !proofs_check.contains("warning:"),
        "unexpected warnings in downstream DynamoDB proofs:\n{proofs_check}"
    );
    assert!(
        proofs_check.contains("0 not"),
        "downstream DynamoDB proofs failed:\n{proofs_check}"
    );

    // 3. Negative control: verify AnTT REJECTS a deliberately false claim against the generated
    //    600-second idempotency window (proving generated obligations are non-vacuous).
    let neg_dir = dir.join("negative_control");
    fs::create_dir_all(neg_dir.join("src")).unwrap();
    fs::write(
        neg_dir.join("antt-project.json"),
        serde_json::to_string_pretty(&proofs_proj).unwrap() + "\n",
    )
    .unwrap();
    fs::write(neg_dir.join("src/Lib.antt"), "pub mod FalseClaim\n").unwrap();
    fs::write(
        neg_dir.join("src/FalseClaim.antt"),
        r#"from dynamodb.Semantics use TransactWriteItems_WithinIdempotencyWindow
from native.Int use linear, of_nat, ℤ, ◌+◌ as ◌+ℤ◌

pub false_window_claim :
    (t : ℤ) → TransactWriteItems_WithinIdempotencyWindow t (t +ℤ of_nat 600001)
false_window_claim t = (omega linear, omega linear)
"#,
    )
    .unwrap();
    let neg_res = run_antt_check(&neg_dir);
    assert!(
        neg_res.is_err(),
        "negative control MUST be rejected by AnTT, but was admitted!"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unit_exact_int_surrogates_and_metadata_merge() {
    let huge_pos = ExactInt::parse("100000000000000000000000000000000000000000").unwrap();
    assert!(!huge_pos.negative);
    assert_eq!(
        antt_exact_int_literal(&huge_pos, "Int"),
        "(Int.of_nat 100000000000000000000000000000000000000000)"
    );

    let huge_neg = ExactInt::parse("-100000000000000000000000000000000000000000").unwrap();
    assert!(huge_neg.negative);
    assert_eq!(
        huge_neg.magnitude_minus_one(),
        "99999999999999999999999999999999999999999"
    );
    assert_eq!(
        antt_exact_int_literal(&huge_neg, "Int"),
        "(Int.neg_succ 99999999999999999999999999999999999999999)"
    );

    // UTF-16 surrogate pair in Smithy IDL (`\uD83D\uDE80` == 🚀) + array metadata merge
    let d1 = parse_source(
        "$version: \"2.0\"\nmetadata tags = [\"a\"]\nmetadata icon = \"\\uD83D\\uDE80\"\nnamespace com.meta\nstring X\n",
        Path::new("m1.smithy"),
    )
    .unwrap();
    let d2 = parse_source(
        "$version: \"2.0\"\nmetadata tags = [\"b\"]\nnamespace com.meta\nstring Y\n",
        Path::new("m2.smithy"),
    )
    .unwrap();
    let merged = merge::merge_documents(vec![d1, d2]).unwrap();
    assert_eq!(
        merged.metadata.get("icon"),
        Some(&Value::String("🚀".to_string()))
    );
    assert_eq!(
        merged.metadata.get("tags"),
        Some(&Value::Array(vec![
            Value::String("a".to_string()),
            Value::String("b".to_string()),
        ]))
    );
}

#[test]
fn cyclic_sparse_service_rename_big_integer_and_clean_regeneration() {
    let dir = temp_test_dir("cyclic_sparse_rename");
    let model = dir.join("advanced.smithy");
    let out_dir = dir.join("out");

    fs::write(
        &model,
        r#"
$version: "2.0"

namespace com.adv

@range(min: -100000000000000000000000000000000000000000, max: 100000000000000000000000000000000000000000)
bigInteger HugeCounter

@length(min: 1, max: 64)
string NodeKey

// Cyclic SCC with BOTH `@sparse` list and `@sparse` map referencing the cyclic node
structure GraphNode {
    @required
    key: NodeKey
    weight: HugeCounter
    neighbors: SparseNodeList
    edges: SparseNodeMap
}

@sparse
@length(min: 0, max: 16)
list SparseNodeList {
    member: GraphNode
}

@sparse
map SparseNodeMap {
    key: NodeKey
    value: GraphNode
}

operation InspectGraph {
    input := {
        @required
        root: GraphNode
    }
}

service GraphService {
    version: "1.0"
    operations: [InspectGraph]
    rename: {
        "com.adv#GraphNode": "RenamedGraphNode"
    }
}
"#,
    )
    .unwrap();

    // Plant a stale `.antt` file in `out/src/` to verify `--clean` removes it cleanly
    fs::create_dir_all(out_dir.join("src")).unwrap();
    fs::write(out_dir.join("src/StaleOrphan.antt"), "broken syntax {{{\n").unwrap();

    let cfg = CompilerConfig {
        package_name: Some("graph_svc".to_string()),
        clean: true,
        ..Default::default()
    };
    let report = compile_files(&[model], &[], &out_dir, &cfg).unwrap();
    assert_eq!(report.cyclic_sccs, 1);
    assert!(!out_dir.join("src/StaleOrphan.antt").exists());

    // Confirm `service.rename` was honored in generated Shapes.antt
    let shapes_src = fs::read_to_string(out_dir.join("src/Shapes.antt")).unwrap();
    assert!(shapes_src.contains("pub data RenamedGraphNode"));

    let check_out = run_antt_check(&out_dir).unwrap();
    assert!(!check_out.contains("warning:"), "{check_out}");
    assert!(check_out.contains("0 not"), "{check_out}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn semantic_diff_detects_breaking_constraint_and_overlay_drift() {
    let dir = temp_test_dir("diff_test");
    let v1 = dir.join("v1.smithy");
    let v2 = dir.join("v2.smithy");

    fs::write(
        &v1,
        r#"
$version: "2.0"
namespace com.ledger

@length(min: 1, max: 100)
list TxItems { member: String }

structure TxInput {
    @required
    items: TxItems
    note: String
}

@error("client")
structure ConflictErr {}

operation CommitTx {
    input: TxInput
    errors: [ConflictErr]
}

apply CommitTx {
    @atomic
    @idempotency(durationSeconds: 600, beginsAt: "completion")
}
"#,
    )
    .unwrap();

    fs::write(
        &v2,
        r#"
$version: "2.0"
namespace com.ledger

// Changed upper bound from 100 to 50
@length(min: 1, max: 50)
list TxItems { member: String }

structure TxInput {
    @required
    items: TxItems
    note: String
    // Additive optional field
    traceId: String
}

@error("client")
structure ConflictErr {}

@error("server")
structure ThrottleErr {}

operation CommitTx {
    input: TxInput
    // Added error breaks exhaustive matches on CommitTxError
    errors: [ConflictErr, ThrottleErr]
}

apply CommitTx {
    @atomic
    // Shortened idempotency window from 600s to 300s
    @idempotency(durationSeconds: 300, beginsAt: "completion")
}
"#,
    )
    .unwrap();

    let m1 = load_and_analyze(std::slice::from_ref(&v1), &[], None).unwrap();
    let m2 = load_and_analyze(std::slice::from_ref(&v2), &[], None).unwrap();

    // Identical model has zero drift
    assert!(diff_models(&m1, &m1).is_empty());

    let report = diff_models(&m1, &m2);
    assert!(report.has_breaking());
    assert!(report.additive_count >= 2); // ThrottleErr shape + traceId optional field
    assert!(
        report
            .entries
            .iter()
            .any(|e| e.category == "length_constraint_changed" && e.severity == Severity::Breaking)
    );
    assert!(
        report
            .entries
            .iter()
            .any(|e| e.category == "operation_error_added" && e.severity == Severity::Breaking)
    );
    assert!(
        report
            .entries
            .iter()
            .any(|e| e.category == "semantic_idempotency_changed"
                && e.severity == Severity::Breaking)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn aws_stress_regressions_reserved_names_member_constraints_pkg_collisions_and_service_errors() {
    let dir = temp_test_dir("aws_regressions");
    let model = dir.join("regressions.smithy");
    let out_dir = dir.join("out");

    fs::write(
        &model,
        r#"
$version: "2.0"

namespace com.regression

// Regression (s3): shape named `Type` (AnTT reserved word) used in enum + derived `_value`
enum Type {
    CANONICAL = "Canonical"
    GROUP = "Group"
}

// Regression (redshift): constructors matching package name (`redshift`), `std`, `native`, `Prim`
union ServiceIntegrationsUnion {
    Redshift: String
    Std: String
    Native: String
    Prim: String
    // Regression (bedrock-runtime): member-level `@length` directly on union member targeting prelude Blob
    @length(min: 1, max: 1024)
    Bytes: Blob
}

// Regression (bedrock-runtime): required members with direct `@range` / `@length` constraints
// plus extreme IEEE-754 scientific-notation bounds
structure GuardrailFilter {
    @required
    @range(min: 0.0, max: 1.0)
    threshold: Double

    @required
    @length(min: 1, max: 200)
    name: String

    @range(min: -1.7976931348623157e+308, max: 1.7976931348623157e+308)
    unboundedDouble: Double

    @range(min: 1e-50, max: 1e+50)
    extremeScale: Double

    kind: Type
    integration: ServiceIntegrationsUnion
}

@error("client")
structure SharedAuthError {
    message: String
}

@error("server")
structure OpSpecificError {
    message: String
}

operation InspectFilter {
    input := {
        @required
        filter: GuardrailFilter
    }
    errors: [OpSpecificError]
}

// Regression (datazone/iotfleetwise/verifiedpermissions): service-level common errors
service Redshift {
    version: "2026-01-01"
    operations: [InspectFilter]
    errors: [SharedAuthError]
}
"#,
    )
    .unwrap();

    // Verify service-level error inheritance on InspectFilter
    let analyzed = load_and_analyze(std::slice::from_ref(&model), &[], None).unwrap();
    let op = analyzed
        .operations
        .iter()
        .find(|o| o.shape_id.name == "InspectFilter")
        .unwrap();
    assert_eq!(op.errors.len(), 2);
    assert!(op.errors.iter().any(|e| e.name == "SharedAuthError"));
    assert!(op.errors.iter().any(|e| e.name == "OpSpecificError"));

    // Package name intentionally matches the union constructor `redshift`
    let cfg = CompilerConfig {
        package_name: Some("redshift".to_string()),
        ..Default::default()
    };
    compile_files(&[model], &[], &out_dir, &cfg).unwrap();

    let check_out = run_antt_check(&out_dir).unwrap();
    assert!(
        !check_out.contains("warning:"),
        "expected zero AnTT warnings on regression suite, got:\n{check_out}"
    );
    assert!(
        check_out.contains("0 not"),
        "expected 0 rejected declarations:\n{check_out}"
    );

    let _ = fs::remove_dir_all(&dir);
}
