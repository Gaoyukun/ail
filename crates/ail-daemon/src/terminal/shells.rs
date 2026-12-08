#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;

#[cfg(windows)]
pub(super) const DEFAULT_SHELL: &str = "powershell";
#[cfg(target_os = "linux")]
pub(super) const DEFAULT_SHELL: &str = "bash";

pub(super) fn shells() -> Vec<String> {
    shell_paths()
        .into_iter()
        .filter_map(|(name, path)| path.map(|_| name.to_owned()))
        .collect()
}

pub(super) fn shell(name: &str) -> Option<PathBuf> {
    shell_paths()
        .into_iter()
        .find_map(|(kind, path)| (kind == name).then_some(path).flatten())
}

fn shell_paths() -> [(&'static str, Option<PathBuf>); 2] {
    #[cfg(windows)]
    let (powershell, bash) = windows_shells();
    #[cfg(target_os = "linux")]
    let (powershell, bash) = (in_path("pwsh", &path_dirs()), bash());

    [("powershell", powershell), ("bash", bash)]
}

fn path_dirs() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .filter(|path| path.is_absolute())
        .collect()
}

fn in_path(executable: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter()
        .map(|dir| dir.join(executable))
        .find(|path| path.is_file())
}

#[cfg(target_os = "linux")]
fn bash() -> Option<PathBuf> {
    let path = Path::new("/bin/bash");
    path.is_file().then(|| path.to_owned())
}

#[cfg(windows)]
fn windows_shells() -> (Option<PathBuf>, Option<PathBuf>) {
    let dirs = path_dirs();
    let program_dirs: Vec<_> = ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    let powershell = in_path("pwsh.exe", &dirs)
        .or_else(|| {
            program_dirs
                .iter()
                .map(|root| root.join("PowerShell/7/pwsh.exe"))
                .find(|path| path.is_file())
        })
        .or_else(|| {
            let root = PathBuf::from(std::env::var_os("SystemRoot")?);
            let path = root.join("System32/WindowsPowerShell/v1.0/powershell.exe");
            path.is_file().then_some(path)
        });
    let git_dirs = program_dirs.iter().map(|dir| dir.join("Git"));
    (powershell, git_bash(git_dirs.chain(dirs)))
}

#[cfg(windows)]
fn git_bash(dirs: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    for dir in dirs {
        if dir
            .components()
            .any(|part| part.as_os_str().eq_ignore_ascii_case("WindowsApps"))
        {
            continue;
        }
        for root in dir.ancestors().take(3) {
            let bash = root.join("bin/bash.exe");
            if root.join("git-bash.exe").is_file() && bash.is_file() {
                return Some(bash);
            }
        }
    }
    None
}
