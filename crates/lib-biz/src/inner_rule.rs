//! 内置规则的注册与可用性判定。
//!
//! 内置规则的名称与地址由 `service-core` 统一登记, 这里只负责:
//! 在需要时把内置规则登记到数据库并推入同步队列, 以及判定规则是否可用。
//!
//! 可用要求本地文件存在, 且内容与数据库记录的 md5 一致: 文件可能被外部删除、
//! 磁盘被清理, 或落盘后被改写, 只信数据库会读到不可用的规则集。
//! 升级前的旧数据没有 md5, 此时只要求文件存在, 由下一次下载补齐摘要。

use std::sync::Arc;

use anyhow::Result;
use lib_db::DbContext;
use service_core::service::inner_rule_service::InnerRuleService;
use types_core::entity::inner_rule::InnerRule;

use crate::file;
use crate::inner_rule_file;
use crate::inner_rule_sync::InnerRuleSync;

/// 登记全部内置规则并推入同步队列, 返回成功入队的数量。
///
/// 已登记过的规则保持原状态, 因此可重复调用; 推送只负责入队,
/// 下载结果由同步调度器记录, 不阻塞调用方。
pub async fn register_all(context: &Arc<DbContext>) -> Result<usize> {
    let ids = InnerRuleService::new(context.clone())
        .register_all()
        .await?;
    Ok(InnerRuleSync::instance().push_all(ids))
}

/// 登记 geo cn 直连规则集并推入同步队列, 返回是否成功入队。
///
/// geo cn 直连是内核配置会引用的内置规则, 生成配置或启动内核前调用,
/// 保证规则集已在下载中。
pub async fn register_geo_cn(context: &Arc<DbContext>) -> Result<bool> {
    let service = InnerRuleService::new(context.clone());
    let id = service.register_geo_cn().await?;
    Ok(InnerRuleSync::instance().push(id))
}

/// 查询本地不可用的内置规则: 文件不存在, 或内容与记录的摘要不一致。
///
/// 这类规则先被置为未就绪, 再由调用方重新下载。内核启动前要求它为空:
/// 内核配置直接引用本地规则集文件, 文件不可用时内核拿不到规则。
pub async fn pending(context: &Arc<DbContext>) -> Result<Vec<InnerRule>> {
    let service = InnerRuleService::new(context.clone());
    let mut rules = Vec::new();
    for rule in service.list().await? {
        if available(&rule)? {
            continue;
        }

        // 已经是未就绪状态的不再重复写库, 定时任务每 30 秒都会走到这里
        if rule.ready {
            log::warn!("[内置规则] [{}] 本地文件不可用, 标记为未就绪", rule.name);
            service.not_ready(rule.id).await?;
        }
        rules.push(rule);
    }

    Ok(rules)
}

/// 查询内容可能不是最新的内置规则, 即 `ready` 为 0 的那些。
///
/// 这些规则的本地文件仍可被内核引用, 只是下载失败后没能确认是否与远端一致,
/// 因此只参与后台重试, 不阻塞内核启动。
pub async fn stale(context: &Arc<DbContext>) -> Result<Vec<InnerRule>> {
    InnerRuleService::new(context.clone())
        .list_not_ready()
        .await
}

/// 查询需要重新下载的内置规则: 本地不可用的, 以及内容可能不是最新的。
///
/// 定时任务与配置同步用它推送后台下载, 与内核启动用的 [`pending`] 区分开:
/// 后者决定能否启动内核, 前者只决定要不要在后台再试一次。
pub async fn outdated(context: &Arc<DbContext>) -> Result<Vec<InnerRule>> {
    let mut rules = pending(context).await?;
    rules.extend(stale(context).await?);
    rules.sort_by_key(|item| item.id);
    rules.dedup_by_key(|item| item.id);
    Ok(rules)
}

/// 本地规则集是否可用: 文件存在, 且摘要与记录一致。
fn available(rule: &InnerRule) -> Result<bool> {
    let path = inner_rule_file::inner_rule_file(&rule.name)?;
    if !path.exists() {
        return Ok(false);
    }

    // 摘要为空说明是升级前的旧数据, 此时只要求文件存在, 由下一次下载补齐摘要
    if rule.md5.is_empty() {
        return Ok(true);
    }

    Ok(file::md5(&path)? == rule.md5)
}
