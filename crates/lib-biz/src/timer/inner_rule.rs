use framework_timer::{TimerResult, timer};

use crate::inner_rule;
use crate::inner_rule_sync::InnerRuleSync;
use crate::timer::{TimerName, environment};

/// 内置规则定时同步: 每 30 秒把需要重新下载的内置规则推入同步队列。
#[timer(interval = 30_000)]
pub async fn timer_inner_rule_sync() -> TimerResult {
    match run().await {
        Ok(()) => TimerResult::success(),
        Err(error) => TimerResult::failure(error),
    }
}

/// 扫描需要重新下载的内置规则, 推入内置规则同步调度器。
///
/// 包含本地文件不可用(缺失或摘要不一致)与内容可能不是最新的两类:
/// 前者内核无法引用, 后者只是没能确认与远端一致, 一起重试但不阻塞内核启动。
async fn run() -> anyhow::Result<()> {
    let environment = environment()?;
    let ids = inner_rule::outdated(&environment.context)
        .await?
        .into_iter()
        .map(|item| item.id)
        .collect::<Vec<_>>();

    let count = InnerRuleSync::instance().push_all(ids);
    log::debug!(
        "[内置规则] [{}] 推送任务数量: {count}",
        TimerName::TimerInnerRuleSync
    );
    Ok(())
}
