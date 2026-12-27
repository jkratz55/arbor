//! Measure actual AppKit updates in a temporary checkout. No path arguments.
#[cfg(target_os = "macos")]
fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    let flag = |name: &str| args.iter().any(|v| v == name);
    let stress = flag("--stress");
    let count = if flag("--first") {
        0
    } else if flag("--quick") {
        2
    } else if flag("--soak") {
        100
    } else if flag("--cycles") {
        20
    } else if stress {
        5
    } else {
        30
    };
    let fixture = arbor_fixtures::scale::sample(stress);
    let path = fixture.root.clone();
    let home = fixture.home().to_owned();
    let (tx, rx) = std::sync::mpsc::channel::<char>();
    let worker = std::thread::spawn(move || {
        while let Ok(c) = rx.recv() {
            fixture.write(
                "files/0000/000001.txt",
                (c.to_string().repeat(99) + "\n").repeat(1024),
            );
        }
        fixture
    });
    eprintln!("BENCH_START");
    arbor_macos::measure(count, if stress { 20100 } else { 100 }, move |c| {
        tx.send(c).unwrap()
    });
    arbor_macos::run(
        arbor_git::Runner::isolated(&home).unwrap(),
        arbor_store::Database::open(&home.join("data")).unwrap(),
        Some(path),
        true,
    );
    drop(worker.join().unwrap());
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("AppKit measurements require macOS.");
}
