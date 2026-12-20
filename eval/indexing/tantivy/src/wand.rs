use crate::{Document, aligned::Stats, tokenize::Porter};
use anyhow::{Context, Result, ensure};
use memora_code::LexicalBench;
use std::path::Path;
use tantivy::tokenizer::{PreTokenizedString, Token};
use tantivy::{
    Index, IndexWriter, Searcher, SegmentReader, TantivyDocument,
    collector::TopDocs,
    doc,
    query::{BooleanQuery, BoostQuery, PhraseQuery, Query, TermQuery},
    schema::{FAST, Field, IndexRecordOption, Schema, Term, TextFieldIndexing, TextOptions},
    tokenizer::{Language, LowerCaser, RemoveLongFilter, SimpleTokenizer, Stemmer, TextAnalyzer},
};

const FIELDS: [&str; 3] = ["symbol", "path", "body"];

fn analyzer() -> TextAnalyzer {
    TextAnalyzer::builder(SimpleTokenizer::default())
        .filter(RemoveLongFilter::limit(tantivy::tokenizer::MAX_TOKEN_LEN))
        .filter(LowerCaser)
        .filter(Stemmer::new(Language::English))
        .build()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Layout {
    Native,
    Stored,
    Length,
    Porter,
}

fn tokens(
    porter: Option<&Porter>,
    text: &str,
    query: bool,
    analyzer: &TextAnalyzer,
) -> Result<Vec<Token>> {
    if let Some(p) = porter {
        return p.tokens(text, query);
    }
    let mut out = Vec::new();
    analyzer
        .clone()
        .token_stream(text)
        .process(&mut |t| out.push(t.clone()));
    Ok(out)
}

pub fn build(dir: &Path, rows: &[Document], layout: Layout) -> Result<()> {
    std::fs::create_dir(dir)?;
    let mut schema = Schema::builder();
    let id = schema.add_u64_field("rowid", FAST);
    let length = matches!(layout, Layout::Length | Layout::Porter)
        .then(|| schema.add_u64_field("length", FAST));
    let porter = (layout == Layout::Porter).then(Porter::new).transpose()?;
    let analyzer = analyzer();
    let indexing = TextFieldIndexing::default()
        .set_tokenizer("code")
        .set_index_option(IndexRecordOption::WithFreqsAndPositions);
    let opts = TextOptions::default().set_indexing_options(indexing);
    let opts = if layout == Layout::Stored {
        opts.set_stored()
    } else {
        opts
    };
    let fields = FIELDS.map(|name| schema.add_text_field(name, opts.clone()));
    let index = Index::create_in_dir(dir, schema.build())?;
    index.tokenizers().register("code", analyzer.clone());
    let mut writer: IndexWriter<TantivyDocument> = index.writer_with_num_threads(1, 128 << 20)?;
    for row in rows {
        let mut doc = doc!(id => u64::try_from(row.id)?);
        let mut size = 0;
        for (field, value) in fields.iter().zip(&row.text) {
            if length.is_some() {
                let tokens = tokens(porter.as_ref(), value, false, &analyzer)?;
                size += tokens.len() as u64;
                doc.add_pre_tokenized_text(
                    *field,
                    PreTokenizedString {
                        text: value.clone(),
                        tokens,
                    },
                );
            } else {
                doc.add_text(*field, value);
            }
        }
        if let Some(field) = length {
            doc.add_u64(field, size);
        }
        writer.add_document(doc)?;
    }
    writer.commit()?;
    let segments = index.searchable_segment_ids()?;
    if segments.len() > 1 {
        writer.merge(&segments).wait()?;
    }
    writer.garbage_collect_files().wait()?;
    writer.wait_merging_threads()?;
    Ok(())
}

pub struct Corpus {
    searcher: Searcher,
    fields: [Field; 3],
    analyzer: TextAnalyzer,
    porter: Option<Porter>,
    stats: Option<Stats>,
}

impl Corpus {
    pub fn open(path: &Path, layout: Layout) -> Result<Self> {
        let index = Index::open_in_dir(path)?;
        let schema = index.schema();
        let searcher = index.reader()?.searcher();
        ensure!(
            searcher.segment_readers().len() == 1,
            "expected one frozen segment"
        );
        let fields = [
            schema.get_field("symbol")?,
            schema.get_field("path")?,
            schema.get_field("body")?,
        ];
        let stats = matches!(layout, Layout::Length | Layout::Porter)
            .then(|| Stats::load(searcher.segment_reader(0), &fields))
            .transpose()?;
        Ok(Self {
            searcher,
            fields,
            analyzer: analyzer(),
            stats,
            porter: (layout == Layout::Porter).then(Porter::new).transpose()?,
        })
    }

    fn parse(&self, quoted: &str) -> Result<Vec<Token>> {
        let text = quoted
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .context("expected quoted tokens")?;
        ensure!(!text.contains('"'), "unexpected expression");
        tokens(self.porter.as_ref(), text, true, &self.analyzer)
    }

    fn clause(&self, field: Field, quoted: &str) -> Result<Box<dyn Query>> {
        let mut tokens = self
            .parse(quoted)?
            .iter()
            .map(|t| Term::from_field_text(field, &t.text))
            .collect::<Vec<_>>();
        match tokens.len() {
            0 => Ok(Box::new(tantivy::query::EmptyQuery)),
            1 => Ok(Box::new(TermQuery::new(
                tokens.remove(0),
                IndexRecordOption::WithFreqs,
            ))),
            _ => Ok(Box::new(PhraseQuery::new(tokens))),
        }
    }

    // Only consume the two forms generated by search::query and recall::anchors.
    // Keep the main disjunction flat so Tantivy sees a union of TermScorers.
    fn query(&self, expression: &str) -> Result<BooleanQuery> {
        let mut clauses: Vec<Box<dyn Query>> = vec![];
        if let Some(body) = expression
            .strip_prefix("body : (")
            .and_then(|q| q.strip_suffix(')'))
        {
            for part in body.split(" OR ") {
                if let Some(group) = part.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
                    let required = group
                        .split(" AND ")
                        .map(|s| self.clause(self.fields[2], s))
                        .collect::<Result<Vec<_>>>()?;
                    clauses.push(Box::new(BooleanQuery::intersection(required)));
                } else {
                    clauses.push(self.clause(self.fields[2], part)?);
                }
            }
        } else {
            for token in expression.split(" OR ") {
                for (field, boost) in self.fields.into_iter().zip([8., 3., 1.]) {
                    clauses.push(Box::new(BoostQuery::new(self.clause(field, token)?, boost)));
                }
            }
        }
        Ok(BooleanQuery::union(clauses))
    }

    pub fn stats(&self) -> Result<&Stats> {
        self.stats.as_ref().context("requires exact lengths")
    }

    // A body filter changes document frequency. Multi-token terms require
    // positions. Neither may reuse an unrestricted single-token bound.
    pub fn terms(&self, expression: &str) -> Result<Option<Vec<String>>> {
        if expression.starts_with("body : (") {
            return Ok(None);
        }
        let mut terms = Vec::new();
        for part in expression.split(" OR ") {
            let mut tokens = self.parse(part)?;
            if tokens.len() != 1 {
                return Ok(None);
            }
            terms.push(tokens.pop().unwrap().text);
        }
        Ok(Some(terms))
    }

    pub fn scores(&self, expression: &str, k: usize) -> Result<Vec<(i64, f64)>> {
        let body = expression
            .strip_prefix("body : (")
            .and_then(|q| q.strip_suffix(')'));
        let groups = body
            .unwrap_or(expression)
            .split(" OR ")
            .map(|part| {
                if let Some(group) = part.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
                    ensure!(body.is_some(), "unexpected AND outside body");
                    group
                        .split(" AND ")
                        .map(|s| self.parse(s))
                        .collect::<Result<Vec<_>>>()
                } else {
                    Ok(vec![self.parse(part)?])
                }
            })
            .collect::<Result<Vec<_>>>()?;
        self.stats()?.rank(&self.fields, body.is_some(), &groups, k)
    }

    pub fn search(&self, expression: &str, k: usize, mode: Mode) -> Result<Vec<i64>> {
        if mode == Mode::Aligned {
            return Ok(self
                .scores(expression, k)?
                .into_iter()
                .map(|(id, _)| id)
                .collect());
        }
        let q = self.query(expression)?;
        let top = TopDocs::with_limit(k);
        let hits = if mode == Mode::Wand {
            self.searcher.search(&q, &top.order_by_score())?
        } else {
            // Identity score collector visits all matches instead of forwarding
            // a competitive threshold to Weight::for_each_pruning.
            self.searcher.search(
                &q,
                &top.tweak_score(|_: &SegmentReader| |_: u32, score: f32| score),
            )?
        };
        let ids = self.searcher.segment_reader(0).fast_fields().u64("rowid")?;
        hits.into_iter()
            .map(|(_, addr)| {
                let id = ids.first(addr.doc_id).context("missing stored row ID")?;
                Ok(i64::try_from(id)?)
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Wand,
    Exhaustive,
    Aligned,
}

pub struct Engine {
    pub defs: Corpus,
    pub passages: Corpus,
    pub mode: Mode,
}

impl LexicalBench for Engine {
    fn rank(&self, passages: bool, expression: &str, limit: usize) -> Result<Vec<i64>> {
        let index = if passages { &self.passages } else { &self.defs };
        index.search(expression, limit, self.mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_ids_and_honors_body_scoped_anchors() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("terms");
        let rows = [
            Document {
                id: 13,
                text: ["orange".into(), "src".into(), "red blue".into()],
            },
            Document {
                id: 101,
                text: ["green".into(), "lib".into(), "red orange blue".into()],
            },
        ];
        build(&dir, &rows, Layout::Native)?;
        let corpus = Corpus::open(&dir, Layout::Native)?;
        for prune in [Mode::Wand, Mode::Exhaustive] {
            assert_eq!(corpus.search(r#""orange" OR "src""#, 2, prune)?, [13, 101]);
            assert_eq!(corpus.search(r#"body : ("red blue")"#, 2, prune)?, [13]);
            assert_eq!(
                corpus.search(r#"body : (("red" AND "orange") OR "green")"#, 2, prune)?,
                [101]
            );
            assert!(corpus.search("unquoted", 1, prune).is_err());
        }
        Ok(())
    }
}
