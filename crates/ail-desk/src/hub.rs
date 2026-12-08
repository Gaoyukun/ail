use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ail_proto::{
    ErrBody, HarnessInfo, Hello, Inbound, JOIN_CODE_INVALID, JoinCode, LINK_CLOSED, Link, LinkConfig, Msg,
    NOT_IMPLEMENTED, PairRequest, PairResponse, ProtoError, Request, Transport, Welcome, accept,
    hex, negotiate, valid_client_name,
};
use ail_config::MAIN_LOCK_VIOLATION;
use ail_engine::zones::tools::machines::MachineDir;
use ail_tools::{ToolCtx, ToolError, ToolFn, ToolOutput};
use ail_store::{ConstraintKind, HotDb, Store, StoreError};
use futures_util::future::BoxFuture;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, OwnedMutexGuard, mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::domain::Domain;
use crate::error::DeskError;
use crate::push::{ChangeKind, Entity, InteractionKind, PushPort, Signal};
use crate::terminals::Terminals;
use crate::tls::DeskTls;
use crate::ui_build::Ui;
use crate::zones::{self, Receive};

struct Presence {
    harnesses: Vec<HarnessInfo>,
    home: String,
}

#[derive(Default)]
pub(crate) struct Roster {
    present: StdMutex<BTreeMap<String, Presence>>,
}

impl Roster {
    fn arrived(&self, client: &str, hello: &Hello) {
        self.present.lock().expect("roster mutex poisoned").insert(
            client.to_string(),
            Presence {
                harnesses: hello.harnesses.clone(),
                home: hello.home.clone(),
            },
        );
    }

    fn gone(&self, client: &str) {
        self.present.lock().expect("roster mutex poisoned").remove(client);
    }

    pub(crate) fn harnesses(&self, client: &str) -> Vec<HarnessInfo> {
        self.present
            .lock()
            .expect("roster mutex poisoned")
            .get(client)
            .map(|presence| presence.harnesses.clone())
            .unwrap_or_default()
    }

    pub(crate) fn home(&self, client: &str) -> Option<String> {
        self.present
            .lock()
            .expect("roster mutex poisoned")
            .get(client)
            .map(|presence| presence.home.clone())
    }

    pub(crate) fn online(&self) -> Vec<MachineDir> {
        self.present
            .lock()
            .expect("roster mutex poisoned")
            .iter()
            .map(|(name, presence)| MachineDir {
                name: name.clone(),
                cwd: presence.home.clone(),
            })
            .collect()
    }
}

pub(crate) use ail_proto::CLIENT_UNKNOWN;
pub(crate) use ail_engine::zones::tools::machines::CLIENT_OFFLINE;
pub(crate) const CLIENT_NAME_MISMATCH: &str = "CLIENT_NAME_MISMATCH";
pub(crate) const CLIENT_NAME_TAKEN: &str = "CLIENT_NAME_TAKEN";
pub(crate) const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";
const JOIN_CODE_TTL: Duration = Duration::from_secs(600);
const SECRET_BYTES: usize = 16;

pub(crate) fn new_effect_id() -> Result<String, ProtoError> {
    let mut bytes = [0u8; SECRET_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|e| ProtoError::new("IO", format!("draw a random effect id: {e}")))?;
    Ok(format!("fx_{}", hex(&bytes)))
}

pub(crate) fn now_ms() -> i64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the system clock is after 1970");
    i64::try_from(elapsed.as_millis()).expect("milliseconds since 1970 fit in i64")
}

struct Outgoing {
    msg: Msg,
    done: oneshot::Sender<Result<Msg, ProtoError>>,
}

#[derive(Default)]
struct Slot {
    conn: Option<(u64, Link)>,
    outbox: BTreeMap<String, Outgoing>,
    left: bool,
}

struct PendingCode {
    created_at: i64,
    expires_at: i64,
}

pub(crate) struct Refusal {
    pub(crate) status: u16,
    pub(crate) body: ErrBody,
}

