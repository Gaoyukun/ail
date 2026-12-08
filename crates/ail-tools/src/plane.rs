use serde_json::{Map, Value, json};

use crate::ctx::ToolCtx;
use crate::output::ToolError;
use crate::spec::{ALWAYS, HostParam, ToolSpec};

pub const AUTHZ_DENIED: &str = "AUTHZ_DENIED";
pub const HOST_PARAM: &str = "host";
const MACHINE_PARAM_SUFFIX: &str = "_host";

pub fn visible(spec: &ToolSpec, ctx: &ToolCtx) -> bool {
    (spec.permission == ALWAYS || ctx.permissions.contains(spec.permission))
        && (spec.host != HostParam::OnlyMulti || ctx.machine_set.is_multi())
}

pub fn listing(spec: &ToolSpec, ctx: &ToolCtx) -> Value {
    let mut schema = spec.params.clone();
    match spec.host {
        HostParam::Multi if ctx.machine_set.is_multi() => {
            schema["properties"][HOST_PARAM] = json!({
                "type": "string",
                "enum": ctx.machine_set.names(),
                "description": format!("Machine to run on (default {}).", ctx.machine_set.home()),
            });
        }
        HostParam::OnlyMulti => {
            let properties = schema["properties"]
                .as_object_mut()
                .unwrap_or_else(|| panic!("{} declares no parameter properties", spec.name));
            for (name, property) in properties.iter_mut() {
                if name.ends_with(MACHINE_PARAM_SUFFIX) {
                    property["enum"] = json!(ctx.machine_set.names());
                }
            }
        }
        HostParam::Multi | HostParam::Single => {}
    }
    json!({
        "name": spec.name,
        "description": spec.description,
        "inputSchema": schema,
    })
}

pub struct Authorized<'a> {
    pub spec: &'a ToolSpec,
    pub host: String,
}

pub fn authorize<'a>(
    specs: &'a [ToolSpec],
    ctx: &ToolCtx,
    tool: &str,
    args: &mut Map<String, Value>,
) -> Result<Authorized<'a>, ToolError> {
    let Some(spec) = specs
        .iter()
        .find(|spec| spec.name == tool && visible(spec, ctx))
    else {
        return Err(ToolError::new(
            AUTHZ_DENIED,
            format!("this session has no tool named {tool:?}"),
        ));
    };
    let home = ctx.machine_set.home().to_string();
    let host = match (spec.host, args.remove(HOST_PARAM)) {
        (HostParam::Multi, Some(Value::String(host))) if ctx.machine_set.contains(&host) => host,
        (HostParam::Multi, Some(other)) => {
            return Err(ToolError::new(
                AUTHZ_DENIED,
                format!(
                    "host {other} is not in this session's machine set {:?}",
                    ctx.machine_set.names()
                ),
            ));
        }
        (HostParam::Multi, None) => home,
        (_, Some(host)) => {
            args.insert(HOST_PARAM.to_string(), host);
            home
        }
        (_, None) => home,
    };
    Ok(Authorized { spec, host })
}
