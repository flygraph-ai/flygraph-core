use flygraph_fuzzer::{DEFAULT_CASES, DEFAULT_MAX_LEN, run_hand, run_proptest};
use std::env;
use std::process;

struct Sweep {
    cases: u32,
    max_len: usize,
    seed: u64,
    weird: bool,
    disk: bool,
    threads: usize,
}

fn parse_u64(value: &str, flag: &str) -> u64 {
    value.parse().unwrap_or_else(|_| {
        eprintln!("invalid {flag}: {value}");
        process::exit(2);
    })
}

fn parse_sweep(args: &[String]) -> Sweep {
    let mut sweep = Sweep {
        cases: DEFAULT_CASES,
        max_len: DEFAULT_MAX_LEN,
        seed: 1,
        weird: false,
        disk: false,
        threads: 1,
    };
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cases" => {
                i += 1;
                sweep.cases =
                    parse_u64(args.get(i).map(String::as_str).unwrap_or(""), "cases") as u32;
            }
            "--max-len" => {
                i += 1;
                sweep.max_len =
                    parse_u64(args.get(i).map(String::as_str).unwrap_or(""), "max-len") as usize;
            }
            "--seed" => {
                i += 1;
                sweep.seed = parse_u64(args.get(i).map(String::as_str).unwrap_or(""), "seed");
            }
            "--threads" => {
                i += 1;
                sweep.threads =
                    parse_u64(args.get(i).map(String::as_str).unwrap_or(""), "threads") as usize;
            }
            "--weird" => sweep.weird = true,
            "--disk" => sweep.disk = true,
            other if other.starts_with('-') => {
                eprintln!("unknown flag {other}");
                process::exit(2);
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    if let Some(value) = positional.first() {
        sweep.cases = parse_u64(value, "cases") as u32;
    }
    if let Some(value) = positional.get(1) {
        sweep.max_len = parse_u64(value, "max-len") as usize;
    }
    if let Some(value) = positional.get(2) {
        sweep.seed = parse_u64(value, "seed");
    }
    if let Some(value) = positional.get(3) {
        sweep.weird = value.contains("weird");
        sweep.disk = value.contains("disk");
    }
    if let Some(value) = positional.get(4) {
        sweep.threads = parse_u64(value, "threads") as usize;
    }
    if sweep.threads == 0 {
        sweep.threads = 1;
    }
    sweep
}

fn run_sweep(sweep: Sweep) -> Result<(), String> {
    if sweep.threads == 1 {
        return run_proptest(
            sweep.cases,
            sweep.max_len,
            sweep.seed,
            sweep.weird,
            sweep.disk,
        );
    }
    let cases_each = sweep.cases.div_ceil(sweep.threads as u32).max(1);
    let mut handles = Vec::new();
    for t in 0..sweep.threads {
        let seed = sweep.seed.wrapping_add(t as u64);
        let max_len = sweep.max_len;
        let weird = sweep.weird;
        let disk = sweep.disk;
        handles.push(std::thread::spawn(move || {
            run_proptest(cases_each, max_len, seed, weird, disk)
        }));
    }
    for handle in handles {
        handle.join().map_err(|_| "thread panicked".to_string())??;
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("hand") => match run_hand() {
            Ok(()) => println!("hand: 0 mismatches"),
            Err(problem) => {
                eprintln!("{problem}");
                process::exit(1);
            }
        },
        Some("fuzz") => {
            let sweep = parse_sweep(&args[1..]);
            println!(
                "fuzz cases={} max_len={} seed={} weird={} disk={} threads={}",
                sweep.cases, sweep.max_len, sweep.seed, sweep.weird, sweep.disk, sweep.threads
            );
            match run_sweep(sweep) {
                Ok(()) => println!("fuzz: 0 mismatches"),
                Err(problem) => {
                    eprintln!("{problem}");
                    process::exit(1);
                }
            }
        }
        _ => {
            eprintln!(
                "usage: fuzzer hand | fuzzer fuzz [--cases N] [--max-len N] [--seed N] [--weird] [--disk] [--threads N]"
            );
            process::exit(2);
        }
    }
}
