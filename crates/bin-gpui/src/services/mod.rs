mod bus;
mod config;
mod kernel;
mod rule;
mod subscribe;

pub use bus::init as init_bus;
pub use kernel::{GroupInfo, GroupNode, KernelData, kernel_data};

use std::sync::Arc;

use anyhow::{Context as _, Result};
use gpui_kit::*;
use lib_biz::kernel::Status;
use lib_core::directorys;
use lib_db::{Database, DatabaseOptions, DbContext};
use service_core::holder::settings::SettingsHolder;
use service_core::manager::setting_manager::SettingManager;
use service_core::service::config_service::ConfigService;
use service_core::service::subscribe_service::SubscribeService;
use types_core::entity::config::Config;
use types_core::entity::subscribe::Subscribe;

/// 一次控制台加载所需的全部数据。
pub struct ConsoleData {
    pub configs: Vec<Config>,
    pub subscribes: Vec<Subscribe>,
    /// 上次使用的配置 id，取自 `setting:run:selected`。
    pub last_used: Option<i64>,
}

/// 数据层入口：持有 tokio 运行时与数据库上下文，页面通过它读取配置与订阅。
///
/// 查询逻辑复用 `service-core` 的服务，本层只负责运行时、连接池与入口。
pub struct Services {
    runtime: tokio::runtime::Runtime,
    context: Arc<DbContext>,
}

impl Services {
    /// 绑定请求级数据库上下文。
    ///
    /// 数据层由页面共享，服务按需构建，因此这里暴露的是构造服务所需的上下文。
    pub fn context(&self) -> Arc<DbContext> {
        self.context.clone()
    }
}

impl Services {
    /// 在应用运行时上派生一个查询任务。
    ///
    /// 调用方在 GPUI 任务里 await 返回的句柄即可，查询本身跑在 tokio 线程上。
    pub fn spawn<T>(
        &self,
        future: impl Future<Output = T> + Send + 'static,
    ) -> tokio::task::JoinHandle<T>
    where
        T: Send + 'static,
    {
        self.runtime.spawn(future)
    }

    /// 异步运行时的句柄，供需要自行提交任务的组件使用。
    pub fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }

    /// 读取控制台需要的配置、订阅与上次使用的配置 id。
    pub async fn console_data(self: Arc<Self>) -> Result<ConsoleData> {
        let configs = ConfigService::new(self.context.clone()).list().await?;
        let subscribes = SubscribeService::new(self.context.clone()).list().await?;
        let last_used = SettingsHolder::run().selected;

        Ok(ConsoleData {
            configs,
            subscribes,
            last_used,
        })
    }

    /// 记录选中（并在用）的配置 id，供下次启动与托盘菜单使用。
    pub async fn select_config(self: &Arc<Self>, id: i64) -> Result<()> {
        SettingManager::new(self.context()).select(id).await
    }
}

/// 数据层全局。初始化失败时保留原因，页面据此给出提示而不是空白。
pub enum AppServices {
    Ready(Arc<Services>),
    Failed(SharedString),
}

impl Global for AppServices {}

/// 初始化数据层。必须在创建窗口之前调用。
pub fn init(cx: &mut App) {
    match open() {
        Ok(services) => {
            // 设置最先就绪: 其余初始化与页面都直接读内存中的设置
            SettingsHolder::init(services.context(), services.runtime_handle());
            services.init_subscribe_sync();
            services.init_rule_sync();
            services.init_config_sync();
            services.init_kernel();
            services.init_timer();
            cx.set_global(AppServices::Ready(Arc::new(services)))
        }
        Err(error) => {
            eprintln!("初始化数据层失败: {error:#}");
            cx.set_global(AppServices::Failed(format!("{error:#}").into()));
        }
    }
}

/// 读取数据层。未初始化时返回 `None`。
pub fn get(cx: &App) -> Option<&AppServices> {
    cx.try_global::<AppServices>()
}

/// 读取可用的数据层，未初始化或初始化失败时返回 `None`。
pub fn ready(cx: &App) -> Option<Arc<Services>> {
    match get(cx)? {
        AppServices::Ready(services) => Some(services.clone()),
        AppServices::Failed(_) => None,
    }
}

/// 按设置自动运行上次选中的配置。
///
/// 由启动流程调用一次：关闭了自动运行、没有选中配置或内核已在运行时返回 `None`，
/// 此时不做事也不需要提示。
/// 内核不依赖界面，因此这一步在创建窗口之前执行，只把启动任务交给数据层运行时；
/// 失败原因写日志并随任务结果返回，由启动流程决定如何让用户看到。
///
/// 旧数据迁移不同步刷新时间，迁移后首次启动时选中配置还是刷新时间 0，
/// 此时先用 [`lib_biz::auto_run::wait_ready`] 等到配置刷新完成再启动内核。
pub fn auto_run(services: &Arc<Services>) -> Option<tokio::task::JoinHandle<Result<()>>> {
    let setting = SettingsHolder::kernel();
    if !setting.auto_run {
        return None;
    }

    let id = SettingsHolder::run().selected?;
    if kernel_data().status != Status::Stopped {
        return None;
    }

    let runner = services.clone();
    let context = services.context();
    Some(services.spawn(async move {
        match lib_biz::auto_run::wait_ready(&context, id).await {
            Ok(true) => {}
            // 等待期间内核被其他入口启动，本次自动运行不再插手
            Ok(false) => return Ok(()),
            Err(error) => {
                log::error!("[启动] 自动运行选中配置失败: {error:#}");
                return Err(error);
            }
        }

        let result = runner.start_kernel(id).await;
        if let Err(error) = &result {
            log::error!("[启动] 自动运行选中配置失败: {error:#}");
        }
        result
    }))
}

/// 打开数据库并建好运行时。
fn open() -> Result<Services> {
    let directory = directorys().context("获取应用目录失败")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("创建异步运行时失败")?;
    let options = DatabaseOptions::new(directory.data.clone());
    let database = runtime
        .block_on(Database::connect(options))
        .context("打开数据库失败")?;

    Ok(Services {
        runtime,
        context: Arc::new(DbContext::new(database.pool().clone())),
    })
}
