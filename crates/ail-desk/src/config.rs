use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ail_engine::{Clock, SystemClock};
use ail_store::StoreConfig;
use ipnet::IpNet;
use serde::{Deserialize, Serialize};

use crate::error::DeskError;
use crate::shell::UiAssets;

pub(crate) const CONFIG_FILE: &str = "desk.toml";
const DAY_SECS: u64 = 24 * 60 * 60;
const JOB_LOG_DAYS: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Plane {
    Control,
    Readonly,
    Share,
    Join,
}

impl Plane {
    pub fn name(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Readonly => "readonly",
            Self::Share => "share",
            Self::Join => "join",
        }
    }

    fn forbids_wildcard(self) -> bool {
        matches!(self, Self::Control | Self::Share)
    }
}

#[derive(Debug, Clone)]
pub struct DeskConfig {
    pub data_dir: PathBuf,
    pub instance: String,
    pub listen: BTreeMap<Plane, Vec<SocketAddr>>,
    pub allow: BTreeMap<Plane, Vec<IpNet>>,
    pub clock: Arc<dyn Clock>,
    pub archive_retention: Option<Duration>,
    pub job_log_retention: Duration,
    pub ui: UiAssets,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeskToml {
    listen: PlaneLists<SocketAddr>,
    #[serde(default)]
    allow: OptionalPlaneLists<IpNet>,
    #[serde(default)]
    retention: RetentionDays,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RetentionDays {
    archive_days: Option<NonZeroU32>,
    job_log_days: Option<NonZeroU32>,
}

fn days(count: u32) -> Duration {
    Duration::from_secs(u64::from(count) * DAY_SECS)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaneLists<T> {
    control: Vec<T>,
    join: Vec<T>,
    #[serde(default = "Vec::new")]
    readonly: Vec<T>,
    #[serde(default = "Vec::new")]
    share: Vec<T>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionalPlaneLists<T> {
    #[serde(default = "Vec::new")]
    control: Vec<T>,
    #[serde(default = "Vec::new")]
    readonly: Vec<T>,
    #[serde(default = "Vec::new")]
    share: Vec<T>,
    #[serde(default = "Vec::new")]
    join: Vec<T>,
}

impl<T> Default for OptionalPlaneLists<T> {
    fn default() -> Self {
        Self {
            control: Vec::new(),
            readonly: Vec::new(),
            share: Vec::new(),
            join: Vec::new(),
        }
    }
}

fn by_plane<T>(lists: [(Plane, Vec<T>); 4]) -> BTreeMap<Plane, Vec<T>> {
    lists
        .into_iter()
        .filter(|(_, list)| !list.is_empty())
        .collect()
}

impl DeskConfig {
    pub fn load(data_dir: &Path, instance: &str) -> Result<DeskConfig, DeskError> {
        let path = data_dir.join(CONFIG_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(DeskError::ConfigMissing { path });
            }
            Err(e) => return Err(DeskError::io(format!("read {}", path.display()), e)),
        };
        let table: toml::Table = toml::from_str(&text).map_err(|e| DeskError::ConfigParse {
            path: path.clone(),
            message: e.to_string(),
        })?;
        let parsed: DeskToml =
            toml::Value::Table(table)
                .try_into()
                .map_err(|e: toml::de::Error| DeskError::ConfigSchema {
                    path: path.clone(),
                    message: e.to_string(),
                })?;
        for (plane, list) in [
            (Plane::Control, &parsed.listen.control),
            (Plane::Join, &parsed.listen.join),
        ] {
            if list.is_empty() {
                return Err(DeskError::ConfigSchema {
                    path,
                    message: format!("listen.{} must list at least one address", plane.name()),
                });
            }
        }
        let listen = parsed.listen;
        let allow = parsed.allow;
        let retention = parsed.retention;
        Ok(DeskConfig {
            data_dir: data_dir.to_path_buf(),
            instance: instance.to_string(),
            listen: by_plane([
                (Plane::Control, listen.control),
                (Plane::Readonly, listen.readonly),
                (Plane::Share, listen.share),
                (Plane::Join, listen.join),
            ]),
            allow: by_plane([
                (Plane::Control, allow.control),
                (Plane::Readonly, allow.readonly),
                (Plane::Share, allow.share),
                (Plane::Join, allow.join),
            ]),
            clock: Arc::new(SystemClock),
            archive_retention: retention.archive_days.map(|count| days(count.get())),
            job_log_retention: days(retention.job_log_days.map_or(JOB_LOG_DAYS, NonZeroU32::get)),
            ui: UiAssets::default(),
        })
    }

    pub fn store_config(&self) -> StoreConfig {
        StoreConfig {
            archive_retention: self.archive_retention,
            ..StoreConfig::new(self.data_dir.clone(), self.instance.clone())
        }
    }

    pub(crate) fn check_listen(&self) -> Result<(), DeskError> {
        for (plane, addrs) in &self.listen {
            for addr in addrs {
                if plane.forbids_wildcard() && addr.ip().is_unspecified() {
                    return Err(self.reject(DeskError::WildcardBindForbidden {
                        plane: *plane,
                        addr: *addr,
                    }));
                }
            }
        }
        let mut seen: HashMap<SocketAddr, Plane> = HashMap::new();
        for (plane, addrs) in &self.listen {
            for addr in addrs.iter().filter(|addr| addr.port() != 0) {
                if let Some(first) = seen.insert(*addr, *plane) {
                    return Err(self.reject(DeskError::ListenerAddressConflict {
                        plane: *plane,
                        addr: *addr,
                        detail: format!("{addr} is already listed for {}", first.name()),
                    }));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn reject(&self, err: DeskError) -> DeskError {
        if let DeskError::WildcardBindForbidden { plane, addr }
        | DeskError::ListenerAddressConflict { plane, addr, .. } = &err
        {
            tracing::error!(
                event = "desk.listen.rejected",
                instance = %self.instance,
                plane = plane.name(),
                addr = %addr,
                code = err.code(),
                detail = %err,
            );
        }
        err
    }
}
