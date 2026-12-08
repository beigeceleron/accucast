//! Replay fixtures through the TA model and print the comparison
//! (see `accucast_hil::tareplay`). `tareplay [-v] [fixture...]`; no names = all.

use accucast_hil::tareplay::replay;
use std::path::Path;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let verbose = args.iter().any(|a| a == "-v");
    let mut names: Vec<String> = args.into_iter().filter(|a| a != "-v").collect();
    if names.is_empty() {
        names = std::fs::read_dir("fixtures")?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
    }
    for n in names {
        match replay(&n, Path::new("fixtures")) {
            Ok(r) => {
                println!(
                    "{:22} records {:5} param words {:7} diff {:6}   ol diff {:6}  ignored {}{}",
                    r.name,
                    r.records,
                    r.param_words,
                    r.param_diff,
                    r.ol_diff,
                    r.ignored,
                    if r.unexplained_clips > 0 {
                        format!(
                            "  ({} records with a timing-dependent user clip)",
                            r.unexplained_clips
                        )
                    } else {
                        String::new()
                    }
                );
                if verbose {
                    for d in &r.diffs {
                        println!("  {d}");
                    }
                }
            }
            Err(e) => println!("{n:22} error: {e}"),
        }
    }
    Ok(())
}
