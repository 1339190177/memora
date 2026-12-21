//! Directed node-link snapshots. Both formats preserve parallel edges. Stream
//! each record so export does not materialize a second graph on large projects.
use super::{Algorithm, Graph};
use anyhow::Result;
use memora_code::Provenance;
use serde::{Serialize, Serializer, ser::SerializeStruct};
use serde_json::json;
use std::io::Write;

struct Records<F>(usize, F);
impl<T: Serialize, F: Fn(usize) -> T> Serialize for Records<F> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq((0..self.0).map(&self.1))
    }
}

impl Graph {
    /// Workflow groups are metadata and never imply pairwise facts.
    pub fn export(&self, writer: &mut dyn Write) -> Result<()> {
        let mut json = serde_json::Serializer::new(writer);
        let mut doc = json.serialize_struct("Snapshot", 6)?;
        doc.serialize_field("schema_version", "memora.evidence-graph/v1")?;
        doc.serialize_field("directed", &true)?;
        doc.serialize_field("multigraph", &true)?;
        doc.serialize_field("nodes", &self.nodes)?;
        doc.serialize_field("links", &Records(self.edges.len(), |i| self.link(i)))?;
        doc.serialize_field("hyperedges", &self.hyperedges)?;
        doc.end()?;
        Ok(())
    }

    /// Graphify v8 node-link interchange. Keep original IDs, directions and
    /// numeric scores. The consumer expects lowercase relations, categorical
    /// confidence and per-node community IDs.
    pub fn export_graphify(&self, writer: &mut dyn Write) -> Result<()> {
        let membership = if self.nodes.is_empty() {
            Vec::new()
        } else {
            self.partition(Algorithm::Leiden, 1.0, 0.0, |_, _, _| {})?
                .communities
        };
        let mut json = serde_json::Serializer::new(writer);
        let mut doc = json.serialize_struct("Graphify", 6)?;
        doc.serialize_field("directed", &true)?;
        doc.serialize_field("multigraph", &true)?;
        doc.serialize_field(
            "nodes",
            &Records(self.nodes.len(), |i: usize| {
                let node = &self.nodes[i];
                let file_type = match node.kind.as_str() {
                    "code_symbol" | "file" => "code",
                    "decision" => "rationale",
                    "document" | "section" | "rule" | "workflow" | "step" => "document",
                    _ => "concept",
                };
                let mut value = json!(node);
                value["file_type"] = json!(file_type);
                value["source_location"] = json!(format!("L{}", node.line));
                value["community"] = json!(membership[i]);
                value
            }),
        )?;
        doc.serialize_field(
            "links",
            &Records(self.edges.len(), |i: usize| {
                let link = self.link(i);
                let evidence = &link.evidence;
                let mut value = json!(&link);
                value["key"] = json!(i);
                value["relation"] = json!(evidence.relation.to_ascii_lowercase());
                value["source_location"] = json!(format!("L{}", evidence.line));
                value["confidence_score"] = json!(evidence.confidence);
                value["confidence"] = json!(match evidence.provenance {
                    Provenance::Extracted if evidence.confidence == 1. => "EXTRACTED",
                    Provenance::Ambiguous => "AMBIGUOUS",
                    _ => "INFERRED",
                });
                value
            }),
        )?;
        let groups: Vec<_> = self
            .hyperedges
            .iter()
            .map(|group| {
                json!({
                    "id":group.members[0],"label":group.label,"nodes":group.members,
                    "source_file":group.source_file,"source_location":format!("L{}",group.line),
                    "relation":"workflow","confidence":"EXTRACTED","confidence_score":1.0
                })
            })
            .collect();
        // Graphify reads the top-level slot, NetworkX retains the nested one.
        doc.serialize_field("hyperedges", &groups)?;
        doc.serialize_field("graph", &json!({"hyperedges":groups}))?;
        doc.end()?;
        Ok(())
    }
}
