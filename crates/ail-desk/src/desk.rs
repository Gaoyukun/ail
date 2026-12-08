use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ail_engine::{Actor, Clock, Command, EngineError, Reply};
use ail_proto::{Msg, ProtoError};
use ail_store::{LogKind, Store};
use ail_telemetry::{ShardSink, Telemetry};
use ail_tools::{ToolCtx, ToolError, ToolOutput};
use serde_json::{Map, Value};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::api::{ControlApi, ReadApi, ShareApi};
use crate::cidr::Cidr;
use crate::config::{DeskConfig, Plane};
use crate::domain::Domain;
use crate::error::DeskError;
use crate::hub::Hub;
use crate::join;
use crate::mem::MemDialer;
use crate::push::{PUSH_BACKLOG, PushPort};
use crate::retention::Retention;
use crate::routes::{self, PlaneState};
use crate::shell::UiAssets;
use crate::tls::DeskTls;
use crate::ui_build::Ui;

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
const HOUSEKEEPING_CHECK: Duration = Duration::from_secs(60);
const TICK_RECHECK: Duration = Duration::from_secs(1);

pub struct Desk;

pub struct DeskHandle {
    planes: BTreeMap<Plane, Vec<SocketAddr>>,
    cancel: CancellationToken,
    servers: Vec<JoinHandle<io::Result<()>>>,
    housekeeping: JoinHandle<()>,
    ticker: JoinHandle<()>,
    live: TaskTracker,
    store: Store,
    hub: Arc<Hub>,
    push: PushPort,
}

impl Desk {
    pub fn received_messages() -> Vec<(&'static str, &'static str)> {
        let mut keys: Vec<_> = crate::zones::messages().into_keys().collect();
        keys.sort_unstable();
        keys
    }

    pub fn preflight(config: &DeskConfig) -> Result<(), DeskError> {
        config.check_listen()?;
        drop(Store::open(config.store_config())?);
        Ok(())
    }

    pub async fn start(mut config: DeskConfig) -> Result<DeskHandle, DeskError> {
        config.check_listen()?;
        let job_log_ms = i64::try_from(config.job_log_retention.as_millis())
            .map_err(|e| DeskError::io("read the job log retention", e))?;
        let assets = std::mem::take(&mut config.ui);
        let store_config = config.store_config();
        let store = tokio::task::spawn_blocking(move || Store::open(store_config))
            .await
            .map_err(|e| DeskError::io("open store", e))??;
        let push = PushPort::new(PUSH_BACKLOG);
        let prepared = prepare(&config, assets, store.clone(), push.clone()).await;
        let (hub, listeners) = match prepared {
            Ok(prepared) => prepared,
            Err(err) => {
                close_store(store).await?;
                return Err(err);
            }
        };
        let mut planes: BTreeMap<Plane, Vec<SocketAddr>> = BTreeMap::new();
        for (plane, addr, _) in &listeners {
            planes.entry(*plane).or_default().push(*addr);
        }
        let cancel = CancellationToken::new();
        let live = TaskTracker::new();
        let read = |access_mode| {
            Arc::new(ReadApi {
                instance: config.instance.clone(),
                access_mode,
                planes: planes.clone(),
                store: store.readonly(),
                domain: hub.domain().clone(),
                telemetry: hub.domain().telemetry().reader().clone(),
                push: push.clone(),
                ui: hub.ui().clone(),
                roster: hub.roster().clone(),
                tasks: live.clone(),
                stop: cancel.clone(),
            })
        };
        let control = Arc::new(ControlApi { hub: hub.clone() });
        let share = Arc::new(ShareApi {
            store: store.readonly(),
            ui: hub.ui().clone(),
        });
        let servers = listeners
            .into_iter()
            .map(|(plane, _, listener)| {
                let stop = cancel.clone();
                let allow = config
                    .allow
                    .get(&plane)
                    .into_iter()
                    .flatten()
                    .copied()
                    .collect();
                let cidr = Cidr::new(config.instance.clone(), plane, allow);
                let state = match plane {
                    Plane::Control => PlaneState::Control {
                        read: read(Plane::Control),
                        control: control.clone(),
                    },
                    Plane::Readonly => PlaneState::Readonly {
                        read: read(Plane::Readonly),
                    },
                    Plane::Share => PlaneState::Share(share.clone()),
                    Plane::Join => PlaneState::Join(hub.clone()),
                };
                let router = routes::router(state, cidr);
                if plane == Plane::Join {
                    return tokio::spawn(join::serve(listener, router, hub.clone(), stop));
                }
                let service = router.into_make_service_with_connect_info::<SocketAddr>();
                tokio::spawn(async move {
                    axum::serve(listener, service)
                        .with_graceful_shutdown(async move { stop.cancelled().await })
                        .await
                })
            })
            .collect();
        let retention = Retention::new(
            hub.clone(),
            config.instance.clone(),
            config.data_dir.clone(),
            config.clock.clone(),
            job_log_ms,
        );
        let housekeeping = tokio::spawn(housekeeping(
            store.clone(),
            retention,
            config.instance.clone(),
            cancel.clone(),
        ));
        let ticker = tokio::spawn(schedule_ticks(hub.clone(), config.clock.clone(), cancel.clone()));
        let planes_json = serde_json::to_string(&planes)
            .map_err(|e| DeskError::io("encode listener addresses", e))?;
        tracing::info!(
            event = "desk.ready",
            instance = %config.instance,
            version = VERSION,
            data_dir = %config.data_dir.display(),
            planes = %planes_json,
            ca_fingerprint = %hub.tls().fingerprint(),
        );
        Ok(DeskHandle {
            planes,
            cancel,
            servers,
            housekeeping,
            ticker,
            live,
            store,
            hub,
            push,
        })
    }
}

