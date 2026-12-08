use futures_util::future::BoxFuture;
use serde_json::{Map, Value};

use crate::ctx::ToolCtx;
use crate::host::ToolHost;
use crate::output::{ToolError, ToolOutput};

pub const ALWAYS: &str = "always";

pub type ToolFn<H> = for<'a> fn(
    &'a H,
    &'a ToolCtx,
    Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostParam {
    Single,
    Multi,
    OnlyMulti,
}

#[derive(Debug, Clone, Copy)]
pub enum ToolExec {
    Daemon(ToolFn<ToolHost>),
    Desk,
}

#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: &'static str,
    pub permission: &'static str,
    pub description: String,
    pub params: Value,
    pub host: HostParam,
    pub output_max_bytes: usize,
    pub exec: ToolExec,
}
