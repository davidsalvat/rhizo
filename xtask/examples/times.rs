fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = xtask::control::probe_times(&a[1], &a[2], a[3].as_ref(), a[4].parse().unwrap());
    if let Err(e) = r {
        println!("PROBE {} {} ERROR {e}", a[1], a[4]);
    }
}
