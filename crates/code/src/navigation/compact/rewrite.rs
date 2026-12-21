//! Short offline translations and inflection aliases for task retrieval.
//! Match whole English words and consume the longest Chinese phrase once.
const PHRASES: &[(&str, &str)] = &[
    ("上限", "max limit"),
    ("下个", "next"),
    ("下钻", "descend"),
    ("不匹配", "unmatched"),
    ("不区分", "insensitive"),
    ("中文", "chinese"),
    ("中止", "abort"),
    ("中间件", "middleware"),
    ("临时文件", "tempfile tmp"),
    ("主键", "primary key pk"),
    ("事件循环", "event loop"),
    ("事务", "transaction"),
    ("互斥", "mutex"),
    ("仓库", "repository git"),
    ("令牌", "token"),
    ("任务", "task future"),
    ("优先", "precedence"),
    ("会话", "session"),
    ("位置参数", "args positional"),
    ("关键字参数", "kwargs keyword"),
    ("依赖注入", "dependency injection di"),
    ("保存", "save"),
    ("信号量", "semaphore"),
    ("借用", "borrow"),
    ("元数据", "metadata"),
    ("先进先出", "fifo pop"),
    ("入队", "enqueue push"),
    ("全局", "global"),
    ("关闭", "close"),
    ("内存映射", "mmap"),
    ("冗余", "redundant denormalize"),
    ("写入", "write"),
    ("出队", "dequeue pop"),
    ("分支", "branch"),
    ("分页", "page paginator"),
    ("删除", "delete"),
    ("到期", "elapsed expire"),
    ("刷新", "flush refresh"),
    ("前缀", "prefix"),
    ("副作用", "effect side effect"),
    ("加载", "load"),
    ("加载器", "loader"),
    ("加锁", "lock"),
    ("匹配", "match"),
    ("协作", "coop cooperative"),
    ("协程", "coroutine"),
    ("单元测试", "unit test"),
    ("占位符", "placeholder bind param"),
    ("卸载", "unmount"),
    ("原子", "atomic"),
    ("去空白", "trim"),
    ("去重", "dedup distinct"),
    ("双向绑定", "model binding"),
    ("反序列化", "deserialize deserialization"),
    ("反转", "invert reverse"),
    ("发布", "publish emit"),
    ("发送端", "sender send"),
    ("取值", "getter"),
    ("取消", "cancel cancellation"),
    ("句柄", "handle"),
    ("后台", "background"),
    ("否定", "negate"),
    ("启动", "start"),
    ("周期", "tick"),
    ("命中率", "hit rate ratio"),
    ("命令", "command"),
    ("哈希", "hash"),
    ("响应", "response"),
    ("响应式", "reactive reactivity"),
    ("唤醒", "wake notify"),
    ("回归", "regression"),
    ("回滚", "rollback"),
    ("回调", "callback"),
    ("垃圾回收", "gc garbage collection"),
    ("基准", "benchmark bench"),
    ("堆", "heap"),
    ("填充", "pad fill"),
    ("增量", "incremental"),
    ("复选框", "checkbox"),
    ("外键", "foreign key fk"),
    ("多线程", "multi thread"),
    ("大小", "size"),
    ("大小写", "case"),
    ("失败", "fail"),
    ("夹具", "fixture setup"),
    ("委托", "delegate"),
    ("子令牌", "child token"),
    ("子目录", "child"),
    ("子节点", "child node"),
    ("字符", "character unicode"),
    ("字符串", "string"),
    ("字节序", "endianness byte order"),
    ("存活", "keep alive"),
    ("定位", "seek"),
    ("定时", "timer cron"),
    ("实例化", "instantiate"),
    ("容量", "capacity"),
    ("对象关系映射", "orm"),
    ("对齐", "align alignment"),
    ("导入", "import"),
    ("就绪", "ready poll"),
    ("尾空", "trailing space"),
    ("尾递归", "tail recursion"),
    ("居中", "center"),
    ("属性测试", "property fuzz"),
    ("嵌套", "nested"),
    ("工作线程", "worker threads"),
    ("幂等", "idempotent"),
    ("并发", "concurrent"),
    ("并行", "parallel"),
    ("幻读", "phantom read"),
    ("序列化", "serialize serialization"),
    ("应用", "app"),
    ("延迟", "delay defer"),
    ("异步", "async await asynchronous"),
    ("引用计数", "refcount reference count"),
    ("弱引用", "weak reference"),
    ("归一化", "normalize normalization"),
    ("快捷", "shortcut"),
    ("快照", "snapshot"),
    ("忽略", "ignore"),
    ("惰性", "lazy"),
    ("截断", "truncate"),
    ("截止", "deadline timeout"),
    ("截止时间", "deadline timeout"),
    ("所有权", "ownership borrow"),
    ("批处理", "batch"),
    ("承诺", "promise"),
    ("拦截器", "interceptor"),
    ("持久化", "persist persistence"),
    ("挂载", "mount"),
    ("排除", "exclude"),
    ("控制反转", "inversion control ioc"),
    ("控制器", "controller handler"),
    ("提交", "commit"),
    ("插值", "interpolate"),
    ("搜索", "search"),
    ("摘要", "digest checksum"),
    ("支付", "payment"),
    ("数字", "number"),
    ("数据库", "database"),
    ("数量", "count num"),
    ("文件", "file"),
    ("文本", "text string"),
    ("斜线", "slash"),
    ("断言", "assert test"),
    ("无效", "invalid"),
    ("时长", "duration"),
    ("映射", "mapping map"),
    ("显示", "display"),
    ("更新", "update"),
    ("最大", "max"),
    ("最旧", "oldest"),
    ("最近最少", "lru least recently used"),
    ("有效性", "validate"),
    ("未闭合", "unclosed"),
    ("末尾", "trailing"),
    ("权限", "permission"),
    ("构造", "new"),
    ("枚举", "enum"),
    ("查询", "query"),
    ("标准", "standard"),
    ("标准输入", "stdin"),
    ("标准输出", "stdout"),
    ("标志", "flag"),
    ("标题", "title"),
    ("栈溢出", "stack overflow"),
    ("校验", "validate"),
    ("根节点", "root"),
    ("格式化", "format"),
    ("桩", "stub"),
    ("模型", "model entity"),
    ("模式匹配", "pattern match"),
    ("模拟", "mock stub fake"),
    ("模板", "template"),
    ("模糊测试", "fuzz"),
    ("死循环", "infinite loop"),
    ("死锁", "deadlock"),
    ("比较器", "comparator"),
    ("求值", "evaluate fetch"),
    ("泄漏", "leak"),
    ("泛型", "generic"),
    ("注册", "register"),
    ("注释", "comment"),
    ("流式", "stream streaming"),
    ("测试", "test"),
    ("消息", "message"),
    ("淘汰", "evict eviction evictor"),
    ("清空", "clear"),
    ("渲染", "render"),
    ("游标", "cursor"),
    ("熔断", "circuit breaker"),
    ("父", "parent"),
    ("版本", "version"),
    ("版本控制", "git"),
    ("特征", "trait"),
    ("状态", "state"),
    ("状态管理", "state store"),
    ("生命周期", "lifecycle"),
    ("登录", "login"),
    ("白名单", "whitelist"),
    ("监听器", "watch watcher"),
    ("目录", "dir directory"),
    ("直接", "directly"),
    ("相对", "relative"),
    ("短名", "slug"),
    ("空", "empty"),
    ("空格", "space"),
    ("空闲", "idle"),
    ("竞态", "race condition"),
    ("端到端", "e2e end to end"),
    ("端点", "endpoint api"),
    ("符号链接", "symlink"),
    ("等待", "await wait"),
    ("签名", "sign signature"),
    ("管道", "pipe pipeline"),
    ("类型", "type"),
    ("索引", "index"),
    ("线程", "thread"),
    ("线程池", "thread pool"),
    ("组件", "component"),
    ("结果", "result"),
    ("绝对", "absolute"),
    ("缓冲", "buffer"),
    ("缓冲区", "buffer"),
    ("缓存", "cache"),
    ("编码", "encode"),
    ("编译", "compile"),
    ("编译器", "compiler"),
    ("网址", "url"),
    ("网页", "http"),
    ("耗尽", "exhaust"),
    ("联合查询", "join"),
    ("聚合", "aggregate group by"),
    ("背压", "backpressure"),
    ("脏读", "dirty read"),
    ("自动", "auto"),
    ("自动提交", "autocommit"),
    ("自定义", "custom"),
    ("至少", "min"),
    ("节流", "throttle"),
    ("范式", "normal form normalization"),
    ("行数", "count"),
    ("补斜线", "append slash"),
    ("表头", "header"),
    ("要求", "require"),
    ("覆盖", "override"),
    ("覆盖率", "coverage"),
    ("观察者", "observer watch"),
    ("规则", "rule"),
    ("规范化", "normalize normalization"),
    ("视图", "view"),
    ("解析", "parse"),
    ("计数", "count"),
    ("计算属性", "computed"),
    ("订阅", "subscribe subscription"),
    ("认证", "auth"),
    ("记录", "record"),
    ("许可", "permit"),
    ("访问", "visit"),
    ("请求", "request"),
    ("读取", "read"),
    ("读取器", "reader"),
    ("读成", "read"),
    ("调度", "schedule scheduler"),
    ("调度器", "scheduler"),
    ("调用", "call"),
    ("超时", "timeout"),
    ("越界", "out range"),
    ("跟随", "follow"),
    ("跨域", "cors"),
    ("路径", "path"),
    ("路由", "route"),
    ("转义", "escape"),
    ("转换", "transition"),
    ("轮询", "poll polling"),
    ("辅助函数", "helper"),
    ("边界", "boundary"),
    ("迁移", "migrate migration"),
    ("过期", "expire expiry ttl"),
    ("过滤", "filter"),
    ("运行时", "runtime"),
    ("进程", "process"),
    ("连接", "connection"),
    ("连接池", "pool connection pool"),
    ("迭代器", "iterator iter"),
    ("追加", "append"),
    ("逆序", "reverse"),
    ("选择", "select"),
    ("选项", "option"),
    ("递归", "recursion recursive"),
    ("通知", "notify"),
    ("通道", "channel"),
    ("通配符", "wildcard"),
    ("遍历", "walk"),
    ("配置", "config"),
    ("释放", "release"),
    ("重复", "duplicate"),
    ("重定向", "redirect"),
    ("重新调度", "reschedule schedule"),
    ("重试", "retry"),
    ("鉴权", "auth"),
    ("钩子函数", "hook"),
    ("链接", "links"),
    ("销毁", "destroy dispose"),
    ("错误", "error"),
    ("键", "key"),
    ("长度", "len length"),
    ("闭包", "closure lambda"),
    ("队列", "queue"),
    ("防抖", "debounce"),
    ("阻塞", "blocking"),
    ("阻塞池", "blocking pool"),
    ("阻塞线程", "blocking threads"),
    ("限制", "limit"),
    ("限流", "rate limit"),
    ("隐藏", "hidden"),
    ("隔离级别", "isolation level"),
    ("集成测试", "integration test"),
    ("非法", "invalid"),
    ("页码", "page number"),
    ("预留", "reserve"),
    ("预算", "budget"),
    ("预编译", "prepared statement"),
    ("驱逐", "evict eviction"),
    ("默认", "default"),
];
const ALIASES: &[(&str, &str)] = &[
    ("positional", "args"),
    ("keyword", "kwargs"),
    ("aborting", "abort"),
    ("appending", "append"),
    ("asynchronous", "async await nonblocking"),
    ("automatic", "auto"),
    ("cached", "cache"),
    ("cancellation", "cancel"),
    ("cancelled", "cancel"),
    ("cleared", "clear"),
    ("compiled", "compile"),
    ("compiling", "compile"),
    ("counting", "count"),
    ("deadline", "timeout due cutoff"),
    ("deadlines", "deadline timeout"),
    ("debounce", "delay coalesce"),
    ("evict", "eviction remove"),
    ("eviction", "evict evictor expire"),
    ("expiry", "elapsed expire"),
    ("indices", "index indexes btree"),
    ("length", "len"),
    ("lifecycle", "hook mount unmount"),
    ("normalization", "normalize normal form dedup"),
    ("orm", "object relational mapping"),
    ("pagination", "paginate page offset limit"),
    ("preserving", "preserve"),
    ("queries", "query sql select"),
    ("reactivity", "reactive observable signal"),
    ("removal", "remove pop"),
    ("rendering", "render"),
    ("rescheduling", "schedule"),
    ("retries", "retry backoff attempt"),
    ("scheduling", "schedule scheduler timer"),
    ("slugs", "slug"),
    ("teardown", "unmount"),
    ("threads", "thread"),
    ("trimmed", "trim"),
    ("unmounted", "unmount"),
    ("validity", "validate"),
    ("watcher", "watch"),
    ("woken", "wake notify"),
    ("wrapped", "future"),
];

