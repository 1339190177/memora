// Keep the reduction in C like bundled FTS5 so the target compiler can
// choose the same fused operations for vector batches and scalar tails.
double memora_bm25(int count, const double *idf, const double *freq, double norm) {
    const double k1 = 1.2;
    double score = 0;
    for (int i = 0; i < count; ++i) {
        score += idf[i] * ((freq[i] * (k1 + 1.0)) / (freq[i] + k1 * norm));
    }
    return -score;
}
