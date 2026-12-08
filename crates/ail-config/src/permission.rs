use std::fmt;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    WorkspaceRead,
    WorkspaceWrite,
    GoalManage,
    WorkflowDispatch,
    ModuleDispatch,
    WorkflowControl,
    EventEmit,
    AssistantCall,
    ReportReview,
    ReportPresent,
    WorktreeManage,
    ObserveBoard,
    ObserveDetail,
    ObserveCatalog,
    SpecWrite,
    WorkflowVerify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Column {
    Worker,
    ModuleOwner,
    Architect,
    Session,
    Server,
    User,
}

const A: bool = true;
const F: bool = false;

const MATRIX: [(Permission, [bool; 6]); 16] = [
    (Permission::WorkspaceRead, [A, A, A, A, A, A]),
    (Permission::WorkspaceWrite, [A, A, A, A, F, A]),
    (Permission::GoalManage, [F, F, F, F, A, F]),
    (Permission::WorkflowDispatch, [F, A, A, F, A, F]),
    (Permission::ModuleDispatch, [F, F, A, F, F, F]),
    (Permission::WorkflowControl, [F, A, A, F, A, F]),
    (Permission::EventEmit, [A, A, A, A, F, A]),
    (Permission::AssistantCall, [A, A, A, F, F, A]),
    (Permission::ReportReview, [A, A, A, F, F, A]),
    (Permission::ReportPresent, [A, A, A, A, F, A]),
    (Permission::WorktreeManage, [A, A, A, F, F, A]),
    (Permission::ObserveBoard, [A, A, A, A, A, A]),
    (Permission::ObserveDetail, [A, A, A, A, A, A]),
    (Permission::ObserveCatalog, [A, A, A, A, A, A]),
    (Permission::SpecWrite, [F, F, A, F, F, A]),
    (Permission::WorkflowVerify, [F, A, A, F, F, A]),
];

impl Permission {
    pub const ALL: [Permission; 16] = [
        Permission::WorkspaceRead,
        Permission::WorkspaceWrite,
        Permission::GoalManage,
        Permission::WorkflowDispatch,
        Permission::ModuleDispatch,
        Permission::WorkflowControl,
        Permission::EventEmit,
        Permission::AssistantCall,
        Permission::ReportReview,
        Permission::ReportPresent,
        Permission::WorktreeManage,
        Permission::ObserveBoard,
        Permission::ObserveDetail,
        Permission::ObserveCatalog,
        Permission::SpecWrite,
        Permission::WorkflowVerify,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::WorkspaceRead => "workspace_read",
            Self::WorkspaceWrite => "workspace_write",
            Self::GoalManage => "goal_manage",
            Self::WorkflowDispatch => "workflow_dispatch",
            Self::ModuleDispatch => "module_dispatch",
            Self::WorkflowControl => "workflow_control",
            Self::EventEmit => "event_emit",
            Self::AssistantCall => "assistant_call",
            Self::ReportReview => "report_review",
            Self::ReportPresent => "report_present",
            Self::WorktreeManage => "worktree_manage",
            Self::ObserveBoard => "observe_board",
            Self::ObserveDetail => "observe_detail",
            Self::ObserveCatalog => "observe_catalog",
            Self::SpecWrite => "spec_write",
            Self::WorkflowVerify => "workflow_verify",
        }
    }

    pub fn parse(name: &str) -> Option<Permission> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }

    pub fn allowed_in(self, column: Column) -> bool {
        let row = MATRIX
            .iter()
            .find(|(permission, _)| *permission == self)
            .expect("every permission has a matrix row");
        row.1[column as usize]
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl Column {
    pub const ALL: [Column; 6] = [
        Column::Worker,
        Column::ModuleOwner,
        Column::Architect,
        Column::Session,
        Column::Server,
        Column::User,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::ModuleOwner => "module_owner",
            Self::Architect => "architect",
            Self::Session => "session",
            Self::Server => "server",
            Self::User => "user",
        }
    }

    pub fn parse(name: &str) -> Option<Column> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }
}

impl fmt::Display for Column {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}
