//! Agent 意图路由层 —— **阶段 1：规则路由 + 工具集裁剪**（含阶段 0 的软路由）
//!
//! # 最终目标
//! 拿到用户消息后先判断「用户到底想要什么、该交给谁处理」，再决定怎么做、最后执行。
//! 完整形态是独立的意图路由层（判断意图 → 选出候选工具集 → 规划 → 执行 → 证据闸门），
//! 详见 `docs/文件读写工具模块设计.md` 第八、九章。
//!
//! # 当前阶段（1）
//! 同一张 `ROUTE_RULES` 现在**既生成提示词（阶段 0 的软路由），也驱动真正的路由判断**：
//! 按关键词粗筛出意图，只把该意图的候选工具下发给模型 —— 工具越多，这一步收益越大。
//!
//! # 为什么这样安排
//! 阶段 2/3 会补上「LLM 辅助路由」与「规划步」，但**规则内容不变**，
//! 只是执行者逐步增强 —— 这正是能平滑过渡到最终形态的关键：**规则只写一次**。

/// 一条路由规则：某个意图 → 候选工具集 + 给模型的规则说明 + 粗筛关键词。
///
/// `tools` 按优先级排列，**第一个是该意图的默认工具**，阶段 1 起据此裁剪工具集。
pub struct RouteRule {
    /// 意图名（用于提示词，以及后续的日志观测）
    pub intent: &'static str,
    /// 候选工具名，按优先级排列，第一个为默认
    pub tools: &'static [&'static str],
    /// 给模型的规则说明
    pub rule: &'static str,
    /// 粗筛关键词：**命中任一即认为可能是该意图**（小写匹配，中文直接包含）
    pub keywords: &'static [&'static str],
}

/// 全局路由表：`意图 → (候选工具, 规则, 关键词)`。
///
/// **新增工具时必须在此登记**，否则它不会被任何意图路由到，
/// 模型也拿不到对应的使用规则，阶段 1 起更不会被下发。
pub const ROUTE_RULES: &[RouteRule] = &[
    RouteRule {
        intent: "文件定位",
        tools: &["glob", "search_content"],
        rule: "不知道文件确切路径时，先用 glob（按文件名 / 模式）或 search_content（按内容）定位；\
               禁止把文件名当路径直接调 read_file 去试。",
        keywords: &[
            "找文件", "文件在哪", "哪个文件", "有哪些文件", "列一下", "列出文件",
            "搜索文件", "找一下", "文件路径", "搜一下",
        ],
    },
    RouteRule {
        intent: "文件读取",
        tools: &["read_file"],
        rule: "只有拿到确定路径后才用 read_file；path 必须是相对工作空间的完整路径（如 src/main.rs），\
               不要只传一个不带目录的文件名。",
        keywords: &[
            "读取", "读一下", "看看内容", "内容是什么", "看下文件", "读文件内容",
            "打开这个文件", "这个文件写的",
        ],
    },
    RouteRule {
        intent: "文件修改",
        tools: &["edit_file", "write_file"],
        rule: "改已有文件**默认用 edit_file**（局部替换）；\
               只在新建文件、或改动大到整体重写更合适时才用 write_file。",
        keywords: &[
            "修改", "改一下", "改动", "编辑", "重写", "新建文件", "写入",
            "帮我改", "更新文件", "改改", "调整一下",
        ],
    },
    RouteRule {
        intent: "剪贴板",
        tools: &["read_clipboard"],
        rule: "用户提到「我刚复制的那段 / 照着剪贴板改」时读取。",
        keywords: &["剪贴板", "粘贴板", "刚复制", "复制的那段", "剪贴板里"],
    },
    RouteRule {
        intent: "历史对话检索",
        tools: &[
            "search_conversations",
            "read_conversation",
            "read_conversation_steps",
        ],
        rule: "先 search_conversations 找到会话 id，再按需 read_conversation 看全文 \
               或 read_conversation_steps 看步骤。",
        keywords: &[
            "历史", "之前说过", "上次", "检索对话", "哪次对话", "以前聊",
            "之前聊", "早先", "那次",
        ],
    },
    RouteRule {
        intent: "生成图片",
        tools: &["generate_image"],
        rule: "需要出图时调用；需要公网参考图时系统会按需调用 upload_image（该工具对模型不可见）。",
        keywords: &["生成图", "画一张", "出图", "生图", "画个", "生成一张图", "来张图"],
    },
    RouteRule {
        intent: "生成视频",
        tools: &["generate_video"],
        rule: "需要出视频时调用。",
        keywords: &["生成视频", "出视频", "做个视频", "视频生成", "生成个视频"],
    },
    RouteRule {
        intent: "时间",
        tools: &["get_datetime"],
        rule: "问当前时间 / 日期时调用，不要凭印象回答。",
        keywords: &["几点", "现在时间", "今天几号", "什么时间", "现在几点", "日期"],
    },
    RouteRule {
        intent: "计算",
        tools: &["calculator"],
        rule: "需要精确算术时调用，不要心算。",
        keywords: &["计算", "算一下", "等于多少", "求和", "换算", "算算"],
    },
];

