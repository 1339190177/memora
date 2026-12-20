# Batch isolation experiment

Compare merged ae5be83 with an opt-in client change. Hold source view, grants, user messages and model settings fixed. Use fresh MCP sessions for 56 previous tasks and eight withheld tasks, separately on llama.cpp and Ollama. Count failed generations as misses. No grading retries. Do not open new tasks or results until implementation freeze.

Draw with draw_behavior.py seed 8276401 on C42 C44 C50 C21 (one conditional and one short call per checkout). SHA-256 before editing the client

- questions ba5f6ea9a4fa870341a50fb86ea4c7e5b54167d8709404c2e0d0ee31ddaebbbf
- source keys 5fadc9cb7276ba30ad44bc2e50cd023966634e9f707f99f11ff35b2d8d712447

Grade each output against source in two separate passes, hiding arm and backend and shuffling unique outputs independently. Keep repeats tied. The same reviewer may recognize outputs. This is a development holdout, not independent human replication.

- Raw content requires the requested behavior or relationships in the unedited answer. Ignore formatting and citation coordinates. Do not supply missing facts from a generated table.
- Final content requires correct behavior or relationships in the rendered report plus the requested definition, statement or call evidence. Tables can establish names, expressions and edges. Behavior questions need prose. Do not consult the raw answer to fill gaps.
- In both passes reject reversed or missing decisive branches, invented effects and unsupported claims of necessity. Ignore unrelated true details. Track the 120-word constraint separately. Report paired changes, calls, errors and time by backend. Do not pool the two backends as independent questions.
