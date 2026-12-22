use std::collections::BTreeMap;
use std::path::Path;

use crate::ast::{
    ApplyStatement, Member, ParsedDocument, ResourceShape, Shape, ShapeId, ShapeKind, SimpleKind,
    TraitMap, Value,
};
use crate::error::{CompilerError, Result, Span};
use crate::idl::lexer::{Token, TokenKind};

/// Internal marker prefix for relative shape IDs resolved during model merge.
/// Format: `__rel__:<default_namespace>`.
pub const RELATIVE_NS_PREFIX: &str = "__rel__:";

pub fn parse_tokens(tokens: &[Token], path: &Path) -> Result<ParsedDocument> {
    let mut p = Parser {
        tokens,
        pos: 0,
        path,
        version: "2.0".to_string(),
        namespace: String::new(),
        uses: BTreeMap::new(),
        metadata: BTreeMap::new(),
        shapes: BTreeMap::new(),
        applies: Vec::new(),
    };
    p.parse_file()?;
    Ok(ParsedDocument {
        version: p.version,
        metadata: p.metadata,
        shapes: p.shapes,
        applies: p.applies,
    })
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    path: &'a Path,
    version: String,
    namespace: String,
    uses: BTreeMap<String, ShapeId>,
    metadata: BTreeMap<String, Value>,
    shapes: BTreeMap<ShapeId, Shape>,
    applies: Vec<ApplyStatement>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_n(&self, n: usize) -> &Token {
        &self.tokens[(self.pos + n).min(self.tokens.len() - 1)]
    }

    fn bump(&mut self) -> &Token {
        let tok = &self.tokens[self.pos.min(self.tokens.len() - 1)];
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn err(&self, span: Span, msg: impl Into<String>) -> CompilerError {
        CompilerError::IdlSyntax {
            span,
            message: msg.into(),
        }
    }

    fn expect_ident(&mut self) -> Result<String> {
        let tok = self.bump().clone();
        match tok.kind {
            TokenKind::Ident(s) => Ok(s),
            other => Err(self.err(tok.span, format!("expected identifier, found {other:?}"))),
        }
    }

    fn expect_kind(&mut self, expected: TokenKind) -> Result<()> {
        let tok = self.bump().clone();
        if tok.kind == expected {
            Ok(())
        } else {
            Err(self.err(
                tok.span,
                format!("expected {expected:?}, found {:?}", tok.kind),
            ))
        }
    }

    fn eat_ident(&mut self, kw: &str) -> bool {
        if matches!(&self.peek().kind, TokenKind::Ident(s) if s == kw) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn skip_doc_comments(&mut self) {
        while matches!(self.peek().kind, TokenKind::DocComment(_)) {
            self.bump();
        }
    }

    fn parse_file(&mut self) -> Result<()> {
        // 1. Control statements (`$version: "2.0"`)
        while self.peek().kind == TokenKind::Dollar {
            self.bump();
            let key = self.parse_node_object_key()?;
            self.expect_kind(TokenKind::Colon)?;
            let val = self.parse_value()?;
            if key == "version" {
                let ver = val.as_str().ok_or_else(|| {
                    self.err(
                        self.peek().span.clone(),
                        "$version control value must be a string",
                    )
                })?;
                if !ver.starts_with("2") && !ver.starts_with("1") {
                    return Err(CompilerError::UnsupportedVersion {
                        path: self.path.to_path_buf(),
                        version: ver.to_string(),
                    });
                }
                self.version = ver.to_string();
            }
        }

        // 2. Metadata statements (`metadata foo = value`)
        while matches!(&self.peek().kind, TokenKind::Ident(s) if s == "metadata") {
            self.bump();
            let key = self.parse_node_object_key()?;
            self.expect_kind(TokenKind::Eq)?;
            let val = self.parse_value()?;
            self.metadata.insert(key, val);
        }

        // Optional EOF (metadata-only file)
        if self.peek().kind == TokenKind::Eof {
            return Ok(());
        }

        // 3. Namespace statement (required before shapes/use/apply)
        if self.eat_ident("namespace") {
            self.namespace = self.parse_namespace()?;
        }

        // 4. Use statements
        while matches!(&self.peek().kind, TokenKind::Ident(s) if s == "use") {
            self.bump();
            let sid = self.parse_absolute_shape_id()?;
            self.uses.insert(sid.name.clone(), sid);
        }

        // 5. Shapes and apply statements
        while self.peek().kind != TokenKind::Eof {
            let doc_and_traits = self.parse_leading_traits()?;
            if self.peek().kind == TokenKind::Eof {
                break;
            }
            if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "apply") {
                // Allow leading `///` doc comments before `apply`, reject `@traits`
                let non_doc = doc_and_traits
                    .keys()
                    .any(|k| !(k.namespace == "smithy.api" && k.name == "documentation"));
                if non_doc {
                    return Err(self.err(
                        self.peek().span.clone(),
                        "traits cannot precede `apply` statement",
                    ));
                }
                self.parse_apply()?;
            } else {
                self.parse_shape(doc_and_traits)?;
            }
        }

        Ok(())
    }

    fn parse_namespace(&mut self) -> Result<String> {
        let mut ns = self.expect_ident()?;
        while self.peek().kind == TokenKind::Dot {
            self.bump();
            let seg = self.expect_ident()?;
            ns.push('.');
            ns.push_str(&seg);
        }
        Ok(ns)
    }

    fn parse_absolute_shape_id(&mut self) -> Result<ShapeId> {
        let ns = self.parse_namespace()?;
        self.expect_kind(TokenKind::Hash)?;
        let name = self.expect_ident()?;
        let member = if self.peek().kind == TokenKind::Dollar {
            self.bump();
            Some(self.expect_ident()?)
        } else {
            None
        };
        Ok(ShapeId {
            namespace: ns,
            name,
            member,
        })
    }

    /// Parses either an absolute shape ID (`a.b#Foo[$m]`) or relative shape ID (`Foo[$m]`).
    fn parse_shape_id_ref(&mut self) -> Result<ShapeId> {
        let first_span = self.peek().span.clone();
        let first = self.expect_ident()?;
        if self.peek().kind == TokenKind::Dot || self.peek().kind == TokenKind::Hash {
            let mut ns = first;
            while self.peek().kind == TokenKind::Dot {
                self.bump();
                let seg = self.expect_ident()?;
                ns.push('.');
                ns.push_str(&seg);
            }
            self.expect_kind(TokenKind::Hash)?;
            let name = self.expect_ident()?;
            let member = if self.peek().kind == TokenKind::Dollar {
                self.bump();
                Some(self.expect_ident()?)
            } else {
                None
            };
            Ok(ShapeId {
                namespace: ns,
                name,
                member,
            })
        } else {
            let member = if self.peek().kind == TokenKind::Dollar {
                self.bump();
                Some(self.expect_ident()?)
            } else {
                None
            };
            // Resolve `use` import immediately if present
            if let Some(imported) = self.uses.get(&first) {
                Ok(ShapeId {
                    namespace: imported.namespace.clone(),
                    name: imported.name.clone(),
                    member: member.or_else(|| imported.member.clone()),
                })
            } else {
                if self.namespace.is_empty() {
                    return Err(self.err(
                        first_span,
                        format!(
                            "relative shape reference `{first}` requires a `namespace` declaration"
                        ),
                    ));
                }
                Ok(ShapeId {
                    namespace: format!("{RELATIVE_NS_PREFIX}{}", self.namespace),
                    name: first,
                    member,
                })
            }
        }
    }

    fn parse_leading_traits(&mut self) -> Result<TraitMap> {
        let mut traits = BTreeMap::new();
        let mut doc_lines = Vec::new();

        loop {
            match &self.peek().kind {
                TokenKind::DocComment(line) => {
                    doc_lines.push(line.clone());
                    self.bump();
                }
                TokenKind::At => {
                    let (tid, val) = self.parse_trait()?;
                    traits.insert(tid, val);
                }
                _ => break,
            }
        }

        if !doc_lines.is_empty() {
            let doc_id = ShapeId::new("smithy.api", "documentation");
            traits
                .entry(doc_id)
                .or_insert_with(|| Value::String(doc_lines.join("\n")));
        }

        Ok(traits)
    }

    fn parse_trait(&mut self) -> Result<(ShapeId, Value)> {
        self.expect_kind(TokenKind::At)?;
        let tid = self.parse_shape_id_ref()?;
        let val = if self.peek().kind == TokenKind::LParen {
            self.bump();
            if self.peek().kind == TokenKind::RParen {
                self.bump();
                Value::unit_object()
            } else if self.is_trait_kv_body() {
                let mut map = BTreeMap::new();
                while self.peek().kind != TokenKind::RParen && self.peek().kind != TokenKind::Eof {
                    let k = self.parse_node_object_key()?;
                    self.expect_kind(TokenKind::Colon)?;
                    let v = self.parse_value()?;
                    map.insert(k, v);
                }
                self.expect_kind(TokenKind::RParen)?;
                Value::Object(map)
            } else {
                let v = self.parse_value()?;
                self.expect_kind(TokenKind::RParen)?;
                v
            }
        } else {
            Value::unit_object()
        };
        Ok((tid, val))
    }

    fn is_trait_kv_body(&self) -> bool {
        matches!(
            (&self.peek().kind, &self.peek_n(1).kind),
            (TokenKind::Ident(_) | TokenKind::String(_), TokenKind::Colon)
        )
    }

    fn parse_apply(&mut self) -> Result<()> {
        self.expect_ident()?; // "apply"
        let target = self.parse_shape_id_ref()?;
        let mut traits = BTreeMap::new();
        if self.peek().kind == TokenKind::LBrace {
            self.bump();
            while self.peek().kind != TokenKind::RBrace && self.peek().kind != TokenKind::Eof {
                let t = self.parse_leading_traits()?;
                if t.is_empty() {
                    return Err(self.err(
                        self.peek().span.clone(),
                        "expected trait inside `apply { ... }` block",
                    ));
                }
                traits.extend(t);
            }
            self.expect_kind(TokenKind::RBrace)?;
        } else {
            let (tid, val) = self.parse_trait()?;
            traits.insert(tid, val);
        }
        self.applies.push(ApplyStatement { target, traits });
        Ok(())
    }

    fn parse_mixins(&mut self) -> Result<Vec<ShapeId>> {
        if !self.eat_ident("with") {
            return Ok(Vec::new());
        }
        self.expect_kind(TokenKind::LBracket)?;
        let mut mixins = Vec::new();
        while self.peek().kind != TokenKind::RBracket && self.peek().kind != TokenKind::Eof {
            mixins.push(self.parse_shape_id_ref()?);
        }
        self.expect_kind(TokenKind::RBracket)?;
        Ok(mixins)
    }

    fn parse_shape(&mut self, mut traits: TraitMap) -> Result<()> {
        let kw_span = self.peek().span.clone();
        let kw = self.expect_ident()?;
        let name = self.expect_ident()?;
        if self.namespace.is_empty() {
            return Err(self.err(
                kw_span,
                format!("shape `{name}` declared without a `namespace` statement"),
            ));
        }
        let id = ShapeId::new(self.namespace.clone(), name.clone());

        let kind = match kw.as_str() {
            "blob" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::Blob)
            }
            "boolean" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::Boolean)
            }
            "string" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::String)
            }
            "byte" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::Byte)
            }
            "short" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::Short)
            }
            "integer" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::Integer)
            }
            "long" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::Long)
            }
            "float" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::Float)
            }
            "double" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::Double)
            }
            "bigInteger" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::BigInteger)
            }
            "bigDecimal" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::BigDecimal)
            }
            "timestamp" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::Timestamp)
            }
            "document" => {
                let _ = self.parse_mixins()?;
                ShapeKind::Simple(SimpleKind::Document)
            }
            "list" | "set" => {
                let _ = self.parse_mixins()?;
                let members = self.parse_struct_members()?;
                let member = members
                    .into_iter()
                    .find(|(k, _)| k == "member")
                    .map(|(_, m)| m)
                    .ok_or_else(|| {
                        self.err(kw_span.clone(), format!("{kw} `{name}` missing `member`"))
                    })?;
                if kw == "set" {
                    traits
                        .entry(ShapeId::new("smithy.api", "uniqueItems"))
                        .or_insert_with(Value::unit_object);
                    ShapeKind::Set { member }
                } else {
                    ShapeKind::List { member }
                }
            }
            "map" => {
                let _ = self.parse_mixins()?;
                let members = self.parse_struct_members()?;
                let mut key = None;
                let mut value = None;
                for (k, m) in members {
                    if k == "key" {
                        key = Some(m);
                    } else if k == "value" {
                        value = Some(m);
                    }
                }
                let key = key.ok_or_else(|| {
                    self.err(kw_span.clone(), format!("map `{name}` missing `key`"))
                })?;
                let value = value.ok_or_else(|| {
                    self.err(kw_span.clone(), format!("map `{name}` missing `value`"))
                })?;
                ShapeKind::Map { key, value }
            }
            "structure" => {
                let mixins = self.parse_mixins()?;
                let members = self.parse_struct_members()?;
                ShapeKind::Structure { members, mixins }
            }
            "union" => {
                let mixins = self.parse_mixins()?;
                let members = self.parse_struct_members()?;
                ShapeKind::Union { members, mixins }
            }
            "enum" => {
                let mixins = self.parse_mixins()?;
                let members = self.parse_enum_members(false)?;
                ShapeKind::Enum { members, mixins }
            }
            "intEnum" => {
                let mixins = self.parse_mixins()?;
                let members = self.parse_enum_members(true)?;
                ShapeKind::IntEnum { members, mixins }
            }
            "operation" => {
                let mixins = self.parse_mixins()?;
                self.parse_operation_body(&name, mixins)?
            }
            "service" => {
                let mixins = self.parse_mixins()?;
                self.parse_service_body(mixins)?
            }
            "resource" => {
                let mixins = self.parse_mixins()?;
                self.parse_resource_body(mixins)?
            }
            other => {
                return Err(self.err(kw_span, format!("unknown shape keyword `{other}`")));
            }
        };

        self.shapes.insert(id.clone(), Shape { id, kind, traits });
        Ok(())
    }

    fn parse_struct_members(&mut self) -> Result<Vec<(String, Member)>> {
        self.expect_kind(TokenKind::LBrace)?;
        let mut members = Vec::new();
        while self.peek().kind != TokenKind::RBrace && self.peek().kind != TokenKind::Eof {
            let mut mtraits = self.parse_leading_traits()?;
            if self.peek().kind == TokenKind::RBrace {
                break;
            }
            // Smithy 2.0 elided member syntax: `$memberName`
            if self.peek().kind == TokenKind::Dollar {
                self.bump();
                let mname = self.expect_ident()?;
                if self.peek().kind == TokenKind::Eq {
                    self.bump();
                    let default_val = self.parse_value()?;
                    mtraits.insert(ShapeId::new("smithy.api", "default"), default_val);
                }
                // Target resolved during mixin flattening in merge.rs
                members.push((
                    mname,
                    Member {
                        target: ShapeId::new("__elided__", "Member"),
                        traits: mtraits,
                    },
                ));
                continue;
            }

            let mname = self.expect_ident()?;
            self.expect_kind(TokenKind::Colon)?;
            let target = self.parse_shape_id_ref()?;
            // Optional Smithy 2.0 `= <default>` shorthand
            if self.peek().kind == TokenKind::Eq {
                self.bump();
                let default_val = self.parse_value()?;
                mtraits.insert(ShapeId::new("smithy.api", "default"), default_val);
            }
            members.push((
                mname,
                Member {
                    target,
                    traits: mtraits,
                },
            ));
        }
        self.expect_kind(TokenKind::RBrace)?;
        Ok(members)
    }

    fn parse_enum_members(&mut self, is_int: bool) -> Result<Vec<(String, Member)>> {
        self.expect_kind(TokenKind::LBrace)?;
        let mut members = Vec::new();
        while self.peek().kind != TokenKind::RBrace && self.peek().kind != TokenKind::Eof {
            let mut mtraits = self.parse_leading_traits()?;
            if self.peek().kind == TokenKind::RBrace {
                break;
            }
            let mname = self.expect_ident()?;
            if self.peek().kind == TokenKind::Eq {
                self.bump();
                let val = self.parse_value()?;
                mtraits.insert(ShapeId::new("smithy.api", "enumValue"), val);
            } else if !is_int {
                mtraits
                    .entry(ShapeId::new("smithy.api", "enumValue"))
                    .or_insert_with(|| Value::String(mname.clone()));
            }
            members.push((
                mname,
                Member {
                    target: ShapeId::new("smithy.api", "Unit"),
                    traits: mtraits,
                },
            ));
        }
        self.expect_kind(TokenKind::RBrace)?;
        Ok(members)
    }

    fn parse_operation_body(&mut self, op_name: &str, mixins: Vec<ShapeId>) -> Result<ShapeKind> {
        self.expect_kind(TokenKind::LBrace)?;
        let mut input = None;
        let mut output = None;
        let mut errors = Vec::new();

        while self.peek().kind != TokenKind::RBrace && self.peek().kind != TokenKind::Eof {
            self.skip_doc_comments();
            if self.peek().kind == TokenKind::RBrace {
                break;
            }
            let prop_span = self.peek().span.clone();
            let prop = self.expect_ident()?;
            match prop.as_str() {
                "input" => {
                    if self.peek().kind == TokenKind::ColonEq {
                        self.bump();
                        let synth_id =
                            ShapeId::new(self.namespace.clone(), format!("{op_name}Input"));
                        let mut synth_traits = self.parse_leading_traits()?;
                        synth_traits
                            .entry(ShapeId::new("smithy.api", "input"))
                            .or_insert_with(Value::unit_object);
                        let synth_mixins = self.parse_mixins()?;
                        let synth_members = self.parse_struct_members()?;
                        self.shapes.insert(
                            synth_id.clone(),
                            Shape {
                                id: synth_id.clone(),
                                kind: ShapeKind::Structure {
                                    members: synth_members,
                                    mixins: synth_mixins,
                                },
                                traits: synth_traits,
                            },
                        );
                        input = Some(synth_id);
                    } else {
                        self.expect_kind(TokenKind::Colon)?;
                        input = Some(self.parse_shape_id_ref()?);
                    }
                }
                "output" => {
                    if self.peek().kind == TokenKind::ColonEq {
                        self.bump();
                        let synth_id =
                            ShapeId::new(self.namespace.clone(), format!("{op_name}Output"));
                        let mut synth_traits = self.parse_leading_traits()?;
                        synth_traits
                            .entry(ShapeId::new("smithy.api", "output"))
                            .or_insert_with(Value::unit_object);
                        let synth_mixins = self.parse_mixins()?;
                        let synth_members = self.parse_struct_members()?;
                        self.shapes.insert(
                            synth_id.clone(),
                            Shape {
                                id: synth_id.clone(),
                                kind: ShapeKind::Structure {
                                    members: synth_members,
                                    mixins: synth_mixins,
                                },
                                traits: synth_traits,
                            },
                        );
                        output = Some(synth_id);
                    } else {
                        self.expect_kind(TokenKind::Colon)?;
                        output = Some(self.parse_shape_id_ref()?);
                    }
                }
                "errors" => {
                    self.expect_kind(TokenKind::Colon)?;
                    errors = self.parse_shape_id_list()?;
                }
                other => {
                    return Err(
                        self.err(prop_span, format!("unknown operation property `{other}`"))
                    );
                }
            }
        }
        self.expect_kind(TokenKind::RBrace)?;
        Ok(ShapeKind::Operation {
            input,
            output,
            errors,
            mixins,
        })
    }

    fn parse_service_body(&mut self, mixins: Vec<ShapeId>) -> Result<ShapeKind> {
        self.expect_kind(TokenKind::LBrace)?;
        let mut version = None;
        let mut operations = Vec::new();
        let mut resources = Vec::new();
        let mut errors = Vec::new();
        let mut rename = BTreeMap::new();

        while self.peek().kind != TokenKind::RBrace && self.peek().kind != TokenKind::Eof {
            self.skip_doc_comments();
            if self.peek().kind == TokenKind::RBrace {
                break;
            }
            let prop_span = self.peek().span.clone();
            let prop = self.expect_ident()?;
            self.expect_kind(TokenKind::Colon)?;
            match prop.as_str() {
                "version" => {
                    let val = self.parse_value()?;
                    version = val.as_str().map(|s| s.to_string());
                }
                "operations" => operations = self.parse_shape_id_list()?,
                "resources" => resources = self.parse_shape_id_list()?,
                "errors" => errors = self.parse_shape_id_list()?,
                "rename" => {
                    self.expect_kind(TokenKind::LBrace)?;
                    while self.peek().kind != TokenKind::RBrace
                        && self.peek().kind != TokenKind::Eof
                    {
                        let k = self.parse_node_object_key()?;
                        self.expect_kind(TokenKind::Colon)?;
                        let v = self.parse_value()?;
                        if let Some(new_name) = v.as_str() {
                            rename.insert(ShapeId::parse_absolute(&k)?, new_name.to_string());
                        }
                    }
                    self.expect_kind(TokenKind::RBrace)?;
                }
                other => {
                    return Err(self.err(prop_span, format!("unknown service property `{other}`")));
                }
            }
        }
        self.expect_kind(TokenKind::RBrace)?;
        Ok(ShapeKind::Service {
            version,
            operations,
            resources,
            errors,
            rename,
            mixins,
        })
    }

    fn parse_resource_body(&mut self, mixins: Vec<ShapeId>) -> Result<ShapeKind> {
        self.expect_kind(TokenKind::LBrace)?;
        let mut identifiers = BTreeMap::new();
        let mut properties = BTreeMap::new();
        let mut put = None;
        let mut create = None;
        let mut read = None;
        let mut update = None;
        let mut delete = None;
        let mut list = None;
        let mut operations = Vec::new();
        let mut collection_operations = Vec::new();
        let mut resources = Vec::new();

        while self.peek().kind != TokenKind::RBrace && self.peek().kind != TokenKind::Eof {
            self.skip_doc_comments();
            if self.peek().kind == TokenKind::RBrace {
                break;
            }
            let prop_span = self.peek().span.clone();
            let prop = self.expect_ident()?;
            self.expect_kind(TokenKind::Colon)?;
            match prop.as_str() {
                "identifiers" => identifiers = self.parse_shape_id_map()?,
                "properties" => properties = self.parse_shape_id_map()?,
                "put" => put = Some(self.parse_shape_id_ref()?),
                "create" => create = Some(self.parse_shape_id_ref()?),
                "read" => read = Some(self.parse_shape_id_ref()?),
                "update" => update = Some(self.parse_shape_id_ref()?),
                "delete" => delete = Some(self.parse_shape_id_ref()?),
                "list" => list = Some(self.parse_shape_id_ref()?),
                "operations" => operations = self.parse_shape_id_list()?,
                "collectionOperations" => collection_operations = self.parse_shape_id_list()?,
                "resources" => resources = self.parse_shape_id_list()?,
                other => {
                    return Err(self.err(prop_span, format!("unknown resource property `{other}`")));
                }
            }
        }
        self.expect_kind(TokenKind::RBrace)?;
        Ok(ShapeKind::Resource(Box::new(ResourceShape {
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
        })))
    }

    fn parse_shape_id_list(&mut self) -> Result<Vec<ShapeId>> {
        self.expect_kind(TokenKind::LBracket)?;
        let mut out = Vec::new();
        while self.peek().kind != TokenKind::RBracket && self.peek().kind != TokenKind::Eof {
            out.push(self.parse_shape_id_ref()?);
        }
        self.expect_kind(TokenKind::RBracket)?;
        Ok(out)
    }

    fn parse_shape_id_map(&mut self) -> Result<BTreeMap<String, ShapeId>> {
        self.expect_kind(TokenKind::LBrace)?;
        let mut out = BTreeMap::new();
        while self.peek().kind != TokenKind::RBrace && self.peek().kind != TokenKind::Eof {
            let k = self.parse_node_object_key()?;
            self.expect_kind(TokenKind::Colon)?;
            let v = self.parse_shape_id_ref()?;
            out.insert(k, v);
        }
        self.expect_kind(TokenKind::RBrace)?;
        Ok(out)
    }

    fn parse_node_object_key(&mut self) -> Result<String> {
        let tok = self.bump().clone();
        match tok.kind {
            TokenKind::Ident(s) | TokenKind::String(s) => Ok(s),
            other => Err(self.err(tok.span, format!("expected object key, found {other:?}"))),
        }
    }

    fn parse_value(&mut self) -> Result<Value> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::String(s) => {
                self.bump();
                Ok(Value::String(s))
            }
            TokenKind::Number(n) => {
                self.bump();
                Ok(Value::Number(n))
            }
            TokenKind::Ident(ref s) if s == "true" => {
                self.bump();
                Ok(Value::Bool(true))
            }
            TokenKind::Ident(ref s) if s == "false" => {
                self.bump();
                Ok(Value::Bool(false))
            }
            TokenKind::Ident(ref s) if s == "null" => {
                self.bump();
                Ok(Value::Null)
            }
            TokenKind::Ident(_) => {
                // Unquoted shape ID or enum-like string value in node position
                let sid = self.parse_shape_id_ref()?;
                if let Some(ns) = sid.namespace.strip_prefix(RELATIVE_NS_PREFIX) {
                    let _ = ns;
                    Ok(Value::String(sid.name))
                } else {
                    Ok(Value::String(sid.as_canonical()))
                }
            }
            TokenKind::LBracket => {
                self.bump();
                let mut arr = Vec::new();
                while self.peek().kind != TokenKind::RBracket && self.peek().kind != TokenKind::Eof
                {
                    arr.push(self.parse_value()?);
                }
                self.expect_kind(TokenKind::RBracket)?;
                Ok(Value::Array(arr))
            }
            TokenKind::LBrace => {
                self.bump();
                let mut map = BTreeMap::new();
                while self.peek().kind != TokenKind::RBrace && self.peek().kind != TokenKind::Eof {
                    let k = self.parse_node_object_key()?;
                    self.expect_kind(TokenKind::Colon)?;
                    let v = self.parse_value()?;
                    map.insert(k, v);
                }
                self.expect_kind(TokenKind::RBrace)?;
                Ok(Value::Object(map))
            }
            other => Err(self.err(tok.span, format!("expected value, found {other:?}"))),
        }
    }
}
