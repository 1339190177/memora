# Concurrent embedding and Accelerate retrieval on Pero

This microbenchmark uses an external, closed Memora SQLite snapshot with
40,675 complete symbol embeddings from Pero commit
`bab5d83356144475b18861f72b718d992dbc7770`. It requires the automatic
index schema with code_ref, code_vector, code_file, code_symbol and
code_purpose. The database and weights stay on the local machine.
The 15 bilingual prompts are the first 15 generated Pero holdout questions.

On Apple Silicon, point SERVER at a trusted llama-server executable and
MODEL at a local Qwen3-Embedding-0.6B Q8_0 GGUF. Stop competing inference
jobs first. The script starts two offline loopback processes on ephemeral ports
and reads a standalone database snapshot in immutable mode.

```sh
export SERVER=/path/to/llama-server MODEL=/path/to/qwen.gguf
export VECLIB_MAXIMUM_THREADS=4
python3 eval/accelerate/bench.py /path/to/snapshot.sqlite --batch 32
python3 eval/accelerate/bench.py /path/to/snapshot.sqlite --batch 16
```

Each warm run embeds 2,048 evenly sampled symbol summaries (33,729 tokens).
A query is scheduled every 260 ms starting at 125 ms. Queries get priority
at GPU batch boundaries. In dual mode a six-thread CPU server also handles
background summaries. Both modes use the GPU for query embedding and
Accelerate SGEMV for exhaustive search of the same resident FP32 matrix.
The query path includes queueing, loopback inference, matrix scoring and
Python Top 12 selection. It excludes lexical search, graph expansion,
SQLite writes and refreshing the matrix. Inference results for the
background workload are discarded.

## Apple M4 Max, 64 GB, llama.cpp b12973

Each configuration ran twice in GPU, dual, dual, GPU order for each batch
limit. Latencies pool 30 queries per configuration. Throughput includes
foreground interruptions. Top 12 order agreed across all four runs for
every query within each batch limit. This measures stability, not relevance.

| Batch limit | Background | Summaries/s | Queue P50 ms | Matrix P50 ms | Query P50 ms | Query P95 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 32 | GPU | 477 | 43.13 | 1.18 | 57.53 | 103.28 |
| 32 | GPU + CPU | 494 | 41.46 | 0.87 | 55.98 | 83.53 |
| 16 | GPU | 436 | 24.78 | 1.20 | 40.93 | 61.64 |
| 16 | GPU + CPU | 469 | 27.13 | 0.86 | 44.34 | 76.42 |

Batch size affected queueing more than matrix scoring. The small sample
and periodic arrivals make the tail sensitive to batch timing. Validate
with real application traffic before selecting a default.
