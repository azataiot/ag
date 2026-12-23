// The malloc arenas of the server process. Each one keeps freed memory.
#![cfg(all(target_os = "linux", target_env = "gnu"))]

mod common;

use common::{Running, Sandbox, start_with_env, write};
use std::sync::Barrier;

// The size and the alignment of the first heap of an arena on 64 bits.
const HEAP: u64 = 64 * 1024 * 1024;

// The arenas besides the main one, from the memory map: glibc reserves the
// whole heap, and opens only its first part for reading and writing.
fn other_arenas(server: &Running) -> usize {
    let maps = std::fs::read_to_string(format!("/proc/{}/maps", server.child.id())).unwrap();
    let regions: Vec<(u64, u64, &str)> = maps
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (from, to) = parts.next()?.split_once('-')?;
            let access = parts.next()?;
            let hex = |text| u64::from_str_radix(text, 16).ok();
            Some((hex(from)?, hex(to)?, access))
        })
        .collect();
    regions
        .windows(2)
        .filter(|pair| {
            let ((from, to, access), (next, end, next_access)) = (pair[0], pair[1]);
            let heap = (to - 1) / HEAP * HEAP;
            access == "rw-p"
                && next_access == "---p"
                && to == next
                && from <= heap
                && heap + HEAP <= end
        })
        .count()
}

fn arenas_after_many_requests(
    sb: &Sandbox,
    data: &str,
    token: &str,
    env: &[(&str, &str)],
) -> usize {
    const CLIENTS: usize = 8;
    let server = start_with_env(sb, data, &[], env);
    let together = Barrier::new(CLIENTS);
    std::thread::scope(|threads| {
        for _ in 0..CLIENTS {
            threads.spawn(|| {
                together.wait();
                for _ in 0..20 {
                    let answer = ureq::get(format!("{}/api/v1/u/memory", server.base))
                        .header("Authorization", format!("Bearer {token}"))
                        .call()
                        .unwrap()
                        .body_mut()
                        .read_to_string()
                        .unwrap();
                    assert!(answer.contains("fact-0.md"), "{answer}");
                }
            });
        }
    });
    1 + other_arenas(&server)
}

#[test]
fn the_server_has_two_malloc_arenas_unless_the_environment_says_more() {
    let sb = Sandbox::new();
    let server = sb.server_data();
    for n in 0..50 {
        let file = server.data.join(format!("memory/claude/fact-{n}.md"));
        write(&file, "A fact that an agent wrote down.\n");
    }
    let data = server.data.to_str().unwrap();
    let count = |env: &[(&str, &str)]| arenas_after_many_requests(&sb, data, &server.token, env);
    assert_eq!(count(&[]), 2);
    let more = count(&[("MALLOC_ARENA_MAX", "8")]);
    assert!((3..=8).contains(&more), "{more} arenas");
}
