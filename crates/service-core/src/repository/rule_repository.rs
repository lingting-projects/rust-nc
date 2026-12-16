use anyhow::Result;
use lib_db::{DbPool, DbRow};
use types_core::dto::rule::RuleRefreshDTO;
use types_core::entity::rule::Rule;

use super::mapping;

/// 表名。
const TABLE: &str = "tbl2_rule";

/// 列表查询字段，远端规则不回传已保存的完整内容。
const LIST_FIELDS: &str = "`id`,`name`,`url`,\
    CASE WHEN `url` LIKE 'http%' THEN '' ELSE `content` END AS `content`,\
    `etag`,`interval`,`update_time`,`create_time`,`refresh_time`,\
    `count`,`count_process`,`count_ip`,`count_other`";

/// 刷新所需字段，远端规则不回传已保存的完整内容。
const REFRESH_FIELDS: &str = "`id`,`name`,`url`,\
    CASE WHEN `url` LIKE 'http%' THEN '' ELSE `content` END AS `content`,\
    `etag`";

/// 查询全部规则, 按 id 倒序。
pub(crate) async fn all(pool: &DbPool) -> Result<Vec<Rule>> {
    let sql = format!("select {LIST_FIELDS} from {TABLE} order by `id` desc");
    let rows = sqlx::query(&sql).fetch_all(pool).await?;
    rows.iter().map(from_row).collect()
}

/// 查询全部规则 id。
pub(crate) async fn all_id(pool: &DbPool) -> Result<Vec<i64>> {
    let sql = format!("select `id` from {TABLE}");
    let rows = sqlx::query(&sql).fetch_all(pool).await?;
    rows.iter().map(|row| mapping::id(row, "id")).collect()
}

/// 查询可用规则的 id, 有效规则数量为 0 的规则不可用于生成配置。
pub(crate) async fn all_available_id(pool: &DbPool) -> Result<Vec<i64>> {
    let sql = format!("select `id` from {TABLE} where `count` > 0");
    let rows = sqlx::query(&sql).fetch_all(pool).await?;
    rows.iter().map(|row| mapping::id(row, "id")).collect()
}

/// 按 id 查询规则。
pub(crate) async fn find(pool: &DbPool, id: i64) -> Result<Option<Rule>> {
    let sql = format!("select {LIST_FIELDS} from {TABLE} where `id` = ? limit 1");
    let row = sqlx::query(&sql).bind(id).fetch_optional(pool).await?;
    row.as_ref().map(from_row).transpose()
}

/// 按 id 查询规则保存的完整内容。
///
/// 列表查询会把远端规则的内容置空以减小返回体积, 需要展示全文时用这里单独读取。
pub(crate) async fn content(pool: &DbPool, id: i64) -> Result<Option<String>> {
    let sql = format!("select `content` from {TABLE} where `id` = ? limit 1");
    let row = sqlx::query(&sql).bind(id).fetch_optional(pool).await?;
    row.as_ref()
        .map(|row| mapping::string(row, "content"))
        .transpose()
}

/// 查询全部规则的刷新字段。
pub(crate) async fn all_refresh(pool: &DbPool) -> Result<Vec<RuleRefreshDTO>> {
    let sql = format!("select {REFRESH_FIELDS} from {TABLE}");
    let rows = sqlx::query(&sql).fetch_all(pool).await?;
    rows.iter().map(from_refresh_row).collect()
}

/// 按 id 查询规则的刷新字段。
pub(crate) async fn find_refresh(pool: &DbPool, id: i64) -> Result<Option<RuleRefreshDTO>> {
    let sql = format!("select {REFRESH_FIELDS} from {TABLE} where `id` = ? limit 1");
    let row = sqlx::query(&sql).bind(id).fetch_optional(pool).await?;
    row.as_ref().map(from_refresh_row).transpose()
}

/// 查询到达刷新时间的规则。
pub(crate) async fn find_need_refresh(pool: &DbPool, millis: i64) -> Result<Vec<RuleRefreshDTO>> {
    let sql = format!(
        "select {REFRESH_FIELDS} from {TABLE} \
         where `interval` > 0 and `refresh_time` + `interval` <= ?"
    );
    let rows = sqlx::query(&sql).bind(millis).fetch_all(pool).await?;
    rows.iter().map(from_refresh_row).collect()
}

