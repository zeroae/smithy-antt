# `smithy-antt`

A pure-Rust compiler from **AWS Smithy** models (JSON AST v2.0/v1.0 and `.smithy` IDL v2.0, plus mathematical trait overlays) into machine-checked, zero-axiom **[AnTT](https://www.npmjs.com/package/@zeroae/antt)** formal libraries — with **zero JVM dependency**.

Validated against **31 official AWS service models** from `aws/api-models-aws` (34,306 Smithy shapes → 83,518+ admitted AnTT declarations, 46 cyclic SCCs, 0 errors, 0 holes, 0 axioms, 0 warnings).

## What `smithy-antt` compiles

| Smithy construct | Generated AnTT representation |
|---|---|
| `enum`, `intEnum` | `pub data` ADT + `unfoldable pub <Name>_value` wire-encoding function |
| Simple shapes (`string`, `boolean`, `byte`, `short`, `integer`, `long`, `bigInteger`, `float`, `double`, `bigDecimal`, `blob`, `timestamp`, `document`) | `abbrev pub` aliases over native `String`, `Bool`, `ℤ`, `ℚ`, `Bytes`, `Timestamp`, `Document` + `@default` constants (arbitrary-precision `ExactInt` & `Rational`) |
| `structure` (acyclic) | `pub record` with mandatory fields for `@required` members and `Option` for optional members |
| `union` (acyclic) | `pub data` tagged sum type |
| `list`, `set`, `map` (acyclic) | `abbrev pub` over `List` / `Rt.Map` (respecting `@sparse`) |
| Cyclic / mutually recursive SCCs (e.g. DynamoDB's `AttributeValue` ↔ `ListAttributeValue` ↔ `MapAttributeValue`, Connect's 28 cyclic SCCs, recursive structs with optional/`@sparse` fields) | Strictly positive `mutual` block of `pub data` types (eliminating AnTT `NestedRecursion`), plus `_length`, `_to_list`/`_of_list`, `_to_map`/`_of_map`, synthetic `Opt_*` wrappers, and field projections |
| `@length`, `@range`, `@pattern`, `@uniqueItems`, fixed-width int bounds, blob octet bounds | `Valid_<Shape>` records and `abbrev mutual` validity predicates ready for `omega` / `grind` |
| `@error`, `@httpError`, `@retryable`, service-level `errors` | Per-error `ErrorMeta` records, service-wide `ServiceError`, and inherited per-operation errors |
| `operation`, `@paginated`, `@idempotencyToken`, `@readonly`, `@idempotent` | Per-operation `<Op>InputType`, `<Op>OutputType`, `<Op>Error`, `<Op>Result`, `<Op>Outcome` (including `ambiguous_uncommitted` and `ambiguous_committed`), token projections, pagination and operation metadata |
| `service` & `resource` (including `service.rename`) | `<Service>Request` and `<Service>Response` dispatch sum types |
| Mathematical overlay traits (`@atomic`, `@isolation`, `@distinctTargets`, `@idempotency`, `@ambiguousCommit`, `@consistency`, `@sizeLimit`, `@linearizable`, plus arbitrary custom `@trait`s) | `Rt.SemanticContract` metadata **plus** executable, operation-bound proof obligations in `src/Semantics.antt`: `<Op>_Transition`, `<Op>_preserves`, `<Op>_DistinctTargets`, `<Op>_WithinIdempotencyWindow`, `<Op>_IdempotentReplay`, `<Op>_FitsEnvelope`, `<Op>_LinearizableExec`, `<Op>_ReadConsistent` |

## Installation

```bash
# Rust / Cargo (crates.io)
cargo install smithy-antt

# Or via npm (prebuilt Linux/macOS binaries)
npx @zeroae/smithy-antt --help
```

## CLI Usage

### Compile a Smithy model + overlay into an AnTT project

```bash
cargo run --release -- compile fixtures/aws/dynamodb-2012-08-10.json \
  --overlay fixtures/overlays/dynamodb-semantics.smithy \
  --name dynamodb \
  --out ./out/dynamodb \
  --clean \
  --check
```

Options:

- `--out <DIR>` — output directory for `antt-project.json` and `src/*.antt`
- `--overlay <PATH>` (repeatable) — additional `.smithy` or `.json` files applied on top (`apply Target[$member] @trait(...)`)
- `--name <PKG>` — AnTT library name (inferred from service/namespace if omitted)
- `--service <SHAPE_ID_OR_NAME>` — restrict compilation to one service's reachable closure
- `--chunk-size <N>` — aggregate SCCs per chunked `Shapes`/`Constraints` submodule (default `80`)
- `--no-docs` — omit `--` documentation comments
- `--clean` — remove stale `.antt` files in `<out>/src` before emitting
- `--check` — run `antt check` (falling back to `npx -y @zeroae/antt check`) after emitting
- `--no-cache` — pass `--no-cache` to `antt check`
- `--json` — print the compilation report as JSON

### Inspect a merged model

```bash
cargo run --release -- inspect fixtures/aws/dynamodb-2012-08-10.json \
  --overlay fixtures/overlays/dynamodb-semantics.smithy \
  --json
```

### Detect upstream formal-specification drift (`diff`)

```bash
cargo run --release -- diff \
  --old pinned/dynamodb.json \
  --new upstream/dynamodb.json \
  --overlay fixtures/overlays/dynamodb-semantics.smithy \
  --fail-on-breaking
```

Reports added/removed shapes, type/requiredness changes, `@length`/`@range`/`@pattern`/`@uniqueItems` shifts, added/removed operation errors, and overlay contract changes (`--fail-on-breaking`, `--fail-on-any`, `--json`).

### Check an existing AnTT project

```bash
cargo run --release -- check ./out/dynamodb --no-cache
```

## Generated AnTT Layout

```text
<out>/
├── antt-project.json
└── src/
    ├── Lib.antt
    ├── Runtime.antt
    ├── Enums.antt
    ├── Primitives.antt
    ├── Shapes.antt          # re-exports Shapes/Part01..NN when chunked
    ├── Constraints.antt     # re-exports Constraints/Prims + Part01..NN when chunked
    ├── Errors.antt
    ├── Operations.antt
    ├── Semantics.antt
    └── Service.antt
```

## Writing Proofs Against Generated Models

Mount the compiled library in a downstream `antt-project.json` and prove invariants directly against AWS's generated constraints and overlay proof obligations:

```antt
-- 101-action DynamoDB transaction violates AWS's Smithy @length(max: 100) constraint:
pub tx_101_actions_invalid :
    (r : TransactWriteItemsInput)
    → 101 ≤ length r.transact_items
    → ¬ Valid_TransactWriteItemsInput r
tx_101_actions_invalid r h v = absurd (omega (h, v.transact_items_valid.max_length))

-- >4 MiB transaction request violates the @sizeLimit overlay envelope:
pub tx_over_4mib_rejected :
    (item_sizes : TransactWriteItemsInputType → List ℕ)
    (req_bytes agg_bytes : TransactWriteItemsInputType → ℕ)
    (r : TransactWriteItemsInputType)
    → 4194305 ≤ req_bytes r
    → ¬ TransactWriteItems_FitsEnvelope item_sizes req_bytes agg_bytes r
tx_over_4mib_rejected item_sizes req_bytes agg_bytes r h env =
    absurd (omega (h, env.request_fits))

-- 600-second idempotency window expires at +600,001 ms:
pub tx_past_10min_expired :
    (t : ℤ) → ¬ TransactWriteItems_WithinIdempotencyWindow t (t +ℤ of_nat 600001)
tx_past_10min_expired t h = absurd (omega (linear, h.1))

-- Ledger conservation across all 4 outcomes (including ambiguous network failures):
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
```

## Testing

```bash
cargo clippy --all-targets -- -D warnings
cargo test
```
