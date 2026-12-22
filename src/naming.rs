use std::collections::{BTreeMap, BTreeSet};

use crate::ast::{ExactInt, Rational, ShapeId};

/// AnTT reserved words (`docs/primer-language.md` §4.1).
const ANTT_RESERVED: &[&str] = &[
    "data",
    "record",
    "deriving",
    "module",
    "where",
    "use",
    "mod",
    "pub",
    "package",
    "open",
    "as",
    "unfoldable",
    "abbrev",
    "axiom",
    "unfold",
    "unfolding",
    "ruleset",
    "mutual",
    "infix",
    "infixl",
    "infixr",
    "elim",
    "let",
    "in",
    "do",
    "λ",
    "Type",
    "𝕀",
    "𝔽",
    "coe",
    "fcoe",
    "tcoe",
    "hcom",
    "com",
    "from",
];

/// Converts a Smithy identifier (PascalCase, camelCase, UPPER_SNAKE) into clean snake_case.
pub fn to_snake_case(raw: &str) -> String {
    if raw.is_empty() {
        return "_empty".to_string();
    }
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' || c == '-' || c == ' ' {
            if !out.ends_with('_') && !out.is_empty() {
                out.push('_');
            }
            continue;
        }
        if c.is_ascii_uppercase() {
            let prev_is_lower_or_digit =
                i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit());
            let prev_is_upper_next_is_lower = i > 0
                && chars[i - 1].is_ascii_uppercase()
                && i + 1 < chars.len()
                && chars[i + 1].is_ascii_lowercase();
            if (prev_is_lower_or_digit || prev_is_upper_next_is_lower)
                && !out.is_empty()
                && !out.ends_with('_')
            {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    if out.is_empty() {
        "_empty".to_string()
    } else {
        out
    }
}

/// Converts a string into UpperCamelCase suitable for an AnTT type or module name.
pub fn to_upper_camel(raw: &str) -> String {
    let mut out = String::new();
    let mut cap_next = true;
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() {
            if cap_next {
                out.push(c.to_ascii_uppercase());
                cap_next = false;
            } else {
                out.push(c);
            }
        } else {
            cap_next = true;
        }
    }
    if out.is_empty() {
        "Shape".to_string()
    } else if out.chars().next().unwrap().is_ascii_digit() {
        format!("T{out}")
    } else {
        out
    }
}

/// Sanitizes and escapes an identifier so it is always a valid AnTT name token.
///
/// Remember: `deriving` cannot even be escaped in AnTT, so it is always renamed to `deriving_`.
/// Other reserved words are escaped with guillemets (`«in»`), matching AnTT's official rule.
pub fn sanitize_antt_ident(raw: &str) -> String {
    if raw.is_empty() {
        return "_empty".to_string();
    }
    let mut cleaned = String::with_capacity(raw.len());
    for c in raw.chars() {
        if c.is_whitespace()
            || matches!(
                c,
                '(' | ')' | '{' | '}' | '⦃' | '⦄' | '.' | ';' | ',' | '@' | '"' | '«' | '»' | '◌'
            )
        {
            cleaned.push('_');
        } else {
            cleaned.push(c);
        }
    }
    if cleaned == "deriving" {
        return "deriving_".to_string();
    }
    if cleaned == "_" {
        return "_u".to_string();
    }
    if cleaned.starts_with('?') || cleaned.starts_with("--") {
        cleaned = format!("n_{cleaned}");
    }
    if cleaned.chars().all(|c| c.is_ascii_digit()) {
        return format!("«{cleaned}»");
    }
    if ANTT_RESERVED.contains(&cleaned.as_str()) {
        return format!("«{cleaned}»");
    }
    cleaned
}

/// Formats a member/field name in clean snake_case and escapes reserved AnTT words.
pub fn antt_field_name(smithy_member: &str) -> String {
    sanitize_antt_ident(&to_snake_case(smithy_member))
}

