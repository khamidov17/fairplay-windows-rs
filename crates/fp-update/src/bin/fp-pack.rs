//! `fp-pack --app-dir <dir> --version X.Y.Z --stub <fp-setup.exe> --out <dir> [--bootstrapper <exe>] [--velopack-dir <dir>]`
//! See `packaging/README.md`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let parsed = match fp_update::pack::parse_args(&args) {
        Ok(p) => p,
        Err(message) => {
            eprintln!("fp-pack: {message}");
            std::process::exit(2);
        }
    };
    match fp_update::pack::run(&parsed) {
        Ok(packed) => {
            for a in &packed.artifacts {
                println!("{:>10} bytes  {}  {}", a.size, a.sha256, a.name);
            }
            if !packed.within_budget {
                eprintln!(
                    "fp-pack: every download must be smaller than the exclusive budget of {} bytes",
                    parsed.budget
                );
                std::process::exit(3);
            }
        }
        Err(error) => {
            eprintln!("fp-pack: {error}");
            std::process::exit(1);
        }
    }
}
