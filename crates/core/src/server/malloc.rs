#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn keep_less() {
    const KIB_128: libc::c_int = 128 * 1024;
    let settings = [
        (libc::M_ARENA_MAX, 2, "MALLOC_ARENA_MAX", "arena_max"),
        (
            libc::M_MMAP_THRESHOLD,
            KIB_128,
            "MALLOC_MMAP_THRESHOLD_",
            "mmap_threshold",
        ),
        (
            libc::M_TRIM_THRESHOLD,
            KIB_128,
            "MALLOC_TRIM_THRESHOLD_",
            "trim_threshold",
        ),
    ];
    let env = |name: &str| std::env::var(name).ok();
    for (param, value, variable, tunable) in settings {
        if set_outside(env, variable, tunable) {
            continue;
        }
        // Without these, glibc keeps the freed memory of large answers in an arena per thread.
        let taken = unsafe { libc::mallopt(param, value) };
        if taken != 1 {
            eprintln!(
                "ag server: the system refused the malloc setting {tunable}={value}, so the server can keep more memory"
            );
        }
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn keep_less() {}

#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
fn set_outside(env: impl Fn(&str) -> Option<String>, variable: &str, tunable: &str) -> bool {
    env(variable).is_some_and(|value| !value.is_empty())
        || env("GLIBC_TUNABLES").is_some_and(|all| {
            all.split(':')
                .filter_map(|one| one.split_once('='))
                .any(|(name, value)| {
                    !value.is_empty() && name.strip_prefix("glibc.malloc.") == Some(tunable)
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arenas_set(vars: &[(&str, &str)]) -> bool {
        let env = |name: &str| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, value)| value.to_string())
        };
        set_outside(env, "MALLOC_ARENA_MAX", "arena_max")
    }

    #[test]
    fn a_setting_of_the_environment_wins() {
        assert!(arenas_set(&[("MALLOC_ARENA_MAX", "8")]));
        assert!(arenas_set(&[(
            "GLIBC_TUNABLES",
            "glibc.malloc.check=1:glibc.malloc.arena_max=8"
        )]));
    }

    #[test]
    fn another_setting_of_the_environment_does_not_count() {
        assert!(!arenas_set(&[]));
        assert!(!arenas_set(&[("MALLOC_ARENA_MAX", "")]));
        assert!(!arenas_set(&[(
            "GLIBC_TUNABLES",
            "glibc.malloc.arena_max="
        )]));
        assert!(!arenas_set(&[("MALLOC_TRIM_THRESHOLD_", "1")]));
        assert!(!arenas_set(&[(
            "GLIBC_TUNABLES",
            "glibc.malloc.arena_max_other=8:glibc.malloc.trim_threshold=1"
        )]));
    }
}
