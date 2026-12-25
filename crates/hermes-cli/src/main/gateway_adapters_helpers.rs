fn report_uncompiled_gateway_adapters_with(
    config: &hermes_config::GatewayConfig,
    missing_feature: fn(&str) -> Option<&'static str>,
) {
    for (platform, _) in config.platforms.iter().filter(|(_, c)| c.enabled) {
        if let Some(feature) = missing_feature(platform) {
            println!(
                "{platform} 已启用，但此二进制构建时未包含 `{feature}`；跳过适配器注册。"
            );
        }
    }
}

fn report_uncompiled_gateway_adapters(config: &hermes_config::GatewayConfig) {
    report_uncompiled_gateway_adapters_with(config, missing_gateway_adapter_feature);
}

fn spawn_sidecar(
    sidecar_tasks: &mut Vec<tokio::task::JoinHandle<()>>,
    fut: impl std::future::Future<Output = ()> + Send + 'static,
) {
    sidecar_tasks.push(tokio::spawn(fut));
}

#[cfg(any(
    feature = "gateway-discord",
    feature = "gateway-slack",
    feature = "gateway-matrix",
    feature = "gateway-mattermost",
    feature = "gateway-signal",
    feature = "gateway-whatsapp",
    feature = "gateway-feishu",
    feature = "gateway-wecom",
    feature = "gateway-qqbot",
    feature = "gateway-bluebubbles",
    feature = "gateway-email",
    feature = "gateway-sms",
    feature = "gateway-homeassistant",
))]
fn log_adapter_init_result<A, E: std::fmt::Display>(
    label: &str,
    result: Result<A, E>,
) -> Option<A> {
    match result {
        Ok(adapter) => Some(adapter),
        Err(e) => {
            println!("{label} 已启用但初始化失败：{e}");
            None
        }
    }
}

#[cfg(any(
    feature = "gateway-discord",
    feature = "gateway-slack",
    feature = "gateway-matrix",
    feature = "gateway-mattermost",
    feature = "gateway-signal",
    feature = "gateway-whatsapp",
    feature = "gateway-feishu",
    feature = "gateway-wecom",
    feature = "gateway-qqbot",
    feature = "gateway-bluebubbles",
    feature = "gateway-email",
    feature = "gateway-sms",
))]
async fn register_or_log_adapter<A, E>(
    gateway: &Gateway,
    name: &str,
    label: &str,
    result: Result<A, E>,
) where
    A: hermes_gateway::PlatformAdapter + 'static,
    E: std::fmt::Display,
{
    if let Some(adapter) = log_adapter_init_result(label, result) {
        gateway.register_adapter(name, Arc::new(adapter)).await;
    }
}
