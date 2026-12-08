use std::path::PathBuf;
use std::sync::Arc;

use ail_git::{GitError, GitOps, Landing};
use ail_proto::{
    ErrBody, Msg, Request, WorktreeAdd, WorktreeAdded, WorktreeDiscard, WorktreeInspect,
    WorktreeInspected, WorktreeLand, WorktreeLanded,
};
use serde::de::DeserializeOwned;

use crate::daemon::Running;
use crate::error::{INVALID_ARGUMENT, IO};
use crate::projects;
use crate::zones::{Messages, Receive};

pub(crate) fn messages() -> Messages {
    vec![
        (("project", "worktree_add"), Receive::Request(add)),
        (("project", "inspect"), Receive::Request(inspect)),
        (("project", "land"), Receive::Request(land)),
        (("project", "discard"), Receive::Request(discard)),
    ]
}

trait Effect: DeserializeOwned + Send + 'static {
    const WRITES: bool;
    fn effect_id(&self) -> &str;
    fn project(&self) -> &str;
    fn perform(self, git: &dyn GitOps, repo: PathBuf) -> Result<Msg, ErrBody>;
}

fn refused(err: GitError) -> ErrBody {
    ErrBody::new(err.code, err.message)
}

fn reply(t: &str, body: impl serde::Serialize) -> Result<Msg, ErrBody> {
    Msg::new("project", t, body).map_err(|e| e.body())
}

fn path_text(path: PathBuf) -> Result<String, ErrBody> {
    path.into_os_string().into_string().map_err(|path| {
        ErrBody::new(
            INVALID_ARGUMENT,
            format!("worktree path {} is not UTF-8", PathBuf::from(path).display()),
        )
    })
}

impl Effect for WorktreeAdd {
    const WRITES: bool = true;

    fn effect_id(&self) -> &str {
        &self.effect_id
    }

    fn project(&self) -> &str {
        &self.project
    }

    fn perform(self, git: &dyn GitOps, repo: PathBuf) -> Result<Msg, ErrBody> {
        let worktree = git.worktree_add(&repo, &self.name, &self.base).map_err(refused)?;
        let added = WorktreeAdded {
            path: path_text(worktree.path)?,
            branch: worktree.branch,
            base: worktree.base,
        };
        reply("worktree", added)
    }
}

impl Effect for WorktreeInspect {
    const WRITES: bool = false;

    fn effect_id(&self) -> &str {
        &self.effect_id
    }

    fn project(&self) -> &str {
        &self.project
    }

    fn perform(self, git: &dyn GitOps, repo: PathBuf) -> Result<Msg, ErrBody> {
        let inspection = git.inspect(&repo, &self.name, &self.base).map_err(refused)?;
        let inspected = WorktreeInspected {
            head: inspection.head,
            clean: inspection.clean,
            changed_paths: inspection.changed_paths,
        };
        reply("inspected", inspected)
    }
}

impl Effect for WorktreeLand {
    const WRITES: bool = true;

    fn effect_id(&self) -> &str {
        &self.effect_id
    }

    fn project(&self) -> &str {
        &self.project
    }

    fn perform(self, git: &dyn GitOps, repo: PathBuf) -> Result<Msg, ErrBody> {
        let landing = Landing {
            worktree_id: self.worktree_id,
            target: self.target,
            expected_head: self.expected_head,
            message: self.message,
        };
        let commit = git.land(&repo, &self.name, &landing).map_err(refused)?;
        reply("landed", WorktreeLanded { commit })
    }
}

impl Effect for WorktreeDiscard {
    const WRITES: bool = true;

    fn effect_id(&self) -> &str {
        &self.effect_id
    }

    fn project(&self) -> &str {
        &self.project
    }

    fn perform(self, git: &dyn GitOps, repo: PathBuf) -> Result<Msg, ErrBody> {
        git.discard(&repo, &self.name).map_err(refused)?;
        Msg::ok("project").map_err(|e| e.body())
    }
}

fn add(running: &Arc<Running>, request: Request) {
    serve::<WorktreeAdd>(running, request);
}

fn inspect(running: &Arc<Running>, request: Request) {
    serve::<WorktreeInspect>(running, request);
}

fn land(running: &Arc<Running>, request: Request) {
    serve::<WorktreeLand>(running, request);
}

fn discard(running: &Arc<Running>, request: Request) {
    serve::<WorktreeDiscard>(running, request);
}

fn serve<E: Effect>(running: &Arc<Running>, request: Request) {
    let running = running.clone();
    tokio::spawn(async move {
        let body: E = match request.msg.parse() {
            Ok(body) => body,
            Err(err) => return running.answer(request, Err(err.body())),
        };
        let source = format!("{}.{}", request.msg.fam(), request.msg.t());
        let effect_id = body.effect_id().to_string();
        let outcome = tokio::select! {
            _ = running.cancel.cancelled() => return,
            outcome = running.ledger.run(&effect_id, || perform(&running, &source, body)) => outcome,
        };
        running.answer(request, outcome);
    });
}

async fn perform<E: Effect>(running: &Running, source: &str, body: E) -> Result<Msg, ErrBody> {
    let repo = projects::project_dir(&running.projects_dir, body.project())?;
    let slot = if E::WRITES {
        Some(running.project_git.acquire(body.project(), source, body.effect_id()).await)
    } else {
        None
    };
    let git = running.config.git.clone();
    let what = format!("the git task for {}", body.effect_id());
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        body.perform(&*git, repo)
    })
    .await
    .map_err(|e| ErrBody::new(IO, format!("{what} failed: {e}")))?
}