impl Refusal {
    pub(crate) fn new(status: u16, code: &str, message: impl Into<String>) -> Refusal {
        Refusal {
            status,
            body: ErrBody::new(code, message),
        }
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Refusal {
        Refusal::new(400, INVALID_ARGUMENT, message)
    }

    pub(crate) fn io(context: impl Into<String>, err: impl std::fmt::Display) -> Refusal {
        let err = DeskError::io(context, err);
        Refusal::new(500, err.code(), err.to_string())
    }

    pub(crate) fn store(err: StoreError) -> Refusal {
        Refusal::new(500, err.code(), err.to_string())
    }

    pub(crate) fn and(mut self, other: Refusal) -> Refusal {
        self.body.message = format!("{}; {}", self.body.message, other.body.message);
        self
    }
}

impl From<StoreError> for Refusal {
    fn from(err: StoreError) -> Refusal {
        Refusal::store(err)
    }
}

enum PairFailure {
    Refused(Refusal),
    Store(StoreError),
}

impl From<StoreError> for PairFailure {
    fn from(err: StoreError) -> Self {
        PairFailure::Store(err)
    }
}

pub(crate) struct Hub {
    instance: String,
    store: Store,
    tls: DeskTls,
    domain: Arc<Domain>,
    push: PushPort,
    ui: Arc<Ui>,
    roster: Arc<Roster>,
    terminals: Terminals,
    acquiring: StdMutex<HashMap<String, Request>>,
    messages: HashMap<(&'static str, &'static str), Receive>,
    tools: BTreeMap<&'static str, ToolFn<Arc<Hub>>>,
    project_lanes: StdMutex<HashMap<String, Arc<Mutex<()>>>>,
    slots: Mutex<HashMap<String, Slot>>,
    codes: StdMutex<HashMap<String, PendingCode>>,
    next_conn: AtomicU64,
    tasks: TaskTracker,
    cancel: CancellationToken,
    ordered: StdMutex<Option<mpsc::UnboundedSender<BoxFuture<'static, ()>>>>,
}

impl Hub {
    pub(crate) fn new(
        instance: String,
        store: Store,
        tls: DeskTls,
        domain: Arc<Domain>,
        push: PushPort,
        ui: Arc<Ui>,
    ) -> Arc<Hub> {
        Arc::new(Hub {
            instance,
            store,
            tls,
            roster: domain.roster().clone(),
            domain,
            push,
            ui,
            terminals: Terminals::default(),
            acquiring: StdMutex::new(HashMap::new()),
            messages: zones::messages(),
            tools: zones::tools(),
            project_lanes: StdMutex::new(HashMap::new()),
            slots: Mutex::new(HashMap::new()),
            codes: StdMutex::new(HashMap::new()),
            next_conn: AtomicU64::new(1),
            tasks: TaskTracker::new(),
            cancel: CancellationToken::new(),
            ordered: StdMutex::new(None),
        })
    }

    pub(crate) fn instance(&self) -> &str {
        &self.instance
    }

    pub(crate) fn tls(&self) -> &DeskTls {
        &self.tls
    }

    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    pub(crate) fn ui(&self) -> &Arc<Ui> {
        &self.ui
    }

    pub(crate) fn roster(&self) -> &Arc<Roster> {
        &self.roster
    }

    pub(crate) fn domain(&self) -> &Arc<Domain> {
        &self.domain
    }

    pub(crate) fn terminals(&self) -> &Terminals {
        &self.terminals
    }

    pub(crate) fn acquiring(&self) -> std::sync::MutexGuard<'_, HashMap<String, Request>> {
        self.acquiring.lock().expect("acquiring mutex poisoned")
    }