async fn prepare(
    config: &DeskConfig,
    assets: UiAssets,
    store: Store,
    push: PushPort,
) -> Result<(Arc<Hub>, Vec<(Plane, SocketAddr, TcpListener)>), DeskError> {
    let data_dir = config.data_dir.clone();
    let instance = config.instance.clone();
    let tls = tokio::task::spawn_blocking(move || DeskTls::load_or_create(&data_dir, &instance))
        .await
        .map_err(|e| DeskError::io("load the desk TLS credentials", e))??;
    let clock = config.clock.clone();
    let telemetry = Telemetry::new(
        Arc::new(ShardSink::new(store.clone())),
        store.readonly(),
        Arc::new(move || clock.now_ms()),
    );
    let domain = Domain::open(
        config.instance.clone(),
        store.clone(),
        telemetry,
        push.clone(),
        config.clock.clone(),
    )
    .await?;
    let ui = Ui::open(&config.instance, assets, &config.data_dir, &store).await?;
    let hub = Hub::new(config.instance.clone(), store, tls, domain.clone(), push, ui);
    hub.reset_states().await?;
    let listeners = bind_all(config).await?;
    domain.recover(&hub).await?;
    crate::zones::arm_switches(&hub).await?;
    Ok((hub, listeners))
}

impl DeskHandle {
    pub fn addrs(&self, plane: Plane) -> &[SocketAddr] {
        self.planes.get(&plane).map_or(&[], Vec::as_slice)
    }

    pub fn planes(&self) -> &BTreeMap<Plane, Vec<SocketAddr>> {
        &self.planes
    }

    pub fn ca_fingerprint(&self) -> &str {
        self.hub.tls().fingerprint()
    }

    pub fn push_port(&self) -> &PushPort {
        &self.push
    }

    pub fn mem_dialer(&self) -> MemDialer {
        MemDialer::new(&self.hub)
    }

    pub async fn request(&self, client: &str, msg: Msg) -> Result<Msg, ProtoError> {
        self.hub.request(client, msg).await
    }

    pub async fn call_tool(
        &self,
        ctx: &ToolCtx,
        name: &str,
        args: Map<String, Value>,
    ) -> Result<ToolOutput, ToolError> {
        self.hub.call_tool(ctx, name, args).await
    }

