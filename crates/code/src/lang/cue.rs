//! Syntactic CUE declarations. Keep only fields whose names and owners are
//! explicit in the source, without evaluating constraints or comprehensions.
use crate::parse::{ExtractMode, Extracted, Symbol};
use rscue_parser::{
    AstArena, BinaryOp, CueParser, Decl, DeclItemId, EmbeddingKind, Expr, ExprId, FieldLabel,
    FieldLabelKind, Parser, ParserConfig, PostfixOp,
    rscue_core::{FileId, IdxRange, VecDiagnosticSink},
};

const MAX_NEST_DEPTH: usize = 128;

pub(crate) fn extract(source: &str, mode: ExtractMode) -> Extracted {
    let mut arena = AstArena::with_source_hint(source.len());
    let mut parser = CueParser::with_config(ParserConfig {
        parse_comments: false,
        max_nest_depth: MAX_NEST_DEPTH,
        ..ParserConfig::default()
    });
    let file = parser.parse_file(
        FileId::new(0),
        source,
        &mut arena,
        &mut VecDiagnosticSink::new(),
    );
    let mut fields = Fields {
        arena: &arena,
        source,
        line_starts: std::iter::once(0)
            .chain(source.match_indices('\n').map(|(offset, _)| offset + 1))
            .collect(),
        mode,
        symbols: Vec::new(),
    };
    fields.declarations(file.decls, "");
    Extracted {
        symbols: fields.symbols,
        ..Extracted::default()
    }
}

struct Fields<'a> {
    arena: &'a AstArena,
    source: &'a str,
    line_starts: Vec<usize>,
    mode: ExtractMode,
    symbols: Vec<Symbol>,
}

impl Fields<'_> {
    fn declarations(&mut self, declarations: IdxRange<DeclItemId>, owner: &str) {
        for id in self.arena.decl_list(declarations) {
            match self.arena.decl(*id) {
                Decl::Field(id) => {
                    let field = self.arena.field(*id);
                    let labels = self.arena.field_labels(field.labels);
                    let mut qualified = owner.to_owned();
                    for (index, label) in labels.iter().take(MAX_NEST_DEPTH).enumerate() {
                        let Some(name) = name(self.arena, label) else {
                            // A computed label prevents naming its descendants.
                            break;
                        };
                        if !qualified.is_empty() {
                            qualified.push_str("::");
                        }
                        qualified.push_str(&name);
                        self.push_field(name, &qualified, label, field.span.end as usize);
                        if index + 1 == labels.len() {
                            self.structs(field.value, &qualified);
                        }
                    }
                }
                Decl::Embedding(embedding) => {
                    if let EmbeddingKind::Expr(expr) = embedding.kind {
                        self.structs(expr, owner);
                    }
                }
                _ => {}
            }
        }
    }

    fn structs(&mut self, expr: ExprId, owner: &str) {
        // Pratt parsing can produce long left-associative unifications
        // without increasing the parser's nesting counter.
        let mut pending = vec![expr];
        while let Some(expr) = pending.pop() {
            match self.arena.expr(expr) {
                Expr::Struct(value) => self.declarations(value.decls, owner),
                Expr::Binary {
                    op: BinaryOp::And,
                    lhs,
                    rhs,
                    ..
                } => pending.extend([*rhs, *lhs]),
                Expr::Paren { inner, .. }
                | Expr::Alias { value: inner, .. }
                | Expr::Postfix {
                    op: PostfixOp::Ellipsis,
                    expr: inner,
                    ..
                } => pending.push(*inner),
                _ => {}
            }
        }
    }

    fn line(&self, offset: usize) -> usize {
        self.line_starts.partition_point(|&start| start <= offset)
    }

    fn push_field(&mut self, name: String, qualified: &str, label: &FieldLabel, end: usize) {
        let label_start = label.span.start as usize;
        let label_end = label.span.end as usize;
        let Some(signature) = self.source.get(label_start..label_end) else {
            return;
        };
        let Some(value) = self.source.get(label_end..end) else {
            return;
        };
        let body = &self.source[label_start..end];
        let start = self.line(label_start);
        let end = self.line(end.saturating_sub(1).max(label_start));
        let chunks = if self.mode.chunks() {
            let body = body
                .lines()
                .enumerate()
                .map(|(offset, part)| {
                    let line = start - 1 + offset;
                    let line_end = self
                        .line_starts
                        .get(line + 1)
                        .copied()
                        .unwrap_or(self.source.len());
                    if memora_storage::sensitive(&self.source[self.line_starts[line]..line_end]) {
                        "[redacted]"
                    } else {
                        part
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            crate::chunk::resource(&body, start)
        } else {
            Vec::new()
        };
        self.symbols.push(Symbol {
            name,
            qualified: qualified.to_owned(),
            kind: "field".into(),
            start,
            end,
            chunks,
            signature: signature.split_whitespace().collect::<Vec<_>>().join(" "),
            body_hash: blake3::hash(value.as_bytes()).to_hex().to_string(),
            legacy_body_hash: blake3::hash(value.as_bytes()).to_hex().to_string().into(),
            ..Symbol::default()
        });
    }
}

fn name(arena: &AstArena, label: &FieldLabel) -> Option<String> {
    match label.kind {
        FieldLabelKind::Ident(ident) => {
            let name = arena.str(ident.name);
            (!name.is_empty()).then(|| name.to_owned())
        }
        FieldLabelKind::String(literal) => {
            let name = arena.str(literal.value);
            // A quoted definition-like label is distinct from a definition
            // or hidden field. Quoting also protects the qualification syntax.
            if !name.is_empty()
                && !name.starts_with('_')
                && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                Some(name.to_owned())
            } else {
                serde_json::to_string(name).ok()
            }
        }
        _ => None,
    }
}
