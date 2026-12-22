use anyhow::{Result, ensure};

pub const MODEL: &str = super::EMBEDDING_MODEL;
pub const DIM: usize = 1024;

/// L2-normalized embedding used by memory and code retrieval.
pub struct Unit(Vec<f32>);

impl Unit {
    pub fn new(mut values: Vec<f32>) -> Result<Self> {
        let norm = values.iter().map(|x| x * x).sum::<f32>().sqrt();
        ensure!(
            values.len() == DIM && norm.is_finite() && norm > 0.0,
            "invalid embedding"
        );
        for x in &mut values {
            *x /= norm
        }
        Ok(Self(values))
    }
    pub fn bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(|x| x.to_le_bytes()).collect()
    }
    pub fn values(&self) -> &[f32] {
        &self.0
    }
    pub fn similarity(&self, blob: &[u8]) -> Option<f32> {
        if blob.len() != DIM * 4 {
            return None;
        }
        let score = self
            .0
            .iter()
            .zip(blob.as_chunks::<4>().0.iter())
            .map(|(x, v)| x * f32::from_le_bytes(*v))
            .sum::<f32>();
        score.is_finite().then(|| score.clamp(-1., 1.))
    }
}

pub fn encode(agent: &crate::Client, port: u16, texts: &[&str]) -> Result<Vec<Unit>> {
    Ok(encode_measured(agent, port, texts)?.0)
}

pub fn encode_measured(
    agent: &crate::Client,
    port: u16,
    texts: &[&str],
) -> Result<(Vec<Unit>, Option<usize>)> {
    let (rows, tokens) = crate::LlamaEmbed::new(agent.clone(), port).measured(texts)?;
    Ok((
        rows.into_iter().map(Unit::new).collect::<Result<_>>()?,
        tokens,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_cosine_rejects_malformed_vectors() {
        assert!(Unit::new(vec![0.; DIM]).is_err());
        assert!(Unit::new(vec![f32::NAN; DIM]).is_err());
        let a = Unit::new(vec![2.; DIM]).unwrap();
        let b = Unit::new(vec![-5.; DIM]).unwrap();
        assert_eq!(a.similarity(&a.bytes()), Some(1.));
        assert_eq!(a.similarity(&b.bytes()), Some(-1.));
        assert_eq!(a.similarity(&[0; 5]), None);
    }
}