pub(super) fn expanded(q: &str) -> String {
    let extra = expand(q, false);
    if extra.is_empty() || q.len() + 1 + extra.len() > 4096 {
        q.to_owned()
    } else {
        format!("{q} {extra}")
    }
}

// API verbs and common abstractions often differ from the words in a
// question. Restrict these wider matches to descriptive requests.
const ACTIONS: &[(&str, &str)] = &[
    ("configuration", "config"),
    ("constructing", "build new"),
    ("deferred", "defer"),
    ("encryption", "encrypt"),
    ("initialized", "init default"),
    ("instantiated", "new"),
    ("numeric", "number"),
    ("page", "paginator pagination"),
    ("persisting", "save store"),
    ("serialization", "serialize"),
    ("spawned", "spawn"),
    ("transactional", "transaction atomic"),
    ("validation", "validate"),
];

pub(super) fn rewrite(q: &str) -> String {
    expand(q, super::intent::descriptive(q))
}

pub(super) fn expand(q: &str, descriptive: bool) -> String {
    let mut extra = Vec::new();
    let mut rest = q;
    while let Some(c) = rest.chars().next() {
        let words = if c.is_ascii_alphanumeric() || c == '_' {
            let n = rest
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            let (word, tail) = rest.split_at(n);
            rest = tail;
            ALIASES
                .iter()
                .chain(if descriptive { ACTIONS } else { &[] })
                .find(|(key, _)| key.eq_ignore_ascii_case(word))
                .map(|(_, v)| *v)
        } else if !c.is_ascii()
            && let Some((phrase, words)) = PHRASES
                .iter()
                .filter(|(key, _)| rest.starts_with(key))
                .max_by_key(|(key, _)| key.len())
        {
            rest = &rest[phrase.len()..];
            Some(*words)
        } else {
            rest = &rest[c.len_utf8()..];
            None
        };
        if let Some(words) = words {
            for w in words.split_whitespace() {
                if !extra.contains(&w) {
                    extra.push(w);
                    if extra.len() == 32 {
                        return extra.join(" ");
                    }
                }
            }
        }
    }
    extra.join(" ")
}
#[cfg(test)]
mod tests {
    use super::rewrite;