/// 任何意图都保留的工具。
///
/// 它们成本极低、且常被顺带问到（"改完这个文件，现在几点了？"），
/// 兜底保留可以避免因裁剪过窄而误伤。
/// 计划工具（P1）是**横切能力**：任何意图下的多步任务都可能需要建计划，
/// 挂在某个具体意图里会让"改文件时建计划"这类组合场景拿不到工具（实测踩过：
/// 新增工具不在本表也不在 ROUTE_RULES → 意图命中即被裁 → 模型只能把计划写成文本）。
const ALWAYS_TOOLS: &[&str] = &[
    "get_datetime",
    "calculator",
    "create_plan",
    "update_todo",
    "read_skill",
    "spawn_session",
    // 子会话原语配套（P2b）：check 与续话必须跟着 spawn 走
    "check_session",
    "message_to_session",
    // 工具第二批：确认卡死后强停子任务（独立 cancel 标志）
    "stop_session",
    // 工具第二批：截屏看图（意图关键词不稳，宁常驻；审批默认开）
    "capture_screen",
    // 工具第二批：交互卡片（问用户并等回答；任何轮次都可能需要）
    "present_interactive",
    // 第一批搬运（§17）：会话便签 + 思考 + 命令执行（审批默认开）
    "scratch_write",
    "scratch_list",
    "scratch_clear",
    "think",
    "run_command",
    // 知识库三件套（§18）：文档沉淀 + 语义化检索
    "kb_save",
    "kb_search",
    "kb_delete",
    // 常驻记忆三件套（阶段 3，§12.2）：受 agent.memory 门控，关着时收集段就裁掉，
    // 这里登记只保证「开着时任何意图下都在」
    "remember",
    "list_memories",
    "forget",
];

/// 按用户消息粗筛意图，返回**应下发的工具名集合**。
///
/// - 命中一个或多个意图 → 合并它们的候选工具（外加 `ALWAYS_TOOLS`），**裁剪生效**；
/// - 一个都没命中 → 返回 `None`，调用方应**下发全部工具**（宁可不裁，也不能漏）。
///
/// 这是刻意保守的设计：裁剪的收益是减少模型的选择困难，
/// 但漏掉该用的工具代价更大，所以只在能确认意图时才动手。
pub fn route_tools(message: &str) -> Option<Vec<&'static str>> {
    let text = message.to_lowercase();
    let mut out: Vec<&'static str> = Vec::new();

    let mut hit_any = false;
    for r in ROUTE_RULES {
        if r.keywords.iter().any(|k| text.contains(k)) {
            hit_any = true;
            for t in r.tools {
                if !out.contains(t) {
                    out.push(t);
                }
            }
        }
    }
    if !hit_any {
        return None;
    }
    for t in ALWAYS_TOOLS {
        if !out.contains(t) {
            out.push(t);
        }
    }
    Some(out)
}

/// 由路由表生成给系统提示的「工具调用规则」。
///
/// 阶段 0 起它是软路由（写给模型看）；阶段 1 起同一张表还会驱动 `route_tools` 的判断。
pub fn routing_hint() -> String {
    let mut s = String::from("工具调用规则（必须遵守；违反即视为未执行）：");
    for (i, r) in ROUTE_RULES.iter().enumerate() {
        let default = r.tools.first().copied().unwrap_or("");
        s.push_str(&format!(
            "\n{}. 【{}】默认 {}，候选：{}。{}",
            i + 1,
            r.intent,
            default,
            r.tools.join(" / "),
            r.rule
        ));
    }
    // 阶段 3：规划步（提示词层）—— 多步任务先建计划、说清做法，且**每步之间都要输出**，
    // 让用户看到分步进展，而不是所有工具跑完才一次性说话。
    s.push_str(
        "\n\n多步任务：先用 create_plan 建一份计划（总目标 + 分步待办）再动手，\
         每完成一步用 update_todo 更新状态；\
         **宣布计划后必须在同一轮立即开始调用工具——只说明就结束是错误行为**；\
         操作类请求（检查 / 排查 / 修改 / 添加 / 修复 / 分析 / 实现代码与功能）\
         必须实际调用工具获取事实，禁止凭印象回答或只给计划就停；\
         **每次调用工具后，也先用一句话说明这一步得到了什么、下一步要做什么，再继续调用** —— \
         让用户看到分步进展，不要最后一次性输出。\
         一步就能答完的简单问题不要建计划。         写大文件：单次 write_file 的 content 控制在约 150 行以内——过大会在传输中被截断导致调用失败；         更大的内容先 write_file 写前一段，之后用 mode=append 分次追加；改已有文件优先 edit_file 局部替换。\
         读文件：多个**不同**文件在**同一轮**一起发出（可并行执行，省轮数）；大文件先 search_content 定位行号再按行读；\
         **同一个文件一轮只读一次**——要更多内容用 offset 分页续读，不要重复发出相同调用。\
         修改纪律：改已有文件一律用 edit_file 局部替换；上一次尝试失败时**禁止整体重写**——先搞清失败原因（路径/权限/参数），改对参数重试或局部修补。",
    );
    s
}

