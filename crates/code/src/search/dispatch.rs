//! A bounded join for verified client → tagged command → implementation
//! paths. The dispatcher is never an independent seed for all its arms.
use super::*;

#[derive(Serialize, Debug)]
pub struct Dispatch {
    pub route: String,
    pub operation: String,
    pub entry: Location,
    pub wrapper: Location,
    pub dispatcher: Location,
    pub implementation: Location,
    pub branch_line: usize,
}

// Match the actual wrapper and the call site inside this specific arm.
// Fail closed if multiple dispatchers accept the same route and tag.
const PATHS:&str="
SELECT r.caller,e.wrapper,a.dispatcher,c.target,e.route,a.operation,
       r.line,a.branch,c.line,c.resolution,c.confidence,c.forwarded,c.declared
FROM code_endpoint e
JOIN code_symbol w ON w.id=e.wrapper JOIN code_file wf ON wf.id=w.file
JOIN (
 SELECT caller,name,line,target FROM code_call WHERE receiver=''
 UNION ALL
 SELECT src,name,line,target FROM code_rel WHERE kind='ASYNC_CALLS' AND receiver=''
) j ON j.target=e.wrapper
JOIN code_request r ON r.caller=j.caller AND r.name=j.name AND r.line=j.line
JOIN code_arm a ON a.route=e.route AND a.tag=e.tag AND a.op_hash=r.op_hash
JOIN code_symbol d ON d.id=a.dispatcher JOIN code_file df ON df.id=d.file
JOIN code_call c ON c.caller=a.dispatcher AND c.line=a.site AND c.receiver=a.receiver AND c.name=a.name
WHERE wf.project=?1 AND df.project=?1 AND c.target IS NOT NULL AND c.confidence>=0.6
AND NOT EXISTS (
 SELECT 1 FROM code_arm other JOIN code_symbol s ON s.id=other.dispatcher JOIN code_file f ON f.id=s.file
 WHERE f.project=?1 AND other.route=a.route AND other.tag=a.tag AND other.op_hash=a.op_hash
 AND (other.dispatcher!=a.dispatcher OR other.branch!=a.branch))
ORDER BY r.caller,r.line,a.operation,c.line DESC,c.target";

impl CodeIndex<'_> {
    pub(super) fn dispatches(
        &self,
        task: &str,
        scores: &mut Scores,
        verified: &mut Verified,
    ) -> Result<Vec<Dispatch>> {
        let mut seeds = scores
            .iter()
            .filter(|(_, c)| c.score > 0.)
            .map(|(&id, c)| (id, c.score))
            .collect::<Vec<_>>();
        seeds.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let seeds = seeds.into_iter().take(4).collect::<HashMap<_, _>>();
        let mut query = self.db.prepare(PATHS)?;
        let mut rows = query.query([self.project])?;
        let mut lookup = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest
            FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE s.id=? AND f.project=?",
        )?;
        let mut proof = self
            .db
            .prepare("SELECT path,digest FROM code_file WHERE id=? AND project=?")?;
        let mut paths = Vec::new();
        let root = Path::new(self.project);
        'path: while let Some(row) = rows.next()? {
            let ids: [i64; 4] = [row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?];
            let [entry, _, dispatcher, implementation] = ids;
            let operation = row.get_ref(5)?.as_str()?;
            let named = task == operation
                || operation.contains('_')
                    && task
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .any(|s| s == operation);
            if !named && !seeds.contains_key(&entry) && !seeds.contains_key(&implementation) {
                continue;
            }
            let mut locations = Vec::new();
            for id in ids {
                let (loc, hash) = lookup
                    .query_row(params![id, self.project], |r| Ok((location(r)?, r.get(5)?)))?;
                if !verify(verified, root, &loc.path, hash)? {
                    continue 'path;
                }
                locations.push(loc);
            }
            for index in [11, 12] {
                if let Some(file) = row.get::<_, Option<i64>>(index)? {
                    let (path, hash): (String, String) = proof
                        .query_row(params![file, self.project], |r| Ok((r.get(0)?, r.get(1)?)))?;
                    if !verify(verified, root, &path, hash)? {
                        continue 'path;
                    }
                }
            }
            let relevance = |id| scores.get(&id).map_or(0., |c| c.score.min(3.));
            let left = relevance(entry);
            let right = relevance(implementation);
            let confidence: f32 = row.get(10)?;
            let support = left.max(right) + 0.35 * left.min(right) + if named { 1.5 } else { 0. };
            let mut path = Dispatch {
                route: row.get(4)?,
                operation: operation.into(),
                implementation: locations.pop().unwrap(),
                dispatcher: locations.pop().unwrap(),
                wrapper: locations.pop().unwrap(),
                entry: locations.pop().unwrap(),
                branch_line: row.get::<_, i64>(7)? as usize,
            };
            path.wrapper.call_line = Some(row.get::<_, i64>(6)? as usize);
            path.implementation.call_line = Some(row.get::<_, i64>(8)? as usize);
            path.implementation.resolution = Some(row.get(9)?);
            path.implementation.confidence = Some(confidence);
            paths.push((
                support * (0.8 + 0.2 * confidence),
                [entry, dispatcher, implementation],
                path,
            ));
        }
        paths.sort_by(|a, b| b.0.total_cmp(&a.0));
        // Only the best path contributes, so a broad endpoint cannot fill
        // all eight positions. Evidence is separate from ordinary calls.
        let Some((support, ids, path)) = paths.into_iter().next() else {
            return Ok(vec![]);
        };
        scores.entry(ids[2]).or_default().endpoint = true;
        for (id, factor) in ids.into_iter().zip([0.79, 0.79, 0.86]) {
            let c = scores.entry(id).or_default();
            if !c.exact {
                c.route_score = (support * factor - c.score).max(0.);
            }
        }
        Ok(vec![path])
    }
}
