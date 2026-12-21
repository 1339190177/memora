# Memora 与 Graphify 的 Cursor Agent 对照

最新一轮见 [0.5.0 十一仓库对比](v0.5.0.md)、[新增盲题](fresh.tsv)、[自主选型记录](v0.5.0-routes.tsv)和[完整配对复跑](#完整配对复跑)。

上一轮见 [0.4.0 九仓库对比](v0.4.0.md)。重算该轮原始分数时给 `score_pairs.py` 加上 `--previous`。

Cursor 主动选择分析模式的实验见 [0.3.0 对照](v0.3.0.md) 和[复跑方法](#主动选择分析模式)。

上一轮完整比较见 [0.2.0 七仓库对比](v0.2.0.md)、[六道复杂盲题](complex.tsv)、[36 次会话计数](v0.2.0.tsv)和[分组统计](v0.2.0-summary.tsv)。以下复跑命令使用工作区内的当前插件。

历史结果见 [0.1.1 完整对比](final.md) 和 [24 次会话计数](final.tsv)，覆盖原题和[首批外部盲题](blind.tsv)。下文保留 0.1.0 的历史基线，各版本分开统计。

[题目和判分点](cases.tsv)包含三道中文题和三道英文题。每题有三个事实核对点。只把问题发给模型，评分时逐条对照原始回答和固定版本的代码，单独记录引用错误和遗漏。工具调用成功不能代替答案判分。

## 0.1.0 初测（2026-12-21）

在 Memora `4710cbe` 上，每组每题一次，[原始计数](results.tsv)按题号配对。两组都答到了 18 个预设事实点。**本轮没有证明 Memora 答案更准。** 计分只看这些指定事实，不能据此认定回答中的所有补充说明都正确。两边都大量回查了源码，不能把最终答案归因于某一次 MCP 返回。

| 指标 | Memora | Graphify |
| --- | ---: | ---: |
| 提到了全部三个核心事实 | 6/6 | 6/6 |
| 成功读取 Skill 正文 | 3/6 | 6/6 |
| 至少一次 MCP 非错误返回 | 5/6 | 6/6 |
| 非错误返回 / MCP 调用 | 10/12 | 6/10 |
| 工具调用总次数 | 134 | 159 |
| Agent 自报 inputTokens 合计 | 223,302 | 304,768 |
| cacheReadTokens 合计 | 1,762,048 | 3,603,456 |
| outputTokens 合计 | 18,614 | 21,116 |
| 单题墙钟时间中位数 | 63.21 秒 | 58.12 秒 |
| 六次墙钟时间之和 | 384.90 秒 | 403.27 秒 |

Memora 在 4 题用时更短，2 题更长。输入 token 合计低 26.7%，其中风险评分一题贡献了 61,446 个 token 的差额。去掉该题，输入节省降至 10.2%，耗时之和反而多约 21 秒。单仓库、单次采样和并行运行的波动都限制结论，不推算费用或其他项目的表现。

### 答案和工具证据

表中时间含 CLI 启动。行号均对应固定提交。对照中 Graphify 使用 AST 图，22,794 个节点、64,599 条边、516 个社区。两边均允许直接读源码。

| 题号 | Memora 秒 | Graphify 秒 | 复核记录 |
| --- | ---: | ---: | --- |
| snapshot | 65.76 | 44.74 | 两组都解释了缺少摘要时 stdout 为空、新 minor 告警和新 major 拒绝。Memora 的片段覆盖 reader.rs:122–134，但未覆盖 254 行摘要检查。Graphify 首次误传 query，换 question 后成功。 |
| setup | 45.77 | 53.86 | 两组都指出锁、合并和 guide 先写。Memora 找到 src/agent_guide.rs:383–404 的锁实现，返回的测试主要是顺序安装。并发断言需核对 tests/graph_agent_guide.rs:77–92。 |
| risk | 87.30 | 126.35 | 两组都答出删除读取 before、推断置信度上限 0.8、得分 6 且 high。Memora 直接返回 crates/code/src/diff.rs:525–571 的计分公式。497–510 的分支需补读。Graphify 的 get_section 返回了近似标题。 |
| vector | 60.65 | 63.40 | 两组都说明 project/path/digest 限制、整批回滚和回归测试。Memora 开头把取 digest 的时点写成入队，后文才正确说明在 step 编码前读取。见 crates/code/src/vectors.rs:199–216、245–282。Graphify 对时点的解释更准确。 |
| dispatch | 58.50 | 62.37 | 两组都说清 pin、grant 和同连接发现。Memora 给 code.def 传了 query，调用失败，靠源码答对。见 src/mcp.rs:1003–1022、2749–2756、2798–2803。 |
| revision | 66.92 | 52.55 | 两组都指出桶索引、证书计数、触限回退和重开数据库的测试。双方 Git 组合命令均被 Ask 拒绝，只有当前源码证据。Memora 明示这一限制。另用 CLI 独立执行 code diff，确认两版本间有 10 个变更文件。 |

版本题中应区分旧计数已满和新快照刚达上限。前者见 `crates/code/src/similarity/incremental.rs:113–114,417–446`，后者见 449–475。Graphify 将后一个测试用作封顶说明。旧 Sketch 来自刷新前的 `clone_before`，证书提供候选数。

### 评测边界和修正

- 首轮从仓库路径加载 Memora 插件时，版本题有一次读取了仓库中的评分表。双方该题作废，改用隔离插件副本成对重测。保留的 12 条轨迹均通过题库路径与表头检查。其余五题沿用首次结果。现在脚本对两边都使用副本。
- Memora 的 setup、risk、vector 三次正文读取失败均涉及 Cursor 构造的错误路径。改用短路径副本复测，三次均读取成功并调用了 MCP。复测没有替换原始成绩。另两次未点名插件的探索中，一次误读路径，一次读到正文，均未观察到 MCP 调用。不能把显式调用结果当成自动触发率。
- 计分后根据首次未建索引和参数错误补充了 Skill 说明。最终版本由 Skill Creator 验证，Plugin Eval 静态检查插件和 Skill 均为 100/100，Skill 静态预算 741 tokens。Graphify Skill 静态估算 13,140 tokens，覆盖范围还包括构图、文档和导出。静态分数不参与判分。
- 参数说明调整后的 dispatch 补测读了 Skill 但没调用 MCP，不能认定该问题已经解决。最终版本另在小型 Python 仓库实测，从独立 Codex 安装目录加载，Cursor 成功执行三次 code.context，正确定位折扣、调用行和测试断言。完整六题数字来自调整前的版本。

## 完整配对复跑

先准备已登录的 Cursor Agent 和可信的公开源码。会调用模型服务，可能产生费用并发送仓库内容。下面从仓库根目录运行，每题每侧独立检出固定提交和父提交，预建索引。Cursor Ask 使用相同的权限列表。Graphify 的规则由固定版本的安装函数写入临时检出，Memora 使用启动器的 `--install-rule`。只有 `modes` 和 `fresh` 两组启用项目规则，问题不含模式标签、工具提示或评分标准，其余问题只替换提示中的 Skill 名称。

```sh
cargo build --locked --bin memora
work=$(mktemp -d /tmp/mg-XXXXXXXX)
mkdir "$work/src"
git clone https://github.com/Graphify-Labs/graphify "$work/graphify"
git -C "$work/graphify" checkout --detach 2229fd5871a460d383406b889fe3ba1f7108a418
uv venv --python 3.13 "$work/venv"
uv pip install --python "$work/venv/bin/python" "$work/graphify[mcp,sql]"
export PATH="$work/venv/bin:$PATH"
while read -r project repository revision
do
    case "$project" in
        project) continue ;;
        memora) ln -s "$PWD" "$work/src/$project" ;;
        *) git clone "https://github.com/$repository.git" "$work/src/$project" || exit 1 ;;
    esac
    git -C "$work/src/$project" rev-parse --verify "$revision^" || exit 1
done < eval/plugins/projects.tsv
TMPDIR=/tmp python eval/plugins/paired.py "$work/src" "$work/graphify" "$work/run" --jobs 5
python eval/plugins/report.py --paired "$work/run" > "$work/trials.tsv"
```

每次用新目录。可加 `--ids holdout-refresh modes-change` 做小样本检查。超时会留下标记并让运行器返回非零。缺失、泄题、模型不符等错误应保留日志并核查，两侧重新配对。不得用重试替换有效的超时或失分。

逐题审阅 `runs/<组>-<题号>-{m,g}/answer.md`，核对相应固定提交上的实现和断言，按[评分表格式](v0.5.0-grades.tsv)另写 `$work/grades.tsv`。每位对应题表中从左到右的一个判分点，超时填 `-`。隔离检查标为 `discarded` 时双方都填 `-`，整对不参与分数和开销统计。控制题只检查能否完成简单任务。模式题按 [criteria.tsv](criteria.tsv) 的源码和测试两项，实际打开的指南另从调用记录核对。评分脚本只汇总全套，拒绝缺项和重复行。旧评分只适用于对应批次。

```sh
python eval/plugins/routes.py "$work/trials.tsv" > "$work/routes.tsv"
python eval/plugins/score_pairs.py "$work/trials.tsv" "$work/grades.tsv" > "$work/summary.tsv"
python eval/plugins/test_routing.py
```

## 复跑

使用可信的本地检出和已登录的 Cursor Agent。测试会调用模型服务，可能消耗账户额度并向服务商发送公开仓库的源码。脚本用临时 Cursor 配置、单独的 Memora 数据库和两个 Git 副本，不需要个人记忆。每个副本都应只含评测用途的代码和配置。

在 Memora 仓库根目录执行以下命令。两个工具均需要本地可执行文件。被测源码版本由 [projects.tsv](projects.tsv) 固定。请用当前工作树编译包含 MCP 修正的 Memora。对照使用 Graphify `2229fd5` 和 Cursor Agent `2026.12.15-99da7c2`。

```sh
cargo build --locked --release --bin memora
work=$(mktemp -d /tmp/mg-XXXXXXXX)
git clone https://github.com/Graphify-Labs/graphify "$work/graphify"
git -C "$work/graphify" checkout --detach 2229fd5871a460d383406b889fe3ba1f7108a418
uv venv --python 3.13 "$work/venv"
uv pip install --python "$work/venv/bin/python" "$work/graphify[mcp,sql]"
export PATH="$work/venv/bin:$PATH"
python eval/plugins/prepare.py "$work/trial" "$work/graphify"
python eval/plugins/run.py "$work/trial"
while read -r project repository revision
do
    case "$project" in
        project|memora) continue ;;
        *) awk -v p="$project" '$2==p {found=1} END {exit !found}' eval/plugins/blind.tsv eval/plugins/complex.tsv || continue ;;
    esac
    git clone "https://github.com/$repository.git" "$work/src-$project"
    git -C "$work/src-$project" rev-parse --verify "$revision^{commit}" || exit 1
    python eval/plugins/prepare.py "$work/$project" "$work/graphify" \
        --project "$project" --source "$work/src-$project" || exit 1
    python eval/plugins/run.py "$work/$project" || exit 1
done < eval/plugins/projects.tsv
python eval/plugins/report.py "$work/trial" "$work/click" "$work/chi" "$work/p-queue" \
    "$work/flask" "$work/sync" "$work/redux" > "$work/results.tsv"
python eval/plugins/compare.py "$work/results.tsv" > "$work/summary.tsv"
```

`prepare.py` 将两份工作树固定在同一提交并预建索引。Graphify 使用原版 Skill 和本地 graphify-mcp，通过临时 Cursor 清单加载，未启用上游安装钩子。Memora 使用插件自带的代码专用 MCP。默认将两份插件都放在临时目录，减少模型误读外部 Skill 路径的机会。评测时不要从含有评分表的源码仓库直接加载插件。运行器会检查工具记录及外置返回文件中的题库路径和评分表头，命中时应废弃这一对结果。每个输出目录只写一次。可以在目录参数后指定题号，例如 `setup risk`。

`run.py` 每题启动两个独立的 Composer 2.5 会话，同时运行，交替提交顺序。两组使用相同提示模板，明确要求使用各自的 Skill 和 MCP，允许本地源码和 Git 回查。每次最多 180 秒，计时包含 CLI 启动，不含预建索引。未限制模型内部工具轮数。不会自动运行修复任务或执行仓库测试。

## 读数

- `runs/<题号>-m` 为 Memora，`-g` 为 Graphify。原始答复在 `answer.md`，调用参数和工具结果在 `events.jsonl`。本地保留这些记录以便复核，分享前检查路径和源码。
- `report.py` 将返回正文另存为 `mcp.txt`。它剔除协议错误、空白和已知的文本错误。仍需核对是否返回题目所需的定义、分支或测试。图节点和行号只能作为定位线索。
- `mcp_nonempty` 统计有候选记录的调用，包括返回路径和节点 ID 的消歧列表。`first_mcp_nonempty` 按请求发起顺序判断首次调用。未知的返回格式需人工确认。Cursor 把长结果另存时，运行器校验缓存目录和文件大小，并复制到该次会话目录。只在本机受信任的评测副本上执行。
- 只重跑原题时，可在 `run.py "$work/trial"` 完成后执行 `python eval/plugins/report.py "$work/trial"`。判分需独立查看每组 `answer.md`，对照三条预设事实和固定版本的源码。同一事实出现相互矛盾的说法时，记录为覆盖但严格得分为零。
- `skill_read` 只统计成功读取相应 SKILL.md 的记录。`reads_before_mcp` 统计首次有效 MCP 返回前完成的 grep、文件读取和 shell 调用，排除 Skill 正文和指南文件。并行请求按完成顺序统计。
- `reference_reads` 只计成功读取该组 Skill 下 `references/` 文件的 read 工具记录。`reference_errors` 计请求该目录下文件却未成功读取的次数。`references` 按首次成功读取顺序列出文件名。它无法证明模型遵循了指南，也不包含 shell 的间接读取。
- `compare.py` 检查三组题号唯一且各有一对结果，输出每组和总计。`faster` 和 `lower_input` 按同一题的两组直接比较。判分独立于脚本。
- `wall_s` 是进程墙钟时间，`duration_ms` 来自 Agent 自报。`input`、`cache_read`、`output` 原样保留各自的 token 计数。不要把静态 Skill 预算和整轮模型用量混为一谈。

## 主动选择分析模式

对照组使用合并时的 0.2.0 启动器。实验组使用当前启动器，额外在一次性检出中安装项目规则。默认两组使用同一个 Memora 可执行文件，便于单独观察插件变化。端到端对比可加 `--baseline-memora /path/to/old/memora` 指定旧版二进制。规则、Skill 和启动器共同变化，因此不能把观察到的差异归因到某一个文件。

[10 道问题](modes.tsv)中的 `mode` 用于复核。模型只收到问题、只读限制和引用要求，简单定位与翻译只发原题。[评分点](criteria.tsv)保留在外部。优先比较原始回答和固定提交，再查调用轨迹。一次成功查询不一定含有决定性分支。测试命中需核对夹具、调用时序、实际断言和替代行为能否通过。

只在可信的公开源码上运行。脚本会调用已登录的 Cursor Agent，使用 `--trust --approve-mcps` 和临时配置，与上面的配对测试相同。每题每组独立检出，预建索引后开始计时。最多三个会话并行，每次限时 260 秒，使用 Composer 2.5 和 Ask 模式。不要把答案、工具输出或旧会话复制到被测检出。

```sh
cargo build --locked --release --bin memora
work=$(mktemp -d /tmp/mg-modes-XXXXXXXX)
mkdir "$work/sources" "$work/base"
git archive a2ff737 plugins/memora scripts/memora_agent.py | tar -x -C "$work/base"
while read -r project repository revision
do
    case "$project" in
        project) continue ;;
        memora) ln -s "$PWD" "$work/sources/memora" ;;
        *) git clone "https://github.com/$repository.git" "$work/sources/$project" || exit 1 ;;
    esac
done < eval/plugins/projects.tsv
python3 eval/plugins/routing.py "$work/sources" "$work/trial" \
    --baseline "$work/base/scripts/memora_agent.py"
python3 eval/plugins/report.py --routing "$work/trial" > "$work/routing.tsv"
python3 eval/plugins/test_routing.py
```

`--ids saved change` 可选题，在新的输出目录里运行。运行器在超时时记录 `timeout.json` 并报告失败，`report.py` 为该题保留状态，计数留空。先检查运行器退出状态，再按 `base/runs/<题号>` 和 `post/runs/<题号>` 核对。超时应单列，出现题库或旧会话读取时整对作废。报告中的 `references` 按首次成功读取顺序列出。只将首份主指南与预设模式一致的会话计为选对模式。简单定位和翻译单独检查是否误触发。
