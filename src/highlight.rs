//! Flags lines of a decoded log that matter to a hardware hacker.

use serde::Serialize;

/// One interesting line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// Stable machine-readable tag, e.g. `uboot-autoboot`.
    pub tag: &'static str,
    /// 1-based line number in the decoded text.
    pub line: usize,
    /// The line itself (trimmed, truncated to 200 characters).
    pub text: String,
    /// Why it matters.
    pub hint: &'static str,
}

enum Matcher {
    /// Case-insensitive substring.
    Contains(&'static str),
    /// Trimmed line ends with this (case-sensitive), for shell prompts.
    EndsWith(&'static str),
    /// Trimmed line starts with this (case-sensitive).
    StartsWith(&'static str),
}

struct Pattern {
    matcher: Matcher,
    tag: &'static str,
    hint: &'static str,
}

const PATTERNS: &[Pattern] = &[
    Pattern {
        matcher: Matcher::Contains("hit any key"),
        tag: "uboot-autoboot",
        hint: "U-Boot autoboot countdown: press a key during it to reach the U-Boot shell",
    },
    Pattern {
        matcher: Matcher::Contains("press any key"),
        tag: "uboot-autoboot",
        hint: "bootloader countdown: a key press may stop autoboot",
    },
    Pattern {
        matcher: Matcher::Contains("autoboot in"),
        tag: "uboot-autoboot",
        hint: "bootloader countdown: a key press may stop autoboot",
    },
    Pattern {
        matcher: Matcher::StartsWith("U-Boot "),
        tag: "uboot-banner",
        hint: "U-Boot version banner",
    },
    Pattern {
        matcher: Matcher::EndsWith("=>"),
        tag: "uboot-prompt",
        hint: "U-Boot shell prompt: try printenv, md, sf probe",
    },
    Pattern {
        matcher: Matcher::Contains("u-boot>"),
        tag: "uboot-prompt",
        hint: "U-Boot shell prompt: try printenv, md, sf probe",
    },
    Pattern {
        matcher: Matcher::Contains("bootargs="),
        tag: "uboot-bootargs",
        hint: "kernel arguments set by U-Boot; init= can often be overridden",
    },
    Pattern {
        matcher: Matcher::Contains("starting kernel"),
        tag: "kernel-start",
        hint: "U-Boot is handing over to the kernel",
    },
    Pattern {
        matcher: Matcher::Contains("linux version"),
        tag: "kernel-version",
        hint: "kernel version and toolchain",
    },
    Pattern {
        matcher: Matcher::Contains("kernel command line:"),
        tag: "kernel-cmdline",
        hint: "kernel command line: check console=, root=, init=, mtdparts=",
    },
    Pattern {
        matcher: Matcher::Contains("busybox v"),
        tag: "busybox",
        hint: "BusyBox userland",
    },
    Pattern {
        matcher: Matcher::Contains("login:"),
        tag: "login-prompt",
        hint: "login prompt: try default credentials",
    },
    Pattern {
        matcher: Matcher::Contains("password:"),
        tag: "password-prompt",
        hint: "password prompt",
    },
    Pattern {
        matcher: Matcher::Contains("root@"),
        tag: "root-shell",
        hint: "root shell prompt",
    },
    Pattern {
        matcher: Matcher::EndsWith("/ #"),
        tag: "root-shell",
        hint: "root shell prompt",
    },
    Pattern {
        matcher: Matcher::EndsWith("~ #"),
        tag: "root-shell",
        hint: "root shell prompt",
    },
    Pattern {
        matcher: Matcher::Contains("please press enter to activate this console"),
        tag: "console-activate",
        hint: "press Enter for a (often root) console",
    },
];

/// Scans decoded text line by line. A line can match several tags, but each
/// tag is reported at most once per line.
pub fn find_interesting(text: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let mut tags: Vec<&str> = Vec::new();
        for p in PATTERNS {
            let hit = match p.matcher {
                Matcher::Contains(s) => lower.contains(s),
                Matcher::EndsWith(s) => line.ends_with(s),
                Matcher::StartsWith(s) => line.starts_with(s),
            };
            if hit && !tags.contains(&p.tag) {
                tags.push(p.tag);
                out.push(Finding {
                    tag: p.tag,
                    line: n + 1,
                    text: line.chars().take(200).collect(),
                    hint: p.hint,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(text: &str) -> Vec<&'static str> {
        find_interesting(text).into_iter().map(|f| f.tag).collect()
    }

    #[test]
    fn finds_boot_milestones() {
        let log = "U-Boot 2020.04 (Mar 12 2024)\nHit any key to stop autoboot:  3\nStarting kernel ...\n[0.0] Linux version 5.10\n[0.0] Kernel command line: console=ttyS0,115200 init=/sbin/init\nBusyBox v1.31.1\nipcam login: \nPassword: \nroot@ipcam:~# \n/ # \n";
        let t = tags(log);
        for want in [
            "uboot-banner",
            "uboot-autoboot",
            "kernel-start",
            "kernel-version",
            "kernel-cmdline",
            "busybox",
            "login-prompt",
            "password-prompt",
            "root-shell",
        ] {
            assert!(t.contains(&want), "missing {want}: {t:?}");
        }
    }

    #[test]
    fn line_numbers_are_one_based() {
        let f = find_interesting("foo\n\nbar login: ");
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].line, 3);
        assert_eq!(f[0].text, "bar login:");
    }

    #[test]
    fn uboot_prompt_and_no_false_positives() {
        assert_eq!(tags("=> "), vec!["uboot-prompt"]);
        assert!(tags("ordinary log line\nnothing to see").is_empty());
        assert!(tags("[    1.0] usb 1-1: new device").is_empty());
    }

    #[test]
    fn one_finding_per_tag_per_line() {
        let f = find_interesting("Hit any key or press any key, autoboot in 3");
        assert_eq!(f.len(), 1);
    }
}
