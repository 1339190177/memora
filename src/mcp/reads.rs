//! Typed links between read results and required inputs. Equal field names
//! alone are insufficient: a memory id cannot identify a checkpoint.
use rmcp::model::Tool;

pub(super) struct ReadPath {
    pub provider: &'static str,
    pub consumers: &'static [&'static str],
    pub input: &'static str,
    pub output: &'static str,
}

// The first consumer is the preferred next step after a nonempty result.
pub(super) const PATHS: &[ReadPath] = &[
    ReadPath {
        provider: "checkpoint.list",
        consumers: &["checkpoint.show"],
        input: "id",
        output: "id",
    },
    ReadPath {
        provider: "knowledge.query",
        consumers: &["knowledge.inspect", "knowledge.expand"],
        input: "id",
        output: "id",
    },
    ReadPath {
        provider: "session_handoff.list",
        consumers: &["session_handoff.get"],
        input: "id",
        output: "id",
    },
    ReadPath {
        provider: "handoff.list",
        consumers: &["handoff.get"],
        input: "handoff_id",
        output: "id",
    },
    ReadPath {
        provider: "code.context",
        consumers: &["code.read"],
        input: "handle",
        output: "handle",
    },
];

pub(super) fn from_provider(name: &str) -> Option<&'static ReadPath> {
    PATHS.iter().find(|path| path.provider == name)
}

pub(super) fn required_by(tool: &Tool) -> Option<&'static ReadPath> {
    let required = tool.input_schema.get("required")?.as_array()?;
    PATHS.iter().find(|p| {
        p.consumers.contains(&tool.name.as_ref()) && required.iter().any(|key| key == p.input)
    })
}

impl ReadPath {
    pub fn available(&self, query: &str) -> bool {
        let prefixes: &[&str] = match self.provider {
            "checkpoint.list" => &["wc_"],
            "handoff.list" => &["wh_", "w-"],
            "knowledge.query" => &["kn_", "dom-"],
            _ => &[],
        };
        let tokens =
            query.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '='));
        for token in tokens {
            if let Some((key, value)) = token.split_once('=') {
                if key == self.input && !value.is_empty() {
                    return true;
                }
                continue;
            }
            if self.input != "handle"
                && (prefixes
                    .iter()
                    .any(|prefix| token.strip_prefix(prefix).is_some_and(|s| !s.is_empty()))
                    || (self.provider == "session_handoff.list"
                        && !token.is_empty()
                        && token.bytes().all(|b| b.is_ascii_digit())))
            {
                return true;
            }
        }
        if self.input == "handle" {
            return query.contains("已有")
                || query.contains("上次")
                || ["previous", "existing", "already", "given"]
                    .iter()
                    .any(|w| query.contains(w));
        }
        self.provider == "session_handoff.list"
            && [
                "by id",
                "by key",
                "with key",
                "idempotency",
                "按编号",
                "用编号",
                "按密钥",
                "幂等键",
            ]
            .iter()
            .any(|term| query.contains(term))
    }
}

// The router supplies purpose and schemas, examples.rs supplies scenarios.
// Scope these field hints and competing intents to individual detail reads.
pub(super) struct Detail {
    pub fields: &'static str,
    pub excluded: &'static [&'static str],
}

pub(super) fn detail(name: &str) -> Option<Detail> {
    Some(match name {
        "checkpoint.show" => Detail {
            fields: "file path change changes changed modified touch validation slice session 文件 路径 改动 变更 变动 验证 会话",
            excluded: &[
                "commit",
                "pr",
                "symbol",
                "提交",
                "符号",
                "拉取请求",
                "合并请求",
            ],
        },
        "knowledge.inspect" => Detail {
            fields: "provenance origin author source derived 来源 出处 溯源 审核历史",
            excluded: &[
                "expand",
                "展开",
                "扩展",
                "recall",
                "召回",
                "context",
                "上下文",
                "pending",
                "待审",
            ],
        },
        "handoff.get" => Detail {
            fields: "status version stage criteria progress participants 状态 进度 版本 阶段 验收",
            excluded: &["context", "上下文", "cursor", "游标"],
        },
        "session_handoff.get" => Detail {
            fields: "runtime source file changes pending summary 来源 运行环境 文件 变更 待办 摘要",
            excluded: &[],
        },
        _ => return None,
    })
}

pub(super) fn matches_fields(
    name: &str,
    step: &str,
    terms: &std::collections::BTreeSet<&str>,
) -> bool {
    detail(name).is_some_and(|info| {
        !info.excluded.iter().any(|w| terms.contains(w))
            && info.fields.split_whitespace().any(|w| {
                if w.is_ascii() {
                    terms.contains(w)
                } else {
                    step.contains(w)
                }
            })
    })
}
