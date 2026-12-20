# Diagnosing the 34 incomplete reports from #120

The 64 original reports reproduced exactly in a fresh baseline generation. For each miss I compared replayed raw MCP results with the model-visible tool messages, the raw generation, the report and the pinned source. Classify by the first material gap. This is a manual diagnosis of each trace. Missing evidence can reflect a bad query or an unused graph tool as well as index coverage. These counts do not measure search engine recall in isolation.

| Primary gap | llama.cpp | Ollama | Total |
|---|---|---|---|
| Retrieval or tool choice | 3, 9, 17, 18, 23, 24, 29, 30 | 3, 7, 22, 27, 28 | 13 |
| Client selection or rendering | 1, 4, 12 | 1, 4, 9, 12, 23 | 8 |
| Behavior wrong or incomplete despite evidence | 5, 10, 14, 16 | 5, 6, 13, 24 | 8 |
| Model emitted tool JSON instead of prose | 13, 20 | — | 2 |
| Generation failed | 11, 26, 31 | — | 3 |

## What went missing

- **1** Both models saw buildURL and its fragment logic. The implicit question gave the renderer no literal identifier. Neither explanation correctly covers the serialization condition either.
- **3** Both found part of the date factory helper. The snippet starts late and lacks the blank-pattern and default-style branches. A caller alone cannot resolve the behavior.
- **4 and 12** Both raw searches contained the relevant code. The visible messages lost `Collections.reverse(factories)` and `this.serializeNulls = true`, respectively. Both questions also lack a literal target for the renderer.
- **5** Both models equated the two input lengths. The assertion relates the first result length to the second input length. Filtering also dropped useful selection prose on Ollama.
- **6** Ollama showed guards in code but omitted the wrong-length failure from its explanation. Code alone cannot pass.
- **7 and 27** Ollama never obtained the complete second hop. On 7 the compact supplement also lost the direct edge.
- **9** llama.cpp used a bundle and missed the rejection guard. Ollama retrieved `!isCancel(reason)` but lost it in projection, despite recovering all three call lines.
- **10, 14 and 16** llama.cpp reproduced a malformed regex, inverted the full-retain case and invented a trailing slash, respectively.
- **13 and 20** llama.cpp had the relevant rows and finished with a pseudo-call. Ollama 13 failed to explain the resulting selection.
- **17, 18, 23, 24, 29 and 30** llama.cpp stopped at discovery or looked up a class or unrelated target without the required method body. On 23 Ollama's search returned the builder after the reader and writer. Selection kept the reader. On 24 Ollama saw the assignment but named the method as the flag.
- **22 and 28** Ollama discovered a tool and then queried placeholders. Neither trace obtained the required direct graph.
- **11, 26 and 31** llama.cpp generation errors left no report. These stay in the denominator even when a correct definition had already been found.

The experiment targets method lookup and selection. It also tests whether closing the tool list after a complete short body helps the model explain it. It leaves multi-hop delegation, implicit target inference and semantic validation of prose open.
