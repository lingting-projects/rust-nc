use framework_proc_auto::auto_type;

/// 内核内置规则, 对应 tbl2_inner_rule。
///
/// 内核配置引用的远程规则集需要提前落到本地, 否则内核启动时会卡在规则集下载,
/// API 服务迟迟不监听。`name` 是规则集的语义键, 同时是本地文件名 `{name}.srs`,
/// 内核按名称引用。
///
/// `ready` 仅表示该数据是否一定为最新的有效数据: 下载失败时保持 `false`,
/// 只说明本地内容可能不是最新的, 本地文件仍可被内核引用。
/// 本地文件是否可用由文件存在且 [`md5`](Self::md5) 与磁盘内容一致判定。
#[auto_type(default = false)]
pub struct InnerRule {
    pub id: i64,
    /// 规则集名称, 语义键与本地文件名
    pub name: String,
    /// 原始下载地址, 不含加速镜像前缀
    pub url: String,
    /// 最近一次下载成功时远端返回的 etag
    pub etag: String,
    /// 最近一次下载成功时本地文件的 md5, 为空表示升级前的旧数据
    pub md5: String,
    /// 该数据是否一定为最新的有效数据
    pub ready: bool,
}
