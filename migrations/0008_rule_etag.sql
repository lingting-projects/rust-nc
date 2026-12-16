-- 规则订阅新增远端返回的 etag, 用于条件请求判断内容是否更新。
-- 为空表示尚未成功获取过远端内容, 此时直接拉取完整内容。
alter table tbl2_rule add column `etag` text not null default '';
