use std::sync::{Arc, LazyLock};

use anyhow::{Result, anyhow};
use lib_converter::{Platform, PlatformConfig, clash_to, pure_to};
use lib_core::{current_millis, url};
use lib_db::DbContext;
use lib_fetch::FetchClient;
use lib_pick::{KEY_TYPE, PickNodes, PickRemote, pick};
use log::{debug, error, info, warn};
use service_core::service::subscribe_service::SubscribeService;
use types_core::dto::subscribe::SubscribeRefreshDTO;
use types_core::entity::subscribe::SubscribeSource;
use types_core::event::SubscribeChanged;

use crate::config_sync::ConfigSync;
use crate::scheduler::{Scheduler, SyncTask};

/// 全局唯一的订阅同步调度器。
static INSTANCE: LazyLock<Scheduler<SubscribeTask>> = LazyLock::new(Scheduler::new);

/// 订阅同步调度器。
///
/// 使用前必须通过 [`init`](Self::init) 注入数据库上下文与异步运行时。
pub struct SubscribeSync {
    scheduler: &'static Scheduler<SubscribeTask>,
}

impl SubscribeSync {
    /// 全局唯一实例。
    pub fn instance() -> Self {
        Self {
            scheduler: &INSTANCE,
        }
    }

    /// 注入任务所需的数据库上下文与异步运行时, 重复调用会覆盖旧值。
    pub fn init(&self, context: Arc<DbContext>, runtime: tokio::runtime::Handle) {
        self.scheduler.init(context, runtime);
    }

    /// 推送单个 id, 返回是否成功入队。
    ///
    /// 已在运行或已在队列中的 id 不会重复推入。
    pub fn push(&self, id: i64) -> bool {
        self.scheduler.push(id)
    }

    /// 批量推送 id, 返回成功入队的数量。
    pub fn push_all(&self, ids: impl IntoIterator<Item = i64>) -> usize {
        self.scheduler.push_all(ids)
    }

    /// 正在运行或排队中的同步任务 id。
    ///
    /// 界面据此判断「刷新中」，只读内存状态，不触发 IO。
    pub fn pending(&self) -> Vec<i64> {
        self.scheduler.pending()
    }

    /// 等待指定 id 的同步任务结束, 没有对应任务时直接完成。
    pub async fn wait(&self, id: i64) {
        self.scheduler.wait(id).await
    }
}

/// 订阅同步任务的定义。
struct SubscribeTask;

impl SyncTask for SubscribeTask {
    const THREAD: &'static str = "subscribe-sync";

    async fn run(context: Arc<DbContext>, id: i64) {
        if let Err(error) = sync(&context, id).await {
            error!("[订阅] [{}] 同步异常! {error:#}", id);
        }
    }

    fn started() {
        // 定时与依赖推送的任务直接入队, 页面靠这个事件把「刷新中」显示出来
        lib_core::bus::notify::<SubscribeChanged>();
    }

    fn finished() {
        // 刷新时间与「刷新中」都由同步任务改写, 结束即通知页面重读
        lib_core::bus::notify::<SubscribeChanged>();
    }
}

/// 同步流程: 拉取远程数据、提取节点、转换配置, 最后保存结果。
async fn sync(context: &Arc<DbContext>, id: i64) -> Result<()> {
    let service = SubscribeService::new(context.clone());
    let Some(subscribe) = service.find_refresh(id).await? else {
        warn!("[订阅] [{}] 不存在, 结束同步", id);
        return Ok(());
    };

    // 旧数据没有源类型, 需要重新解析出源类型并落库
    let legacy = subscribe.source == SubscribeSource::Unknown;

    info!("[订阅] [{}] 开始同步", subscribe.name);
    let source = match source(&subscribe, legacy).await {
        Ok(source) => source,
        Err(error) => {
            error!(
                "[订阅] [{}] 获取数据失败, 结束同步! {error:#}",
                subscribe.name
            );
            return Ok(());
        }
    };

    if source.remote.nodes.is_empty() {
        // 有效节点为空也属于正常结果: 照常保存空节点并推送依赖配置,
        // 引用它的配置生成时保留已有的配置文件
        warn!("[订阅] [{}] 未解析到有效节点, 保存空结果", subscribe.name);
    }

    // 远端内容未变更时只刷新刷新时间, 避免重复写入相同的节点;
    // 源类型未知的旧数据仍需重新解析并落库, 因此不跳过
    if !legacy
        && let Some(body) = &source.body
        && *body == subscribe.content
    {
        info!("[订阅] [{}] 内容未变更, 仅更新刷新时间", subscribe.name);
        service.touch_refresh(id, current_millis()?).await?;
        return Ok(());
    }

    convert(&source.remote.nodes)?;
    let nodes = source.remote.nodes.to_json()?;
    let kind = source_type(&source.remote.nodes).to_string();
    debug!(
        "[订阅] [{}] 保存同步结果, 节点数量: {}, 源类型: {kind}",
        subscribe.name,
        source.remote.nodes.len()
    );
    service
        .save_refresh(
            id,
            source.body.as_deref(),
            &nodes,
            &kind,
            current_millis()?,
            source.remote.download.unwrap_or(0),
            source.remote.upload.unwrap_or(0),
            source.remote.max.unwrap_or(0),
            source.remote.expire.unwrap_or(0),
        )
        .await?;
    info!("[订阅] [{}] 同步完成", subscribe.name);
    push_configs(context, id, &subscribe.name).await?;
    Ok(())
}