/// Formats a module or package name for `antt-project.json`.
pub fn antt_package_name(raw: &str) -> String {
    let s = to_snake_case(raw);
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.chars().next().unwrap().is_ascii_digit() {
        format!("pkg_{cleaned}")
    } else if ANTT_RESERVED.contains(&cleaned.as_str()) {
        format!("{cleaned}_pkg")
    } else {
        cleaned
    }
}

/// Formats a string as a valid single-line AnTT string literal (Rust escape syntax).
pub fn antt_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if c.is_control() => {
                out.push_str(&format!("\\u{{{:x}}}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Formats a signed integer as an AnTT `native.Int.ℤ` term.
pub fn antt_int_literal(val: i128, int_mod: &str) -> String {
    if val >= 0 {
        format!("({int_mod}.of_nat {val})")
    } else {
        let k = val.unsigned_abs() - 1;
        format!("({int_mod}.neg_succ {k})")
    }
}

/// Formats an arbitrary-precision signed integer as an AnTT `native.Int.ℤ` term.
pub fn antt_exact_int_literal(val: &ExactInt, int_mod: &str) -> String {
    if !val.negative {
        format!("({int_mod}.of_nat {})", val.magnitude)
    } else {
        format!("({int_mod}.neg_succ {})", val.magnitude_minus_one())
    }
}

/// Formats an exact rational as an AnTT `native.Rat.ℚ` term.
pub fn antt_rat_literal(r: &Rational, rat_mod: &str) -> String {
    let pos = format!("({rat_mod}.◌//◌ {} {})", r.numerator, r.denominator);
    if r.negative && r.numerator != "0" {
        format!("({rat_mod}.neg {pos})")
    } else {
        pos
    }
}

/// Deterministic, collision-free mapping from Smithy `ShapeId` to AnTT type name.
#[derive(Debug, Clone)]
pub struct NameTable {
    shape_to_name: BTreeMap<ShapeId, String>,
}

impl NameTable {
    pub fn build<'a>(shape_ids: impl Iterator<Item = &'a ShapeId>) -> Self {
        Self::build_with_renames(shape_ids, &BTreeMap::new())
    }

    pub fn build_with_renames<'a>(
        shape_ids: impl Iterator<Item = &'a ShapeId>,
        renames: &BTreeMap<ShapeId, String>,
    ) -> Self {
        let all: Vec<ShapeId> = shape_ids.cloned().collect();

        // Effective short name per shape (honoring `service.rename` when present)
        let eff_short = |sid: &ShapeId| -> String {
            renames
                .get(sid)
                .cloned()
                .unwrap_or_else(|| sid.name.clone())
        };

        // Count how many shapes share each effective short name
        let mut short_counts: BTreeMap<String, usize> = BTreeMap::new();
        for sid in &all {
            *short_counts.entry(eff_short(sid)).or_insert(0) += 1;
        }

        // Names that would collide with generated module aliases or Prim types if left bare
        let reserved_type_names: BTreeSet<&str> = [
            "Type",
            "Unit",
            "IsProp",
            "IsSet",
            "Dec",
            "Discrete",
            "Id",
            "Path",
            "PathP",
            "Rt",
            "Nat",
            "Str",
            "Int",
            "Rat",
            "ListM",
            "NList",
            "OptM",
            "BoolM",
            "Logic",
            "PathM",
            "Enums",
            "Prims",
            "Shapes",
            "Constraints",
            "Errors",
            "Ops",
            "Semantics",
            "Service",
        ]
        .into_iter()
        .collect();

        let mut used: BTreeSet<String> = BTreeSet::new();
        let mut shape_to_name = BTreeMap::new();

        for sid in &all {
            let short = eff_short(sid);
            let base = if short_counts[&short] > 1 {
                let ns_prefix: String = sid
                    .namespace
                    .split('.')
                    .map(to_upper_camel)
                    .collect::<Vec<_>>()
                    .join("");
                format!("{ns_prefix}_{short}")
            } else {
                short
            };

            // Type names are combined into derived identifiers (`Valid_<T>`, `<T>_value`, `<T>_meta`),
            // so they must NEVER use guillemet escaping `«…»` (AnTT requires `«…»` to be a whole name).
            let raw_clean: String = base
                .chars()
                .map(|c| {
                    if c.is_whitespace()
                        || matches!(
                            c,
                            '(' | ')'
                                | '{'
                                | '}'
                                | '⦃'
                                | '⦄'
                                | '.'
                                | ';'
                                | ','
                                | '@'
                                | '"'
                                | '«'
                                | '»'
                                | '◌'
                        )
                    {
                        '_'
                    } else {
                        c
                    }
                })
                .collect();
            let mut candidate = if raw_clean.is_empty()
                || raw_clean == "_"
                || raw_clean.starts_with('?')
                || raw_clean.starts_with("--")
                || raw_clean.chars().all(|c| c.is_ascii_digit())
                || ANTT_RESERVED.contains(&raw_clean.as_str())
                || reserved_type_names.contains(raw_clean.as_str())
            {
                format!("S_{raw_clean}")
            } else {
                raw_clean
            };
            if used.contains(&candidate) {
                let mut n = 2usize;
                loop {
                    let alt = format!("{candidate}_{n}");
                    if !used.contains(&alt) {
                        candidate = alt;
                        break;
                    }
                    n += 1;
                }
            }
            used.insert(candidate.clone());
            shape_to_name.insert(sid.clone(), candidate);
        }

        Self { shape_to_name }
    }

    pub fn type_name(&self, id: &ShapeId) -> String {
        if let Some(name) = self.shape_to_name.get(id) {
            return name.clone();
        }
        // Fallback for smithy.api prelude shapes
        if id.namespace == "smithy.api" {
            return match id.name.as_str() {
                "Unit" => "Unit {0}".to_string(),
                "Boolean" | "PrimitiveBoolean" => "Rt.Bool".to_string(),
                "String" => "Rt.Str".to_string(),
                "Blob" => "Rt.Bytes".to_string(),
                "Byte" | "PrimitiveByte" | "Short" | "PrimitiveShort" | "Integer"
                | "PrimitiveInteger" | "Long" | "PrimitiveLong" | "BigInteger" => {
                    "Rt.Int".to_string()
                }
                "Float" | "PrimitiveFloat" | "Double" | "PrimitiveDouble" | "BigDecimal" => {
                    "Rt.Rat".to_string()
                }
                "Timestamp" => "Rt.Timestamp".to_string(),
                "Document" => "Rt.Document".to_string(),
                other => sanitize_antt_ident(other),
            };
        }
        sanitize_antt_ident(&id.name)
    }
}

/// Deduplicates field or constructor names within a single declaration scope.
/// Deduplication happens on the unescaped stem so a suffix like `_2` is never glued onto `«…»`.
pub fn dedup_member_names(raw_names: &[String]) -> Vec<String> {
    let mut used = BTreeSet::new();
    let mut out = Vec::with_capacity(raw_names.len());
    for raw in raw_names {
        let stem = to_snake_case(raw);
        let mut candidate = sanitize_antt_ident(&stem);
        let mut idx = 2usize;
        while used.contains(&candidate) {
            candidate = sanitize_antt_ident(&format!("{stem}_{idx}"));
            idx += 1;
        }
        used.insert(candidate.clone());
        out.push(candidate);
    }
    out
}

/// Formats a single-line AnTT comment from Smithy documentation (stripping HTML tags lightly for readability).
pub fn format_doc_comment(doc: &str, indent: &str, max_lines: usize) -> String {
    let plain = strip_simple_html(doc);
    let mut lines = Vec::new();
    for raw_line in plain.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if lines.len() >= max_lines {
            break;
        }
        lines.push(format!("{indent}-- {trimmed}"));
    }
    lines.join("\n")
}

fn strip_simple_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
            }
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    // Collapse whitespace runs on each line
    out.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
