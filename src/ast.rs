use std::collections::BTreeMap;
use std::fmt;

use crate::error::{CompilerError, Result};

/// A canonical Smithy Shape ID: `namespace#Name` or `namespace#Name$member`.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShapeId {
    pub namespace: String,
    pub name: String,
    pub member: Option<String>,
}

impl ShapeId {
    pub fn new(namespace: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            name: name.into(),
            member: None,
        }
    }

    pub fn with_member(
        namespace: impl Into<String>,
        name: impl Into<String>,
        member: impl Into<String>,
    ) -> Self {
        Self {
            namespace: namespace.into(),
            name: name.into(),
            member: Some(member.into()),
        }
    }

    pub fn parse_absolute(raw: &str) -> Result<Self> {
        let Some((ns, rest)) = raw.split_once('#') else {
            return Err(CompilerError::InvalidShapeId {
                id: raw.to_string(),
                reason: "expected `namespace#Name`".to_string(),
            });
        };
        if ns.is_empty() || rest.is_empty() {
            return Err(CompilerError::InvalidShapeId {
                id: raw.to_string(),
                reason: "empty namespace or shape name".to_string(),
            });
        }
        if let Some((name, member)) = rest.split_once('$') {
            if name.is_empty() || member.is_empty() {
                return Err(CompilerError::InvalidShapeId {
                    id: raw.to_string(),
                    reason: "empty shape name or member name".to_string(),
                });
            }
            Ok(Self::with_member(ns, name, member))
        } else {
            Ok(Self::new(ns, rest))
        }
    }

    /// Returns the shape ID without any `$member` suffix.
    pub fn without_member(&self) -> Self {
        Self {
            namespace: self.namespace.clone(),
            name: self.name.clone(),
            member: None,
        }
    }

    pub fn is_smithy_prelude(&self) -> bool {
        self.namespace == "smithy.api"
    }

    pub fn as_canonical(&self) -> String {
        match &self.member {
            Some(m) => format!("{}#{}${}", self.namespace, self.name, m),
            None => format!("{}#{}", self.namespace, self.name),
        }
    }
}

impl fmt::Display for ShapeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_canonical())
    }
}

/// Arbitrary JSON / Smithy node value used in metadata and traits.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// Exact numeric representation preserved as decimal string (handles arbitrarily large ints & decimals).
    Number(String),
    String(String),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}

impl Value {
    pub fn unit_object() -> Self {
        Value::Object(BTreeMap::new())
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_number_str(&self) -> Option<&str> {
        match self {
            Value::Number(n) => Some(n.as_str()),
            _ => None,
        }
    }

    pub fn as_i128(&self) -> Option<i128> {
        match self {
            Value::Number(s) => parse_exact_int(s),
            _ => None,
        }
    }

    pub fn as_exact_int(&self) -> Option<ExactInt> {
        match self {
            Value::Number(s) => ExactInt::parse(s),
            _ => None,
        }
    }

    pub fn as_u128(&self) -> Option<u128> {
        self.as_i128().and_then(|v| u128::try_from(v).ok())
    }

    pub fn as_object(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Value::Object(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_object()?.get(key)
    }
}

/// Arbitrary-precision signed exact integer (e.g. for `bigInteger` bounds and `@default`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExactInt {
    pub negative: bool,
    /// Canonical non-empty unsigned decimal digits (`"0"` has `negative == false`).
    pub magnitude: String,
}

impl ExactInt {
    /// Parses an exact integer from a decimal string, including `.0` and nonnegative scientific notation.
    pub fn parse(raw: &str) -> Option<Self> {
        let r = Rational::parse_decimal(raw).ok()?;
        if r.denominator != "1" {
            return None;
        }
        Some(Self {
            negative: r.negative && r.numerator != "0",
            magnitude: r.numerator,
        })
    }

