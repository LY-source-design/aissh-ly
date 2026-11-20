//! waiter_service — 人机交互等待服务
//!
//! 模型调用 `choose` 工具或 sshExecute 命令守卫命中拦截时,工具按 taskId
//! 登记一个 oneshot 接收端并挂起等待;前端经 WebSocket 回传结果后,由 trigger
//! 层调用 [`WaiterService::writer`] 按 taskId 唤醒挂起的工具,使其继续执行。
//!
//! 以 taskId(每次工具调用唯一)为键,而非 sessionId,保证同一会话内并发/连续
//! 的多次交互互不串扰。
//!
//! 载荷类型为 [`InteractionResult`](crate::agent::service::interaction::InteractionResult)
//! 枚举:方案选择与命令审批共用同一 taskId 映射,单 map + 枚举判别。

use std::collections::HashMap;

use futures::channel::oneshot;
use parking_lot::Mutex;

use super::interaction::InteractionResult;

/// 人机交互等待服务:taskId → oneshot Sender 映射
#[derive(Default)]
pub struct WaiterService {
    waiters: Mutex<HashMap<String, oneshot::Sender<InteractionResult>>>,
}

impl WaiterService {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一个等待槽位,返回接收端供工具 `await`
    pub fn put(&self, task_id: impl Into<String>) -> oneshot::Receiver<InteractionResult> {
        let (tx, rx) = oneshot::channel();
        self.waiters.lock().insert(task_id.into(), tx);
        rx
    }

    /// 前端回传结果:按 taskId 取出并唤醒等待者
    ///
    /// 返回 `true` 表示命中等待者并成功投递;`false` 表示无人等待
    /// (工具已超时/已返回/前端回传了过期 taskId)。
    pub fn writer(&self, task_id: &str, resp: InteractionResult) -> bool {
        match self.waiters.lock().remove(task_id) {
            Some(tx) => tx.send(resp).is_ok(),
            None => false,
        }
    }

    /// 撤销登记(工具超时/异常时调用),避免残留槽位
    pub fn cancel(&self, task_id: &str) {
        self.waiters.lock().remove(task_id);
    }
}