/// 推送引用了该订阅的配置刷新。
///
/// 订阅同步出新节点后, 依赖它的配置需要重新生成配置文件;
/// 配置若是内核正在运行的那一份, 由配置同步完成后通知内核重载。
async fn push_configs(context: &Arc<DbContext>, id: i64, name: &str) -> Result<()> {
    let count = ConfigSync::instance()
        .push_by_subscribe(context, id)
        .await?;
    debug!("[订阅] [{name}] 推送依赖配置数量: {count}");
    Ok(())
}

/// 订阅数据来源。
struct Source {
    /// 远端订阅返回的完整内容, 本地订阅为 `None`
    body: Option<String>,
    /// 提取出的节点与流量信息
    remote: PickRemote,
}

/// 获取订阅数据: 远端订阅拉取远程内容, 本地订阅解析已保存的内容。
///
/// `legacy` 表示库中没有源类型, 远端拉取失败时退回已保存的内容完成来源识别。
async fn source(subscribe: &SubscribeRefreshDTO, legacy: bool) -> Result<Source> {
    if subscribe.url.is_empty() {
        debug!("[订阅] [{}] 本地订阅, 解析已保存的内容", subscribe.name);
        return Ok(Source {
            body: None,
            remote: pick(&subscribe.content, None)?,
        });
    }

    match remote(subscribe).await {
        Ok(source) => Ok(source),
        Err(error) if legacy && !subscribe.content.trim().is_empty() => {
            warn!(
                "[订阅] [{}] 拉取远程数据失败, 改用已保存的内容识别来源! {error:#}",
                subscribe.name
            );
            Ok(Source {
                body: None,
                remote: pick(&subscribe.content, None)?,
            })
        }
        Err(error) => Err(error),
    }
}

/// 拉取远端订阅并解析节点。
async fn remote(subscribe: &SubscribeRefreshDTO) -> Result<Source> {
    let url = url::fast(&subscribe.url);
    debug!("[订阅] [{}] 拉取远程数据: {}", subscribe.name, url);
    let response = FetchClient::new().fetch(&url).await?;
    if !response.is_success() {
        return Err(anyhow!("远程返回异常! {}", response.status));
    }
    // 需要网页认证的 WiFi 会用认证页顶替订阅内容, 状态码仍是 200, 解析前必须拦下
    response.ensure_content()?;

    let body = response.string();
    let info = response.subscription_userinfo().cloned();
    debug!(
        "[订阅] [{}] 获取到远程数据, 长度: {}",
        subscribe.name,
        body.len()
    );
    Ok(Source {
        body: Some(body.clone()),
        remote: pick(&body, info.as_deref())?,
    })
}

/// 转换订阅节点为内核配置。
///
/// todo: 接入配置功能后改用真实的内核设置与规则, 并把转换结果保存到配置。
fn convert(nodes: &PickNodes) -> Result<()> {
    let platform = Platform::SingBox;
    let config = PlatformConfig::default();
    let converted = match source_type(nodes) {
        SubscribeSource::Clash => clash_to(platform, nodes.clone(), config),
        _ => pure_to(platform, nodes.clone(), config),
    }?;

    debug!("[订阅] 转换配置完成, 长度: {}", converted.len());
    Ok(())
}

/// 由节点识别订阅来源, 依据协议所在的字段名。
fn source_type(nodes: &PickNodes) -> SubscribeSource {
    let clash = nodes
        .nodes
        .first()
        .is_some_and(|node| node.protocol_key == KEY_TYPE);
    match clash {
        true => SubscribeSource::Clash,
        false => SubscribeSource::Pure,
    }
}
