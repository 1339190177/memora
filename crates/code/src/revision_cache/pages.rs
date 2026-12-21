//! Large committed trees use independently compressed pages. The parent row
//! binds the ordered page checksums and is published in the same
//! transaction. Source projections continue to use the single-frame codec.
use super::*;
use anyhow::ensure;

pub(super) const MAGIC: &[u8] = b"pages-v1\0";
const MAX_PAGES: usize = 256;
const MAX_COMPRESSED: usize = 4 * MAX_STORED_BYTES;
const MAX_PAGE_JSON: usize = 16 * 1024 * 1024;
const MAX_LOGICAL: usize = 3 * MAX_EXPANDED_BYTES;
const ROWS: usize = 16384;

#[derive(Serialize, Deserialize)]
struct Manifest {
    symbols: usize,
    relations: usize,
    calls: usize,
    sums: Vec<[u8; 32]>,
}

pub(super) fn encode(facts: &TreeFacts) -> Result<(Vec<u8>, Vec<Vec<u8>>)> {
    let mut manifest = Manifest {
        symbols: facts.symbols.len(),
        relations: facts.relations.len(),
        calls: facts.unresolved_calls.len(),
        sums: Vec::new(),
    };
    let mut pages = Vec::new();
    let mut disk = MAX_COMPRESSED;
    let mut expanded = MAX_EXPANDED_BYTES;
    let mut logical = RelationBudget(MAX_LOGICAL);
    // Reuse compression scratch. Retain only the actual compressed bytes,
    // not zstd's worst-case output capacity for each page.
    let mut compressor = zstd::bulk::Compressor::new(1)?;
    let mut json = BoundedJson::<MAX_PAGE_JSON>(Vec::new());
    let mut bytes = Vec::<u8>::new();
    let mut push = |packed: PackedFacts<'_>| -> Result<()> {
        ensure!(pages.len() < MAX_PAGES, "too many graph pages");
        json.0.clear();
        serde_json::to_writer(&mut json, &packed)?;
        expanded = expanded
            .checked_sub(json.0.len())
            .context("graph expansion limit")?;
        bytes.clear();
        bytes.reserve(zstd::zstd_safe::compress_bound(json.0.len()));
        compressor.compress_to_buffer(&json.0, &mut bytes)?;
        ensure!(bytes.len() <= MAX_STORED_BYTES, "graph page too large");
        disk = disk.checked_sub(bytes.len()).context("graph disk limit")?;
        manifest.sums.push(address(&[&bytes]));
        pages.push(bytes.clone());
        Ok(())
    };
    // Keep the metadata only on page zero. Borrow the data slices so the
    // encoder never clones the public graph or a page of owned relations.
    let empty = TreeFacts::default();
    push(PackedFacts::pack_parts(facts, &[], &[], &[], &mut logical)?)?;
    for symbols in facts.symbols.chunks(4096) {
        push(PackedFacts::pack_parts(
            &empty,
            symbols,
            &[],
            &[],
            &mut logical,
        )?)?;
    }
    for relations in facts.relations.chunks(ROWS) {
        push(PackedFacts::pack_parts(
            &empty,
            &[],
            relations,
            &[],
            &mut logical,
        )?)?;
    }
    for calls in facts.unresolved_calls.chunks(ROWS) {
        push(PackedFacts::pack_parts(
            &empty,
            &[],
            &[],
            calls,
            &mut logical,
        )?)?;
    }
    let mut header = MAGIC.to_vec();
    serde_json::to_writer(&mut header, &manifest)?;
    Ok((header, pages))
}

pub(super) fn read(db: &Connection, key: &[u8; 32], header: &[u8]) -> Result<TreeFacts> {
    ensure!(header.len() <= 64 * 1024, "graph manifest limit");
    let m: Manifest = serde_json::from_slice(header)?;
    ensure!(
        m.sums.len() <= MAX_PAGES && !m.sums.is_empty(),
        "invalid graph page count"
    );
    let mut stmt = db.prepare(
        "SELECT part,payload FROM code_revision_graph_page
        WHERE key=? AND length(payload)<=? ORDER BY part",
    )?;
    let mut rows = stmt.query(params![key, MAX_STORED_BYTES as i64])?;
    let mut facts = TreeFacts::default();
    let mut logical = RelationBudget(MAX_LOGICAL);
    let mut disk = MAX_COMPRESSED;
    let mut expanded = MAX_EXPANDED_BYTES;
    for (i, sum) in m.sums.iter().enumerate() {
        let row = rows.next()?.context("missing graph page")?;
        let bytes = row.get_ref(1)?.as_blob()?;
        ensure!(
            row.get::<_, i64>(0)? == i as i64 && address(&[bytes]) == *sum,
            "invalid graph page"
        );
        disk = disk.checked_sub(bytes.len()).context("graph disk limit")?;
        let size = zstd::zstd_safe::get_frame_content_size(bytes)
            .ok()
            .flatten()
            .context("unknown graph page size")?;
        ensure!(
            size <= MAX_PAGE_JSON.min(expanded) as u64,
            "graph expansion limit"
        );
        let json = zstd::bulk::decompress(bytes, size as usize)?;
        expanded -= json.len();
        let packed: PackedFacts<'_> = serde_json::from_slice(&json)?;
        let page = packed.unpack_with_budget(&mut logical)?;
        if i == 0 {
            facts = page;
        } else {
            facts.symbols.extend(page.symbols);
            facts.relations.extend(page.relations);
            facts.unresolved_calls.extend(page.unresolved_calls);
        }
    }
    ensure!(
        rows.next()?.is_none()
            && facts.symbols.len() == m.symbols
            && facts.relations.len() == m.relations
            && facts.unresolved_calls.len() == m.calls,
        "incomplete graph"
    );
    Ok(facts)
}
