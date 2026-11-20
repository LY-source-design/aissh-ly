// valobj::prompt_context：Prompt 上下文值对象
// 承载上下文处理(富化 + 压缩)后的最终产物，
// 当前仅包含富化后的 prompt，后续可扩展为携带压缩后的历史、token 统计等。

/// Prompt 上下文值对象
///
/// 由 ContextService::build_prompt_context 产出，作为上下文处理的统一返回值。
///
/// 当前字段：
/// - `prompt`：经所有 provider 富化后的最终 prompt
///
/// 后续可扩展：
/// - 压缩后的历史消息
/// - token 统计
/// - 其他上下文元数据
#[derive(Debug, Clone)]
pub struct PromptContextVO {
    /// 富化后的 prompt
    pub prompt: String,
}

impl PromptContextVO {
    pub fn new(prompt: String) -> Self {
        Self { prompt }
    }
}
