#[cfg(target_os = "linux")]
use std::fs;

/// Parent pid from `/proc/<pid>/stat` (field 4; the comm field may contain spaces).
#[cfg(target_os = "linux")]
fn parent_of(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = &stat[stat.rfind(')')? + 1..];
    after_comm.split_whitespace().nth(1)?.parse().ok()
}

/// What macOS keeps on process `pid`: its parent and its name.
#[cfg(target_os = "macos")]
fn bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is valid for writes of `size` bytes.
    let got = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    (got == size).then_some(info)
}

#[cfg(target_os = "macos")]
fn parent_of(pid: u32) -> Option<u32> {
    bsd_info(pid).map(|i| i.pbi_ppid)
}

/// True if `ancestor` is a strict ancestor of `pid`.
pub fn is_ancestor(ancestor: u32, pid: u32) -> bool {
    let mut cur = pid;
    while let Some(parent) = parent_of(cur) {
        if parent == ancestor {
            return true;
        }
        if parent <= 1 {
            return false;
        }
        cur = parent;
    }
    false
}

/// The name of process `pid`, as the kernel keeps it.
#[cfg(target_os = "linux")]
fn name_of(pid: u32) -> Option<String> {
    Some(
        fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()?
            .trim()
            .to_string(),
    )
}

#[cfg(target_os = "macos")]
fn name_of(pid: u32) -> Option<String> {
    let info = bsd_info(pid)?;
    // pbi_name is the longer name; pbi_comm is cut at 16 bytes.
    let name = if info.pbi_name[0] != 0 {
        &info.pbi_name[..]
    } else {
        &info.pbi_comm[..]
    };
    let bytes: Vec<u8> = name
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The agent a hook `pid` runs under: its nearest ancestor named `program`,
/// or else the nearest that is not a shell (a hook's command is often run
/// through one).
pub fn agent_above(pid: u32, program: &str) -> u32 {
    let mut above = Vec::new();
    let mut cur = pid;
    while let Some(parent) = parent_of(cur).filter(|p| *p > 1) {
        above.push(parent);
        cur = parent;
    }
    let named = |want: &dyn Fn(&str) -> bool| {
        above
            .iter()
            .copied()
            .find(|p| name_of(*p).is_some_and(|n| want(&n)))
    };
    let shell = |n: &str| matches!(n, "sh" | "bash" | "zsh" | "dash" | "fish");
    named(&|n| n == program)
        .or_else(|| named(&|n| !shell(n)))
        .or(above.first().copied())
        .unwrap_or(pid)
}

#[cfg(target_os = "linux")]
pub fn pid_alive(pid: u32) -> bool {
    fs::metadata(format!("/proc/{pid}")).is_ok()
}

#[cfg(target_os = "macos")]
pub fn pid_alive(pid: u32) -> bool {
    bsd_info(pid).is_some()
}

/// The command line process `pid` was started with, one entry an argument.
#[cfg(target_os = "linux")]
pub fn args_of(pid: u32) -> Vec<String> {
    fs::read(format!("/proc/{pid}/cmdline"))
        .map(|line| {
            line.split(|b| *b == 0)
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// macOS keeps no `/proc`: `ps` gives the command line, split at spaces,
/// which is enough to find a program's name in it.
#[cfg(target_os = "macos")]
pub fn args_of(pid: u32) -> Vec<String> {
    std::process::Command::new("ps")
        .args(["-o", "args=", "-p", &pid.to_string()])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn ancestor_walk_finds_grandparent() {
        // sh (child) -> sleep (grandchild); the trailing `;` stops sh exec'ing sleep.
        let mut child = Command::new("sh")
            .args(["-c", "sleep 5; true"])
            .spawn()
            .unwrap();
        let sh_pid = child.id();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let out = Command::new("pgrep")
            .args(["-P", &sh_pid.to_string()])
            .output()
            .unwrap();
        let grandchild: u32 = String::from_utf8_lossy(&out.stdout)
            .trim()
            .lines()
            .next()
            .expect("sh has a child")
            .parse()
            .unwrap();
        let ours = std::process::id();
        assert!(is_ancestor(ours, grandchild));
        assert!(is_ancestor(sh_pid, grandchild));
        assert!(!is_ancestor(grandchild, ours));
        child.kill().ok();
        Command::new("kill")
            .arg(grandchild.to_string())
            .status()
            .ok();
        child.wait().ok();
    }

    #[test]
    fn dead_pid_is_not_alive() {
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(u32::MAX));
    }
}
