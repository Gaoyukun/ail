use std::env;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;

use super::{BIN_DIR, PID_FILE, Resident, Stopped, run, utf8};
use crate::error::{DaemonError, NOT_INSTALLED, SERVICE_FAILED};

pub(super) const LAUNCHER: [(&str, &str); 2] = [
    ("vbs", include_str!("launcher.vbs")),
    ("ps1", include_str!("launcher.ps1")),
];
pub(super) const SCRIPT: &str = "ps1";
pub(super) const ENTRY: &str = "vbs";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const TASK_QUERY: &str = r#"
$task = @(Get-ScheduledTask | Where-Object { $_.TaskPath -eq '\' -and $_.TaskName -eq $env:AIL_TASK })
"#;

const TASK_ACTION: &str = r#"
if ($task.Count -eq 0) { 'null' } else {
    $actions = @($task[0].Actions)
    ConvertTo-Json -Compress @{ actions = $actions.Count; execute = [string]$actions[0].Execute; arguments = [string]$actions[0].Arguments; dir = [string]$actions[0].WorkingDirectory }
}
"#;

const REGISTER: &str = r#"
$user = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
$action = New-ScheduledTaskAction -Execute 'wscript.exe' -Argument $env:AIL_ARGUMENTS -WorkingDirectory $env:AIL_DIR
$logon = New-ScheduledTaskTrigger -AtLogOn -User $user
$principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew -StartWhenAvailable -Hidden -Priority 4
$registered = Register-ScheduledTask -TaskName $env:AIL_TASK -TaskPath '\' -Action $action -Trigger $logon -Principal $principal -Settings $settings
Start-ScheduledTask -InputObject $registered
"#;

const STOP: &str = r#"
$task = $task[0]
Disable-ScheduledTask -InputObject $task | Out-Null
if (Test-Path -LiteralPath $env:AIL_PID_FILE) {
    $launcher = [int]([IO.File]::ReadAllText($env:AIL_PID_FILE).Trim())
    $process = Get-CimInstance Win32_Process -Filter "ProcessId = $launcher"
    if ($null -ne $process -and $null -ne $process.CommandLine -and
        $process.CommandLine.IndexOf($env:AIL_SCRIPT, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
        & "$env:SystemRoot\System32\taskkill.exe" /PID $launcher /T /F | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "taskkill /PID $launcher /T /F exited $LASTEXITCODE" }
    }
}
Stop-ScheduledTask -InputObject $task
Unregister-ScheduledTask -InputObject $task -Confirm:$false
$deadline = [DateTime]::UtcNow.AddSeconds(10)
do {
    $left = @(Get-CimInstance Win32_Process | Where-Object {
        $_.ExecutablePath -eq $env:AIL_BIN -or ($null -ne $_.CommandLine -and
            $_.CommandLine.IndexOf($env:AIL_LAUNCHERS, [StringComparison]::OrdinalIgnoreCase) -ge 0)
    } | ForEach-Object { 'pid {0}: {1}' -f $_.ProcessId, $_.CommandLine })
    if ($left.Count -eq 0) { break }
    Start-Sleep -Milliseconds 200
} while ([DateTime]::UtcNow -lt $deadline)
ConvertTo-Json -Compress -InputObject @($left)
"#;

pub(super) fn line_endings(text: &str) -> String {
    text.replace('\n', "\r\n")
}

fn system32() -> Result<PathBuf, DaemonError> {
    env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32"))
        .ok_or_else(|| DaemonError::new(SERVICE_FAILED, "SystemRoot is not set"))
}

fn powershell(label: &str, script: &str, vars: &[(&str, &str)]) -> Result<String, DaemonError> {
    let script = format!(
        "$ErrorActionPreference = 'Stop'\n[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n{script}"
    );
    let encoded = STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let mut command = Command::new(system32()?.join("WindowsPowerShell/v1.0/powershell.exe"));
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded,
        ])
        .envs(vars.iter().copied())
        .creation_flags(CREATE_NO_WINDOW);
    run(&format!("powershell {label}"), command)
}

#[derive(Deserialize)]
struct TaskAction {
    actions: usize,
    execute: String,
    arguments: String,
    dir: String,
}

fn task_action(service: &str) -> Result<Option<TaskAction>, DaemonError> {
    let output = powershell(
        &format!("Get-ScheduledTask {service}"),
        &format!("{TASK_QUERY}{TASK_ACTION}"),
        &[("AIL_TASK", service)],
    )?;
    serde_json::from_str(output.trim()).map_err(|e| {
        DaemonError::new(
            SERVICE_FAILED,
            format!("read scheduled task {service}: {e}: {output:?}"),
        )
    })
}

fn arguments(resident: Resident, dir: &Path, instance: &str) -> Result<String, DaemonError> {
    let launcher = dir.join(resident.launcher_file(ENTRY));
    Ok(format!(
        "//B //Nologo \"{}\" \"{instance}\"",
        utf8(&launcher, "launcher")?
    ))
}

pub(super) fn installed(service: &str) -> Result<bool, DaemonError> {
    Ok(task_action(service)?.is_some())
}

pub(super) fn register(
    resident: Resident,
    service: &str,
    dir: &Path,
    instance: &str,
) -> Result<(), DaemonError> {
    powershell(
        &format!("Register-ScheduledTask {service}"),
        REGISTER,
        &[
            ("AIL_TASK", service),
            ("AIL_DIR", utf8(dir, "directory")?),
            ("AIL_ARGUMENTS", &arguments(resident, dir, instance)?),
        ],
    )?;
    Ok(())
}

pub(super) fn unregister(
    resident: Resident,
    service: &str,
    instance: &str,
) -> Result<Stopped, DaemonError> {
    let Some(action) = task_action(service)? else {
        return Err(DaemonError::new(
            NOT_INSTALLED,
            format!("{service} is not installed: there is no scheduled task \\{service}"),
        ));
    };
    let dir = PathBuf::from(&action.dir);
    let expected = arguments(resident, &dir, instance)?;
    if action.actions != 1
        || !action.execute.eq_ignore_ascii_case("wscript.exe")
        || action.arguments != expected
    {
        return Err(DaemonError::new(
            SERVICE_FAILED,
            format!(
                "scheduled task \\{service} runs {:?} {:?} in {:?} ({} actions), not wscript.exe {expected:?}; it was not installed by ail {} install and is left as is",
                action.execute,
                action.arguments,
                action.dir,
                action.actions,
                resident.role()
            ),
        ));
    }
    let launchers = format!("{}\\{}-launcher.", utf8(&dir, "directory")?, resident.role());
    let output = powershell(
        &format!("stop and unregister scheduled task {service}"),
        &format!("{TASK_QUERY}{STOP}"),
        &[
            ("AIL_TASK", service),
            ("AIL_PID_FILE", utf8(&dir.join(PID_FILE), "pid file")?),
            (
                "AIL_SCRIPT",
                utf8(&dir.join(resident.launcher_file(SCRIPT)), "launcher")?,
            ),
            (
                "AIL_BIN",
                utf8(&dir.join(BIN_DIR).join("ail.exe"), "binary")?,
            ),
            ("AIL_LAUNCHERS", &launchers),
        ],
    )?;
    let left: Vec<String> = serde_json::from_str(output.trim()).map_err(|e| {
        DaemonError::new(
            SERVICE_FAILED,
            format!("read the processes left by {service}: {e}: {output:?}"),
        )
    })?;
    Ok(Stopped { dir, left })
}