    pub async fn apply(&self, actor: Actor, command: Command) -> Result<Reply, EngineError> {
        let reply = self.hub.domain().apply_and_dispatch(&self.hub, actor, command).await?;
        crate::zones::announce_reply(&self.hub, &reply);
        Ok(reply)
    }

    pub async fn shutdown(self) -> Result<(), DeskError> {
        self.cancel.cancel();
        self.hub.shutdown().await;
        let mut failure = None;
        for server in self.servers {
            let outcome = match server.await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => Err(DeskError::io("listener stopped with an error", e)),
                Err(e) => Err(DeskError::io("listener task failed", e)),
            };
            if let Err(err) = outcome {
                failure.get_or_insert(err);
            }
        }
        if let Err(e) = self.housekeeping.await {
            failure.get_or_insert(DeskError::io("housekeeping task failed", e));
        }
        if let Err(e) = self.ticker.await {
            failure.get_or_insert(DeskError::io("tick scheduler task failed", e));
        }
        self.live.close();
        self.live.wait().await;
        drop(self.hub);
        close_store(self.store).await?;
        match failure {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

async fn housekeeping(
    store: Store,
    mut retention: Retention,
    instance: String,
    cancel: CancellationToken,
) {
    let mut ticks = tokio::time::interval(HOUSEKEEPING_CHECK);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = ticks.tick() => {}
        }
        for kind in [LogKind::Transcripts, LogKind::Telemetry] {
            if let Err(err) = store.rotate_due(kind).await {
                tracing::error!(
                    event = "desk.rotation_failed",
                    instance = %instance,
                    log_kind = kind.name(),
                    code = err.code(),
                    detail = %err,
                );
            }
        }
        retention.run_due(&cancel).await;
    }
}

fn tick_failed(hub: &Hub, step: &str, err: &EngineError) {
    tracing::error!(
        event = "desk.tick_failed",
        instance = %hub.instance(),
        step,
        code = %err.code,
        detail = %err.message,
    );
}

async fn schedule_ticks(hub: Arc<Hub>, clock: Arc<dyn Clock>, cancel: CancellationToken) {
    let domain = hub.domain().clone();
    loop {
        let wait = match domain.next_deadline().await {
            Ok(due) => due.map(|at| {
                let ms = u64::try_from((at - clock.now_ms()).max(0)).expect("a clamped wait is not negative");
                Duration::from_millis(ms).min(TICK_RECHECK)
            }),
            Err(err) => {
                tick_failed(&hub, "next_deadline", &err);
                None
            }
        };
        let due = async {
            match wait {
                Some(wait) => tokio::time::sleep(wait).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = cancel.cancelled() => return,
            () = domain.committed() => continue,
            () = due => {}
        }
        if let Err(err) = domain.tick(&hub).await {
            tick_failed(&hub, "tick", &err);
            tokio::select! {
                () = cancel.cancelled() => return,
                () = domain.committed() => {}
            }
        }
    }
}

async fn bind_all(config: &DeskConfig) -> Result<Vec<(Plane, SocketAddr, TcpListener)>, DeskError> {
    let mut bound = Vec::new();
    for (plane, addrs) in &config.listen {
        for addr in addrs {
            let listener = match TcpListener::bind(addr).await {
                Ok(listener) => listener,
                Err(e) if e.kind() == ErrorKind::AddrInUse => {
                    return Err(config.reject(DeskError::ListenerAddressConflict {
                        plane: *plane,
                        addr: *addr,
                        detail: e.to_string(),
                    }));
                }
                Err(e) => {
                    return Err(DeskError::io(format!("bind {} on {addr}", plane.name()), e));
                }
            };
            let local = listener
                .local_addr()
                .map_err(|e| DeskError::io(format!("read bound address of {}", plane.name()), e))?;
            tracing::info!(
                event = "desk.listen.bound",
                instance = %config.instance,
                plane = plane.name(),
                addr = %local,
            );
            bound.push((*plane, local, listener));
        }
    }
    Ok(bound)
}

async fn close_store(store: Store) -> Result<(), DeskError> {
    tokio::task::spawn_blocking(move || drop(store))
        .await
        .map_err(|e| DeskError::io("close store", e))
}