/// 生成给 LLM 看的「意图清单」。
///
/// 阶段 3：规则粗筛未命中时，把这份清单交给模型，让它判断属于哪个意图。
pub fn intent_catalog() -> String {
    let mut s = String::new();
    for r in ROUTE_RULES {
        s.push_str(&format!("- {}：{}\n", r.intent, r.rule));
    }
    s
}

/// 按意图名取该意图的候选工具（外加 `ALWAYS_TOOLS` 兜底）。
///
/// 阶段 3：LLM 路由返回意图名后，据此裁剪工具集。
/// 意图名不存在 → 返回 `None`（调用方保持全量）。
pub fn tools_for_intent(intent: &str) -> Option<Vec<&'static str>> {
    ROUTE_RULES.iter().find(|r| r.intent == intent).map(|r| {
        let mut out: Vec<&'static str> = r.tools.to_vec();
        for t in ALWAYS_TOOLS {
            if !out.contains(t) {
                out.push(t);
            }
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 意图命中后，ALWAYS_TOOLS（含计划工具）必须存活，意图外工具被裁掉。
    /// 2026-10-24 实测踩坑：create_plan 只加进 builtin 没进路由表，
    /// 意图一命中就被裁掉，模型只能把计划写成纯文本。
    #[test]
    fn always_tools_survive_intent_pruning() {
        let allowed = route_tools("帮我修改一下这个文件").expect("应命中「文件修改」意图");
        for t in [
            "edit_file",
            "write_file",
            "get_datetime",
            "calculator",
            "create_plan",
            "update_todo",
            "read_skill",
            "spawn_session",
            "check_session",
            "message_to_session",
            "stop_session",
            "capture_screen",
            "present_interactive",
            "scratch_write",
            "scratch_list",
            "scratch_clear",
            "think",
            "run_command",
            "kb_save",
            "kb_search",
            "kb_delete",
            "remember",
            "list_memories",
            "forget",
        ] {
            assert!(allowed.contains(&t), "意图命中后 {} 必须保留", t);
        }
        assert!(!allowed.contains(&"read_file"), "意图外工具应被裁掉");
        assert!(!allowed.contains(&"glob"), "意图外工具应被裁掉");
    }

    /// 没命中任何关键词 → None（调用方保持全量，宁可不裁不能漏）。
    #[test]
    fn no_hit_returns_none() {
        assert!(route_tools("今天天气不错").is_none());
    }

    /// LLM 辅助路由路径（tools_for_intent）同样必须带上 ALWAYS_TOOLS。
    #[test]
    fn tools_for_intent_includes_always() {
        let allowed = tools_for_intent("文件定位").expect("意图应存在");
        assert!(allowed.contains(&"glob"));
        assert!(allowed.contains(&"create_plan"));
        assert!(allowed.contains(&"update_todo"));
        assert!(tools_for_intent("不存在的意图").is_none());
    }

    /// 路由表引用的每个工具名（含 ALWAYS_TOOLS）都必须是真实存在的内置工具。
    /// 防两类事故：登记时拼错名字（永远路由不到）、新增内置工具忘了登记
    /// （意图一命中就被裁掉，模型拿不到）。这是注册表「唯一真源」的最小不变量。
    #[test]
    fn route_rules_reference_real_tools() {
        let mut names: Vec<&str> = ALWAYS_TOOLS.to_vec();
        for r in ROUTE_RULES {
            names.extend_from_slice(r.tools);
        }
        for n in names {
            assert!(crate::tools::has_builtin(n), "路由表引用的 {} 不是已注册的内置工具", n);
        }
    }
}