    /// Computes `magnitude - 1` for a strictly positive decimal digit string (used for `Int.neg_succ`).
    pub fn magnitude_minus_one(&self) -> String {
        let mut digits: Vec<u8> = self.magnitude.bytes().map(|b| b - b'0').collect();
        let mut i = digits.len();
        while i > 0 {
            i -= 1;
            if digits[i] > 0 {
                digits[i] -= 1;
                break;
            } else {
                digits[i] = 9;
            }
        }
        let s: String = digits.into_iter().map(|d| (d + b'0') as char).collect();
        let trimmed = s.trim_start_matches('0');
        if trimmed.is_empty() {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

/// Parses an exact integer from a decimal string, accepting trailing `.0` forms as in JSON.
pub fn parse_exact_int(raw: &str) -> Option<i128> {
    let s = raw.trim();
    if let Ok(v) = s.parse::<i128>() {
        return Some(v);
    }
    // Accept e.g. "100.0" or "1e6"
    if let Some((int_part, frac_part)) = s.split_once('.')
        && !frac_part.is_empty()
        && frac_part.chars().all(|c| c == '0')
    {
        return int_part.parse::<i128>().ok();
    }
    None
}

/// Exact rational representation for decimal / float literals (arbitrary precision).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rational {
    pub negative: bool,
    pub numerator: String,
    pub denominator: String,
}

impl Rational {
    /// Parses a decimal number string (e.g. `"-12.5"`, `"0.001"`, `"1e-3"`, `"1.7976931348623157e+308"`)
    /// into an exact rational, reducing via GCD when components fit in `u128` and falling back
    /// to exact arbitrary-precision decimal strings otherwise (matching AnTT's `num-bigint` `ℕ`).
    pub fn parse_decimal(raw: &str) -> Result<Self> {
        let s = raw.trim();
        if s.is_empty() {
            return Err(CompilerError::InvalidNumber {
                value: raw.to_string(),
                reason: "empty number".to_string(),
            });
        }
        let (negative, rest) = if let Some(r) = s.strip_prefix('-') {
            (true, r)
        } else if let Some(r) = s.strip_prefix('+') {
            (false, r)
        } else {
            (false, s)
        };

        let (mantissa, exp): (&str, i64) = match rest.find(['e', 'E']) {
            Some(idx) => {
                let m = &rest[..idx];
                let e_str = &rest[idx + 1..];
                let e = e_str
                    .parse::<i64>()
                    .map_err(|_| CompilerError::InvalidNumber {
                        value: raw.to_string(),
                        reason: "invalid exponent".to_string(),
                    })?;
                (m, e)
            }
            None => (rest, 0),
        };

        let (int_digits, frac_digits) = match mantissa.split_once('.') {
            Some((a, b)) => (a, b),
            None => (mantissa, ""),
        };

        let combined = format!("{int_digits}{frac_digits}");
        if combined.is_empty() || !combined.chars().all(|c| c.is_ascii_digit()) {
            return Err(CompilerError::InvalidNumber {
                value: raw.to_string(),
                reason: "non-digit characters in mantissa".to_string(),
            });
        }

        let trimmed = combined.trim_start_matches('0');
        if trimmed.is_empty() {
            return Ok(Self {
                negative: false,
                numerator: "0".to_string(),
                denominator: "1".to_string(),
            });
        }

        let mut scale = exp - (frac_digits.len() as i64);
        // Strip trailing zeros from mantissa by folding them into `scale`
        let mut digits = trimmed.to_string();
        while digits.ends_with('0') {
            digits.pop();
            scale += 1;
        }

        let (num_str, den_str) = if scale >= 0 {
            let mut n = digits;
            n.extend(std::iter::repeat_n('0', scale as usize));
            (n, "1".to_string())
        } else {
            let mut d = String::from("1");
            d.extend(std::iter::repeat_n('0', (-scale) as usize));
            (digits, d)
        };

        // Reduce via GCD when both fit comfortably in u128
        if let (Ok(n), Ok(d)) = (num_str.parse::<u128>(), den_str.parse::<u128>()) {
            let g = gcd_u128(n, d);
            return Ok(Self {
                negative,
                numerator: (n / g).to_string(),
                denominator: (d / g).to_string(),
            });
        }

        Ok(Self {
            negative,
            numerator: num_str,
            denominator: den_str,
        })
    }
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

pub type TraitMap = BTreeMap<ShapeId, Value>;

/// A shape member (structure field, union variant, list element, map key/value, enum member).
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub target: ShapeId,
    pub traits: TraitMap,
}

impl Member {
    pub fn new(target: ShapeId) -> Self {
        Self {
            target,
            traits: BTreeMap::new(),
        }
    }

    pub fn has_trait(&self, id: &str) -> bool {
        ShapeId::parse_absolute(id)
            .map(|sid| self.traits.contains_key(&sid))
            .unwrap_or(false)
    }

    pub fn get_trait(&self, id: &str) -> Option<&Value> {
        let sid = ShapeId::parse_absolute(id).ok()?;
        self.traits.get(&sid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimpleKind {
    Blob,
    Boolean,
    String,
    Byte,
    Short,
    Integer,
    Long,
    Float,
    Double,
    BigInteger,
    BigDecimal,
    Timestamp,
    Document,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceShape {
    pub identifiers: BTreeMap<String, ShapeId>,
    pub properties: BTreeMap<String, ShapeId>,
    pub put: Option<ShapeId>,
    pub create: Option<ShapeId>,
    pub read: Option<ShapeId>,
    pub update: Option<ShapeId>,
    pub delete: Option<ShapeId>,
    pub list: Option<ShapeId>,
    pub operations: Vec<ShapeId>,
    pub collection_operations: Vec<ShapeId>,
    pub resources: Vec<ShapeId>,
    pub mixins: Vec<ShapeId>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ShapeKind {
    Simple(SimpleKind),
    List {
        member: Member,
    },
    Set {
        member: Member,
    },
    Map {
        key: Member,
        value: Member,
    },
    Structure {
        /// Ordered list of members (preserves Smithy declaration order when available).
        members: Vec<(String, Member)>,
        mixins: Vec<ShapeId>,
    },
    Union {
        members: Vec<(String, Member)>,
        mixins: Vec<ShapeId>,
    },
    Enum {
        members: Vec<(String, Member)>,
        mixins: Vec<ShapeId>,
    },
    IntEnum {
        members: Vec<(String, Member)>,
        mixins: Vec<ShapeId>,
    },
    Operation {
        input: Option<ShapeId>,
        output: Option<ShapeId>,
        errors: Vec<ShapeId>,
        mixins: Vec<ShapeId>,
    },
    Service {
        version: Option<String>,
        operations: Vec<ShapeId>,
        resources: Vec<ShapeId>,
        errors: Vec<ShapeId>,
        rename: BTreeMap<ShapeId, String>,
        mixins: Vec<ShapeId>,
    },
    Resource(Box<ResourceShape>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub id: ShapeId,
    pub kind: ShapeKind,
    pub traits: TraitMap,
}

impl Shape {
    pub fn has_trait(&self, id: &str) -> bool {
        ShapeId::parse_absolute(id)
            .map(|sid| self.traits.contains_key(&sid))
            .unwrap_or(false)
    }

    pub fn get_trait(&self, id: &str) -> Option<&Value> {
        let sid = ShapeId::parse_absolute(id).ok()?;
        self.traits.get(&sid)
    }

    pub fn is_mixin(&self) -> bool {
        self.has_trait("smithy.api#mixin")
    }

    pub fn is_trait_def(&self) -> bool {
        self.has_trait("smithy.api#trait")
    }
}

/// An unmerged `apply Target @trait(...)` statement (from JSON AST or `.smithy` IDL).
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyStatement {
    pub target: ShapeId,
    pub traits: TraitMap,
}

/// A parsed single Smithy document before merging.
#[derive(Debug, Clone, Default)]
pub struct ParsedDocument {
    pub version: String,
    pub metadata: BTreeMap<String, Value>,
    pub shapes: BTreeMap<ShapeId, Shape>,
    pub applies: Vec<ApplyStatement>,
}

/// A fully merged and resolved Smithy semantic model.
#[derive(Debug, Clone, Default)]
pub struct Model {
    pub metadata: BTreeMap<String, Value>,
    pub shapes: BTreeMap<ShapeId, Shape>,
}

impl Model {
    pub fn get(&self, id: &ShapeId) -> Option<&Shape> {
        self.shapes.get(id)
    }

    pub fn services(&self) -> Vec<&Shape> {
        self.shapes
            .values()
            .filter(|s| matches!(s.kind, ShapeKind::Service { .. }))
            .collect()
    }
}
