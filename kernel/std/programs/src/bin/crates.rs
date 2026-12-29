//! Uses crates from crates.io as they are: it reads JSON, and computes on both cores.

use std::collections::BTreeMap;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

program::version!("0.1.0");

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Board {
    name: String,
    cores: u32,
    megahertz: f64,
    memory: BTreeMap<String, u64>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let text = r#"{"name": "Nexys \u0041\u0037", "cores": 2, "megahertz": 62.5,
        "memory": {"cache": 32768, "main": 134217728}}"#;
    let board: Board = serde_json::from_str(text)?;
    let again = serde_json::to_string(&board)?;
    assert_eq!(serde_json::from_str::<Board>(&again)?, board);
    println!("{again}");
    let error = serde_json::from_str::<Board>("{\"name\": 1}").unwrap_err();
    println!("{error}");

    let threads = rayon::current_num_threads();
    let sum: u64 = (0..200_000u64).into_par_iter().map(|x| x * x % 7).sum();
    let mut numbers: Vec<u32> = (0..20_000).map(|x| x * 7919 % 20_011).collect();
    numbers.par_sort_unstable();
    assert!(numbers.is_sorted());
    println!("{threads} threads, {sum}");
    Ok(())
}