/// 新增规则。
pub(crate) async fn insert(pool: &DbPool, entity: &Rule) -> Result<()> {
    let sql = format!(
        "insert into {TABLE} (`id`,`name`,`url`,`content`,`etag`,`interval`,\
         `update_time`,`create_time`,`refresh_time`,\
         `count`,`count_process`,`count_ip`,`count_other`) \
         values (?,?,?,?,?,?,?,?,?,?,?,?,?)"
    );
    sqlx::query(&sql)
        .bind(entity.id)
        .bind(&entity.name)
        .bind(&entity.url)
        .bind(&entity.content)
        .bind(&entity.etag)
        .bind(entity.interval)
        .bind(entity.update_time)
        .bind(entity.create_time)
        .bind(entity.refresh_time)
        .bind(entity.count as i64)
        .bind(entity.count_process as i64)
        .bind(entity.count_ip as i64)
        .bind(entity.count_other as i64)
        .execute(pool)
        .await?;
    Ok(())
}

/// 更新规则的名称、地址、内容、etag、间隔与更新时间。
pub(crate) async fn update(
    pool: &DbPool,
    id: i64,
    name: &str,
    url: &str,
    content: &str,
    etag: &str,
    interval: i64,
    update_time: i64,
) -> Result<()> {
    let sql = format!(
        "update {TABLE} set `name` = ?, `url` = ?, `content` = ?, `etag` = ?, `interval` = ?, \
         `update_time` = ? where `id` = ?"
    );
    sqlx::query(&sql)
        .bind(name)
        .bind(url)
        .bind(content)
        .bind(etag)
        .bind(interval)
        .bind(update_time)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 仅更新刷新时间，可同时更新 etag，用于内容未变更的场景。
pub(crate) async fn update_refresh_time(
    pool: &DbPool,
    id: i64,
    millis: i64,
    etag: Option<&str>,
) -> Result<()> {
    let etag_sql = if etag.is_some() { ", `etag` = ?" } else { "" };
    let sql = format!("update {TABLE} set `refresh_time` = ?{etag_sql} where `id` = ?");
    let mut query = sqlx::query(&sql).bind(millis);
    if let Some(etag) = etag {
        query = query.bind(etag);
    }
    query.bind(id).execute(pool).await?;
    Ok(())
}

/// 写入刷新结果，`content` 与 `etag` 为 `None` 表示本地规则、不覆盖对应字段。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn update_refresh(
    pool: &DbPool,
    id: i64,
    content: Option<&str>,
    etag: Option<&str>,
    refresh_time: i64,
    count: u64,
    count_process: u64,
    count_ip: u64,
    count_other: u64,
) -> Result<()> {
    let content_sql = if content.is_some() {
        "`content` = ?, "
    } else {
        ""
    };
    let etag_sql = if etag.is_some() { "`etag` = ?, " } else { "" };
    let sql = format!(
        "update {TABLE} set {content_sql}{etag_sql}`refresh_time` = ?, `count` = ?, \
         `count_process` = ?, `count_ip` = ?, `count_other` = ? where `id` = ?"
    );

    let mut query = sqlx::query(&sql);
    if let Some(content) = content {
        query = query.bind(content);
    }
    if let Some(etag) = etag {
        query = query.bind(etag);
    }
    query
        .bind(refresh_time)
        .bind(count as i64)
        .bind(count_process as i64)
        .bind(count_ip as i64)
        .bind(count_other as i64)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 按 id 删除规则。
pub(crate) async fn delete(pool: &DbPool, id: i64) -> Result<u64> {
    let sql = format!("delete from {TABLE} where `id` = ?");
    let result = sqlx::query(&sql).bind(id).execute(pool).await?;
    Ok(result.rows_affected())
}

fn from_row(row: &DbRow) -> Result<Rule> {
    Ok(Rule {
        id: mapping::id(row, "id")?,
        name: mapping::string(row, "name")?,
        url: mapping::string(row, "url")?,
        content: mapping::string(row, "content")?,
        etag: mapping::string(row, "etag")?,
        interval: mapping::millis(row, "interval")?,
        update_time: mapping::millis(row, "update_time")?,
        create_time: mapping::millis(row, "create_time")?,
        refresh_time: mapping::millis(row, "refresh_time")?,
        count: mapping::count(row, "count")?,
        count_process: mapping::count(row, "count_process")?,
        count_ip: mapping::count(row, "count_ip")?,
        count_other: mapping::count(row, "count_other")?,
    })
}

fn from_refresh_row(row: &DbRow) -> Result<RuleRefreshDTO> {
    Ok(RuleRefreshDTO {
        id: mapping::id(row, "id")?,
        name: mapping::string(row, "name")?,
        url: mapping::string(row, "url")?,
        content: mapping::string(row, "content")?,
        etag: mapping::string(row, "etag")?,
    })
}