    #[test]
    fn widen_descriptions_without_rewriting_identifiers() {
        assert!(rewrite("How is the connection initialized by default?").contains("init"));
        assert!(!rewrite("How is StreamReader initialized by default?").contains("init"));
        assert!(!rewrite("How does prefetching a webpage work?").contains("paginator"));
    }

    #[test]
    fn chinese_compounds_longest_first() {
        let r = rewrite("对象关系映射的事务回滚与生命周期钩子函数");
        assert!(r.contains("orm") && r.contains("rollback"));
        assert!(r.contains("lifecycle") && r.contains("hook"));
    }

    #[test]
    fn english_aliases_and_stems() {
        let r = rewrite("cache eviction with deadlines; scheduling retries");
        assert!(r.contains("evict") && r.contains("timeout"));
        assert!(r.contains("schedule") && r.contains("retry"));
    }

    #[test]
    fn no_substring_false_hits() {
        let r = rewrite("classic classiest");
        assert!(!r.contains("acl") && !r.contains("session"));
    }

    #[test]
    fn dedup_and_order() {
        let r = rewrite("eviction eviction 淘汰 淘汰");
        let evict_count = r.split_whitespace().filter(|w| *w == "evict").count();
        assert_eq!(evict_count, 1);
        assert!(r.starts_with("evict"));
    }

    #[test]
    fn bounded_output() {
        let q = "事务 ".repeat(5000);
        assert!(rewrite(&q).len() < 2048);
    }

    #[test]
    fn empty_and_unrelated() {
        assert_eq!(rewrite(""), "");
        assert_eq!(rewrite("你好世界"), "");
    }

    #[test]
    fn case_insensitive_whole_word() {
        assert!(rewrite("ORM").contains("mapping"));
        assert!(rewrite("DeBoUnCe").contains("coalesce"));
    }
}