    pub(crate) fn push(&self) -> &PushPort {
        &self.push
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub(crate) async fn stopped(&self) {
        self.cancel.cancelled().await;
    }

    pub(crate) async fn reset_states(&self) -> Result<(), DeskError> {
        let now = now_ms();
        self.store
            .write(HotDb::Desk, move |tx| {
                tx.execute(
                    "UPDATE clients SET state = 'offline', last_seen_at = ?1 WHERE state = 'online'",
                    params![now],
                )
                .map_err(StoreError::from)
            })
            .await
            .map(drop)
            .map_err(DeskError::from)
    }

    pub(crate) fn issue_code(&self) -> Result<(String, i64), DeskError> {
        let mut secret = [0u8; SECRET_BYTES];
        getrandom::fill(&mut secret)
            .map_err(|e| DeskError::io("draw a random join code", e))?;
        let code = JoinCode::new(self.tls.fingerprint(), &hex(&secret));
        let created_at = now_ms();
        let ttl = i64::try_from(JOIN_CODE_TTL.as_millis()).expect("TTL fits in i64");
        let expires_at = created_at + ttl;
        let mut codes = self.codes.lock().expect("join code mutex poisoned");
        codes.retain(|_, pending| pending.expires_at > created_at);
        codes.insert(
            code.hash(),
            PendingCode {
                created_at,
                expires_at,
            },
        );
        Ok((code.render(), expires_at))
    }

    pub(crate) async fn pair(&self, request: PairRequest) -> Result<PairResponse, Refusal> {
        if !valid_client_name(&request.name) {
            return Err(Refusal::new(
                400,
                INVALID_ARGUMENT,
                format!(
                    "client name {:?} must be 1-64 characters of letters, digits, '-', '_' or '.'",
                    request.name
                ),
            ));
        }
        let Some(code) = JoinCode::parse(&request.code) else {
            return Err(Refusal::new(422, JOIN_CODE_INVALID, "the join code is malformed"));
        };
        let hash = code.hash();
        let now = now_ms();
        let issued = {
            let codes = self.codes.lock().expect("join code mutex poisoned");
            codes
                .get(&hash)
                .map(|pending| (pending.created_at, pending.expires_at))
        };
        let Some((created_at, expires_at)) = issued else {
            return Err(Refusal::new(
                422,
                JOIN_CODE_INVALID,
                "the join code was not issued by this desk, was already used, or the desk restarted since",
            ));
        };
        if expires_at <= now {
            return Err(Refusal::new(422, JOIN_CODE_INVALID, "the join code expired"));
        }
        let public_key = decode_hex(&request.public_key).ok_or_else(|| {
            Refusal::new(400, INVALID_ARGUMENT, "public_key is not hexadecimal")
        })?;
        let (cert_pem, cert_fingerprint) = self
            .tls
            .sign_client(&request.name, public_key)
            .map_err(|e| Refusal::new(400, INVALID_ARGUMENT, e))?;
        let name = request.name.clone();
        let written = self
            .store
            .write(HotDb::Desk, move |tx| {
                let used: Option<i64> = tx
                    .query_row(
                        "SELECT used_at FROM join_codes WHERE code_hash = ?1",
                        params![hash],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(StoreError::from)?;
                if used.is_some() {
                    return Err(PairFailure::Refused(Refusal::new(
                        422,
                        JOIN_CODE_INVALID,
                        "the join code was already used",
                    )));
                }
                let taken: Option<String> = tx
                    .query_row(
                        "SELECT name FROM clients WHERE name = ?1",
                        params![request.name],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(StoreError::from)?;
                if taken.is_some() {
                    return Err(PairFailure::Refused(Refusal::new(
                        409,
                        CLIENT_NAME_TAKEN,
                        format!("a client named {} already joined", request.name),
                    )));
                }
                tx.execute(
                    "INSERT INTO clients (name, cert_fingerprint, is_main, state, os, arch, version, capabilities, joined_at, last_seen_at) \
                     VALUES (?1, ?2, 0, 'offline', ?3, ?4, ?5, '[]', ?6, ?6)",
                    params![request.name, cert_fingerprint, request.os, request.arch, request.version, now],
                )
                .map_err(StoreError::from)?;
                tx.execute(
                    "INSERT INTO join_codes (code_hash, client_name, created_at, expires_at, used_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![hash, request.name, created_at, expires_at, now],
                )
                .map_err(StoreError::from)?;
                Ok(hash)
            })
            .await;
        match written {
            Ok(hash) => {
                self.codes
                    .lock()
                    .expect("join code mutex poisoned")
                    .remove(&hash);
                self.push.changed(ChangeKind::Clients, Some(name.clone()));
                Ok(PairResponse {
                    client_name: name,
                    cert_pem,
                    ca_pem: self.tls.ca_pem().to_string(),
                })
            }
            Err(PairFailure::Refused(refusal)) => Err(refusal),
            Err(PairFailure::Store(err)) => Err(Refusal::new(500, err.code(), err.to_string())),
        }
    }

    pub(crate) async fn client_by_fingerprint(
        &self,
        fingerprint: &str,
    ) -> Result<Option<String>, StoreError> {
        let fingerprint = fingerprint.to_string();
        self.store
            .read(HotDb::Desk, move |conn| {
                conn.query_row(
                    "SELECT name FROM clients WHERE cert_fingerprint = ?1 AND state != 'left'",
                    params![fingerprint],
                    |row| row.get(0),
                )
                .optional()
                .map_err(StoreError::from)
            })
            .await
    }

    pub(crate) async fn leave(&self, client: &str) -> Result<Option<Link>, Refusal> {
        let mut slots = self.slots.lock().await;
        let name = client.to_string();
        let now = now_ms();
        let written = self
            .store
            .write(HotDb::Desk, move |tx| {
                tx.execute(
                    "UPDATE clients SET state = 'left', last_seen_at = ?2 WHERE name = ?1 AND state != 'left'",
                    params![name, now],
                )
                .map_err(StoreError::from)
            })
            .await;
        match written {
            Ok(1) => {}
            Ok(_) => {
                return Err(Refusal::new(
                    404,
                    CLIENT_UNKNOWN,
                    format!("no joined client named {client}; it never joined or already left"),
                ));
            }
            Err(StoreError::Constraint {
                kind: ConstraintKind::Check,
                message,
            }) => {
                return Err(Refusal::new(
                    409,
                    MAIN_LOCK_VIOLATION,
                    format!(
                        "{client} is the main client and cannot leave ({message}); register the main repository on another client first"
                    ),
                ));
            }
            Err(err) => return Err(Refusal::new(500, err.code(), err.to_string())),
        }
        let slot = slots.entry(client.to_string()).or_default();
        slot.left = true;
        let link = slot.conn.take().map(|(_, link)| link);
        for (effect_id, outgoing) in std::mem::take(&mut slot.outbox) {
            let failed = Err(ProtoError::new(
                CLIENT_UNKNOWN,
                format!("client {client} left the desk before effect {effect_id} finished"),
            ));
            if outgoing.done.send(failed).is_err() {
                tracing::debug!(
                    event = "link.request_abandoned",
                    instance = %self.instance,
                    client,
                    effect_id = %effect_id,
                );
            }
        }
        drop(slots);
        self.roster.gone(client);
        tracing::info!(
            event = "clients.left",
            instance = %self.instance,
            client,
            connected = link.is_some(),
        );
        self.push
            .changed(ChangeKind::Clients, Some(client.to_string()));
        Ok(link)
    }

    pub(crate) async fn call_tool(
        self: &Arc<Self>,
        ctx: &ToolCtx,
        name: &str,
        args: Map<String, Value>,
    ) -> Result<ToolOutput, ToolError> {
        let Some(run) = self.tools.get(name) else {
            return Err(ToolError::new(
                NOT_IMPLEMENTED,
                format!("the desk has no tool named {name:?}"),
            ));
        };
        run(self, ctx, args).await
    }

    pub(crate) async fn project_lane(&self, project: &str) -> OwnedMutexGuard<()> {
        let lane = self
            .project_lanes
            .lock()
            .expect("project lane mutex poisoned")
            .entry(project.to_string())
            .or_default()
            .clone();
        lane.lock_owned().await
    }

    pub(crate) fn spawn<F>(&self, task: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.tasks.spawn(task);
    }

    pub(crate) fn in_order<F>(&self, task: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut ordered = self.ordered.lock().expect("ordered lane mutex poisoned");
        let lane = ordered.get_or_insert_with(|| {
            let (lane, mut queued) = mpsc::unbounded_channel::<BoxFuture<'static, ()>>();
            let cancel = self.cancel.clone();
            self.tasks.spawn(async move {
                loop {
                    let next = tokio::select! {
                        _ = cancel.cancelled() => return,
                        next = queued.recv() => next,
                    };
                    let Some(task) = next else { return };
                    task.await;
                }
            });
            lane
        });
        if lane.send(Box::pin(task)).is_err() {
            tracing::warn!(
                event = "desk.ordered_dropped",
                instance = %self.instance,
                detail = "the ordered lane stopped with the desk",
            );
        }
    }
    pub(crate) async fn serve_link(self: Arc<Self>, transport: Box<dyn Transport>, client: String) {
        let (capacity, client_config) = match self.domain.welcome(&client).await {
            Ok(view) => view,
            Err(err) => {
                tracing::error!(
                    event = "link.rejected",
                    instance = %self.instance,
                    client = %client,
                    code = err.code(),
                    detail = %err,
                );
                return;
            }
        };
        let expected = client.clone();
        let policy = move |hello: &Hello| -> Result<Welcome, ErrBody> {
            if hello.client_name != expected {
                return Err(ErrBody::new(
                    CLIENT_NAME_MISMATCH,
                    format!(
                        "the certificate belongs to {expected}, but hello names {}",
                        hello.client_name
                    ),
                ));
            }
            let (proto, capabilities) = negotiate(hello)?;
            Ok(Welcome {
                proto,
                capabilities,
                capacity: capacity.clone(),
                config: client_config.clone(),
            })
        };
        let config = LinkConfig::new(self.instance.clone(), client.clone());
        let handshake = tokio::select! {
            _ = self.cancel.cancelled() => return,
            handshake = accept(transport, policy, config) => handshake,
        };
        let Ok((link, hello)) = handshake else {
            return;
        };
        let conn = self.next_conn.fetch_add(1, Ordering::SeqCst);
        if let Err(err) = self.online(&client, conn, &link, &hello).await {
            tracing::error!(
                event = "link.rejected",
                instance = %self.instance,
                client = %client,
                code = err.code(),
                detail = %err,
            );
            link.close(&format!("the desk could not record the client: {err}")).await;
            return;
        }
        let mut incoming = link.incoming();
        loop {
            let next = tokio::select! {
                _ = self.cancel.cancelled() => {
                    link.close("the desk is shutting down").await;
                    break;
                }
                next = incoming.next() => next,
            };
            match next {
                None => break,
                Some(inbound) => self.receive(&client, inbound),
            }
        }
        self.offline(&client, conn).await;
    }

    fn receive(self: &Arc<Self>, client: &str, inbound: Inbound) {
        let key = match &inbound {
            Inbound::Request(request) => (request.msg.fam(), request.msg.t()),
            Inbound::Oneway(msg) => (msg.fam(), msg.t()),
        };
        match (self.messages.get(&key), inbound) {
            (Some(Receive::Request(handle)), Inbound::Request(request)) => handle(self, client, request),
            (Some(Receive::Oneway(handle)), Inbound::Oneway(msg)) => handle(self, client, msg),
            (_, Inbound::Request(request)) => self.unhandled(client, request),
            (_, Inbound::Oneway(msg)) => {
                tracing::warn!(
                    event = "link.unhandled",
                    instance = %self.instance,
                    client = %client,
                    fam = msg.fam(),
                    t = msg.t(),
                );
            }
        }
    }

    fn unhandled(&self, client: &str, request: Request) {
        let body = ErrBody::new(
            NOT_IMPLEMENTED,
            format!(
                "the desk has no handler for {}.{}",
                request.msg.fam(),
                request.msg.t()
            ),
        );
        self.replied(client, request.fail(body));
    }

    pub(crate) fn replied(&self, client: &str, sent: Result<(), ProtoError>) {
        if let Err(err) = sent {
            tracing::warn!(
                event = "link.reply_failed",
                instance = %self.instance,
                client,
                code = %err.code,
                detail = %err,
            );
        }
    }

    async fn online(
        self: &Arc<Self>,
        client: &str,
        conn: u64,
        link: &Link,
        hello: &Hello,
    ) -> Result<(), DeskError> {
        let mut slots = self.slots.lock().await;
        let capabilities = serde_json::to_string(link.caps())
            .map_err(|e| DeskError::io("encode capabilities", e))?;
        let name = client.to_string();
        let os = hello.os.clone();
        let arch = hello.arch.clone();
        let version = hello.binary.clone();
        let switch_id = hello.switch_id.clone();
        let now = now_ms();
        let (updated, seen) = self
            .store
            .write(HotDb::Desk, move |tx| {
                let updated = tx
                    .execute(
                        "UPDATE clients SET state = 'online', os = ?2, arch = ?3, version = ?4, capabilities = ?5, last_seen_at = ?6 \
                         WHERE name = ?1 AND state != 'left'",
                        params![name, os, arch, version, capabilities, now],
                    )
                    .map_err(StoreError::from)?;
                let seen = zones::switch_link_up(tx, &name, switch_id.as_deref())?;
                Ok::<_, StoreError>((updated, seen))
            })
            .await?;
        zones::switch_seen(self, client, seen);
        if updated != 1 {
            return Err(DeskError::io(
                format!("mark {client} online"),
                format!("{updated} rows matched"),
            ));
        }
        let slot = slots.entry(client.to_string()).or_default();
        if let Some((_, old)) = slot.conn.replace((conn, link.clone())) {
            tokio::spawn(async move { old.close("superseded by a newer connection").await });
        }
        for (effect_id, outgoing) in &slot.outbox {
            self.deliver(client, effect_id.clone(), link.clone(), outgoing.msg.clone());
        }
        self.roster.arrived(client, hello);
        self.push
            .changed(ChangeKind::Clients, Some(client.to_string()));
        self.push.interaction(Signal::new(
            InteractionKind::ClientOnline,
            Entity::Client {
                name: client.to_string(),
            },
            Entity::Desk,
            None,
            json!({ "version": hello.binary }),
        ));
        Ok(())
    }

    async fn offline(&self, client: &str, conn: u64) {
        let mut slots = self.slots.lock().await;
        let Some(slot) = slots.get_mut(client) else {
            return;
        };
        if !matches!(&slot.conn, Some((current, _)) if *current == conn) {
            return;
        }
        slot.conn = None;
        self.roster.gone(client);
        let name = client.to_string();
        let now = now_ms();
        let stopping = self.is_stopping();
        let written = self
            .store
            .write(HotDb::Desk, move |tx| {
                tx.execute(
                    "UPDATE clients SET state = 'offline', last_seen_at = ?2 WHERE name = ?1 AND state = 'online'",
                    params![name, now],
                )
                .map_err(StoreError::from)?;
                match stopping {
                    true => Ok(zones::SwitchSeen::Quiet),
                    false => zones::switch_link_down(tx, &name),
                }
            })
            .await;
        match written {
            Ok(seen) => zones::switch_seen(self, client, seen),
            Err(err) => tracing::error!(
                event = "clients.state_write_failed",
                instance = %self.instance,
                client,
                state = "offline",
                code = err.code(),
                detail = %err,
            ),
        }
        self.push
            .changed(ChangeKind::Clients, Some(client.to_string()));
        self.push.interaction(Signal::new(
            InteractionKind::ClientOffline,
            Entity::Client {
                name: client.to_string(),
            },
            Entity::Desk,
            None,
            json!({}),
        ));
    }

    pub(crate) async fn with_link_state<T, F, Fut>(&self, client: &str, op: F) -> T
    where
        F: FnOnce(bool) -> Fut,
        Fut: Future<Output = T>,
    {
        let slots = self.slots.lock().await;
        let online = slots.get(client).is_some_and(|slot| slot.conn.is_some());
        let done = op(online).await;
        drop(slots);
        done
    }

    fn deliver(self: &Arc<Self>, client: &str, effect_id: String, link: Link, msg: Msg) {
        let hub = self.clone();
        let client = client.to_string();
        self.tasks.spawn(async move {
            let result = link.request(msg).await;
            if let Err(err) = &result
                && err.code == LINK_CLOSED
                && !err.remote
            {
                return;
            }
            let mut slots = hub.slots.lock().await;
            let finished = slots
                .get_mut(&client)
                .and_then(|slot| slot.outbox.remove(&effect_id));
            if let Some(outgoing) = finished
                && outgoing.done.send(result).is_err()
            {
                tracing::debug!(
                    event = "link.request_abandoned",
                    instance = %hub.instance,
                    client = %client,
                    effect_id = %effect_id,
                );
            }
        });
    }

    pub(crate) async fn request(
        self: &Arc<Self>,
        client: &str,
        mut msg: Msg,
    ) -> Result<Msg, ProtoError> {
        if !msg.ty().effect {
            return self.link(client).await?.request(msg).await;
        }
        self.joined(client).await?;
        let effect_id = match msg.effect_id() {
            Some(effect_id) => effect_id.to_string(),
            None => {
                let effect_id = new_effect_id()?;
                msg.set_effect_id(&effect_id);
                effect_id
            }
        };
        let (done, answer) = oneshot::channel();
        {
            let mut slots = self.slots.lock().await;
            let slot = slots.entry(client.to_string()).or_default();
            if slot.left {
                return Err(ProtoError::new(
                    CLIENT_UNKNOWN,
                    format!("client {client} left the desk"),
                ));
            }
            if slot.outbox.contains_key(&effect_id) {
                return Err(ProtoError::new(
                    "IDEMPOTENCY_CONFLICT",
                    format!("effect {effect_id} is already pending for {client}"),
                ));
            }
            slot.outbox.insert(
                effect_id.clone(),
                Outgoing {
                    msg: msg.clone(),
                    done,
                },
            );
            if let Some((_, link)) = &slot.conn {
                self.deliver(client, effect_id, link.clone(), msg);
            }
        }
        match answer.await {
            Ok(result) => result,
            Err(_) => Err(ProtoError::new(
                LINK_CLOSED,
                "the desk stopped before the effect finished",
            )),
        }
    }

    pub(crate) async fn link(&self, client: &str) -> Result<Link, ProtoError> {
        self.joined(client).await?;
        let slots = self.slots.lock().await;
        slots
            .get(client)
            .and_then(|slot| slot.conn.as_ref())
            .map(|(_, link)| link.clone())
            .ok_or_else(|| {
                ProtoError::new(
                    CLIENT_OFFLINE,
                    format!("client {client} is not connected"),
                )
            })
    }

    async fn joined(&self, client: &str) -> Result<(), ProtoError> {
        match self.client_known(client).await? {
            Some(_) => Ok(()),
            None => Err(ProtoError::new(
                CLIENT_UNKNOWN,
                format!("no client named {client} has joined"),
            )),
        }
    }

    async fn client_known(&self, client: &str) -> Result<Option<String>, ProtoError> {
        let name = client.to_string();
        self.store
            .read(HotDb::Desk, move |conn| {
                conn.query_row(
                    "SELECT name FROM clients WHERE name = ?1 AND state != 'left'",
                    params![name],
                    |row| row.get(0),
                )
                .optional()
                .map_err(StoreError::from)
            })
            .await
            .map_err(|e: StoreError| ProtoError::new(e.code(), e.to_string()))
    }

    pub(crate) async fn shutdown(&self) {
        self.cancel.cancel();
        self.tasks.close();
        self.tasks.wait().await;
        let mut slots = self.slots.lock().await;
        for slot in slots.values_mut() {
            slot.outbox.clear();
        }
    }
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}
