use std::sync::Arc;

use axum::Router;
use axum::middleware::from_fn_with_state;
use axum::routing::MethodRouter;

use crate::api::{ControlApi, ReadApi, ShareApi};
use crate::cidr::{self, Cidr};
use crate::config::Plane::{self, Control, Join, Readonly, Share};
use crate::hub::Hub;
use crate::join;
use crate::origin;
use crate::zones;

pub(crate) enum Handler {
    Read(MethodRouter<Arc<ReadApi>>),
    Control(MethodRouter<Arc<ControlApi>>),
    Share(MethodRouter<Arc<ShareApi>>),
    Join(MethodRouter<Arc<Hub>>),
}

pub(crate) struct Route {
    path: &'static str,
    planes: &'static [Plane],
    handler: Handler,
}

pub(crate) fn route(path: &'static str, planes: &'static [Plane], handler: Handler) -> Route {
    Route {
        path,
        planes,
        handler,
    }
}

pub(crate) enum PlaneState {
    Control {
        read: Arc<ReadApi>,
        control: Arc<ControlApi>,
    },
    Readonly {
        read: Arc<ReadApi>,
    },
    Share(Arc<ShareApi>),
    Join(Arc<Hub>),
}

impl PlaneState {
    fn plane(&self) -> Plane {
        match self {
            Self::Control { .. } => Control,
            Self::Readonly { .. } => Readonly,
            Self::Share(_) => Share,
            Self::Join(_) => Join,
        }
    }
}

fn mount(state: &PlaneState, route: Route) -> MethodRouter {
    match (state, route.handler) {
        (
            PlaneState::Control { read, .. } | PlaneState::Readonly { read },
            Handler::Read(handler),
        ) => handler.with_state(read.clone()),
        (PlaneState::Control { control, .. }, Handler::Control(handler)) => {
            handler.with_state(control.clone())
        }
        (PlaneState::Share(share), Handler::Share(handler)) => handler.with_state(share.clone()),
        (PlaneState::Join(hub), Handler::Join(handler)) => handler.with_state(hub.clone()),
        _ => panic!(
            "route {} is declared on the {} plane, but its handler needs the state of another plane",
            route.path,
            state.plane().name()
        ),
    }
}

pub(crate) fn router(state: PlaneState, cidr: Cidr) -> Router {
    let plane = state.plane();
    let mut router = zones::routes()
        .into_iter()
        .filter(|route| route.planes.contains(&plane))
        .fold(Router::new(), |router, route| {
            let path = route.path;
            router.route(path, mount(&state, route))
        });
    if let PlaneState::Join(hub) = &state {
        router = router.route_layer(from_fn_with_state(hub.clone(), join::cert_guard));
    }
    if matches!(plane, Control | Readonly) {
        router = router.layer(from_fn_with_state(plane, origin::guard));
    }
    router.layer(from_fn_with_state(Arc::new(cidr), cidr::guard))
}
