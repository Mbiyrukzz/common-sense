//! The tests of the client, with native programs. See `common/start.rs`.
#![cfg(unix)]

#[path = "client.rs"]
mod client;

/// Up to glibc 2.33, the C library loads others at the first lookup. If there is no room for their files then, it finds nothing
/// from then on. So a program has them from its start. `tests/systems/run.sh` has such a system.
#[cfg(target_os = "linux")]
#[test]
fn an_old_system_has_all_for_lookups_at_the_start() {
    let main = r#"
fn main() {
    // Without a request, there would be nothing for the network in this program. This one looks up no name.
    print(get("http://127.0.0.1:1/"))
    match File.read("/proc/self/maps") { Ok(files) => print(files), Err(error) => print(error) }
}
"#;
    let files = client::run("loaded", main).join("\n");
    assert!(files.contains("/libc"), "{files}");
    // Newer ones have all of it inside, and no version in the name of their file.
    let is_old = files.contains("/libc-2.");
    for library in ["/libnss_files", "/libnss_dns"] {
        assert!(!is_old || files.contains(library), "{files}");
    }
}
