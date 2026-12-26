//! Owned in-process gateway for the terminal application. No secondary executable.
use crate::{runtime::GatewayState, GatewayServer};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};
use waseemos_types::WaseemError;
pub struct GatewayService {
    state: Arc<GatewayState>,
    task: Option<JoinHandle<Result<(), WaseemError>>>,
    stop: Option<oneshot::Sender<()>>,
    pub address: std::net::SocketAddr,
}
impl GatewayService {
    pub async fn start(
        config: waseemos_config::WaseemosConfig,
        config_path: PathBuf,
        data_dir: PathBuf,
    ) -> Result<Self, WaseemError> {
        let host = match config.gateway.bind.as_str() {
            "loopback" | "localhost" => "127.0.0.1",
            host => host,
        };
        let listener = TcpListener::bind((host, config.gateway.port)).await?;
        let address = listener.local_addr()?;
        let lock = waseemos_infra::gateway_lock::acquire_lock(&data_dir.join("gateway.lock"))?;
        let state = GatewayState::new_with_config_path(config, data_dir, Some(config_path)).await?;
        if !address.ip().is_loopback()
            && state.auth.mode == crate::auth::ResolvedGatewayAuthMode::None
        {
            return Err(WaseemError::Config(
                "Network binding requires a gateway token or password".into(),
            ));
        }
        let (stop, stopped) = oneshot::channel();
        let serving = state.clone();
        let task = tokio::spawn(async move {
            let _lock = lock;
            GatewayServer::serve(listener, serving, async {
                let _ = stopped.await;
            })
            .await
        });
        Ok(Self {
            state,
            task: Some(task),
            stop: Some(stop),
            address,
        })
    }
    pub fn has_exited(&self) -> bool {
        self.task.as_ref().is_none_or(|task| task.is_finished())
    }
    pub fn is_running(&self) -> bool {
        self.task.as_ref().is_some_and(|task| !task.is_finished()) && !self.state.is_shutting_down()
    }
    pub async fn stop(&mut self) -> Result<(), WaseemError> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.state.begin_shutdown();
        self.state.abort_all_runs().await;
        if let Some(mut task) = self.task.take() {
            match tokio::time::timeout(Duration::from_secs(10), &mut task).await {
                Ok(result) => result.map_err(|e| WaseemError::Gateway(e.to_string()))??,
                Err(_) => {
                    task.abort();
                    let _ = task.await;
                    return Err(WaseemError::Gateway("Gateway shutdown timed out".into()));
                }
            }
        }
        Ok(())
    }
}
impl Drop for GatewayService {
    fn drop(&mut self) {
        self.state.begin_shutdown();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}
